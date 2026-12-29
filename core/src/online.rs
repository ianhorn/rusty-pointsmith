//! Opening part of a COPC file that lives on a web server.
//!
//! The file is only ever read, with HTTP range requests: the header and index first, then just
//! the chunks of points that fall in the chosen area. What is fetched is written to a local LAZ
//! file (a clip of the source), and that file is what gets opened and edited. Nothing is ever
//! sent back to the server.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use copc_core::{Bounds, CancelCheck, ColumnData, LasDimension};
use copc_reader::{
    BoundsSelection, ColumnSelection, CopcRangeReader, HttpRangeReader, LodSelection, PointQuery,
};

use crate::Error;

/// What the header of an online file says.
#[derive(Debug, Clone, PartialEq)]
pub struct OnlineInfo {
    pub min: [f64; 3],
    pub max: [f64; 3],
    pub points: u64,
    pub point_format: u8,
    /// Point spacing at the coarsest level of the index, in the file's units.
    pub spacing: f64,
    /// The coordinate system as WKT, if the file has one.
    pub crs_wkt: Option<String>,
}

/// A request to stop, polled between range requests.
struct Cancel<'a>(&'a AtomicBool);

impl CancelCheck for Cancel<'_> {
    fn check(&self) -> copc_core::Result<()> {
        if self.0.load(Ordering::Relaxed) {
            Err(copc_core::Error::Cancelled)
        } else {
            Ok(())
        }
    }
}

fn fail(e: copc_core::Error) -> Error {
    match e {
        copc_core::Error::Cancelled => Error::Unsupported("Cancelled".into()),
        other => Error::Unsupported(other.to_string()),
    }
}

/// True for the error `OnlineFile::fetch_clip` returns when it was asked to stop.
pub fn was_cancelled(e: &Error) -> bool {
    matches!(e, Error::Unsupported(m) if m == "Cancelled")
}

/// An online COPC file whose header and index have been read.
pub struct OnlineFile {
    reader: CopcRangeReader<HttpRangeReader>,
    info: OnlineInfo,
}

impl OnlineFile {
    /// Read the header of the file at `url`. The server must support range requests.
    pub fn open(url: &str) -> Result<Self, Error> {
        let url = url.trim();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(Error::Unsupported(
                "Enter a web address that starts with http:// or https://".into(),
            ));
        }
        let reader = CopcRangeReader::open(HttpRangeReader::new(url)).map_err(fail)?;
        let h = reader.header();
        let info = OnlineInfo {
            min: [h.min_x, h.min_y, h.min_z],
            max: [h.max_x, h.max_y, h.max_z],
            points: h.number_of_points,
            point_format: h.point_data_record_format,
            spacing: reader.copc_info().spacing,
            crs_wkt: reader.wkt_crs().map(|b| {
                String::from_utf8_lossy(b)
                    .trim_end_matches('\0')
                    .to_string()
            }),
        };
        Ok(Self { reader, info })
    }

    pub fn info(&self) -> &OnlineInfo {
        &self.info
    }

    fn query(&self, area: [f64; 4], spacing: Option<f64>) -> PointQuery {
        let lod = spacing.map_or(LodSelection::All, LodSelection::Resolution);
        PointQuery::new(
            lod,
            BoundsSelection::Within(Bounds::new(
                (area[0], area[1], self.info.min[2]),
                (area[2], area[3], self.info.max[2]),
            )),
        )
    }

    /// At most this many points would be fetched for `area` (`[min_x, min_y, max_x, max_y]`)
    /// at `spacing` (None for full detail): the points in every chunk the area touches,
    /// which is a little more than the points inside it.
    pub fn estimate(&mut self, area: [f64; 4], spacing: Option<f64>) -> Result<u64, Error> {
        let query = self.query(area, spacing);
        let chunks = self.reader.hierarchy_for(query).map_err(fail)?;
        Ok(chunks.iter().map(|e| e.point_count.max(0) as u64).sum())
    }

    /// The finest detail for `area` that stays within `budget` points: the spacing to ask
    /// for (None for full detail) and the most points that would be fetched. If even the
    /// coarsest level is over budget, that level is returned and the caller sees the count.
    pub fn auto_detail(
        &mut self,
        area: [f64; 4],
        budget: u64,
    ) -> Result<(Option<f64>, u64), Error> {
        let full = self.estimate(area, None)?;
        if full <= budget {
            return Ok((None, full));
        }
        let root = self.info.spacing;
        let mut best = (Some(root), self.estimate(area, Some(root))?);
        if best.1 > budget {
            return Ok(best);
        }
        for level in 1..=16u32 {
            let spacing = root / f64::from(1u32 << level);
            let n = self.estimate(area, Some(spacing))?;
            if n > budget || n == best.1 {
                break;
            }
            best = (Some(spacing), n);
        }
        Ok(best)
    }

    /// Fetch the points inside `area` and write them to `dest` as LAZ. Returns how many were
    /// written. `cancel` is polled between requests; the file only appears once it is complete.
    pub fn fetch_clip(
        &mut self,
        area: [f64; 4],
        spacing: Option<f64>,
        dest: &Path,
        cancel: &AtomicBool,
    ) -> Result<u64, Error> {
        let query = self.query(area, spacing);
        let batch = self
            .reader
            .read_columns_with_cancel(query, ColumnSelection::all(), &Cancel(cancel))
            .map_err(fail)?;
        let n = batch.len();
        if n == 0 {
            return Err(Error::Unsupported(
                "There are no points in that area".into(),
            ));
        }

        let h = self.reader.header();
        let mut builder = las::Builder::from((1, 4));
        builder.point_format = las::point::Format::new(h.point_data_record_format)?;
        builder.point_format.is_compressed = true;
        builder.transforms = las::Vector {
            x: las::Transform {
                scale: h.x_scale_factor,
                offset: h.x_offset,
            },
            y: las::Transform {
                scale: h.y_scale_factor,
                offset: h.y_offset,
            },
            z: las::Transform {
                scale: h.z_scale_factor,
                offset: h.z_offset,
            },
        };
        if let Some(wkt) = self.reader.wkt_crs() {
            let mut data = wkt.to_vec();
            data.push(0);
            builder.vlrs.push(las::Vlr {
                user_id: "LASF_Projection".into(),
                record_id: 2112,
                description: "OGC WKT coordinate system".into(),
                data,
            });
            builder.has_wkt_crs = true;
        }
        let header = builder.into_header()?;

        let f64s = |d| match batch.column(d) {
            Some(ColumnData::F64(v)) => Some(v.as_slice()),
            _ => None,
        };
        let u16s = |d| match batch.column(d) {
            Some(ColumnData::U16(v)) => Some(v.as_slice()),
            _ => None,
        };
        let u8s = |d| match batch.column(d) {
            Some(ColumnData::U8(v)) => Some(v.as_slice()),
            _ => None,
        };
        let bools = |d| match batch.column(d) {
            Some(ColumnData::Bool(v)) => Some(v.as_slice()),
            _ => None,
        };
        let f32s = |d| match batch.column(d) {
            Some(ColumnData::F32(v)) => Some(v.as_slice()),
            _ => None,
        };
        let (x, y, z) = (
            f64s(LasDimension::X).ok_or_else(missing)?,
            f64s(LasDimension::Y).ok_or_else(missing)?,
            f64s(LasDimension::Z).ok_or_else(missing)?,
        );
        let intensity = u16s(LasDimension::Intensity);
        let return_number = u8s(LasDimension::ReturnNumber);
        let number_of_returns = u8s(LasDimension::NumberOfReturns);
        let class = u8s(LasDimension::Classification);
        let scan_dir = bools(LasDimension::ScanDirectionFlag);
        let edge = bools(LasDimension::EdgeOfFlightLine);
        let angle = f32s(LasDimension::ScanAngle);
        let user = u8s(LasDimension::UserData);
        let source = u16s(LasDimension::PointSourceId);
        let synthetic = bools(LasDimension::Synthetic);
        let key = bools(LasDimension::KeyPoint);
        let withheld = bools(LasDimension::Withheld);
        let overlap = bools(LasDimension::Overlap);
        let channel = u8s(LasDimension::ScanChannel);
        let gps = f64s(LasDimension::GpsTime);
        let (red, green, blue) = (
            u16s(LasDimension::Red),
            u16s(LasDimension::Green),
            u16s(LasDimension::Blue),
        );
        let nir = u16s(LasDimension::Nir);

        let tmp = dest.with_extension("downloading");
        let written = (|| -> Result<(), Error> {
            let mut w = las::Writer::from_path(&tmp, header)?;
            for i in 0..n {
                let mut p = las::Point {
                    x: x[i],
                    y: y[i],
                    z: z[i],
                    ..Default::default()
                };
                p.intensity = intensity.map_or(0, |c| c[i]);
                p.return_number = return_number.map_or(1, |c| c[i]);
                p.number_of_returns = number_of_returns.map_or(1, |c| c[i]);
                p.classification =
                    las::point::Classification::new(class.map_or(0, |c| c[i])).unwrap_or_default();
                if scan_dir.is_some_and(|c| c[i]) {
                    p.scan_direction = las::point::ScanDirection::LeftToRight;
                }
                p.is_edge_of_flight_line = edge.is_some_and(|c| c[i]);
                p.scan_angle = angle.map_or(0.0, |c| c[i]);
                p.user_data = user.map_or(0, |c| c[i]);
                p.point_source_id = source.map_or(0, |c| c[i]);
                p.is_synthetic = synthetic.is_some_and(|c| c[i]);
                p.is_key_point = key.is_some_and(|c| c[i]);
                p.is_withheld = withheld.is_some_and(|c| c[i]);
                p.is_overlap = overlap.is_some_and(|c| c[i]);
                p.scanner_channel = channel.map_or(0, |c| c[i]);
                p.gps_time = gps.map(|c| c[i]);
                if let (Some(r), Some(g), Some(b)) = (red, green, blue) {
                    p.color = Some(las::Color::new(r[i], g[i], b[i]));
                }
                p.nir = nir.map(|c| c[i]);
                w.write_point(p)?;
            }
            w.close()?;
            Ok(())
        })();
        match written {
            Ok(()) => std::fs::rename(&tmp, dest)?,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
        }
        Ok(n as u64)
    }
}

fn missing() -> Error {
    Error::Unsupported("The file has no coordinates".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::sync::Arc;

    /// A 40 by 40 grid of points one unit apart: class 2 where x < 20, class 5 elsewhere.
    fn make_copc(dir: &Path) -> PathBuf {
        let mut builder = las::Builder::from((1, 4));
        builder.point_format = las::point::Format::new(6).unwrap();
        builder.transforms = las::Vector {
            x: las::Transform {
                scale: 0.01,
                offset: 0.0,
            },
            y: las::Transform {
                scale: 0.01,
                offset: 0.0,
            },
            z: las::Transform {
                scale: 0.01,
                offset: 0.0,
            },
        };
        let header = builder.into_header().unwrap();
        let las_path = dir.join("grid.las");
        let mut w = las::Writer::from_path(&las_path, header).unwrap();
        for i in 0..40 {
            for j in 0..40 {
                let class = if i < 20 { 2 } else { 5 };
                w.write_point(las::Point {
                    x: i as f64,
                    y: j as f64,
                    z: ((i + j) % 7) as f64,
                    classification: las::point::Classification::new(class).unwrap(),
                    gps_time: Some(0.0),
                    ..Default::default()
                })
                .unwrap();
            }
        }
        w.close().unwrap();
        let copc = dir.join("grid.copc.laz");
        copc_writer::convert_las_to_copc_streaming(
            &las_path,
            &copc,
            &copc_writer::CopcWriterParams::new(200),
            dir,
            &copc_core::NeverCancel,
        )
        .unwrap();
        copc
    }

    /// Serve `file` on a local port: with range requests, or (`ranges` false) like a server that
    /// ignores them. Returns the address.
    fn serve(file: PathBuf, ranges: bool) -> String {
        let data = Arc::new(std::fs::read(file).unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/grid.copc.laz", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let data = data.clone();
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut range = None;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                            break;
                        }
                        if let Some(r) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                            let (a, b) = r.trim().split_once('-').unwrap();
                            range =
                                Some((a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap()));
                        }
                    }
                    let total = data.len();
                    let (head, body) = match range {
                        Some((a, b)) if ranges => {
                            let b = b.min(total - 1);
                            (
                                format!(
                                    "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {a}-{b}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    b - a + 1
                                ),
                                &data[a..=b],
                            )
                        }
                        _ => (
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                            ),
                            &data[..],
                        ),
                    };
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(body);
                    let _ = stream.flush();
                    let _ = reader.read(&mut [0u8; 1]);
                });
            }
        });
        url
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("pointsmith-online-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn fetches_just_the_chosen_area() {
        let dir = scratch("area");
        let url = serve(make_copc(&dir), true);
        let mut file = OnlineFile::open(&url).unwrap();
        assert_eq!(file.info().points, 1600);
        assert_eq!(file.info().min[..2], [0.0, 0.0]);
        let area = [9.5, -0.5, 14.5, 39.5];
        assert!(file.estimate(area, None).unwrap() >= 200);
        let dest = dir.join("clip.laz");
        let n = file
            .fetch_clip(area, None, &dest, &AtomicBool::new(false))
            .unwrap();
        assert_eq!(n, 5 * 40);
        let cloud = crate::PointCloud::load_las(&dest).unwrap();
        assert_eq!(cloud.len(), 200);
        assert!(cloud.classes.iter().all(|&c| c == 2));
        // The clip is an ordinary local file that can be edited and saved in place.
        assert!(!dest.with_extension("downloading").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn picks_the_finest_detail_that_fits_the_budget() {
        let dir = scratch("auto");
        let url = serve(make_copc(&dir), true);
        let mut file = OnlineFile::open(&url).unwrap();
        let all = [-1.0, -1.0, 50.0, 50.0];
        // Plenty of room: everything.
        assert_eq!(file.auto_detail(all, 1_000_000).unwrap().0, None);
        // Tight: a coarser level, within the budget, and finer than nothing at all.
        let full = file.estimate(all, None).unwrap();
        let budget = full / 2;
        let (spacing, n) = file.auto_detail(all, budget).unwrap();
        assert!(spacing.is_some() && n <= budget && n > 0, "{spacing:?} {n}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_area_without_points_is_reported() {
        let dir = scratch("empty");
        let url = serve(make_copc(&dir), true);
        let mut file = OnlineFile::open(&url).unwrap();
        let dest = dir.join("clip.laz");
        let e = file
            .fetch_clip(
                [100.0, 100.0, 110.0, 110.0],
                None,
                &dest,
                &AtomicBool::new(false),
            )
            .unwrap_err();
        assert!(e.to_string().contains("no points"), "{e}");
        assert!(!dest.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_server_without_range_requests_is_refused() {
        let dir = scratch("norange");
        let url = serve(make_copc(&dir), false);
        let e = OnlineFile::open(&url).err().expect("should fail");
        assert!(e.to_string().to_lowercase().contains("range"), "{e}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cancelled_fetch_leaves_no_file() {
        let dir = scratch("cancel");
        let url = serve(make_copc(&dir), true);
        let mut file = OnlineFile::open(&url).unwrap();
        let dest = dir.join("clip.laz");
        let e = file
            .fetch_clip(
                [-1.0, -1.0, 50.0, 50.0],
                None,
                &dest,
                &AtomicBool::new(true),
            )
            .unwrap_err();
        assert!(was_cancelled(&e), "{e}");
        assert!(!dest.exists() && !dest.with_extension("downloading").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_web_addresses_are_accepted() {
        assert!(OnlineFile::open("C:/data/file.copc.laz").is_err());
        assert!(OnlineFile::open("ftp://example.test/a.copc.laz").is_err());
    }
}
