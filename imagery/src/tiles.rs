//! XYZ / WMTS (REST) tile sources. Tiles are Web Mercator; they are downloaded
//! (and cached one by one), stitched, and resampled onto the requested extent
//! in the point cloud's own coordinate system.

use std::f64::consts::PI;
use std::sync::Mutex;

use crate::{Cache, Error, Image, Request};

/// Never fetch more tiles than this for one image (16 x 16).
const MAX_TILES: usize = 256;
const WORKERS: usize = 8;
const WORLD_RES: f64 = 156543.03392804097; // metres per pixel at zoom 0, 256 px tiles

/// Fill `{z}`, `{x}`, `{y}`, `{-y}` (flipped row) and `{s}` (a/b/c) in a template.
/// WMTS names (`{TileMatrix}`, `{TileCol}`, `{TileRow}`) work too.
pub fn tile_url(template: &str, z: u32, x: u32, y: u32) -> String {
    let flipped = (1u64 << z) - 1 - y as u64;
    let sub = ["a", "b", "c"][((x + y) % 3) as usize];
    template
        .replace("{z}", &z.to_string())
        .replace("{Z}", &z.to_string())
        .replace("{TileMatrix}", &z.to_string())
        .replace("{x}", &x.to_string())
        .replace("{X}", &x.to_string())
        .replace("{TileCol}", &x.to_string())
        .replace("{-y}", &flipped.to_string())
        .replace("{y}", &y.to_string())
        .replace("{Y}", &y.to_string())
        .replace("{TileRow}", &y.to_string())
        .replace("{s}", sub)
}

/// Web Mercator world pixel of a longitude/latitude at `zoom`, for `tile` px tiles.
fn world_px(lon: f64, lat: f64, zoom: u32, tile: f64) -> (f64, f64) {
    let size = tile * (1u64 << zoom) as f64;
    let s = lat.to_radians().sin().clamp(-0.9999, 0.9999);
    (
        (lon + 180.0) / 360.0 * size,
        (0.5 - ((1.0 + s) / (1.0 - s)).ln() / (4.0 * PI)) * size,
    )
}

/// The zoom level whose tile pixels are about the size of the output pixels.
fn zoom_for(lat: f64, metres_per_pixel: f64, max_zoom: u32) -> u32 {
    let z = (WORLD_RES * lat.to_radians().cos() / metres_per_pixel.max(1e-6))
        .log2()
        .ceil();
    (z.max(0.0) as u32).min(max_zoom).min(22)
}

/// Longitude/latitude bounds of the request's extent.
fn lonlat_bounds(req: &Request, proj: &crate::Projection) -> (f64, f64, f64, f64) {
    let e = &req.extent;
    let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
    for i in 0..=8 {
        for j in 0..=8 {
            let x = e.min[0] + e.width() * i as f64 / 8.0;
            let y = e.min[1] + e.height() * j as f64 / 8.0;
            let (lon, lat) = proj.to_lonlat(x, y);
            lo = [lo[0].min(lon), lo[1].min(lat)];
            hi = [hi[0].max(lon), hi[1].max(lat)];
        }
    }
    (lo[0], lo[1], hi[0], hi[1])
}

struct Plan {
    zoom: u32,
    x0: u32,
    y0: u32,
    nx: u32,
    ny: u32,
}

fn plan(req: &Request, proj: &crate::Projection, max_zoom: u32) -> Plan {
    let (lon0, lat0, lon1, lat1) = lonlat_bounds(req, proj);
    let mid_lat = 0.5 * (lat0 + lat1);
    let res = req.extent.width() * proj.unit_metres() / req.size[0].max(1) as f64;
    let mut zoom = zoom_for(mid_lat, res, max_zoom);
    loop {
        let (xa, ya) = world_px(lon0, lat1, zoom, 256.0);
        let (xb, yb) = world_px(lon1, lat0, zoom, 256.0);
        let last = (1u64 << zoom) - 1;
        let tx = |v: f64| ((v / 256.0).floor().max(0.0) as u64).min(last) as u32;
        let (x0, x1, y0, y1) = (tx(xa), tx(xb), tx(ya), tx(yb));
        let (nx, ny) = (x1 - x0 + 1, y1 - y0 + 1);
        if (nx as usize * ny as usize) <= MAX_TILES || zoom == 0 {
            return Plan {
                zoom,
                x0,
                y0,
                nx,
                ny,
            };
        }
        zoom -= 1;
    }
}

fn load_tile(url: &str, cache: Option<&Cache>) -> Result<image::RgbaImage, Error> {
    if let Some(c) = cache {
        if let Ok(bytes) = std::fs::read(c.tile_path(url)) {
            if let Ok(img) = image::load_from_memory(&bytes) {
                return Ok(img.to_rgba8());
            }
        }
    }
    let bytes = crate::download(url)?;
    let img = image::load_from_memory(&bytes)
        .map_err(|e| Error::Decode(e.to_string()))?
        .to_rgba8();
    if let Some(c) = cache {
        std::fs::create_dir_all(&c.dir)?;
        let path = c.tile_path(url);
        let tmp = path.with_extension("part");
        std::fs::write(&tmp, &bytes)?;
        std::fs::rename(&tmp, &path)?;
    }
    Ok(img)
}

pub(crate) fn fetch_xyz(
    req: &Request,
    template: &str,
    max_zoom: u8,
    cache: Option<&Cache>,
) -> Result<Image, Error> {
    let proj = req.proj.as_ref().ok_or_else(|| {
        Error::Service(
            "tile services need the point cloud's coordinate system, which could not be read from the file \
             (only Lambert Conformal Conic and Transverse Mercator are supported)"
                .into(),
        )
    })?;
    let p = plan(req, proj, max_zoom as u32);

    // Download the tiles in parallel.
    let coords: Vec<(u32, u32)> = (0..p.ny)
        .flat_map(|j| (0..p.nx).map(move |i| (p.x0 + i, p.y0 + j)))
        .collect();
    let results: Mutex<Vec<Option<Result<image::RgbaImage, String>>>> =
        Mutex::new((0..coords.len()).map(|_| None).collect());
    let next = Mutex::new(0usize);
    std::thread::scope(|s| {
        for _ in 0..WORKERS.min(coords.len()) {
            s.spawn(|| {
                loop {
                    let k = {
                        let mut n = next.lock().unwrap();
                        let k = *n;
                        *n += 1;
                        k
                    };
                    if k >= coords.len() {
                        break;
                    }
                    let (x, y) = coords[k];
                    let url = tile_url(template, p.zoom, x, y);
                    let r = load_tile(&url, cache).map_err(|e| e.to_string());
                    results.lock().unwrap()[k] = Some(r);
                }
            });
        }
    });
    let results: Vec<Result<image::RgbaImage, String>> = results
        .into_inner()
        .unwrap()
        .into_iter()
        .map(|r| r.unwrap())
        .collect();

    let ok = results.iter().filter(|r| r.is_ok()).count();
    if ok == 0 {
        let first = results
            .iter()
            .find_map(|r| r.as_ref().err())
            .cloned()
            .unwrap_or_default();
        return Err(Error::Service(format!("no tiles could be loaded: {first}")));
    }
    let failed = results.len() - ok;

    // Stitch.
    let ts = results
        .iter()
        .find_map(|r| r.as_ref().ok())
        .map(|t| t.width())
        .unwrap_or(256)
        .max(1);
    let (mw, mh) = (p.nx * ts, p.ny * ts);
    let mut mosaic = vec![128u8; (mw * mh * 4) as usize];
    for (k, r) in results.iter().enumerate() {
        let Ok(tile) = r else { continue };
        let (ox, oy) = ((k as u32 % p.nx) * ts, (k as u32 / p.nx) * ts);
        for row in 0..ts.min(tile.height()) {
            let src = &tile.as_raw()[(row * tile.width() * 4) as usize..]
                [..(ts.min(tile.width()) * 4) as usize];
            let dst = (((oy + row) * mw + ox) * 4) as usize;
            mosaic[dst..dst + src.len()].copy_from_slice(src);
        }
    }

    // Resample onto the requested grid.
    let [w, h] = req.size;
    let mut out = vec![0u8; (w * h * 4) as usize];
    let threads = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(16);
    let rows_per = (h as usize).div_ceil(threads).max(1);
    let e = req.extent;
    let tilef = ts as f64;
    std::thread::scope(|s| {
        for (ci, chunk) in out.chunks_mut(rows_per * w as usize * 4).enumerate() {
            let mosaic = &mosaic;
            s.spawn(move || {
                for (ri, row) in chunk.chunks_mut(w as usize * 4).enumerate() {
                    let j = (ci * rows_per + ri) as f64;
                    let y = e.max[1] - (j + 0.5) / h as f64 * e.height();
                    for (i, px) in row.chunks_mut(4).enumerate() {
                        let x = e.min[0] + (i as f64 + 0.5) / w as f64 * e.width();
                        let (lon, lat) = proj.to_lonlat(x, y);
                        let (wx, wy) = world_px(lon, lat, p.zoom, tilef);
                        let (lx, ly) = (
                            wx - p.x0 as f64 * tilef - 0.5,
                            wy - p.y0 as f64 * tilef - 0.5,
                        );
                        px.copy_from_slice(&sample(mosaic, mw, mh, lx, ly));
                    }
                }
            });
        }
    });

    let warning = (failed > 0).then(|| {
        format!(
            "{failed} of {} tiles could not be loaded (shown gray)",
            results.len()
        )
    });
    Ok(Image {
        extent: req.extent,
        width: w,
        height: h,
        rgba: out,
        warning,
    })
}

/// Bilinear sample of an RGBA mosaic, clamped at the edges.
fn sample(m: &[u8], mw: u32, mh: u32, x: f64, y: f64) -> [u8; 4] {
    let x = x.clamp(0.0, mw as f64 - 1.0);
    let y = y.clamp(0.0, mh as f64 - 1.0);
    let (x0, y0) = (x.floor() as u32, y.floor() as u32);
    let (x1, y1) = ((x0 + 1).min(mw - 1), (y0 + 1).min(mh - 1));
    let (fx, fy) = (x - x0 as f64, y - y0 as f64);
    let at = |xx: u32, yy: u32, c: usize| m[((yy * mw + xx) * 4) as usize + c] as f64;
    let mut out = [255u8; 4];
    for (c, o) in out.iter_mut().enumerate().take(3) {
        let top = at(x0, y0, c) * (1.0 - fx) + at(x1, y0, c) * fx;
        let bottom = at(x0, y1, c) * (1.0 - fx) + at(x1, y1, c) * fx;
        *o = (top * (1.0 - fy) + bottom * fy).round() as u8;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn templates() {
        assert_eq!(
            tile_url("https://h/{z}/{x}/{y}.png", 3, 5, 2),
            "https://h/3/5/2.png"
        );
        assert_eq!(
            tile_url("https://h/tile/{z}/{y}/{x}", 3, 5, 2),
            "https://h/tile/3/2/5"
        );
        assert_eq!(
            tile_url("https://h/{z}/{x}/{-y}", 3, 5, 2),
            "https://h/3/5/5"
        );
        assert_eq!(
            tile_url("https://{s}.h/{TileMatrix}/{TileRow}/{TileCol}", 4, 1, 2),
            "https://a.h/4/2/1"
        );
    }

    #[test]
    fn mercator_pixels() {
        // The equator / prime meridian is the centre of the world.
        let (x, y) = world_px(0.0, 0.0, 1, 256.0);
        assert!((x - 256.0).abs() < 1e-9 && (y - 256.0).abs() < 1e-9);
        // Western edge, and the top of the map.
        let (x, _) = world_px(-180.0, 0.0, 2, 256.0);
        assert!(x.abs() < 1e-9);
        let (_, y) = world_px(0.0, 85.0511287798, 2, 256.0);
        assert!(y.abs() < 1e-3);
    }

    #[test]
    fn zoom_follows_resolution() {
        // About 0.6 m per pixel at 38 degrees north is level 18.
        assert_eq!(zoom_for(38.0, 0.6, 22), 18);
        // Coarser output uses fewer, lower-zoom tiles.
        assert!(zoom_for(38.0, 5.0, 22) < 18);
        // Never beyond the service's maximum.
        assert_eq!(zoom_for(38.0, 0.01, 17), 17);
    }

    #[test]
    fn bilinear_sampling() {
        // 2x2 mosaic: black, white / white, black.
        let m: Vec<u8> = [0, 255, 255, 0]
            .iter()
            .flat_map(|&v| [v, v, v, 255])
            .collect();
        assert_eq!(sample(&m, 2, 2, 0.0, 0.0)[0], 0);
        assert_eq!(sample(&m, 2, 2, 1.0, 0.0)[0], 255);
        assert_eq!(sample(&m, 2, 2, 0.5, 0.0)[0], 128);
        // Outside is clamped, not wrapped.
        assert_eq!(sample(&m, 2, 2, -5.0, -5.0)[0], 0);
    }
}
