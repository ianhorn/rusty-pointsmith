//! Core point-cloud types and I/O, independent of any GUI.

pub mod classes;
pub mod crs;
pub mod export;
pub mod identify;
pub mod save;
pub mod section;
pub mod surface;
pub use classes::ClassTable;
pub use identify::PointInfo;
pub use section::{ProfileData, Section, Side};

use std::collections::BTreeSet;
use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("las error: {0}")]
    Las(#[from] las::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Unsupported(String),
}

/// Bits of `PointCloud::flags`.
pub const FLAG_SYNTHETIC: u8 = 1;
pub const FLAG_KEY_POINT: u8 = 2;
pub const FLAG_WITHHELD: u8 = 4;
/// The overlap flag (LAS 1.4), or class 12 in older files.
pub const FLAG_OVERLAP: u8 = 8;

/// One undoable reclassification.
pub struct EditRecord {
    pub indices: Vec<u32>,
    pub old: Vec<u8>,
    pub new: u8,
}

/// A loaded tile. Coordinates are stored relative to `origin` as f32 so they
/// render precisely on the GPU even for large projected coordinates.
pub struct PointCloud {
    pub origin: [f64; 3],
    pub positions: Vec<[f32; 3]>,
    pub classes: Vec<u8>,
    /// Per-point flags: `FLAG_SYNTHETIC`, `FLAG_KEY_POINT`, `FLAG_WITHHELD`, `FLAG_OVERLAP`.
    pub flags: Vec<u8>,
    /// Each point's color from the file, 8 bits per channel; empty when the point format has none.
    pub rgb: Vec<[u8; 3]>,
    pub min: [f32; 3],
    pub max: [f32; 3],
    /// Classes as last read from / written to disk.
    baseline: Vec<u8>,
    /// Points whose class differs from `baseline`.
    dirty: BTreeSet<u32>,
    source: Option<save::SourceInfo>,
    /// EPSG code of the projected coordinate system, if the file says.
    pub crs_epsg: Option<u32>,
    /// The coordinate system as WKT text, if the file has it.
    pub crs_wkt: Option<String>,
}

impl PointCloud {
    /// Build a cloud from parts (no backing file, so it cannot be saved).
    pub fn from_parts(origin: [f64; 3], positions: Vec<[f32; 3]>, classes: Vec<u8>) -> Self {
        let mut min = [f32::MAX; 3];
        let mut max = [f32::MIN; 3];
        for p in &positions {
            for i in 0..3 {
                min[i] = min[i].min(p[i]);
                max[i] = max[i].max(p[i]);
            }
        }
        let baseline = classes.clone();
        let flags = vec![0u8; classes.len()];
        Self {
            origin,
            positions,
            classes,
            flags,
            rgb: Vec::new(),
            min,
            max,
            baseline,
            dirty: BTreeSet::new(),
            source: None,
            crs_epsg: None,
            crs_wkt: None,
        }
    }

    /// True if the file carried a color for every point.
    pub fn has_rgb(&self) -> bool {
        !self.rgb.is_empty()
    }

    /// The file color of point `i`, or black when the file has none.
    pub fn color(&self, i: usize) -> [u8; 3] {
        self.rgb.get(i).copied().unwrap_or([0; 3])
    }

    pub fn len(&self) -> usize {
        self.positions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.positions.is_empty()
    }

    pub fn center(&self) -> [f32; 3] {
        std::array::from_fn(|i| 0.5 * (self.min[i] + self.max[i]))
    }

    fn set_class(&mut self, i: u32, c: u8) {
        self.classes[i as usize] = c;
        if c == self.baseline[i as usize] {
            self.dirty.remove(&i);
        } else {
            self.dirty.insert(i);
        }
    }

    /// Set the class of `indices`, returning a record that can undo it.
    /// Points already of class `new` are skipped.
    pub fn reclassify(&mut self, indices: &[u32], new: u8) -> EditRecord {
        let mut rec = EditRecord {
            indices: Vec::new(),
            old: Vec::new(),
            new,
        };
        for &i in indices {
            let c = self.classes[i as usize];
            if c != new {
                rec.indices.push(i);
                rec.old.push(c);
                self.set_class(i, new);
            }
        }
        rec
    }

    pub fn undo(&mut self, rec: &EditRecord) {
        for (&i, &c) in rec.indices.iter().zip(&rec.old) {
            self.set_class(i, c);
        }
    }

    /// Number of points whose class differs from what is on disk.
    pub fn unsaved_count(&self) -> usize {
        self.dirty.len()
    }

    /// Path of the file this cloud was loaded from (and saves to).
    pub fn source_path(&self) -> Option<&Path> {
        self.source.as_ref().map(|s| s.path.as_path())
    }

    fn edits(&self) -> Vec<(u32, u8)> {
        self.dirty
            .iter()
            .map(|&i| (i, self.classes[i as usize]))
            .collect()
    }

    fn mark_saved(&mut self) -> usize {
        let n = self.dirty.len();
        for &i in &self.dirty {
            self.baseline[i as usize] = self.classes[i as usize];
        }
        self.dirty.clear();
        n
    }

    /// Whether the source is compressed (LAZ), so saving rewrites the whole file.
    pub fn source_is_compressed(&self) -> bool {
        self.source.as_ref().is_some_and(|s| s.compressed())
    }

    /// Write changed classes into the source file. Returns how many points changed.
    /// LAS files are patched in place; LAZ files are decompressed and rewritten.
    pub fn save(&mut self) -> Result<usize, Error> {
        let src = self
            .source
            .clone()
            .ok_or_else(|| Error::Unsupported("no source file".into()))?;
        let edits = self.edits();
        if src.compressed() {
            if src.is_copc() {
                return Err(Error::Unsupported(
                    "this is a COPC file; rewriting it in place would break its index. \
                     Use \"Save a copy as...\" to write a regular LAZ"
                        .into(),
                ));
            }
            if edits.is_empty() {
                return Ok(0);
            }
            src.rewrite(&src.path, &edits)?;
        } else {
            src.patch(&src.path, &edits)?;
        }
        Ok(self.mark_saved())
    }

    /// Write the edited cloud to `dest` and continue editing `dest`. The
    /// original is left untouched. A `.laz` destination is written as LAZ,
    /// anything else as LAS, so this also converts between the two.
    pub fn save_as(&mut self, dest: impl AsRef<Path>) -> Result<usize, Error> {
        let dest = dest.as_ref();
        let src = self
            .source
            .clone()
            .ok_or_else(|| Error::Unsupported("no source file".into()))?;
        let edits = self.edits();
        let dest_is_laz = dest
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("laz"));
        if src.compressed() || dest_is_laz {
            src.rewrite(dest, &edits)?;
        } else {
            if dest != src.path {
                // Copy the on-disk state, then patch the edits (relative to disk) into the copy.
                std::fs::copy(&src.path, dest)?;
            }
            if let Err(e) = src.patch(dest, &edits) {
                if dest != src.path {
                    let _ = std::fs::remove_file(dest);
                }
                return Err(e);
            }
        }
        self.source = save::SourceInfo::read(dest).ok();
        Ok(self.mark_saved())
    }

    /// Load a .las or .laz file.
    pub fn load_las(path: impl AsRef<Path>) -> Result<Self, Error> {
        let path = path.as_ref();
        let mut source = save::SourceInfo::read(path).ok();
        let mut reader = las::Reader::from_path(path)?;
        if let Some(s) = source.as_mut() {
            s.copc = reader
                .header()
                .vlrs()
                .iter()
                .any(|v| v.user_id.eq_ignore_ascii_case("copc"));
        }
        let header = reader.header().clone();
        let bounds = header.bounds();
        let origin = [
            0.5 * (bounds.min.x + bounds.max.x),
            0.5 * (bounds.min.y + bounds.max.y),
            bounds.min.z,
        ];
        let data = reader.read_all()?;

        let positions: Vec<[f32; 3]> = data
            .x()
            .zip(data.y())
            .zip(data.z())
            .map(|((x, y), z)| {
                [
                    (x - origin[0]) as f32,
                    (y - origin[1]) as f32,
                    (z - origin[2]) as f32,
                ]
            })
            .collect();
        let classes: Vec<u8> = data.classification().collect();
        // Per-point flags from the class/flags byte (offset 15 in every point format).
        let extended = data.format().is_extended;
        let record_len = data.record_len();
        let bytes = data.raw_bytes();
        let flags: Vec<u8> = classes
            .iter()
            .enumerate()
            .map(|(i, &class)| {
                let b = bytes[i * record_len + 15];
                if extended {
                    b & 0x0F
                } else {
                    // Legacy: synthetic, key-point, withheld are the top three bits; overlap is class 12.
                    let mut f = ((b >> 5) & 1) | (((b >> 6) & 1) << 1) | (((b >> 7) & 1) << 2);
                    if class == 12 {
                        f |= FLAG_OVERLAP;
                    }
                    f
                }
            })
            .collect();
        let mut cloud = Self::from_parts(origin, positions, classes);
        cloud.source = source;
        cloud.flags = flags;
        cloud.rgb = read_rgb(&data);
        cloud.crs_epsg = header_epsg(&header);
        cloud.crs_wkt = header.get_wkt_crs_bytes().map(|b| {
            String::from_utf8_lossy(b)
                .trim_end_matches('\0')
                .to_string()
        });
        Ok(cloud)
    }
}

/// The per-point color, scaled to 8 bits. LAS stores 16 bits per channel, but many files hold
/// 8-bit values in them, so a file whose largest value fits in a byte is used as it is.
fn read_rgb(data: &las::PointData) -> Vec<[u8; 3]> {
    let format = data.format();
    if !format.has_color {
        return Vec::new();
    }
    // Color follows the fixed fields: 20 bytes in the legacy formats (28 with GPS time), 30 in 6 and up.
    let offset = if format.is_extended {
        30
    } else if format.has_gps_time {
        28
    } else {
        20
    };
    let (bytes, len) = (data.raw_bytes(), data.record_len());
    let n = bytes.len() / len;
    let at = |i: usize| -> [u16; 3] {
        let r = &bytes[i * len + offset..];
        std::array::from_fn(|k| u16::from_le_bytes([r[2 * k], r[2 * k + 1]]))
    };
    // Many files have the color fields but leave them at zero; that is no color at all.
    if (0..n).all(|i| at(i) == [0; 3]) {
        return Vec::new();
    }
    let shift = if (0..n).any(|i| at(i).iter().any(|&c| c > 255)) {
        8
    } else {
        0
    };
    (0..n).map(|i| at(i).map(|c| (c >> shift) as u8)).collect()
}

/// Projected-CRS EPSG code from a LAS header: WKT if present, else GeoTIFF keys.
fn header_epsg(header: &las::Header) -> Option<u32> {
    if let Some(wkt) = header.get_wkt_crs_bytes()
        && let Some(code) = crs::epsg_from_wkt(&String::from_utf8_lossy(wkt))
    {
        return Some(code);
    }
    header
        .get_geotiff_crs()
        .ok()
        .flatten()?
        .get_projected_crs_geo_key_value()
        .map(u32::from)
}

#[cfg(test)]
#[allow(clippy::field_reassign_with_default, clippy::needless_range_loop)]
mod tests {
    use super::*;

    fn write_las(path: &Path, format: u8, n: usize) {
        let mut b = las::Builder::from((1, 4));
        b.point_format = las::point::Format::new(format).unwrap();
        let mut w = las::Writer::from_path(path, b.into_header().unwrap()).unwrap();
        for i in 0..n {
            let mut p = las::Point::default();
            p.x = 1000.0 + i as f64;
            p.y = 2000.0 + (i % 10) as f64;
            p.z = 50.0 + (i % 5) as f64;
            p.intensity = i as u16;
            if format >= 6 {
                p.gps_time = Some(i as f64);
            }
            p.classification =
                las::point::Classification::new(if i % 2 == 0 { 2 } else { 6 }).unwrap();
            w.write_point(p).unwrap();
        }
        w.close().unwrap();
    }

    /// Write `n` points of `format` whose red channel is `i * step` and green/blue are fixed.
    fn write_colored(path: &Path, format: u8, n: usize, step: u16) {
        let mut b = las::Builder::from((1, 4));
        b.point_format = las::point::Format::new(format).unwrap();
        let mut w = las::Writer::from_path(path, b.into_header().unwrap()).unwrap();
        for i in 0..n {
            let mut p = las::Point::default();
            p.x = i as f64;
            p.color = Some(las::Color::new(i as u16 * step, 7 * step, 9 * step));
            if format >= 6 || format == 3 {
                p.gps_time = Some(i as f64);
            }
            w.write_point(p).unwrap();
        }
        w.close().unwrap();
    }

    #[test]
    fn colors_are_read_at_8_bits() {
        let dir = std::env::temp_dir();
        // Legacy format 3 (GPS time + color) holding 8-bit values: kept as they are.
        let p3 = dir.join("pointsmith_core_rgb3.las");
        write_colored(&p3, 3, 20, 1);
        let c = PointCloud::load_las(&p3).unwrap();
        assert!(c.has_rgb());
        assert_eq!(c.color(5), [5, 7, 9]);
        // Format 7 holding 16-bit values: scaled down to 8 bits.
        let p7 = dir.join("pointsmith_core_rgb7.las");
        write_colored(&p7, 7, 20, 256);
        let c = PointCloud::load_las(&p7).unwrap();
        assert_eq!(c.color(5), [5, 7, 9]);
        // Formats without color have none.
        let p0 = dir.join("pointsmith_core_rgb0.las");
        write_las(&p0, 0, 10);
        let c = PointCloud::load_las(&p0).unwrap();
        assert!(!c.has_rgb());
        assert_eq!(c.color(3), [0, 0, 0]);
    }

    #[test]
    fn load_synthetic_las() {
        let path = std::env::temp_dir().join("pointsmith_core_test.las");
        write_las(&path, 0, 100);
        let cloud = PointCloud::load_las(&path).unwrap();
        assert_eq!(cloud.len(), 100);
        assert_eq!(cloud.classes.iter().filter(|&&c| c == 6).count(), 50);
        assert!(cloud.max[0] - cloud.min[0] > 98.0);
    }

    /// Edits written back change only the class bytes of the edited points.
    fn round_trip(format: u8, new_class: u8) {
        let dir = std::env::temp_dir();
        let src = dir.join(format!("pointsmith_core_save_src_{format}.las"));
        let dst = dir.join(format!("pointsmith_core_save_dst_{format}.las"));
        write_las(&src, format, 100);
        let original = std::fs::read(&src).unwrap();

        let mut cloud = PointCloud::load_las(&src).unwrap();
        let rec = cloud.reclassify(&[3, 4, 5, 90], new_class);
        assert_eq!(rec.indices.len(), 4);
        assert_eq!(cloud.unsaved_count(), 4);

        // Undo then redo leaves only genuinely different points dirty.
        cloud.undo(&rec);
        assert_eq!(cloud.unsaved_count(), 0);
        cloud.reclassify(&[3, 4, 5, 90], new_class);

        assert_eq!(cloud.save_as(&dst).unwrap(), 4);
        assert_eq!(cloud.unsaved_count(), 0);
        // The original file is untouched.
        assert_eq!(std::fs::read(&src).unwrap(), original);

        let reloaded = PointCloud::load_las(&dst).unwrap();
        for i in 0..100 {
            let expect = if [3, 4, 5, 90].contains(&i) {
                new_class
            } else if i % 2 == 0 {
                2
            } else {
                6
            };
            assert_eq!(reloaded.classes[i], expect, "point {i}");
        }
        // Only class bytes differ between the files.
        let saved = std::fs::read(&dst).unwrap();
        assert_eq!(saved.len(), original.len());
        let diff = original.iter().zip(&saved).filter(|(a, b)| a != b).count();
        assert!(diff <= 4, "{diff} bytes differ");

        // In-place save to the copy works too.
        cloud.reclassify(&[10], new_class);
        assert_eq!(cloud.save().unwrap(), 1);
        assert_eq!(PointCloud::load_las(&dst).unwrap().classes[10], new_class);
    }

    /// LAZ: in-place rewrite keeps every point and applies the edits; saving
    /// a copy as .las converts back.
    fn laz_round_trip(format: u8, new_class: u8) {
        let dir = std::env::temp_dir();
        let src = dir.join(format!("pointsmith_core_laz_src_{format}.laz"));
        let las_copy = dir.join(format!("pointsmith_core_laz_copy_{format}.las"));
        write_las(&src, format, 100);

        let mut cloud = PointCloud::load_las(&src).unwrap();
        assert!(cloud.source_is_compressed());
        let positions = cloud.positions.clone();
        cloud.reclassify(&[3, 4, 5, 90], new_class);
        assert_eq!(cloud.save().unwrap(), 4);
        assert_eq!(cloud.unsaved_count(), 0);
        assert!(
            !dir.join(format!("pointsmith_core_laz_src_{format}.saving.laz"))
                .exists()
        );

        let reloaded = PointCloud::load_las(&src).unwrap();
        assert!(reloaded.source_is_compressed());
        assert_eq!(reloaded.positions, positions);
        for i in 0..100 {
            let expect = if [3, 4, 5, 90].contains(&i) {
                new_class
            } else if i % 2 == 0 {
                2
            } else {
                6
            };
            assert_eq!(reloaded.classes[i], expect, "point {i}");
        }

        cloud.reclassify(&[10], new_class);
        assert_eq!(cloud.save_as(&las_copy).unwrap(), 1);
        assert!(!cloud.source_is_compressed());
        let las = PointCloud::load_las(&las_copy).unwrap();
        assert_eq!(las.classes, cloud.classes);
        assert_eq!(las.positions, positions);
    }

    #[test]
    fn laz_round_trip_legacy_format() {
        laz_round_trip(0, 7);
    }

    #[test]
    fn laz_round_trip_extended_format() {
        laz_round_trip(6, 27);
    }

    /// Identify reads every attribute of one point, from LAS and from LAZ.
    fn identify_round_trip(file: &str, format: u8) {
        let path = std::env::temp_dir().join(file);
        write_las(&path, format, 100);
        let cloud = PointCloud::load_las(&path).unwrap();
        for i in [0usize, 7, 99] {
            let info = cloud.point_info(i).unwrap();
            assert_eq!(info.index, i);
            assert_eq!(info.intensity, i as u16);
            assert_eq!(info.class_on_disk, if i % 2 == 0 { 2 } else { 6 });
            assert!((info.x - (1000.0 + i as f64)).abs() < 0.01);
            assert!((info.z - (50.0 + (i % 5) as f64)).abs() < 0.01);
            if format >= 6 {
                assert_eq!(info.gps_time, Some(i as f64));
            }
        }
        assert!(cloud.point_info(100).is_err());
    }

    /// Flags are read per point: LAS 1.4 flag bits, and class 12 as overlap in legacy files.
    #[test]
    fn flags_are_loaded() {
        let dir = std::env::temp_dir();
        // LAS 1.4, format 6: explicit overlap / withheld flags.
        let ext = dir.join("pointsmith_core_flags_ext.las");
        let mut b = las::Builder::from((1, 4));
        b.point_format = las::point::Format::new(6).unwrap();
        let mut w = las::Writer::from_path(&ext, b.into_header().unwrap()).unwrap();
        for i in 0..50 {
            let mut p = las::Point::default();
            p.x = i as f64;
            p.gps_time = Some(0.0);
            p.classification = las::point::Classification::new(2).unwrap();
            p.is_overlap = i % 7 == 0;
            p.is_withheld = i % 11 == 0;
            p.is_synthetic = i % 13 == 0;
            w.write_point(p).unwrap();
        }
        w.close().unwrap();
        let cloud = PointCloud::load_las(&ext).unwrap();
        for i in 0..50 {
            let f = cloud.flags[i];
            assert_eq!(f & FLAG_OVERLAP != 0, i % 7 == 0, "overlap at {i}");
            assert_eq!(f & FLAG_WITHHELD != 0, i % 11 == 0, "withheld at {i}");
            assert_eq!(f & FLAG_SYNTHETIC != 0, i % 13 == 0, "synthetic at {i}");
            assert_eq!(f & FLAG_KEY_POINT, 0);
        }

        // Legacy format 0: class 12 means overlap.
        let old = dir.join("pointsmith_core_flags_old.las");
        let mut w =
            las::Writer::from_path(&old, las::Builder::default().into_header().unwrap()).unwrap();
        for i in 0..20 {
            let mut p = las::Point::default();
            p.x = i as f64;
            p.classification = las::point::Classification::new(2).unwrap();
            w.write_point(p).unwrap();
        }
        w.close().unwrap();
        // The las writer refuses class 12, so write it with this crate's own class patching.
        let mut c = PointCloud::load_las(&old).unwrap();
        c.reclassify(&[0, 5, 10, 15], 12);
        c.save().unwrap();
        let cloud = PointCloud::load_las(&old).unwrap();
        for i in 0..20 {
            assert_eq!(
                cloud.flags[i] & FLAG_OVERLAP != 0,
                i % 5 == 0,
                "legacy overlap at {i}"
            );
        }
    }

    #[test]
    fn identify_las_and_laz() {
        identify_round_trip("pointsmith_core_identify_a.las", 0);
        identify_round_trip("pointsmith_core_identify_b.las", 6);
        identify_round_trip("pointsmith_core_identify_c.laz", 6);
    }

    #[test]
    fn save_round_trip_legacy_format() {
        round_trip(0, 7);
    }

    #[test]
    fn save_round_trip_extended_format() {
        round_trip(6, 27);
    }

    #[test]
    fn legacy_format_rejects_large_class() {
        let src = std::env::temp_dir().join("pointsmith_core_save_big.las");
        write_las(&src, 0, 10);
        let mut cloud = PointCloud::load_las(&src).unwrap();
        cloud.reclassify(&[1], 40);
        assert!(cloud.save().is_err());
        assert_eq!(cloud.unsaved_count(), 1);
    }
}
