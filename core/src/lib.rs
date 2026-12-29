//! Core point-cloud types and I/O, independent of any GUI.

pub mod classes;
pub mod crs;
pub mod export;
pub mod identify;
pub mod online;
pub mod save;
pub mod section;
pub mod surface;
pub mod vpc;
pub use classes::ClassTable;
pub use identify::PointInfo;
pub use section::{ProfileData, Section, Side};

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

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

impl EditRecord {
    /// Drop the points in `removed` and renumber the ones after it, once those points have
    /// left the cloud.
    pub fn forget(&mut self, removed: &std::ops::Range<usize>) {
        let (start, end) = (removed.start as u32, removed.end as u32);
        let kept: Vec<(u32, u8)> = self
            .indices
            .iter()
            .zip(&self.old)
            .filter(|&(i, _)| !(start..end).contains(i))
            .map(|(&i, &c)| (if i >= end { i - (end - start) } else { i }, c))
            .collect();
        (self.indices, self.old) = kept.into_iter().unzip();
    }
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
    /// Each point's return intensity; empty when the file records none.
    pub intensity: Vec<u16>,
    pub min: [f32; 3],
    pub max: [f32; 3],
    /// Classes as last read from / written to disk.
    baseline: Vec<u8>,
    /// Points whose class differs from `baseline`.
    dirty: BTreeSet<u32>,
    /// The files the points came from, in the order their points are stored.
    tiles: Vec<Tile>,
    /// The `.vpc` the tiles were chosen from.
    vpc: Option<PathBuf>,
    /// EPSG code of the projected coordinate system, if the file says.
    pub crs_epsg: Option<u32>,
    /// The coordinate system as WKT text, if the file has it.
    pub crs_wkt: Option<String>,
}

/// A file whose points are `start..start + len` of the cloud.
struct Tile {
    source: save::SourceInfo,
    start: usize,
    len: usize,
    /// Its position in the `.vpc`.
    vpc_index: usize,
    /// The box around its points, relative to the cloud's origin.
    min: [f32; 3],
    max: [f32; 3],
}

impl PointCloud {
    /// Build a cloud from parts (no backing file, so it cannot be saved).
    pub fn from_parts(origin: [f64; 3], positions: Vec<[f32; 3]>, classes: Vec<u8>) -> Self {
        let (min, max) = bounds_of(&positions);
        let baseline = classes.clone();
        let flags = vec![0u8; classes.len()];
        Self {
            origin,
            positions,
            classes,
            flags,
            rgb: Vec::new(),
            intensity: Vec::new(),
            min,
            max,
            baseline,
            dirty: BTreeSet::new(),
            tiles: Vec::new(),
            vpc: None,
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

    /// True if the file carried return intensities.
    pub fn has_intensity(&self) -> bool {
        !self.intensity.is_empty()
    }

    /// The intensities that map to black and white: the 2nd and 98th percentiles, so a few
    /// very bright or dark returns do not wash out the rest.
    pub fn intensity_range(&self) -> (u16, u16) {
        if self.intensity.is_empty() {
            return (0, u16::MAX);
        }
        let mut counts = vec![0usize; 1 << 16];
        for &v in &self.intensity {
            counts[v as usize] += 1;
        }
        let n = self.intensity.len();
        let at = |rank: usize| {
            let mut seen = 0;
            let found = counts.iter().position(|&c| {
                seen += c;
                seen > rank
            });
            found.unwrap_or(0) as u16
        };
        (at(n / 50), at(n - 1 - n / 50))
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

    /// Path of the file this cloud was loaded from (and saves to): the `.vpc` if it was
    /// opened from one.
    pub fn source_path(&self) -> Option<&Path> {
        self.vpc
            .as_deref()
            .or_else(|| self.tiles.first().map(|t| t.source.path.as_path()))
    }

    /// The `.vpc` the cloud was opened from.
    pub fn vpc_path(&self) -> Option<&Path> {
        self.vpc.as_deref()
    }

    /// The file point `i` came from, and its index within that file.
    pub fn locate(&self, i: usize) -> Option<(&Path, usize)> {
        self.tiles
            .iter()
            .find(|t| (t.start..t.start + t.len).contains(&i))
            .map(|t| (t.source.path.as_path(), i - t.start))
    }

    /// The changed points of one tile, indexed within its file.
    fn edits_of(&self, tile: &Tile) -> Vec<(u32, u8)> {
        let start = tile.start as u32;
        self.dirty
            .range(start..start + tile.len as u32)
            .map(|&i| (i - start, self.classes[i as usize]))
            .collect()
    }

    fn mark_tile_saved(&mut self, start: usize, len: usize) {
        let range = start as u32..(start + len) as u32;
        let saved: Vec<u32> = self.dirty.range(range).copied().collect();
        for i in saved {
            self.baseline[i as usize] = self.classes[i as usize];
            self.dirty.remove(&i);
        }
    }

    /// Whether any source is compressed (LAZ), so saving rewrites the whole file.
    pub fn source_is_compressed(&self) -> bool {
        self.tiles.iter().any(|t| t.source.compressed())
    }

    /// Write changed classes into the source files. Returns how many points changed.
    /// LAS files are patched in place; LAZ files are decompressed and rewritten. Files
    /// without changes are not touched, and nothing is written unless every changed file
    /// can be.
    pub fn save(&mut self) -> Result<usize, Error> {
        if self.tiles.is_empty() {
            return Err(Error::Unsupported("no source file".into()));
        }
        let mut work = Vec::new();
        for t in &self.tiles {
            let edits = self.edits_of(t);
            if edits.is_empty() {
                continue;
            }
            if t.source.compressed() && t.source.is_copc() {
                return Err(Error::Unsupported(format!(
                    "{} is a COPC file; rewriting it in place would break its index. \
                     Use \"Save a copy as...\" to write a regular LAZ",
                    file_name(&t.source.path)
                )));
            }
            t.source.check_classes(&edits)?;
            work.push((t.source.clone(), t.start, t.len, edits));
        }
        let mut saved = 0;
        for (source, start, len, edits) in work {
            if source.compressed() {
                source.rewrite(&source.path, &edits)?;
            } else {
                source.patch(&source.path, &edits)?;
            }
            saved += edits.len();
            self.mark_tile_saved(start, len);
        }
        Ok(saved)
    }

    /// Write the edited cloud to `dest` and continue editing `dest`. The
    /// original is left untouched. A `.laz` destination is written as LAZ,
    /// anything else as LAS, so this also converts between the two.
    /// For a cloud from a single file; see `save_copies` for several.
    pub fn save_as(&mut self, dest: impl AsRef<Path>) -> Result<usize, Error> {
        let dest = dest.as_ref();
        let [tile] = self.tiles.as_slice() else {
            return Err(Error::Unsupported(
                "several tiles are open; save them to a folder".into(),
            ));
        };
        let edits = self.edits_of(tile);
        write_edited(&tile.source, dest, &edits)?;
        let source = save::SourceInfo::read(dest)?;
        let saved = edits.len();
        let len = self.len();
        self.tiles[0].source = source;
        self.vpc = None;
        self.mark_tile_saved(0, len);
        Ok(saved)
    }

    /// Write every loaded tile, with its edits, into `folder`, along with a `.vpc` listing
    /// them, and continue editing the copies. Nothing existing is overwritten. Returns how
    /// many points changed and the new `.vpc`.
    pub fn save_copies(&mut self, folder: &Path) -> Result<(usize, PathBuf), Error> {
        let source_vpc = self
            .vpc
            .clone()
            .ok_or_else(|| Error::Unsupported("these tiles did not come from a .vpc".into()))?;
        let names: Vec<String> = self
            .tiles
            .iter()
            .map(|t| copy_name(&t.source.path))
            .collect();
        let vpc = folder.join(file_name(&source_vpc));
        let mut taken = std::collections::HashSet::new();
        for name in &names {
            if !taken.insert(name.to_lowercase()) {
                return Err(Error::Unsupported(format!(
                    "two tiles are both called {name}"
                )));
            }
        }
        for dest in names.iter().map(|n| folder.join(n)).chain([vpc.clone()]) {
            if dest.exists() {
                return Err(Error::Unsupported(format!(
                    "{} already exists; choose an empty folder",
                    dest.display()
                )));
            }
        }
        // Check every tile before writing any.
        for t in &self.tiles {
            t.source.check_classes(&self.edits_of(t))?;
        }

        let mut written = Vec::new();
        let result = (|| -> Result<(), Error> {
            for (t, name) in self.tiles.iter().zip(&names) {
                let dest = folder.join(name);
                written.push(dest.clone());
                write_edited(&t.source, &dest, &self.edits_of(t))?;
            }
            let listed: Vec<(usize, String)> = self
                .tiles
                .iter()
                .map(|t| t.vpc_index)
                .zip(names.iter().cloned())
                .collect();
            written.push(vpc.clone());
            vpc::write_copy(&source_vpc, &vpc, &listed)
        })();
        let sources = result.and_then(|()| {
            names
                .iter()
                .map(|n| save::SourceInfo::read(&folder.join(n)))
                .collect::<Result<Vec<_>, _>>()
        });
        let sources = match sources {
            Ok(s) => s,
            Err(e) => {
                // Only files this call created.
                for path in written {
                    let _ = std::fs::remove_file(path);
                }
                return Err(e);
            }
        };
        let saved = self.dirty.len();
        let len = self.len();
        self.mark_tile_saved(0, len);
        for (i, (t, source)) in self.tiles.iter_mut().zip(sources).enumerate() {
            t.source = source;
            t.vpc_index = i;
        }
        self.vpc = Some(vpc.clone());
        Ok((saved, vpc))
    }

    /// Load a .las or .laz file.
    pub fn load_las(path: impl AsRef<Path>) -> Result<Self, Error> {
        Self::load_tiles(&[(0, path.as_ref().to_path_buf())], None)
    }

    /// Load a .las or .laz file with coordinates relative to `origin`, so that it lines up with
    /// a cloud already on screen that uses the same origin.
    pub fn load_las_at(path: impl AsRef<Path>, origin: [f64; 3]) -> Result<Self, Error> {
        Self::load_tiles(&[(0, path.as_ref().to_path_buf())], Some(origin))
    }

    /// Load tiles of the `.vpc` at `vpc` as one cloud. `tiles` are
    /// `(position in the .vpc, file)`.
    pub fn load_vpc(vpc: &Path, tiles: &[(usize, PathBuf)]) -> Result<Self, Error> {
        let mut cloud = Self::load_tiles(tiles, None)?;
        cloud.vpc = Some(vpc.to_path_buf());
        Ok(cloud)
    }

    /// The changed points of the loaded tile at `vpc_index` in the `.vpc`, or `None` if that
    /// tile is not loaded.
    pub fn loaded_tile(&self, vpc_index: usize) -> Option<usize> {
        let t = self.tiles.iter().find(|t| t.vpc_index == vpc_index)?;
        let start = t.start as u32;
        Some(self.dirty.range(start..start + t.len as u32).count())
    }

    /// Each loaded tile as `(position in the .vpc, min, max)` of its points.
    pub fn tile_bounds(&self) -> impl Iterator<Item = (usize, [f32; 3], [f32; 3])> + '_ {
        self.tiles.iter().map(|t| (t.vpc_index, t.min, t.max))
    }

    /// Load one more tile of the `.vpc`, after the points already here. Nothing changes if
    /// it cannot be loaded.
    pub fn add_tile(&mut self, vpc_index: usize, path: &Path) -> Result<(), Error> {
        let tile = Self::read_tile(self.origin, vpc_index, path)?;
        self.append_tile(tile)
    }

    /// The first half of `add_tile`: read the file, placed to line up with a cloud whose
    /// origin is `origin`. Takes no cloud, so it can run on another thread.
    pub fn read_tile(origin: [f64; 3], vpc_index: usize, path: &Path) -> Result<Self, Error> {
        Self::load_tiles(&[(vpc_index, path.to_path_buf())], Some(origin))
    }

    /// The second half of `add_tile`: take in what `read_tile` returned.
    pub fn append_tile(&mut self, mut extra: Self) -> Result<(), Error> {
        let [tile] = extra.tiles.as_slice() else {
            return Err(Error::Unsupported("expected one tile".into()));
        };
        if self.vpc.is_none()
            || extra.origin != self.origin
            || self.loaded_tile(tile.vpc_index).is_some()
        {
            return Err(Error::Unsupported("that tile cannot be added".into()));
        }
        let same = match (self.crs_epsg, extra.crs_epsg) {
            (Some(a), Some(b)) => a == b,
            (None, None) => self.crs_wkt == extra.crs_wkt,
            _ => false,
        };
        if !same {
            return Err(Error::Unsupported(format!(
                "{} is in a different coordinate system",
                file_name(&tile.source.path)
            )));
        }
        let start = self.len();
        if start + extra.len() > u32::MAX as usize {
            return Err(Error::Unsupported("too many points to open at once".into()));
        }
        if self.has_rgb() || extra.has_rgb() {
            self.rgb.resize(start, [0; 3]);
            extra.rgb.resize(extra.len(), [0; 3]);
            self.rgb.append(&mut extra.rgb);
        }
        if self.has_intensity() || extra.has_intensity() {
            self.intensity.resize(start, 0);
            extra.intensity.resize(extra.len(), 0);
            self.intensity.append(&mut extra.intensity);
        }
        self.positions.append(&mut extra.positions);
        self.classes.append(&mut extra.classes);
        self.flags.append(&mut extra.flags);
        self.baseline.append(&mut extra.baseline);
        for t in &mut extra.tiles {
            t.start += start;
        }
        self.tiles.append(&mut extra.tiles);
        (self.min, self.max) = bounds_of(&self.positions);
        Ok(())
    }

    /// Take a tile's points out of the cloud; its file is not touched. Refused for the last
    /// tile and for one with unsaved changes. Returns the point numbers that were removed,
    /// for `EditRecord::forget`.
    pub fn remove_tile(&mut self, vpc_index: usize) -> Result<std::ops::Range<usize>, Error> {
        let at = self
            .tiles
            .iter()
            .position(|t| t.vpc_index == vpc_index)
            .ok_or_else(|| Error::Unsupported("that tile is not loaded".into()))?;
        if self.tiles.len() == 1 {
            return Err(Error::Unsupported(
                "the last tile cannot be unloaded".into(),
            ));
        }
        if self.loaded_tile(vpc_index) != Some(0) {
            return Err(Error::Unsupported(
                "that tile has unsaved changes; save first".into(),
            ));
        }
        let tile = self.tiles.remove(at);
        let range = tile.start..tile.start + tile.len;
        self.positions.drain(range.clone());
        self.classes.drain(range.clone());
        self.flags.drain(range.clone());
        self.baseline.drain(range.clone());
        if self.has_rgb() {
            self.rgb.drain(range.clone());
        }
        if self.has_intensity() {
            self.intensity.drain(range.clone());
        }
        self.dirty = self
            .dirty
            .iter()
            .map(|&i| {
                if i as usize >= range.end {
                    i - tile.len as u32
                } else {
                    i
                }
            })
            .collect();
        for t in &mut self.tiles {
            if t.start > tile.start {
                t.start -= tile.len;
            }
        }
        (self.min, self.max) = bounds_of(&self.positions);
        Ok(range)
    }

    /// `origin` is given when the points must line up with a cloud already loaded.
    fn load_tiles(files: &[(usize, PathBuf)], origin: Option<[f64; 3]>) -> Result<Self, Error> {
        // The headers first: they give a common origin and must agree on the coordinate system.
        let mut min = [f64::MAX; 3];
        let mut max = [f64::MIN; 3];
        let mut total = 0u64;
        let mut crs: Option<(Option<u32>, Option<String>)> = None;
        for (_, path) in files {
            let header = las::Reader::from_path(path)
                .map_err(|e| Error::Unsupported(format!("{}: {e}", file_name(path))))?
                .header()
                .clone();
            let b = header.bounds();
            for (i, (lo, hi)) in [(b.min.x, b.max.x), (b.min.y, b.max.y), (b.min.z, b.max.z)]
                .into_iter()
                .enumerate()
            {
                min[i] = min[i].min(lo);
                max[i] = max[i].max(hi);
            }
            total += header.number_of_points();
            let this = (header_epsg(&header), header_wkt(&header));
            match &crs {
                None => crs = Some(this),
                Some(first) => {
                    let same = match (first.0, this.0) {
                        (Some(a), Some(b)) => a == b,
                        (None, None) => first.1 == this.1,
                        _ => false,
                    };
                    if !same {
                        return Err(Error::Unsupported(format!(
                            "{} is in a different coordinate system from {}",
                            file_name(path),
                            file_name(&files[0].1)
                        )));
                    }
                }
            }
        }
        if files.is_empty() {
            return Err(Error::Unsupported("no tiles chosen".into()));
        }
        if total > u32::MAX as u64 {
            return Err(Error::Unsupported("too many points to open at once".into()));
        }
        let origin = origin.unwrap_or([0.5 * (min[0] + max[0]), 0.5 * (min[1] + max[1]), min[2]]);

        let total = total as usize;
        let mut positions: Vec<[f32; 3]> = Vec::with_capacity(total);
        let mut classes: Vec<u8> = Vec::with_capacity(total);
        let mut flags: Vec<u8> = Vec::with_capacity(total);
        let mut rgb: Vec<[u8; 3]> = Vec::new();
        let mut intensity: Vec<u16> = Vec::new();
        let mut tiles = Vec::new();
        for (vpc_index, path) in files {
            let mut source = save::SourceInfo::read(path)?;
            let mut reader = las::Reader::from_path(path)?;
            source.copc = reader
                .header()
                .vlrs()
                .iter()
                .any(|v| v.user_id.eq_ignore_ascii_case("copc"));
            let data = reader.read_all()?;
            let start = positions.len();
            positions.extend(data.x().zip(data.y()).zip(data.z()).map(|((x, y), z)| {
                [
                    (x - origin[0]) as f32,
                    (y - origin[1]) as f32,
                    (z - origin[2]) as f32,
                ]
            }));
            classes.extend(data.classification());
            // Per-point flags from the class/flags byte (offset 15 in every point format).
            let extended = data.format().is_extended;
            let record_len = data.record_len();
            let bytes = data.raw_bytes();
            flags.extend(classes[start..].iter().enumerate().map(|(i, &class)| {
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
            }));
            let returns = read_intensity(&data);
            if !returns.is_empty() {
                intensity.resize(start, 0);
                intensity.extend(returns);
            }
            let colors = read_rgb(&data);
            if !colors.is_empty() {
                rgb.resize(start, [0; 3]);
                rgb.extend(colors);
            }
            let (min, max) = bounds_of(&positions[start..]);
            tiles.push(Tile {
                source,
                start,
                len: positions.len() - start,
                vpc_index: *vpc_index,
                min,
                max,
            });
        }
        if !rgb.is_empty() {
            rgb.resize(positions.len(), [0; 3]);
        }
        if !intensity.is_empty() {
            intensity.resize(positions.len(), 0);
        }

        let mut cloud = Self::from_parts(origin, positions, classes);
        cloud.flags = flags;
        cloud.rgb = rgb;
        cloud.intensity = intensity;
        cloud.tiles = tiles;
        if let Some((epsg, wkt)) = crs {
            cloud.crs_epsg = epsg;
            cloud.crs_wkt = wkt;
        }
        Ok(cloud)
    }
}

fn bounds_of(positions: &[[f32; 3]]) -> ([f32; 3], [f32; 3]) {
    let mut min = [f32::MAX; 3];
    let mut max = [f32::MIN; 3];
    for p in positions {
        for i in 0..3 {
            min[i] = min[i].min(p[i]);
            max[i] = max[i].max(p[i]);
        }
    }
    (min, max)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

/// What a copy of `path` is called. A rewritten COPC file has no index, so loses `.copc`.
fn copy_name(path: &Path) -> String {
    let name = file_name(path);
    match name.to_ascii_lowercase().strip_suffix(".copc.laz") {
        Some(stem) => format!("{}.laz", &name[..stem.len()]),
        None => name,
    }
}

/// Write `source` with `edits` to `dest`, as LAZ if `dest` ends in `.laz`.
fn write_edited(source: &save::SourceInfo, dest: &Path, edits: &[(u32, u8)]) -> Result<(), Error> {
    let dest_is_laz = dest
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("laz"));
    if source.compressed() || dest_is_laz {
        return source.rewrite(dest, edits);
    }
    if dest != source.path {
        // Copy the on-disk state, then patch the edits (relative to disk) into the copy.
        std::fs::copy(&source.path, dest)?;
    }
    if let Err(e) = source.patch(dest, edits) {
        if dest != source.path {
            let _ = std::fs::remove_file(dest);
        }
        return Err(e);
    }
    Ok(())
}

fn header_wkt(header: &las::Header) -> Option<String> {
    header.get_wkt_crs_bytes().map(|b| {
        String::from_utf8_lossy(b)
            .trim_end_matches('\0')
            .to_string()
    })
}

/// The per-point color, scaled to 8 bits. LAS stores 16 bits per channel, but many files hold
/// 8-bit values in them, so a file whose largest value fits in a byte is used as it is.
fn read_intensity(data: &las::PointData) -> Vec<u16> {
    // Intensity follows x, y and z in every point format.
    let values: Vec<u16> = data
        .raw_bytes()
        .chunks_exact(data.record_len())
        .map(|r| u16::from_le_bytes([r[12], r[13]]))
        .collect();
    // All zero means the sensor's values were never written.
    if values.iter().all(|&v| v == 0) {
        return Vec::new();
    }
    values
}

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

    /// Two LAS tiles and a `.vpc` listing them, in a fresh folder.
    fn two_tiles(test: &str) -> (std::path::PathBuf, PointCloud) {
        let dir =
            std::env::temp_dir().join(format!("pointsmith_vpc_{test}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("out")).unwrap();
        write_las(&dir.join("a.las"), 6, 100);
        write_las(&dir.join("b.las"), 6, 50);
        let vpc = dir.join("t.vpc");
        std::fs::write(
            &vpc,
            r#"{"type":"FeatureCollection","features":[
                {"id":"a","assets":{"data":{"href":"./a.las"}},"properties":{"pc:count":100}},
                {"id":"b","assets":{"data":{"href":"./b.las"}},"properties":{"pc:count":50}},
                {"id":"w","assets":{"data":{"href":"https://host/w.laz"}},"properties":{}}]}"#,
        )
        .unwrap();
        let listed = vpc::read(&vpc).unwrap();
        assert_eq!(listed.len(), 3);
        assert_eq!(listed[0].count, Some(100));
        assert!(listed[0].problem.is_none() && listed[2].problem.is_some());
        let chosen: Vec<_> = listed[..2]
            .iter()
            .enumerate()
            .map(|(i, t)| (i, t.path.clone()))
            .collect();
        let cloud = PointCloud::load_vpc(&vpc, &chosen).unwrap();
        (dir, cloud)
    }

    #[test]
    fn saving_changes_only_the_tiles_that_were_edited() {
        let (dir, mut cloud) = two_tiles("save");
        assert_eq!(cloud.len(), 150);
        assert_eq!(cloud.locate(103).unwrap().1, 3);
        assert_eq!(cloud.point_info(103).unwrap().x, 1003.0);
        let a = std::fs::read(dir.join("a.las")).unwrap();
        cloud.reclassify(&[103, 149], 9);
        assert_eq!(cloud.save().unwrap(), 2);
        assert_eq!(cloud.unsaved_count(), 0);
        assert_eq!(std::fs::read(dir.join("a.las")).unwrap(), a);
        let b = PointCloud::load_las(dir.join("b.las")).unwrap();
        assert_eq!((b.classes[3], b.classes[49], b.classes[4]), (9, 9, 2));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn intensity_is_stretched_between_percentiles() {
        let mut cloud = PointCloud::from_parts([0.0; 3], vec![[0.0; 3]; 1000], vec![0; 1000]);
        assert!(!cloud.has_intensity());
        cloud.intensity = (0..1000).map(|i| 1000 + i as u16).collect();
        // One glint and one dropout do not move the ends.
        cloud.intensity[0] = 0;
        cloud.intensity[999] = 60000;
        assert_eq!(cloud.intensity_range(), (1020, 1979));
    }

    #[test]
    fn tiles_can_be_unloaded_and_loaded_again() {
        let (dir, mut cloud) = two_tiles("unload");
        let mut rec = cloud.reclassify(&[1, 103], 9);
        // Edited tiles stay loaded.
        assert!(cloud.remove_tile(0).is_err());
        cloud.save().unwrap();

        let removed = cloud.remove_tile(0).unwrap();
        assert_eq!(removed, 0..100);
        assert_eq!((cloud.len(), cloud.loaded_tile(0)), (50, None));
        assert!(cloud.remove_tile(1).is_err());
        rec.forget(&removed);
        assert_eq!((rec.indices.as_slice(), rec.old.len()), (&[3u32][..], 1));
        cloud.undo(&rec);
        assert_eq!(cloud.loaded_tile(1), Some(1));

        cloud.add_tile(0, &dir.join("a.las")).unwrap();
        for (vpc_index, min, max) in cloud.tile_bounds() {
            let first = if vpc_index == 0 { 50 } else { 0 };
            let len = if vpc_index == 0 { 100 } else { 50 };
            assert_eq!((min, max), bounds_of(&cloud.positions[first..first + len]));
        }
        assert!(cloud.add_tile(0, &dir.join("a.las")).is_err());
        assert_eq!(cloud.len(), 150);
        assert_eq!(cloud.locate(51).unwrap().1, 1);
        assert_eq!(cloud.point_info(51).unwrap().x, 1001.0);
        assert_eq!(cloud.classes[51], 9);
        assert_eq!(cloud.save().unwrap(), 1);
        let b = PointCloud::load_las(dir.join("b.las")).unwrap();
        assert_eq!(b.classes[3], 6);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn copies_leave_the_originals_and_never_overwrite() {
        let (dir, mut cloud) = two_tiles("copies");
        let before = [
            std::fs::read(dir.join("a.las")).unwrap(),
            std::fs::read(dir.join("b.las")).unwrap(),
        ];
        cloud.reclassify(&[1, 101], 9);
        // Into the folder of the originals: refused.
        assert!(cloud.save_copies(&dir).is_err());
        assert_eq!(cloud.unsaved_count(), 2);

        let (saved, vpc) = cloud.save_copies(&dir.join("out")).unwrap();
        assert_eq!(saved, 2);
        assert_eq!(cloud.source_path(), Some(vpc.as_path()));
        assert_eq!(std::fs::read(dir.join("a.las")).unwrap(), before[0]);
        assert_eq!(std::fs::read(dir.join("b.las")).unwrap(), before[1]);
        let listed = vpc::read(&vpc).unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[1].path, dir.join("out").join("b.las"));
        assert_eq!(PointCloud::load_las(&listed[1].path).unwrap().classes[1], 9);
        // Later saves go to the copies.
        cloud.reclassify(&[2], 9);
        assert_eq!(cloud.save().unwrap(), 1);
        assert_eq!(std::fs::read(dir.join("a.las")).unwrap(), before[0]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn copies_of_copc_files_drop_the_copc_name() {
        assert_eq!(copy_name(Path::new("/x/N1.copc.laz")), "N1.laz");
        assert_eq!(copy_name(Path::new("/x/N1.COPC.LAZ")), "N1.laz");
        assert_eq!(copy_name(Path::new("/x/N1.las")), "N1.las");
    }
}
