//! Writing classification edits back to a LAS file by patching just the
//! class byte of each changed point. Nothing else in the file is touched,
//! so the header, VLRs, coordinates and all other attributes stay identical.

use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::Error;

/// Where the points live in the source file.
#[derive(Clone, Debug)]
pub struct SourceInfo {
    pub path: PathBuf,
    data_offset: u64,
    record_len: u64,
    /// LAS 1.4 point formats 6-10: class is a full byte at record offset 16.
    /// Legacy formats 0-5: low 5 bits of the byte at offset 15.
    extended: bool,
    compressed: bool,
    point_count: u64,
    pub(crate) copc: bool,
}

impl SourceInfo {
    pub fn read(path: &Path) -> Result<Self, Error> {
        let mut h = [0u8; 375];
        let mut f = File::open(path)?;
        let n = f.read(&mut h)?;
        if n < 227 || &h[0..4] != b"LASF" {
            return Err(Error::Unsupported("not a LAS file".into()));
        }
        let (major, minor) = (h[24], h[25]);
        let data_offset = u32::from_le_bytes(h[96..100].try_into().unwrap()) as u64;
        let format = h[104] & 0x3F;
        let compressed = h[104] & 0x80 != 0;
        let record_len = u16::from_le_bytes(h[105..107].try_into().unwrap()) as u64;
        let point_count = if major == 1 && minor >= 4 && n >= 375 {
            u64::from_le_bytes(h[247..255].try_into().unwrap())
        } else {
            u32::from_le_bytes(h[107..111].try_into().unwrap()) as u64
        };
        let extended = format >= 6;
        if record_len < if extended { 17 } else { 16 } {
            return Err(Error::Unsupported(format!(
                "unexpected record length {record_len}"
            )));
        }
        Ok(Self {
            path: path.to_path_buf(),
            data_offset,
            record_len,
            extended,
            compressed,
            point_count,
            copc: false,
        })
    }

    /// Highest class number this point format can store.
    pub fn max_class(&self) -> u8 {
        if self.extended { 255 } else { 31 }
    }

    pub fn compressed(&self) -> bool {
        self.compressed
    }

    /// True for COPC files (LAZ with a cloud-optimized octree index).
    pub fn is_copc(&self) -> bool {
        self.copc
    }

    pub(crate) fn check_classes(&self, edits: &[(u32, u8)]) -> Result<(), Error> {
        if let Some(&(_, c)) = edits.iter().find(|(_, c)| *c > self.max_class()) {
            return Err(Error::Unsupported(format!(
                "class {c} cannot be stored in this LAS point format (maximum {})",
                self.max_class()
            )));
        }
        Ok(())
    }

    /// Write each `(point index, class)` into point records laid out from `base`.
    fn apply_edits(&self, buf: &mut [u8], base: u64, record_len: u64, edits: &[(u32, u8)]) {
        let class_off = if self.extended { 16 } else { 15 };
        for &(i, c) in edits {
            let pos = (base + i as u64 * record_len + class_off) as usize;
            buf[pos] = if self.extended {
                c
            } else {
                (buf[pos] & 0xE0) | (c & 0x1F)
            };
        }
    }

    /// Patch `(point index, class)` pairs into `path`, which must have the
    /// same layout as this source (the file itself, or a byte copy of it).
    /// Uncompressed LAS only.
    pub fn patch(&self, path: &Path, edits: &[(u32, u8)]) -> Result<(), Error> {
        if self.compressed {
            return Err(Error::Unsupported(
                "compressed files must be rewritten, not patched".into(),
            ));
        }
        self.check_classes(edits)?;
        if edits.is_empty() {
            return Ok(());
        }
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        // SAFETY: the file is only modified by this process for the duration of the patch.
        let mut map = unsafe { memmap2::MmapMut::map_mut(&file)? };
        let end = self.data_offset + self.point_count * self.record_len;
        if (map.len() as u64) < end {
            return Err(Error::Unsupported(
                "file is shorter than its header says".into(),
            ));
        }
        self.apply_edits(&mut map, self.data_offset, self.record_len, edits);
        map.flush()?;
        Ok(())
    }

    /// Read the whole source, apply the edits, and write it to `dest`, as LAZ
    /// if `dest` ends in `.laz` and as LAS otherwise. The write goes to a
    /// temporary file first and replaces `dest` only once it has succeeded.
    /// COPC index records are dropped, since they would be stale.
    pub fn rewrite(&self, dest: &Path, edits: &[(u32, u8)]) -> Result<(), Error> {
        self.check_classes(edits)?;
        let mut reader = las::Reader::from_path(&self.path)?;
        let mut builder = las::Builder::from(reader.header().clone());
        // Drop records that describe the *old* encoding: the COPC index, and the
        // LASzip record (the writer makes a fresh one; COPC's variable-size
        // chunks would otherwise be carried over and crash the encoder).
        let stale = |v: &las::Vlr| {
            v.user_id.eq_ignore_ascii_case("copc")
                || v.user_id.eq_ignore_ascii_case("laszip encoded")
        };
        builder.vlrs.retain(|v| !stale(v));
        builder.evlrs.retain(|v| !stale(v));
        let header = builder.into_header()?;

        let mut data = reader.read_all()?;
        let n = data.len();
        let record_len = data.record_len() as u64;
        self.apply_edits(data.resize_for(n), 0, record_len, edits);

        let ext = dest
            .extension()
            .map_or("las".to_string(), |e| e.to_string_lossy().into_owned());
        let stem = dest
            .file_stem()
            .map_or("out".to_string(), |s| s.to_string_lossy().into_owned());
        let tmp = dest.with_file_name(format!("{stem}.saving.{ext}"));
        let written = (|| -> Result<(), Error> {
            let mut w = las::Writer::from_path(&tmp, header)?;
            w.write_points(&data)?;
            w.close()?;
            Ok(())
        })();
        match written {
            Ok(()) => {
                std::fs::rename(&tmp, dest)?;
                Ok(())
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                Err(e)
            }
        }
    }
}
