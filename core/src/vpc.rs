//! Virtual point clouds (`.vpc`): a STAC item collection listing point cloud tiles, as
//! written by `pdal_wrench build_vpc` and `terrio vpc build`. Only local tiles are read.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::Error;

/// One tile of a virtual point cloud.
pub struct VpcTile {
    pub name: String,
    pub path: PathBuf,
    /// Points, as the VPC says.
    pub count: Option<u64>,
    /// Why the tile cannot be opened.
    pub problem: Option<&'static str>,
}

fn bad(what: &str) -> Error {
    Error::Unsupported(format!("not a virtual point cloud: {what}"))
}

fn parse(path: &Path) -> Result<Value, Error> {
    serde_json::from_slice(&std::fs::read(path)?).map_err(|e| bad(&e.to_string()))
}

/// The link to a feature's data: the asset called `data`, else the first one.
fn href(feature: &Value) -> Option<&str> {
    let assets = feature.get("assets")?.as_object()?;
    let asset = assets.get("data").or_else(|| assets.values().next())?;
    asset.get("href")?.as_str()
}

/// Where a link points, seen from the folder of the `.vpc`. `None` for web addresses.
fn local_path(href: &str, folder: &Path) -> Option<PathBuf> {
    let href = match href.strip_prefix("file://") {
        // `file:///C:/a` is `C:/a` on Windows, `file:///a` is `/a` elsewhere.
        Some(rest) => match rest.strip_prefix('/') {
            Some(r) if r.as_bytes().get(1) == Some(&b':') => r,
            _ => rest,
        },
        None if href.contains("://") => return None,
        None => href,
    };
    // `pdal_wrench` on Windows writes backslashes.
    let href = href.replace('\\', "/");
    let mut out = PathBuf::new();
    for part in folder.join(href).components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir if out.file_name().is_some() => {
                out.pop();
            }
            p => out.push(p),
        }
    }
    Some(out)
}

/// The tiles listed by the `.vpc` at `path`, in file order.
pub fn read(path: &Path) -> Result<Vec<VpcTile>, Error> {
    let doc = parse(path)?;
    let features = doc
        .get("features")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("it has no list of features"))?;
    if features.is_empty() {
        return Err(bad("it lists no tiles"));
    }
    let folder = path.parent().unwrap_or(Path::new(""));
    features
        .iter()
        .map(|f| {
            let link = href(f).ok_or_else(|| bad("a tile has no link to its data"))?;
            let local = local_path(link, folder);
            let path = local.clone().unwrap_or_else(|| PathBuf::from(link));
            let name = link.rsplit(['/', '\\']).next().unwrap_or(link).to_string();
            let lower = name.to_ascii_lowercase();
            let problem = if local.is_none() {
                Some("on the web; only local tiles can be opened")
            } else if !lower.ends_with(".las") && !lower.ends_with(".laz") {
                Some("not a LAS or LAZ file")
            } else if !path.is_file() {
                Some("file not found")
            } else {
                None
            };
            let count = f
                .get("properties")
                .and_then(|p| p.get("pc:count"))
                .and_then(Value::as_u64);
            Ok(VpcTile {
                name,
                path,
                count,
                problem,
            })
        })
        .collect()
}

/// Write to `dest` a copy of the `.vpc` at `source` that lists only the given tiles, as
/// `(index into the tiles of `source`, file name beside `dest`)`.
pub fn write_copy(source: &Path, dest: &Path, tiles: &[(usize, String)]) -> Result<(), Error> {
    let mut doc = parse(source)?;
    let features = doc
        .get("features")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("it has no list of features"))?;
    let kept: Vec<Value> = tiles
        .iter()
        .map(|(i, name)| {
            let mut f = features
                .get(*i)
                .cloned()
                .ok_or_else(|| bad("it changed since it was opened"))?;
            let assets = f
                .get_mut("assets")
                .and_then(Value::as_object_mut)
                .ok_or_else(|| bad("a tile has no link to its data"))?;
            let key = if assets.contains_key("data") {
                "data".to_string()
            } else {
                assets.keys().next().cloned().unwrap_or_default()
            };
            if let Some(asset) = assets.get_mut(&key).and_then(Value::as_object_mut) {
                // QGIS wants relative links to start with `./`.
                asset.insert("href".into(), Value::String(format!("./{name}")));
            }
            Ok(f)
        })
        .collect::<Result<_, Error>>()?;
    doc["features"] = Value::Array(kept);
    std::fs::write(dest, doc.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_found_from_the_vpc_folder() {
        let folder = Path::new("/data/vpc");
        let at = |h| local_path(h, folder).map(|p| p.to_string_lossy().replace('\\', "/"));
        assert_eq!(at("./a.las").unwrap(), "/data/vpc/a.las");
        assert_eq!(at("./../tiles/a.laz").unwrap(), "/data/tiles/a.laz");
        assert_eq!(at("./..\\..\\b\\a.laz").unwrap(), "/b/a.laz");
        #[cfg(windows)]
        assert_eq!(at("file:///c:/x/a.las").unwrap(), "c:/x/a.las");
        assert_eq!(at("file:///x/a.las").unwrap(), "/x/a.las");
        assert_eq!(at("https://host/a.laz"), None);
    }
}
