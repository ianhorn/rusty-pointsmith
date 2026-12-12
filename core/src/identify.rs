//! Reading the full record of one point from the source file, for the Identify tool.
//! Only positions and classes are kept in memory, so the rest is read on demand.

use crate::{Error, PointCloud};

/// Every attribute of one point as stored in the file.
#[derive(Clone, Debug)]
pub struct PointInfo {
    pub index: usize,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// The class stored in the file (the in-memory class may have been edited since).
    pub class_on_disk: u8,
    pub intensity: u16,
    pub return_number: u8,
    pub number_of_returns: u8,
    pub scan_angle: f32,
    pub scan_direction_right: bool,
    pub edge_of_flight_line: bool,
    pub user_data: u8,
    pub point_source_id: u16,
    pub gps_time: Option<f64>,
    pub rgb: Option<[u16; 3]>,
    pub nir: Option<u16>,
    pub synthetic: bool,
    pub key_point: bool,
    pub withheld: bool,
    pub overlap: bool,
    pub scanner_channel: u8,
}

impl PointCloud {
    /// Read point `index` from the source file (LAS or LAZ).
    pub fn point_info(&self, index: usize) -> Result<PointInfo, Error> {
        let path = self
            .source_path()
            .ok_or_else(|| Error::Unsupported("this cloud has no source file".into()))?
            .to_path_buf();
        if index >= self.len() {
            return Err(Error::Unsupported(format!("point {index} is out of range")));
        }
        let mut reader = las::Reader::from_path(path)?;
        reader.seek(index as u64)?;
        let data = reader.read_points(1)?;
        let p = data
            .points()
            .next()
            .ok_or_else(|| Error::Unsupported("the file ended before that point".into()))??;
        Ok(PointInfo {
            index,
            x: p.x,
            y: p.y,
            z: p.z,
            class_on_disk: u8::from(p.classification),
            intensity: p.intensity,
            return_number: p.return_number,
            number_of_returns: p.number_of_returns,
            scan_angle: p.scan_angle,
            scan_direction_right: matches!(
                p.scan_direction,
                las::point::ScanDirection::LeftToRight
            ),
            edge_of_flight_line: p.is_edge_of_flight_line,
            user_data: p.user_data,
            point_source_id: p.point_source_id,
            gps_time: p.gps_time,
            rgb: p.color.map(|c| [c.red, c.green, c.blue]),
            nir: p.nir,
            synthetic: p.is_synthetic,
            key_point: p.is_key_point,
            withheld: p.is_withheld,
            overlap: p.is_overlap,
            scanner_channel: p.scanner_channel,
        })
    }
}
