//! Local GeoTIFF imagery. Only the tiles that overlap the requested extent are read,
//! from the overview level closest to the output resolution, and the result is
//! resampled onto the requested grid in the point cloud's own coordinate system.

use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::sync::Arc;

use tiff::ColorType;
use tiff::decoder::{ChunkType, Decoder, DecodingResult, Limits};
use tiff::tags::Tag;

use crate::rangeio::{BLOCK, RangeReader, Shared};
use crate::{Cache, Error, Image, Projection, Request};

/// Most source pixels read for one image (about 320 MB as RGBA).
const MAX_WINDOW_PIXELS: u64 = 80_000_000;

/// Pixel `(col, row)` to map `(x, y)`: `x = a*col + b*row + c`, `y = d*col + e*row + f`.
#[derive(Clone, Copy, Debug)]
struct Affine {
    a: f64,
    b: f64,
    c: f64,
    d: f64,
    e: f64,
    f: f64,
}

impl Affine {
    fn invert(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let det = self.a * self.e - self.b * self.d;
        if det.abs() < 1e-30 {
            return None;
        }
        let (dx, dy) = (x - self.c, y - self.f);
        Some((
            (self.e * dx - self.b * dy) / det,
            (-self.d * dx + self.a * dy) / det,
        ))
    }

    /// Ground units per pixel (geometric mean of the two axes).
    fn pixel_size(&self) -> f64 {
        (self.a * self.e - self.b * self.d).abs().sqrt()
    }
}

/// The coordinate system the GeoTIFF is in, as far as we can use it.
enum Crs {
    /// Same projected system as the request (no conversion).
    Same,
    /// Longitude / latitude in degrees (WGS 84 / NAD83).
    Geographic,
    WebMercator,
    Projected(Projection),
}

struct GeoKeys {
    raster_is_point: bool,
    geographic: Option<u16>,
    projected: Option<u16>,
}

fn parse_geokeys(dir: &[u16]) -> GeoKeys {
    let mut keys = GeoKeys {
        raster_is_point: false,
        geographic: None,
        projected: None,
    };
    let n = dir.get(3).copied().unwrap_or(0) as usize;
    for i in 0..n {
        let Some(e) = dir.get(4 + 4 * i..8 + 4 * i) else {
            break;
        };
        // [key id, tag location (0 = value is inline), count, value]
        if e[1] != 0 {
            continue;
        }
        match e[0] {
            1025 => keys.raster_is_point = e[3] == 2,
            2048 => keys.geographic = Some(e[3]),
            3072 => keys.projected = Some(e[3]),
            _ => {}
        }
    }
    keys
}

fn georef<R: Read + Seek>(d: &mut Decoder<R>, point: bool) -> Result<Affine, Error> {
    let scale = d.get_tag_f64_vec(Tag::ModelPixelScaleTag).ok();
    let tie = d.get_tag_f64_vec(Tag::ModelTiepointTag).ok();
    let transform = d.get_tag_f64_vec(Tag::ModelTransformationTag).ok();
    let mut aff = if let Some(m) = transform.filter(|m| m.len() >= 16) {
        Affine {
            a: m[0],
            b: m[1],
            c: m[3],
            d: m[4],
            e: m[5],
            f: m[7],
        }
    } else if let (Some(s), Some(t)) = (scale, tie) {
        if s.len() < 2 || t.len() < 6 {
            return Err(Error::Service(
                "the GeoTIFF's georeferencing tags are incomplete".into(),
            ));
        }
        Affine {
            a: s[0],
            b: 0.0,
            c: t[3] - t[0] * s[0],
            d: 0.0,
            e: -s[1],
            f: t[4] + t[1] * s[1],
        }
    } else {
        return Err(Error::Service(
            "this TIFF has no georeferencing (not a GeoTIFF)".into(),
        ));
    };
    if point {
        // The tie point names the centre of a pixel; the affine wants its corner.
        aff.c -= 0.5 * aff.a + 0.5 * aff.b;
        aff.f -= 0.5 * aff.d + 0.5 * aff.e;
    }
    Ok(aff)
}

fn crs_of(keys: &GeoKeys, request_epsg: u32) -> Result<Crs, Error> {
    let unsupported = |what: String| {
        Error::Service(format!(
            "the GeoTIFF is in {what}, which is not supported yet (supported: the point cloud's own \
             system, WGS 84 / NAD83 geographic, Web Mercator, UTM, and Kentucky Single Zone)"
        ))
    };
    if let Some(code) = keys.projected.filter(|c| *c != 0 && *c != 32767) {
        let code = code as u32;
        // The 2009 and 2011 NAD83 Kentucky zones are the same for imagery purposes.
        let same =
            |a: u32, b: u32| a == b || (matches!(a, 3089 | 6473) && matches!(b, 3089 | 6473));
        if same(code, request_epsg) {
            return Ok(Crs::Same);
        }
        if matches!(code, 3857 | 900913) {
            return Ok(Crs::WebMercator);
        }
        return Projection::from_epsg(code)
            .map(Crs::Projected)
            .ok_or_else(|| unsupported(format!("EPSG:{code}")));
    }
    match keys.geographic {
        Some(4326 | 4269 | 6318 | 4152) => Ok(Crs::Geographic),
        Some(c) if c != 0 && c != 32767 => Err(unsupported(format!("EPSG:{c}"))),
        _ => Err(unsupported(
            "a user-defined or missing coordinate system".into(),
        )),
    }
}

/// Convert a point cloud coordinate to the GeoTIFF's coordinate system.
fn to_tiff(crs: &Crs, las: Option<&Projection>, x: f64, y: f64) -> (f64, f64) {
    if matches!(crs, Crs::Same) {
        return (x, y);
    }
    let (lon, lat) = las.map_or((x, y), |p| p.to_lonlat(x, y));
    match crs {
        Crs::Same | Crs::Geographic => (lon, lat),
        Crs::WebMercator => {
            const R: f64 = 6378137.0;
            (
                R * lon.to_radians(),
                R * (std::f64::consts::FRAC_PI_4 + lat.to_radians() / 2.0)
                    .tan()
                    .ln(),
            )
        }
        Crs::Projected(p) => p.from_lonlat(lon, lat),
    }
}

/// Source pixels for the window, either as colour or as a single band to stretch.
enum Window {
    Rgba(Vec<u8>),
    Gray(Vec<f32>),
}

fn read_nodata<R: Read + Seek>(d: &mut Decoder<R>) -> Option<f64> {
    d.get_tag_ascii_string(Tag::GdalNodata)
        .ok()?
        .trim()
        .trim_end_matches('\0')
        .parse()
        .ok()
}

/// Which image in the file (the full-detail one, or an overview) to read: the most
/// reduced one whose pixels are still at least as fine as the output's.
fn pick_level(levels: &[(u32, u32)], base: (u32, u32), wanted_downsample: f64) -> usize {
    let mut best = 0;
    for (i, &(w, _)) in levels.iter().enumerate() {
        let factor = base.0 as f64 / w.max(1) as f64;
        if factor <= wanted_downsample.max(1.0) + 1e-6
            && factor >= base.0 as f64 / levels[best].0.max(1) as f64
        {
            best = i;
        }
    }
    best
}

/// Read a GeoTIFF from a local path or an `http(s)://` URL (streamed with range requests;
/// blocks are also kept on disk when `cache` is given).
pub(crate) fn fetch_geotiff(
    req: &Request,
    location: &str,
    cache: Option<&Cache>,
) -> Result<Image, Error> {
    if location.starts_with("http://") || location.starts_with("https://") {
        let shared = Shared::open(location, cache)?;
        return read_window(RangeReader::new(shared.clone()), req, Some(shared));
    }
    let file =
        File::open(location).map_err(|e| Error::Service(format!("cannot open {location}: {e}")))?;
    read_window(BufReader::new(file), req, None)
}

fn read_window<R: Read + Seek>(
    reader: R,
    req: &Request,
    prefetch: Option<Arc<Shared>>,
) -> Result<Image, Error> {
    let mut d = Decoder::new(reader)
        .map_err(|e| Error::Service(format!("not a readable TIFF: {e}")))?
        .with_limits(Limits::unlimited());

    // The first image carries the georeferencing; the rest may be overviews.
    let base = d.dimensions().map_err(|e| Error::Service(e.to_string()))?;
    let keys = parse_geokeys(
        &d.get_tag_u16_vec(Tag::GeoKeyDirectoryTag)
            .unwrap_or_default(),
    );
    let affine = georef(&mut d, keys.raster_is_point)?;
    let crs = crs_of(&keys, req.epsg)?;
    let las = req.proj.as_deref();
    if !matches!(crs, Crs::Same) && las.is_none() {
        return Err(Error::Service(
            "the point cloud's coordinate system could not be read, so this GeoTIFF cannot be reprojected".into(),
        ));
    }
    let nodata = read_nodata(&mut d);
    let mut levels = vec![base];
    while d.more_images() {
        d.next_image().map_err(|e| Error::Service(e.to_string()))?;
        if let Ok(dim) = d.dimensions() {
            levels.push(dim);
        }
    }

    // Where the output grid falls on the GeoTIFF (sampled over the whole extent).
    let e = &req.extent;
    let mut samples: Vec<(f64, f64)> = Vec::new(); // base-image pixel coordinates
    for i in 0..=8 {
        for j in 0..=8 {
            let x = e.min[0] + e.width() * i as f64 / 8.0;
            let y = e.min[1] + e.height() * j as f64 / 8.0;
            let (tx, ty) = to_tiff(&crs, las, x, y);
            if let Some(p) = affine.invert(tx, ty) {
                samples.push(p);
            }
        }
    }
    if samples.is_empty() {
        return Err(Error::Service(
            "the GeoTIFF's georeferencing is degenerate".into(),
        ));
    }
    // Ground units per output pixel, in the GeoTIFF's units, against its own pixel size.
    let span_cols = samples.iter().map(|p| p.0).fold(f64::MIN, f64::max)
        - samples.iter().map(|p| p.0).fold(f64::MAX, f64::min);
    let out_pixels_per_col = req.size[0].max(1) as f64;
    let downsample = span_cols / out_pixels_per_col;

    let level = pick_level(&levels, base, downsample);
    let (lw, lh) = levels[level];
    let (fx, fy) = (base.0 as f64 / lw as f64, base.1 as f64 / lh as f64);
    let aff = Affine {
        a: affine.a * fx,
        b: affine.b * fy,
        c: affine.c,
        d: affine.d * fx,
        e: affine.e * fy,
        f: affine.f,
    };
    let _ = aff.pixel_size();

    // The window of source pixels needed, with a small margin for interpolation.
    let (mut c0, mut c1, mut r0, mut r1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for &(bc, br) in &samples {
        let (c, r) = (bc / fx, br / fy);
        c0 = c0.min(c);
        c1 = c1.max(c);
        r0 = r0.min(r);
        r1 = r1.max(r);
    }
    let wx0 = ((c0 - 2.0).floor().max(0.0)) as u32;
    let wy0 = ((r0 - 2.0).floor().max(0.0)) as u32;
    let wx1 = ((c1 + 3.0).ceil().min(lw as f64)) as u32;
    let wy1 = ((r1 + 3.0).ceil().min(lh as f64)) as u32;
    if wx1 <= wx0 || wy1 <= wy0 {
        return Err(Error::Service(
            "the GeoTIFF does not cover this area".into(),
        ));
    }
    let (ww, wh) = ((wx1 - wx0) as u64, (wy1 - wy0) as u64);
    if ww * wh > MAX_WINDOW_PIXELS {
        return Err(Error::Service(format!(
            "this area needs {ww} x {wh} GeoTIFF pixels, which is too many; clip to a smaller area or zoom in"
        )));
    }
    let (ww, wh) = (ww as u32, wh as u32);

    // Read the tiles/strips of that level that overlap the window.
    d.seek_to_image(level)
        .map_err(|e| Error::Service(e.to_string()))?;
    let color = d.colortype().map_err(|e| Error::Service(e.to_string()))?;
    let (spp, gray_only) = match color {
        ColorType::Gray(_) => (1usize, true),
        ColorType::GrayA(_) => (2, false),
        ColorType::RGB(_) => (3, false),
        ColorType::RGBA(_) => (4, false),
        ColorType::Palette(_) => (1, false),
        other => {
            return Err(Error::Service(format!(
                "GeoTIFF pixel type {other:?} is not supported"
            )));
        }
    };
    let bits = match color {
        ColorType::Gray(b)
        | ColorType::GrayA(b)
        | ColorType::RGB(b)
        | ColorType::RGBA(b)
        | ColorType::Palette(b) => b,
        _ => 8,
    };
    let palette: Option<Vec<u16>> = if matches!(color, ColorType::Palette(_)) {
        d.get_tag_u16_vec(Tag::ColorMap).ok()
    } else {
        None
    };
    // Gray bands wider than 8 bits (DEMs, hillshades) are stretched; 8-bit gray is shown as is.
    let stretch_gray = gray_only && (bits != 8);
    let mut window = if stretch_gray {
        Window::Gray(vec![f32::NAN; (ww * wh) as usize])
    } else {
        Window::Rgba(vec![0u8; (ww * wh * 4) as usize])
    };

    let (cw, ch) = d.chunk_dimensions();
    let (cw, ch) = (cw.max(1), ch.max(1));
    let across = match d.get_chunk_type() {
        ChunkType::Tile => lw.div_ceil(cw),
        ChunkType::Strip => 1,
    };
    let down = lh.div_ceil(ch);
    let tiled = matches!(d.get_chunk_type(), ChunkType::Tile);
    // For a remote file, fetch every block the needed tiles live in, in parallel, up front.
    if let Some(shared) = &prefetch {
        let (offs, cnts) = if tiled {
            (Tag::TileOffsets, Tag::TileByteCounts)
        } else {
            (Tag::StripOffsets, Tag::StripByteCounts)
        };
        if let (Ok(offsets), Ok(counts)) = (d.get_tag_u64_vec(offs), d.get_tag_u64_vec(cnts)) {
            let mut blocks = Vec::new();
            for ty in (wy0 / ch)..=((wy1 - 1) / ch).min(down - 1) {
                for tx in if tiled {
                    (wx0 / cw)..=((wx1 - 1) / cw).min(across - 1)
                } else {
                    0..=0
                } {
                    let k = (ty * across + tx) as usize;
                    if let (Some(&o), Some(&c)) = (offsets.get(k), counts.get(k)) {
                        if c > 0 {
                            blocks.extend((o / BLOCK)..=((o + c - 1) / BLOCK));
                        }
                    }
                }
            }
            shared.prefetch(&blocks);
        }
    }
    for ty in (wy0 / ch)..=((wy1 - 1) / ch).min(down - 1) {
        for tx in if tiled {
            (wx0 / cw)..=((wx1 - 1) / cw).min(across - 1)
        } else {
            0..=0
        } {
            let idx = ty * across + tx;
            let (x0, y0) = (if tiled { tx * cw } else { 0 }, ty * ch);
            let (dw, dh) = d.chunk_data_dimensions(idx);
            let data = d
                .read_chunk(idx)
                .map_err(|e| Error::Service(format!("reading GeoTIFF data: {e}")))?;
            // Copy the part of this chunk inside the window.
            let (ix0, ix1) = (x0.max(wx0), (x0 + dw).min(wx1));
            let (iy0, iy1) = (y0.max(wy0), (y0 + dh).min(wy1));
            for y in iy0..iy1 {
                for x in ix0..ix1 {
                    let src = (((y - y0) * dw + (x - x0)) as usize) * spp;
                    let dst = ((y - wy0) * ww + (x - wx0)) as usize;
                    match &mut window {
                        Window::Gray(v) => {
                            let val = sample_f64(&data, src);
                            v[dst] = if val.is_finite() && Some(val) != nodata {
                                val as f32
                            } else {
                                f32::NAN
                            };
                        }
                        Window::Rgba(px) => {
                            let o = dst * 4;
                            let b = |k: usize| sample_u8(&data, src + k);
                            let rgba = match color {
                                ColorType::Gray(_) => [b(0), b(0), b(0), 255],
                                ColorType::GrayA(_) => [b(0), b(0), b(0), b(1)],
                                ColorType::RGB(_) => [b(0), b(1), b(2), 255],
                                ColorType::RGBA(_) => [b(0), b(1), b(2), b(3)],
                                _ => {
                                    // Palette: 16-bit entries, red then green then blue.
                                    let i = sample_f64(&data, src) as usize;
                                    match &palette {
                                        Some(p) if p.len() >= 3 * (i + 1) && p.len() % 3 == 0 => {
                                            let n = p.len() / 3;
                                            [
                                                (p[i] >> 8) as u8,
                                                (p[n + i] >> 8) as u8,
                                                (p[2 * n + i] >> 8) as u8,
                                                255,
                                            ]
                                        }
                                        _ => [0, 0, 0, 255],
                                    }
                                }
                            };
                            // Pixels equal to the nodata value in every colour band are transparent.
                            let all_nodata = nodata.is_some_and(|nd| {
                                (0..spp.min(3)).all(|k| sample_f64(&data, src + k) == nd)
                            });
                            px[o..o + 4].copy_from_slice(&[
                                rgba[0],
                                rgba[1],
                                rgba[2],
                                if all_nodata { 0 } else { rgba[3] },
                            ]);
                        }
                    }
                }
            }
        }
    }

    // Contrast stretch for single wide bands: 2nd to 98th percentile of the window.
    let (lo, hi) = match &window {
        Window::Gray(v) => {
            let mut s: Vec<f32> = v
                .iter()
                .copied()
                .filter(|x| x.is_finite())
                .step_by(97)
                .take(200_000)
                .collect();
            s.sort_by(f32::total_cmp);
            if s.is_empty() {
                (0.0, 1.0)
            } else {
                let (p2, p98) = (
                    s[s.len() * 2 / 100],
                    s[(s.len() * 98 / 100).min(s.len() - 1)],
                );
                // Almost all one value: use the full range so the rest still shows.
                if p98 - p2 < 1e-6 {
                    (s[0], s[s.len() - 1])
                } else {
                    (p2, p98)
                }
            }
        }
        Window::Rgba(_) => (0.0, 1.0),
    };

    // Resample onto the requested grid.
    let [w, h] = req.size;
    let mut out = vec![0u8; (w * h * 4) as usize];
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(16);
    let rows_per = (h as usize).div_ceil(threads).max(1);
    let win = &window;
    let crs = &crs;
    std::thread::scope(|s| {
        for (ci, chunk) in out.chunks_mut(rows_per * w as usize * 4).enumerate() {
            s.spawn(move || {
                for (ri, row) in chunk.chunks_mut(w as usize * 4).enumerate() {
                    let j = (ci * rows_per + ri) as f64;
                    let y = e.max[1] - (j + 0.5) / h as f64 * e.height();
                    for (i, px) in row.chunks_mut(4).enumerate() {
                        let x = e.min[0] + (i as f64 + 0.5) / w as f64 * e.width();
                        let (tx, ty) = to_tiff(crs, las, x, y);
                        let rgba = match aff.invert(tx, ty) {
                            Some((col, row)) => sample_window(
                                win,
                                ww,
                                wh,
                                col - 0.5 - wx0 as f64,
                                row - 0.5 - wy0 as f64,
                                lo,
                                hi,
                            ),
                            None => [0, 0, 0, 0],
                        };
                        px.copy_from_slice(&rgba);
                    }
                }
            });
        }
    });
    Ok(Image {
        extent: req.extent,
        width: w,
        height: h,
        rgba: out,
        warning: None,
    })
}

fn sample_f64(d: &DecodingResult, i: usize) -> f64 {
    match d {
        DecodingResult::U8(v) => v.get(i).map_or(f64::NAN, |x| *x as f64),
        DecodingResult::U16(v) => v.get(i).map_or(f64::NAN, |x| *x as f64),
        DecodingResult::U32(v) => v.get(i).map_or(f64::NAN, |x| *x as f64),
        DecodingResult::U64(v) => v.get(i).map_or(f64::NAN, |x| *x as f64),
        DecodingResult::I8(v) => v.get(i).map_or(f64::NAN, |x| *x as f64),
        DecodingResult::I16(v) => v.get(i).map_or(f64::NAN, |x| *x as f64),
        DecodingResult::I32(v) => v.get(i).map_or(f64::NAN, |x| *x as f64),
        DecodingResult::I64(v) => v.get(i).map_or(f64::NAN, |x| *x as f64),
        DecodingResult::F32(v) => v.get(i).map_or(f64::NAN, |x| *x as f64),
        DecodingResult::F64(v) => v.get(i).copied().unwrap_or(f64::NAN),
        _ => f64::NAN,
    }
}

/// A colour sample as 0..255: 8-bit as is, 16-bit by its high byte.
fn sample_u8(d: &DecodingResult, i: usize) -> u8 {
    match d {
        DecodingResult::U8(v) => v.get(i).copied().unwrap_or(0),
        DecodingResult::U16(v) => v.get(i).map_or(0, |x| (*x >> 8) as u8),
        other => sample_f64(other, i).clamp(0.0, 255.0) as u8,
    }
}

/// Bilinear sample of the window at pixel-centre coordinates `(x, y)`. Transparent
/// (nodata or outside the image) pixels do not contribute colour.
fn sample_window(win: &Window, ww: u32, wh: u32, x: f64, y: f64, lo: f32, hi: f32) -> [u8; 4] {
    if x < -0.5 || y < -0.5 || x > ww as f64 - 0.5 || y > wh as f64 - 0.5 {
        return [0, 0, 0, 0];
    }
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let taps = [
        (x0, y0, (1.0 - fx) * (1.0 - fy)),
        (x0 + 1.0, y0, fx * (1.0 - fy)),
        (x0, y0 + 1.0, (1.0 - fx) * fy),
        (x0 + 1.0, y0 + 1.0, fx * fy),
    ];
    let (mut acc, mut alpha_sum, mut weight_sum) = ([0.0f64; 3], 0.0f64, 0.0f64);
    for (tx, ty, wgt) in taps {
        let (cx, cy) = (
            tx.clamp(0.0, ww as f64 - 1.0) as usize,
            ty.clamp(0.0, wh as f64 - 1.0) as usize,
        );
        let idx = cy * ww as usize + cx;
        let (rgb, a) = match win {
            Window::Rgba(px) => (
                [
                    px[idx * 4] as f64,
                    px[idx * 4 + 1] as f64,
                    px[idx * 4 + 2] as f64,
                ],
                px[idx * 4 + 3] as f64 / 255.0,
            ),
            Window::Gray(v) => {
                let val = v[idx];
                if val.is_nan() {
                    ([0.0; 3], 0.0)
                } else {
                    let g = (((val - lo) / (hi - lo).max(1e-9)).clamp(0.0, 1.0) * 255.0) as f64;
                    ([g, g, g], 1.0)
                }
            }
        };
        for k in 0..3 {
            acc[k] += rgb[k] * a * wgt;
        }
        alpha_sum += a * wgt;
        weight_sum += wgt;
    }
    if alpha_sum <= 1e-6 || weight_sum <= 1e-6 {
        return [0, 0, 0, 0];
    }
    [
        (acc[0] / alpha_sum).round() as u8,
        (acc[1] / alpha_sum).round() as u8,
        (acc[2] / alpha_sum).round() as u8,
        (alpha_sum / weight_sum * 255.0).round() as u8,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::Arc;
    use tiff::encoder::{TiffEncoder, colortype};

    /// A small RGB GeoTIFF where R = 2*col, G = 2*row, B = 50.
    fn write_test_tiff(
        path: &Path,
        (w, h): (u32, u32),
        scale: f64,
        origin: (f64, f64),
        geokeys: &[u16],
    ) {
        let mut data = Vec::new();
        for row in 0..h {
            for col in 0..w {
                data.extend_from_slice(&[(col * 2) as u8, (row * 2) as u8, 50]);
            }
        }
        let mut enc = TiffEncoder::new(File::create(path).unwrap()).unwrap();
        let mut img = enc.new_image::<colortype::RGB8>(w, h).unwrap();
        img.encoder()
            .write_tag(Tag::ModelPixelScaleTag, &[scale, scale, 0.0][..])
            .unwrap();
        img.encoder()
            .write_tag(
                Tag::ModelTiepointTag,
                &[0.0, 0.0, 0.0, origin.0, origin.1, 0.0][..],
            )
            .unwrap();
        img.encoder()
            .write_tag(Tag::GeoKeyDirectoryTag, geokeys)
            .unwrap();
        img.write_data(&data).unwrap();
    }

    fn request(path: &Path, extent: crate::Extent, size: [u32; 2]) -> Request {
        Request {
            source: crate::Source::GeoTiff {
                path: path.display().to_string(),
            },
            format: crate::Format::Jpeg,
            epsg: 3089,
            extent,
            size,
            proj: Some(Arc::new(Projection::from_epsg(3089).unwrap())),
        }
    }

    const KEYS_3089: [u16; 16] = [1, 1, 0, 3, 1024, 0, 1, 1, 1025, 0, 1, 1, 3072, 0, 1, 3089];
    const KEYS_4326: [u16; 16] = [1, 1, 0, 3, 1024, 0, 1, 2, 1025, 0, 1, 1, 2048, 0, 1, 4326];

    #[test]
    fn same_system_is_read_exactly() {
        let path = std::env::temp_dir().join("lidar_geotiff_same.tif");
        // 100 x 100 px at 10 ft, upper-left corner at (5200000, 3801000).
        write_test_tiff(&path, (100, 100), 10.0, (5200000.0, 3801000.0), &KEYS_3089);
        // A 20 x 20 px window whose pixels line up with source pixels (cols 20.., rows 30..).
        let e = crate::Extent {
            min: [5200200.0, 3800500.0],
            max: [5200400.0, 3800700.0],
        };
        let img =
            fetch_geotiff(&request(&path, e, [20, 20]), path.to_str().unwrap(), None).unwrap();
        assert_eq!((img.width, img.height), (20, 20));
        let px = |i: usize, j: usize| &img.rgba[(j * 20 + i) * 4..][..4];
        assert_eq!(px(0, 0), &[40, 60, 50, 255]); // col 20, row 30
        assert_eq!(px(5, 3), &[50, 66, 50, 255]); // col 25, row 33
    }

    #[test]
    fn geographic_tiff_is_reprojected() {
        let path = std::env::temp_dir().join("lidar_geotiff_geo.tif");
        // 100 x 100 px of 0.001 degrees, upper-left at (-84.5, 38.1): R = 2*col, G = 2*row.
        write_test_tiff(&path, (100, 100), 0.001, (-84.5, 38.1), &KEYS_4326);
        let proj = Projection::from_epsg(3089).unwrap();
        // A point at lon -84.45, lat 38.05 is source column 49.5, row 49.5.
        let (x, y) = proj.from_lonlat(-84.45, 38.05);
        let e = crate::Extent {
            min: [x - 5.0, y - 5.0],
            max: [x + 5.0, y + 5.0],
        };
        let img = fetch_geotiff(&request(&path, e, [3, 3]), path.to_str().unwrap(), None).unwrap();
        let centre = &img.rgba[(1 * 3 + 1) * 4..][..4];
        assert!((centre[0] as i32 - 99).abs() <= 2, "R {}", centre[0]);
        assert!((centre[1] as i32 - 99).abs() <= 2, "G {}", centre[1]);
        assert_eq!(centre[3], 255);
    }

    #[test]
    fn outside_is_an_error_and_partly_outside_is_transparent() {
        let path = std::env::temp_dir().join("lidar_geotiff_edge.tif");
        write_test_tiff(&path, (100, 100), 10.0, (5200000.0, 3801000.0), &KEYS_3089);
        // Nowhere near the image.
        let far = crate::Extent {
            min: [6000000.0, 3000000.0],
            max: [6000100.0, 3000100.0],
        };
        assert!(
            fetch_geotiff(&request(&path, far, [10, 10]), path.to_str().unwrap(), None).is_err()
        );
        // Straddling the left edge: the outside half has no alpha, the inside half is opaque.
        let e = crate::Extent {
            min: [5199900.0, 3800500.0],
            max: [5200100.0, 3800700.0],
        };
        let img =
            fetch_geotiff(&request(&path, e, [20, 20]), path.to_str().unwrap(), None).unwrap();
        assert_eq!(img.rgba[(5 * 20 + 2) * 4 + 3], 0);
        assert_eq!(img.rgba[(5 * 20 + 17) * 4 + 3], 255);
    }

    #[test]
    fn streaming_a_url_gives_the_same_pixels_and_downloads_only_part() {
        use std::sync::atomic::Ordering;
        let path = std::env::temp_dir().join("lidar_geotiff_stream.tif");
        // A 1500 x 1500 px image: about 6.7 MB, far more than the window needs.
        write_test_tiff(&path, (1500, 1500), 2.0, (5200000.0, 3803000.0), &KEYS_3089);
        let bytes = std::fs::read(&path).unwrap();
        let srv = crate::rangeio::test_server::serve(bytes.clone(), true);
        // A 100 x 100 px window near the top of the image.
        let e = crate::Extent {
            min: [5200400.0, 3802700.0],
            max: [5200600.0, 3802900.0],
        };
        let local =
            fetch_geotiff(&request(&path, e, [100, 100]), path.to_str().unwrap(), None).unwrap();
        let mut req = request(&path, e, [100, 100]);
        req.source = crate::Source::GeoTiff {
            path: srv.url.clone(),
        };
        let streamed = fetch_geotiff(&req, &srv.url, None).unwrap();
        assert_eq!(
            local.rgba, streamed.rgba,
            "streamed pixels differ from the local read"
        );
        let sent = srv.bytes_sent.load(Ordering::SeqCst);
        assert!(
            sent < bytes.len() / 2,
            "downloaded {sent} of {} bytes",
            bytes.len()
        );
    }

    #[test]
    fn overview_choice_prefers_the_coarsest_that_is_fine_enough() {
        let levels = [(20000, 20000), (10000, 10000), (5000, 5000), (2500, 2500)];
        let base = (20000, 20000);
        assert_eq!(pick_level(&levels, base, 1.0), 0); // want full detail
        assert_eq!(pick_level(&levels, base, 3.9), 1); // 2x is fine, 4x is not
        assert_eq!(pick_level(&levels, base, 4.9), 2); // 4x is fine, 8x is not
        assert_eq!(pick_level(&levels, base, 100.0), 3);
    }
}
