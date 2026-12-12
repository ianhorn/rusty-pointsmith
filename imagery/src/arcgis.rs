//! ArcGIS REST: fall back to a service's pre-built tile cache when its dynamic
//! `export` doesn't answer.
//!
//! Many ArcGIS imagery services publish both a dynamic `export` operation and a
//! Web Mercator tile cache (`.../MapServer/tile/{z}/{y}/{x}`). The export is the
//! better picture (drawn straight in the point cloud's coordinate system) but it
//! is also the part of the server that hangs when the service is busy. When an
//! export fails and the service has a usable tile cache, the tiles are fetched
//! instead, and that choice is remembered for a while so later views don't wait
//! for another timeout.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A Web Mercator tile cache: the tile URL template and its deepest level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TileCache {
    pub template: String,
    pub max_zoom: u8,
}

/// How long to keep using the tiles after an export failed, before trying the
/// export again.
const EXPORT_RETRY_AFTER: Duration = Duration::from_secs(10 * 60);

/// How long to wait for an export when a tile cache is there to fall back to.
pub(crate) const EXPORT_TIMEOUT_WITH_FALLBACK: Duration = Duration::from_secs(30);

/// Service URL with no trailing slash, as used for the maps below.
pub(crate) fn base(url: &str) -> String {
    url.trim().trim_end_matches('/').to_string()
}

/// Per service: the tile cache, or `None` if it has none we can use.
static TILE_CACHES: Mutex<Option<HashMap<String, Option<TileCache>>>> = Mutex::new(None);
/// Per service: when its export last failed.
static EXPORT_FAILED: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);

/// The service's tile cache, read once from its `?f=json` description.
/// Network errors are not remembered, so a later call can try again.
pub(crate) fn tile_cache(base: &str) -> Option<TileCache> {
    if let Some(known) = TILE_CACHES
        .lock()
        .unwrap()
        .get_or_insert_default()
        .get(base)
    {
        return known.clone();
    }
    let json = crate::download_text(&format!("{base}?f=json"), Duration::from_secs(15)).ok()?;
    let found = parse_tile_cache(base, &json);
    TILE_CACHES
        .lock()
        .unwrap()
        .get_or_insert_default()
        .insert(base.to_string(), found.clone());
    found
}

/// Whether the export failed recently, so the tiles should be used straight away.
pub(crate) fn export_recently_failed(base: &str) -> bool {
    let mut map = EXPORT_FAILED.lock().unwrap();
    let map = map.get_or_insert_default();
    match map.get(base) {
        Some(t) if t.elapsed() < EXPORT_RETRY_AFTER => true,
        Some(_) => {
            map.remove(base);
            false
        }
        None => false,
    }
}

pub(crate) fn mark_export_failed(base: &str) {
    EXPORT_FAILED
        .lock()
        .unwrap()
        .get_or_insert_default()
        .insert(base.to_string(), Instant::now());
}

/// Read the tile cache out of a MapServer/ImageServer JSON description.
/// Only standard Web Mercator caches (256 px tiles, world origin) are used,
/// because that is the tiling the XYZ code understands.
pub(crate) fn parse_tile_cache(base: &str, json: &str) -> Option<TileCache> {
    let compact: String = json.chars().filter(|c| !c.is_whitespace()).collect();
    if !compact.contains("\"singleFusedMapCache\":true") {
        return None;
    }
    let info = &compact[compact.find("\"tileInfo\":")?..];
    let web_mercator = [
        "\"wkid\":102100",
        "\"wkid\":3857",
        "\"latestWkid\":3857",
        "\"wkid\":102113",
    ]
    .iter()
    .any(|w| info.contains(w));
    let tiles_256 = info.contains("\"rows\":256") && info.contains("\"cols\":256");
    let world_origin =
        number_after(info, "\"origin\":{\"x\":").is_some_and(|x| (x + 20037508.342787).abs() < 1.0);
    if !(web_mercator && tiles_256 && world_origin) {
        return None;
    }
    let lods = &info[info.find("\"lods\":[")?..];
    let lods = &lods[..lods.find(']')?];
    let max_level = lods
        .match_indices("\"level\":")
        .filter_map(|(i, _)| number_after(&lods[i..], "\"level\":"))
        .fold(None::<f64>, |m, l| Some(m.map_or(l, |m| m.max(l))))?;
    Some(TileCache {
        template: format!("{base}/tile/{{z}}/{{y}}/{{x}}"),
        max_zoom: max_level.clamp(0.0, 23.0) as u8,
    })
}

/// The number that follows `key` in `s`.
fn number_after(s: &str, key: &str) -> Option<f64> {
    let rest = &s[s.find(key)? + key.len()..];
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | 'e' | 'E')))
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const KY: &str = r#"{"currentVersion":10.91,"singleFusedMapCache":true,
        "tileInfo":{"rows":256,"cols":256,"dpi":96,"format":"PNG8",
        "origin":{"x":-2.0037508342787E7,"y":2.0037508342787E7},
        "spatialReference":{"wkid":102100,"latestWkid":3857},
        "lods":[{"level":0,"resolution":156543.03392800014},{"level":20,"resolution":0.149},{"level":21,"resolution":0.074}]},
        "initialExtent":{"xmin":-1,"spatialReference":{"wkid":102100}}}"#;

    #[test]
    fn reads_web_mercator_tile_cache() {
        let t = parse_tile_cache("https://h/arcgis/rest/services/Img/MapServer", KY).unwrap();
        assert_eq!(
            t.template,
            "https://h/arcgis/rest/services/Img/MapServer/tile/{z}/{y}/{x}"
        );
        assert_eq!(t.max_zoom, 21);
    }

    #[test]
    fn ignores_services_without_a_usable_cache() {
        assert_eq!(
            parse_tile_cache(
                "b",
                &KY.replace(
                    "\"singleFusedMapCache\":true",
                    "\"singleFusedMapCache\":false"
                )
            ),
            None
        );
        // A cache in State Plane has a different origin and spatial reference.
        let sp = KY
            .replace("102100", "3089")
            .replace("3857", "3089")
            .replace("-2.0037508342787E7,", "-1.19E8,");
        assert_eq!(parse_tile_cache("b", &sp), None);
        assert_eq!(
            parse_tile_cache("b", &KY.replace("\"rows\":256", "\"rows\":512")),
            None
        );
    }
}
