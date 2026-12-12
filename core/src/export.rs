//! Writing a [`Surface`] to a file: Cloud-Optimized GeoTIFF, ESRI ASCII grid,
//! XYZ text, or a triangle mesh (LandXML or OBJ).

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

use flate2::{Compression, write::ZlibEncoder};

use crate::surface::{NODATA, Surface};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Cog,
    AsciiGrid,
    Xyz,
    LandXml,
    Obj,
}

impl Format {
    pub const ALL: [Format; 5] = [
        Format::Cog,
        Format::AsciiGrid,
        Format::Xyz,
        Format::LandXml,
        Format::Obj,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Format::Cog => "Cloud-Optimized GeoTIFF (.tif)",
            Format::AsciiGrid => "ESRI ASCII grid (.asc)",
            Format::Xyz => "XYZ text (.xyz)",
            Format::LandXml => "LandXML TIN (.xml)",
            Format::Obj => "OBJ mesh (.obj)",
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Format::Cog => "tif",
            Format::AsciiGrid => "asc",
            Format::Xyz => "xyz",
            Format::LandXml => "xml",
            Format::Obj => "obj",
        }
    }

    pub fn is_mesh(self) -> bool {
        matches!(self, Format::LandXml | Format::Obj)
    }
}

/// What is known about the coordinate system of the surface.
#[derive(Debug, Clone, Default)]
pub struct Georef {
    /// EPSG code of the projected system.
    pub epsg: Option<u32>,
    /// EPSG code of the height system (for example 6360, NAVD88 in US feet), when
    /// the values are elevations in it.
    pub vertical_epsg: Option<u32>,
    /// WKT text, written as a `.prj` file beside formats that can't hold it.
    pub wkt: Option<String>,
    /// Metres per horizontal unit.
    pub unit_metres: f64,
}

/// Write `surface` to `path` in `format`.
pub fn write(path: &Path, surface: &Surface, format: Format, georef: &Georef) -> io::Result<()> {
    // Written beside the target and renamed when complete, so an interrupted
    // export never leaves a broken file under the chosen name.
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    let part = std::path::PathBuf::from(part);
    let mut w = BufWriter::new(File::create(&part)?);
    match format {
        Format::Cog => write_cog(&mut w, surface, georef)?,
        Format::AsciiGrid => write_ascii(&mut w, surface)?,
        Format::Xyz => write_xyz(&mut w, surface)?,
        Format::LandXml => write_landxml(&mut w, surface, georef)?,
        Format::Obj => write_obj(&mut w, surface)?,
    }
    w.flush()?;
    drop(w);
    std::fs::rename(&part, path)?;
    // GeoTIFF and LandXML carry the EPSG code themselves.
    let needs_prj = match format {
        Format::Cog | Format::LandXml => georef.epsg.is_none(),
        _ => true,
    };
    if needs_prj && let Some(wkt) = &georef.wkt {
        std::fs::write(path.with_extension("prj"), wkt)?;
    }
    Ok(())
}

fn write_ascii(w: &mut impl Write, s: &Surface) -> io::Result<()> {
    writeln!(w, "ncols {}", s.cols)?;
    writeln!(w, "nrows {}", s.rows)?;
    writeln!(w, "xllcorner {}", s.x0)?;
    writeln!(w, "yllcorner {}", s.y0 - s.rows as f64 * s.cell)?;
    writeln!(w, "cellsize {}", s.cell)?;
    writeln!(w, "NODATA_value {NODATA}")?;
    for row in s.data.chunks(s.cols) {
        for (i, v) in row.iter().enumerate() {
            let sep = if i == 0 { "" } else { " " };
            if *v == NODATA {
                write!(w, "{sep}{NODATA}")?;
            } else {
                write!(w, "{sep}{v:.3}")?;
            }
        }
        writeln!(w)?;
    }
    Ok(())
}

fn write_xyz(w: &mut impl Write, s: &Surface) -> io::Result<()> {
    for row in 0..s.rows {
        for col in 0..s.cols {
            if let Some(z) = s.value(col, row) {
                let (x, y) = s.center(col, row);
                writeln!(w, "{x:.3} {y:.3} {z:.3}")?;
            }
        }
    }
    Ok(())
}

/// A mesh through the cell centres: vertices as (col, row), triangles as
/// indices into them, counter-clockwise seen from above.
fn mesh(s: &Surface) -> (Vec<(usize, usize)>, Vec<[usize; 3]>) {
    let mut index = vec![usize::MAX; s.data.len()];
    let mut vertices = Vec::new();
    for row in 0..s.rows {
        for col in 0..s.cols {
            if s.value(col, row).is_some() {
                index[row * s.cols + col] = vertices.len();
                vertices.push((col, row));
            }
        }
    }
    let mut triangles = Vec::new();
    for row in 0..s.rows.saturating_sub(1) {
        for col in 0..s.cols.saturating_sub(1) {
            let at = |c: usize, r: usize| index[r * s.cols + c];
            // North-west, south-west, south-east, north-east.
            let q = [
                at(col, row),
                at(col, row + 1),
                at(col + 1, row + 1),
                at(col + 1, row),
            ];
            let present: Vec<usize> = q.into_iter().filter(|&i| i != usize::MAX).collect();
            match present[..] {
                [a, b, c, d] => triangles.extend([[a, b, c], [a, c, d]]),
                // Three corners still make a triangle, in the same turning order.
                [a, b, c] => triangles.push([a, b, c]),
                _ => {}
            }
        }
    }
    (vertices, triangles)
}

fn write_landxml(w: &mut impl Write, s: &Surface, georef: &Georef) -> io::Result<()> {
    let u = georef.unit_metres;
    let units = if (u - 1.0).abs() < 1e-9 {
        r#"<Metric areaUnit="squareMeter" linearUnit="meter" volumeUnit="cubicMeter" temperatureUnit="celsius" pressureUnit="milliBars"/>"#
            .to_string()
    } else {
        let linear = if (u - 0.3048).abs() < 1e-7 {
            "foot"
        } else {
            "USSurveyFoot"
        };
        format!(
            r#"<Imperial areaUnit="squareFoot" linearUnit="{linear}" volumeUnit="cubicFeet" temperatureUnit="fahrenheit" pressureUnit="inchHG"/>"#
        )
    };
    let (vertices, triangles) = mesh(s);
    writeln!(w, r#"<?xml version="1.0" encoding="UTF-8"?>"#)?;
    writeln!(
        w,
        r#"<LandXML xmlns="http://www.landxml.org/schema/LandXML-1.2" version="1.2">"#
    )?;
    writeln!(w, "<Units>{units}</Units>")?;
    if let Some(code) = georef.epsg {
        writeln!(w, r#"<CoordinateSystem epsgCode="{code}"/>"#)?;
    }
    writeln!(
        w,
        r#"<Surfaces><Surface name="Rusty Pointsmith"><Definition surfType="TIN">"#
    )?;
    writeln!(w, "<Pnts>")?;
    for (i, &(col, row)) in vertices.iter().enumerate() {
        let (x, y) = s.center(col, row);
        // LandXML lists northing, easting, elevation.
        writeln!(
            w,
            r#"<P id="{}">{y:.3} {x:.3} {:.3}</P>"#,
            i + 1,
            s.data[row * s.cols + col]
        )?;
    }
    writeln!(w, "</Pnts>\n<Faces>")?;
    for t in &triangles {
        writeln!(w, "<F>{} {} {}</F>", t[0] + 1, t[1] + 1, t[2] + 1)?;
    }
    writeln!(
        w,
        "</Faces>\n</Definition></Surface></Surfaces>\n</LandXML>"
    )
}

/// OBJ tools keep coordinates in single precision, so vertices are written
/// relative to the grid's south-west corner, noted in a comment.
fn write_obj(w: &mut impl Write, s: &Surface) -> io::Result<()> {
    let (vertices, triangles) = mesh(s);
    let south = s.y0 - s.rows as f64 * s.cell;
    writeln!(w, "# Rusty Pointsmith surface, Z up")?;
    writeln!(
        w,
        "# Add this offset to X and Y for map coordinates: {} {south}",
        s.x0
    )?;
    for &(col, row) in &vertices {
        let (x, y) = s.center(col, row);
        writeln!(
            w,
            "v {:.3} {:.3} {:.3}",
            x - s.x0,
            y - south,
            s.data[row * s.cols + col]
        )?;
    }
    for t in &triangles {
        writeln!(w, "f {} {} {}", t[0] + 1, t[1] + 1, t[2] + 1)?;
    }
    Ok(())
}

// ---- Cloud-Optimized GeoTIFF -----------------------------------------------
// Little-endian classic TIFF: all the directories first, then the tiles of the
// smallest overview through to the full resolution, as a COG is laid out.

const TILE: usize = 512;
const SHORT: u16 = 3;
const LONG: u16 = 4;
const DOUBLE: u16 = 12;
const ASCII: u16 = 2;

struct Level {
    cols: usize,
    rows: usize,
    data: Vec<f32>,
}

/// Half-size copy, averaging the cells that have data.
fn halve(l: &Level) -> Level {
    let (cols, rows) = (l.cols.div_ceil(2), l.rows.div_ceil(2));
    let mut data = Vec::with_capacity(cols * rows);
    for r in 0..rows {
        for c in 0..cols {
            let (mut sum, mut n) = (0.0f64, 0);
            for y in (2 * r)..(2 * r + 2).min(l.rows) {
                for x in (2 * c)..(2 * c + 2).min(l.cols) {
                    let v = l.data[y * l.cols + x];
                    if v != NODATA {
                        sum += v as f64;
                        n += 1;
                    }
                }
            }
            data.push(if n == 0 {
                NODATA
            } else {
                (sum / n as f64) as f32
            });
        }
    }
    Level { cols, rows, data }
}

/// TIFF's floating-point predictor (3) on one row: the values' bytes are
/// regrouped by significance, most significant first, then differenced.
/// Neighbouring heights then deflate far better.
fn predict(row: &[f32], out: &mut [u8]) {
    let w = row.len();
    for (i, v) in row.iter().enumerate() {
        for (plane, byte) in v.to_be_bytes().into_iter().enumerate() {
            out[plane * w + i] = byte;
        }
    }
    for i in (1..out.len()).rev() {
        out[i] = out[i].wrapping_sub(out[i - 1]);
    }
}

/// One tile, predicted and deflated. Tiles are always full size, padded with no-data.
fn tile(l: &Level, tx: usize, ty: usize) -> io::Result<Vec<u8>> {
    let mut raw = vec![0u8; TILE * TILE * 4];
    let mut row = [NODATA; TILE];
    for (dy, out) in raw.as_chunks_mut::<{ TILE * 4 }>().0.iter_mut().enumerate() {
        row.fill(NODATA);
        let y = ty + dy;
        if y < l.rows {
            let n = TILE.min(l.cols - tx);
            row[..n].copy_from_slice(&l.data[y * l.cols + tx..][..n]);
        }
        predict(&row, out);
    }
    let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
    z.write_all(&raw)?;
    z.finish()
}

/// The level's tiles in row order, compressed on all cores.
fn tiles(l: &Level) -> io::Result<Vec<Vec<u8>>> {
    let corners: Vec<(usize, usize)> = (0..l.rows)
        .step_by(TILE)
        .flat_map(|ty| (0..l.cols).step_by(TILE).map(move |tx| (tx, ty)))
        .collect();
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    std::thread::scope(|scope| {
        let workers: Vec<_> = corners
            .chunks(corners.len().div_ceil(threads).max(1))
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .map(|&(tx, ty)| tile(l, tx, ty))
                        .collect::<io::Result<Vec<_>>>()
                })
            })
            .collect();
        let mut out = Vec::with_capacity(corners.len());
        for w in workers {
            out.extend(
                w.join()
                    .map_err(|_| io::Error::other("a compression thread failed"))??,
            );
        }
        Ok(out)
    })
}

struct Entry {
    tag: u16,
    kind: u16,
    count: u32,
    bytes: Vec<u8>,
}

fn shorts(tag: u16, v: &[u16]) -> Entry {
    Entry {
        tag,
        kind: SHORT,
        count: v.len() as u32,
        bytes: v.iter().flat_map(|x| x.to_le_bytes()).collect(),
    }
}

fn longs(tag: u16, v: &[u32]) -> Entry {
    Entry {
        tag,
        kind: LONG,
        count: v.len() as u32,
        bytes: v.iter().flat_map(|x| x.to_le_bytes()).collect(),
    }
}

fn doubles(tag: u16, v: &[f64]) -> Entry {
    Entry {
        tag,
        kind: DOUBLE,
        count: v.len() as u32,
        bytes: v.iter().flat_map(|x| x.to_le_bytes()).collect(),
    }
}

/// Bytes a directory takes, including the values that don't fit in its entries.
fn ifd_size(entries: &[Entry]) -> usize {
    2 + entries.len() * 12
        + 4
        + entries
            .iter()
            .map(|e| e.bytes.len())
            .filter(|&n| n > 4)
            .map(|n| n + n % 2)
            .sum::<usize>()
}

fn write_ifd(out: &mut Vec<u8>, entries: &[Entry], next: u32) {
    let mut extra_at = out.len() + 2 + entries.len() * 12 + 4;
    let mut extra = Vec::new();
    out.extend((entries.len() as u16).to_le_bytes());
    for e in entries {
        out.extend(e.tag.to_le_bytes());
        out.extend(e.kind.to_le_bytes());
        out.extend(e.count.to_le_bytes());
        if e.bytes.len() <= 4 {
            let mut value = [0u8; 4];
            value[..e.bytes.len()].copy_from_slice(&e.bytes);
            out.extend(value);
        } else {
            out.extend((extra_at as u32).to_le_bytes());
            extra.extend(&e.bytes);
            if e.bytes.len() % 2 == 1 {
                extra.push(0);
            }
            extra_at += e.bytes.len() + e.bytes.len() % 2;
        }
    }
    out.extend(next.to_le_bytes());
    out.extend(extra);
}

fn entries(
    s: &Surface,
    level: &Level,
    index: usize,
    offsets: &[u32],
    counts: &[u32],
    georef: &Georef,
) -> Vec<Entry> {
    let mut e = vec![
        longs(254, &[u32::from(index > 0)]), // reduced-resolution image
        longs(256, &[level.cols as u32]),
        longs(257, &[level.rows as u32]),
        shorts(258, &[32]),
        shorts(259, &[8]), // deflate
        shorts(262, &[1]),
        shorts(277, &[1]),
        shorts(284, &[1]),
        shorts(317, &[3]), // floating-point predictor
        shorts(322, &[TILE as u16]),
        shorts(323, &[TILE as u16]),
        longs(324, offsets),
        longs(325, counts),
        shorts(339, &[3]), // floating point
    ];
    if index == 0 {
        e.push(doubles(33550, &[s.cell, s.cell, 0.0]));
        e.push(doubles(33922, &[0.0, 0.0, 0.0, s.x0, s.y0, 0.0]));
        if let Some(code) = georef.epsg.and_then(|c| u16::try_from(c).ok()) {
            // GeoKeys: projected model, pixels are areas, the EPSG code, and
            // the height system if known. Keys go in ascending order.
            let mut keys = vec![1, 1, 0, 3, 1024, 0, 1, 1, 1025, 0, 1, 1, 3072, 0, 1, code];
            if let Some(v) = georef.vertical_epsg.and_then(|c| u16::try_from(c).ok()) {
                keys[3] += 1;
                keys.extend([4096, 0, 1, v]);
            }
            e.push(shorts(34735, &keys));
        }
    }
    let nodata = format!("{NODATA}\0").into_bytes();
    e.push(Entry {
        tag: 42113,
        kind: ASCII,
        count: nodata.len() as u32,
        bytes: nodata,
    });
    e
}

fn write_cog(w: &mut impl Write, s: &Surface, georef: &Georef) -> io::Result<()> {
    let mut levels = vec![Level {
        cols: s.cols,
        rows: s.rows,
        data: s.data.clone(),
    }];
    while levels
        .last()
        .is_some_and(|l| l.cols > TILE || l.rows > TILE)
    {
        let next = halve(&levels[levels.len() - 1]);
        levels.push(next);
    }
    let packed = levels.iter().map(tiles).collect::<io::Result<Vec<_>>>()?;
    let counts: Vec<Vec<u32>> = packed
        .iter()
        .map(|l| l.iter().map(|t| t.len() as u32).collect())
        .collect();

    // The directories' sizes don't depend on the offsets, so lay them out first.
    let header = 8;
    let sizes: Vec<usize> = levels
        .iter()
        .enumerate()
        .map(|(i, l)| ifd_size(&entries(s, l, i, &counts[i], &counts[i], georef)))
        .collect();
    let mut at = (header + sizes.iter().sum::<usize>()) as u64;
    let mut offsets: Vec<Vec<u32>> = vec![Vec::new(); levels.len()];
    for i in (0..levels.len()).rev() {
        for t in &packed[i] {
            offsets[i].push(
                u32::try_from(at)
                    .map_err(|_| io::Error::other("the GeoTIFF would be over 4 GB"))?,
            );
            at += t.len() as u64;
        }
    }

    let mut head = vec![b'I', b'I', 42, 0, 8, 0, 0, 0];
    for (i, level) in levels.iter().enumerate() {
        let next = if i + 1 < levels.len() {
            (head.len() + sizes[i]) as u32
        } else {
            0
        };
        write_ifd(
            &mut head,
            &entries(s, level, i, &offsets[i], &counts[i], georef),
            next,
        );
    }
    w.write_all(&head)?;
    for i in (0..levels.len()).rev() {
        for t in &packed[i] {
            w.write_all(t)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiff::decoder::{Decoder, DecodingResult};
    use tiff::tags::Tag;

    fn surface(cols: usize, rows: usize) -> Surface {
        let mut data: Vec<f32> = (0..cols * rows)
            .map(|i| (i % cols) as f32 + 100.0)
            .collect();
        data[0] = NODATA;
        Surface {
            cols,
            rows,
            x0: 5000.0,
            y0: 9000.0,
            cell: 2.0,
            data,
        }
    }

    #[test]
    fn cog_reads_back_with_overviews_and_georeferencing() {
        let s = surface(1300, 700);
        let mut bytes = Vec::new();
        let georef = Georef {
            epsg: Some(3089),
            vertical_epsg: Some(6360),
            ..Default::default()
        };
        write_cog(&mut bytes, &s, &georef).unwrap();
        let mut d = Decoder::new(std::io::Cursor::new(bytes)).unwrap();
        assert_eq!(d.dimensions().unwrap(), (1300, 700));
        assert_eq!(
            d.get_tag_f64_vec(Tag::ModelTiepointTag).unwrap()[3..5],
            [5000.0, 9000.0]
        );
        let keys = d.get_tag_u16_vec(Tag::GeoKeyDirectoryTag).unwrap();
        assert_eq!(keys[3], 4, "key count");
        assert!(
            keys.ends_with(&[3072, 0, 1, 3089, 4096, 0, 1, 6360]),
            "{keys:?}"
        );
        let DecodingResult::F32(v) = d.read_image().unwrap() else {
            panic!("not float")
        };
        assert_eq!(v, s.data);
        d.next_image().unwrap();
        assert_eq!(d.dimensions().unwrap(), (650, 350));
        d.next_image().unwrap();
        assert_eq!(d.dimensions().unwrap(), (325, 175));
        assert!(!d.more_images());
    }

    #[test]
    fn text_formats() {
        let s = surface(3, 2);
        let mut out = Vec::new();
        write_ascii(&mut out, &s).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains("yllcorner 8996") && text.contains("-9999 101.000 102.000"),
            "{text}"
        );
        let mut out = Vec::new();
        write_xyz(&mut out, &s).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), 5);
        assert_eq!(text.lines().next(), Some("5003.000 8999.000 101.000"));
    }

    #[test]
    fn mesh_faces_point_up() {
        let s = surface(3, 2);
        let (v, t) = mesh(&s);
        // One corner missing: one triangle there, two in the full square.
        assert_eq!((v.len(), t.len()), (5, 3));
        for tri in t {
            let [a, b, c] = tri.map(|i| s.center(v[i].0, v[i].1));
            assert!(
                (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0) > 0.0,
                "clockwise {tri:?}"
            );
        }
        let mut out = Vec::new();
        write_landxml(
            &mut out,
            &s,
            &Georef {
                epsg: Some(3089),
                wkt: None,
                unit_metres: 0.3048006096,
                vertical_epsg: None,
            },
        )
        .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains("USSurveyFoot")
                && text.contains(r#"<P id="1">8999.000 5003.000 101.000</P>"#),
            "{text}"
        );
    }
}
