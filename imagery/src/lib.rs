//! Imagery from web map services, clipped to a requested extent and cached
//! on disk. Services are asked for an image of exactly the extent needed,
//! in the point cloud's own coordinate system, so no client-side
//! reprojection is needed.

mod arcgis;
mod geotiff;
pub mod proj;
mod rangeio;
mod tiles;
pub use proj::Projection;

use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("network error: {0}")]
    Http(String),
    #[error("{0}")]
    Service(String),
    #[error("could not decode image: {0}")]
    Decode(String),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

/// A rectangle in a projected coordinate system (the units of that system).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Extent {
    pub min: [f64; 2],
    pub max: [f64; 2],
}

impl Extent {
    pub fn width(&self) -> f64 {
        self.max[0] - self.min[0]
    }

    pub fn height(&self) -> f64 {
        self.max[1] - self.min[1]
    }

    pub fn contains(&self, other: &Extent) -> bool {
        other.min[0] >= self.min[0]
            && other.min[1] >= self.min[1]
            && other.max[0] <= self.max[0]
            && other.max[1] <= self.max[1]
    }

    /// Pixel size `[w, h]` whose longer side is `max_px`, matching this extent's aspect.
    pub fn size_for(&self, max_px: u32) -> [u32; 2] {
        let (w, h) = (self.width().max(1e-9), self.height().max(1e-9));
        if w >= h {
            [max_px, ((max_px as f64 * h / w).round() as u32).max(1)]
        } else {
            [((max_px as f64 * w / h).round() as u32).max(1), max_px]
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Jpeg,
    Png,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// An ArcGIS REST `MapServer` or `ImageServer` URL (without `/export`).
    ArcGis { url: String },
    /// A WMS endpoint and a comma-separated layer list.
    Wms { url: String, layers: String },
    /// An XYZ or WMTS (REST) tile template such as `https://host/{z}/{x}/{y}.png`.
    /// Tiles are Web Mercator and are reprojected by this crate.
    Xyz { template: String, max_zoom: u8 },
    /// A local GeoTIFF file, clipped (and reprojected if needed) to the requested extent.
    GeoTiff { path: String },
}

/// What to fetch: a source, the coordinate system, the area, and the pixel size.
#[derive(Clone, Debug)]
pub struct Request {
    pub source: Source,
    pub format: Format,
    pub epsg: u32,
    pub extent: Extent,
    pub size: [u32; 2],
    /// The point cloud's projection; required for tile sources, ignored otherwise.
    pub proj: Option<std::sync::Arc<Projection>>,
}

/// A decoded image covering `extent`.
pub struct Image {
    pub extent: Extent,
    pub width: u32,
    pub height: u32,
    /// RGBA8, top row first (north at the top).
    pub rgba: Vec<u8>,
    /// Something worth telling the user, e.g. some tiles were missing.
    pub warning: Option<String>,
}

/// FNV-1a hash of `text` as 16 hex digits (stable across runs, unlike the std hasher).
pub(crate) fn fnv_hex(text: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in text.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}")
}

fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b',' | b':' | b'/' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

impl Request {
    /// The URL that returns this image.
    pub fn url(&self) -> String {
        let (e, [w, h]) = (&self.extent, self.size);
        let bbox = format!("{},{},{},{}", e.min[0], e.min[1], e.max[0], e.max[1]);
        match &self.source {
            Source::ArcGis { url } => {
                let base = url.trim().trim_end_matches('/');
                let op = if base.to_ascii_lowercase().ends_with("imageserver") {
                    "exportImage"
                } else {
                    "export"
                };
                let fmt = match self.format {
                    Format::Jpeg => "jpg",
                    Format::Png => "png",
                };
                let epsg = self.epsg;
                format!(
                    "{base}/{op}?bbox={bbox}&bboxSR={epsg}&imageSR={epsg}&size={w},{h}\
                     &format={fmt}&transparent=false&f=image"
                )
            }
            Source::Xyz { template, .. } => template.clone(),
            Source::GeoTiff { path } => path.clone(),
            Source::Wms { url, layers } => {
                let base = url.trim();
                let sep = if base.contains('?') {
                    if base.ends_with('?') || base.ends_with('&') {
                        ""
                    } else {
                        "&"
                    }
                } else {
                    "?"
                };
                let fmt = match self.format {
                    Format::Jpeg => "image/jpeg",
                    Format::Png => "image/png",
                };
                format!(
                    "{base}{sep}SERVICE=WMS&VERSION=1.1.1&REQUEST=GetMap&LAYERS={}&STYLES=\
                     &SRS=EPSG:{}&BBOX={bbox}&WIDTH={w}&HEIGHT={h}&FORMAT={fmt}",
                    encode(layers),
                    self.epsg
                )
            }
        }
    }

    /// Stable cache file name (FNV-1a of everything that affects the image).
    pub fn cache_key(&self) -> String {
        let text = format!("{}|{:?}", self.url(), self.format);
        let mut h: u64 = 0xcbf29ce484222325;
        for b in text.bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        format!("{h:016x}")
    }
}

/// A folder holding downloaded images. Each file is the raw service response.
pub struct Cache {
    pub dir: PathBuf,
}

impl Cache {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// File holding one downloaded map tile, named by a hash of its URL.
    pub(crate) fn tile_path(&self, url: &str) -> PathBuf {
        let mut h: u64 = 0xcbf29ce484222325;
        for b in url.bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        self.dir.join(format!("{h:016x}.tile"))
    }

    fn path(&self, req: &Request) -> PathBuf {
        self.dir.join(format!("{}.img", req.cache_key()))
    }

    pub fn contains(&self, req: &Request) -> bool {
        self.path(req).exists()
    }

    /// Total size of the cache in bytes.
    pub fn size_bytes(&self) -> u64 {
        std::fs::read_dir(&self.dir)
            .map(|rd| {
                rd.flatten()
                    .filter(|e| {
                        e.path()
                            .extension()
                            .is_some_and(|x| x == "img" || x == "tile" || x == "blk" || x == "meta")
                    })
                    .filter_map(|e| e.metadata().ok())
                    .map(|m| m.len())
                    .sum()
            })
            .unwrap_or(0)
    }

    /// Delete every cached image. Only `.img` files are removed.
    pub fn clear(&self) -> std::io::Result<usize> {
        let mut n = 0;
        for e in std::fs::read_dir(&self.dir)?.flatten() {
            if e.path()
                .extension()
                .is_some_and(|x| x == "img" || x == "tile" || x == "blk" || x == "meta")
            {
                std::fs::remove_file(e.path())?;
                n += 1;
            }
        }
        Ok(n)
    }
}

fn decode(bytes: &[u8], extent: Extent) -> Result<Image, Error> {
    let img = image::load_from_memory(bytes)
        .map_err(|e| Error::Decode(e.to_string()))?
        .to_rgba8();
    let (width, height) = img.dimensions();
    Ok(Image {
        extent,
        width,
        height,
        rgba: img.into_raw(),
        warning: None,
    })
}

pub(crate) fn download(url: &str) -> Result<Vec<u8>, Error> {
    download_within(url, Duration::from_secs(90))
}

/// A short text response, such as a service's JSON description.
pub(crate) fn download_text(url: &str, timeout: Duration) -> Result<String, Error> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .build()
        .into();
    agent
        .get(url)
        .header("User-Agent", "rusty-pointsmith")
        .call()
        .map_err(|e| Error::Http(e.to_string()))?
        .body_mut()
        .with_config()
        .limit(16 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| Error::Http(e.to_string()))
}

/// Download an image, giving up after `timeout`.
pub(crate) fn download_within(url: &str, timeout: Duration) -> Result<Vec<u8>, Error> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build()
        .into();
    let mut resp = agent
        .get(url)
        .header("User-Agent", "lidar-editor")
        .call()
        .map_err(|e| Error::Http(e.to_string()))?;
    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let body = resp
        .body_mut()
        .with_config()
        .limit(256 * 1024 * 1024)
        .read_to_vec()
        .map_err(|e| Error::Http(e.to_string()))?;
    if status >= 400 || !content_type.starts_with("image/") {
        let text: String = String::from_utf8_lossy(&body).chars().take(300).collect();
        return Err(Error::Service(format!(
            "service returned HTTP {status} ({content_type}): {text}"
        )));
    }
    Ok(body)
}

/// Return the image for `req`, from `cache` if it is there, otherwise from the
/// service (and then stored in `cache`).
pub fn fetch(req: &Request, cache: Option<&Cache>) -> Result<Image, Error> {
    if let Source::GeoTiff { path } = &req.source {
        return geotiff::fetch_geotiff(req, path, cache);
    }
    if let Source::Xyz { template, max_zoom } = &req.source {
        return tiles::fetch_xyz(req, template, *max_zoom, cache);
    }
    if let Some(c) = cache {
        if let Ok(bytes) = std::fs::read(c.path(req)) {
            if let Ok(img) = decode(&bytes, req.extent) {
                return Ok(img);
            }
        }
    }
    if let Source::ArcGis { url } = &req.source {
        return fetch_arcgis(req, url, cache);
    }
    fetch_export(req, cache, Duration::from_secs(90))
}

/// ArcGIS: the dynamic export, or the service's tile cache if the export doesn't
/// answer (see [`arcgis`]). Tiles need the point cloud's projection.
fn fetch_arcgis(req: &Request, url: &str, cache: Option<&Cache>) -> Result<Image, Error> {
    let base = arcgis::base(url);
    let tiles = || {
        if req.proj.is_some() {
            arcgis::tile_cache(&base)
        } else {
            None
        }
    };
    let from_tiles = |t: arcgis::TileCache, why: &str| -> Result<Image, Error> {
        let mut img = tiles::fetch_xyz(req, &t.template, t.max_zoom, cache)?;
        let note = format!("{why}, so its tile cache was used instead.");
        img.warning = Some(match img.warning.take() {
            Some(w) => format!("{note} {w}"),
            None => note,
        });
        Ok(img)
    };
    if arcgis::export_recently_failed(&base) {
        if let Some(t) = tiles() {
            return from_tiles(t, "The service's export didn't respond recently");
        }
    }
    // With a fallback ready, don't wait the full 90 s for the export.
    let fallback = tiles();
    let timeout = if fallback.is_some() {
        arcgis::EXPORT_TIMEOUT_WITH_FALLBACK
    } else {
        Duration::from_secs(90)
    };
    match fetch_export(req, cache, timeout) {
        Ok(img) => Ok(img),
        Err(e @ (Error::Http(_) | Error::Service(_))) => match fallback {
            Some(t) => {
                arcgis::mark_export_failed(&base);
                from_tiles(t, "The service's export didn't respond")
            }
            None => Err(e),
        },
        Err(e) => Err(e),
    }
}

/// One image from the service's own export URL ([`Request::url`]), cached.
fn fetch_export(req: &Request, cache: Option<&Cache>, timeout: Duration) -> Result<Image, Error> {
    if let Some(c) = cache {
        if let Ok(bytes) = std::fs::read(c.path(req)) {
            if let Ok(img) = decode(&bytes, req.extent) {
                return Ok(img);
            }
        }
    }
    let bytes = download_within(&req.url(), timeout)?;
    let img = decode(&bytes, req.extent)?;
    if let Some(c) = cache {
        std::fs::create_dir_all(&c.dir)?;
        // Write then rename so a partial download is never mistaken for a cached image.
        let path = c.path(req);
        let tmp: &Path = &path.with_extension("part");
        std::fs::write(tmp, &bytes)?;
        std::fs::rename(tmp, &path)?;
    }
    Ok(img)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(source: Source) -> Request {
        Request {
            source,
            format: Format::Jpeg,
            epsg: 3089,
            extent: Extent {
                min: [5275000.0, 3905000.0],
                max: [5280000.0, 3910000.0],
            },
            size: [1024, 1024],
            proj: None,
        }
    }

    #[test]
    fn arcgis_urls() {
        let u = req(Source::ArcGis {
            url: "https://x.example/arcgis/rest/services/Img/MapServer/".into(),
        })
        .url();
        assert_eq!(
            u,
            "https://x.example/arcgis/rest/services/Img/MapServer/export?bbox=5275000,3905000,5280000,3910000\
             &bboxSR=3089&imageSR=3089&size=1024,1024&format=jpg&transparent=false&f=image"
        );
        let u = req(Source::ArcGis {
            url: "https://x.example/rest/services/Img/ImageServer".into(),
        })
        .url();
        assert!(u.contains("/ImageServer/exportImage?bbox="));
    }

    #[test]
    fn wms_urls() {
        let u = req(Source::Wms {
            url: "https://x.example/wms".into(),
            layers: "a b,c".into(),
        })
        .url();
        assert!(u.starts_with(
            "https://x.example/wms?SERVICE=WMS&VERSION=1.1.1&REQUEST=GetMap&LAYERS=a%20b,c"
        ));
        assert!(u.contains("SRS=EPSG:3089"));
        assert!(u.ends_with("FORMAT=image/jpeg"));
        let u = req(Source::Wms {
            url: "https://x.example/wms?map=foo".into(),
            layers: "l".into(),
        })
        .url();
        assert!(u.contains("?map=foo&SERVICE=WMS"));
    }

    #[test]
    fn keys_depend_on_the_request() {
        let a = req(Source::ArcGis {
            url: "https://x.example/MapServer".into(),
        });
        let mut b = a.clone();
        assert_eq!(a.cache_key(), b.cache_key());
        b.extent.max[0] += 1.0;
        assert_ne!(a.cache_key(), b.cache_key());
        let mut c = a.clone();
        c.format = Format::Png;
        assert_ne!(a.cache_key(), c.cache_key());
    }

    #[test]
    fn size_keeps_aspect() {
        let e = Extent {
            min: [0.0, 0.0],
            max: [200.0, 100.0],
        };
        assert_eq!(e.size_for(1000), [1000, 500]);
        let e = Extent {
            min: [0.0, 0.0],
            max: [100.0, 200.0],
        };
        assert_eq!(e.size_for(1000), [500, 1000]);
    }

    #[test]
    fn cache_round_trip_without_network() {
        let dir = std::env::temp_dir().join("pointsmith_imagery_test_cache");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cache = Cache::new(&dir);
        let r = req(Source::ArcGis {
            url: "https://unreachable.invalid/MapServer".into(),
        });
        // Seed the cache with a tiny PNG; fetch must succeed without touching the network.
        let mut png = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            2,
            2,
            image::Rgba([10, 20, 30, 255]),
        ))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
        std::fs::write(dir.join(format!("{}.img", r.cache_key())), &png).unwrap();
        assert!(cache.contains(&r));
        let img = fetch(&r, Some(&cache)).unwrap();
        assert_eq!((img.width, img.height), (2, 2));
        assert_eq!(&img.rgba[0..4], &[10, 20, 30, 255]);
        assert!(cache.size_bytes() > 0);
        assert_eq!(cache.clear().unwrap(), 1);
        assert!(!cache.contains(&r));
    }
}
