//! Profile sections: a slab around a plan-view centerline, projected to
//! (distance along line, elevation), plus the above/below-polyline test.

use crate::PointCloud;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Above,
    Below,
}

/// A slab defined by a plan-view centerline a->b and a half-width either side.
#[derive(Clone, Copy, Debug)]
pub struct Section {
    pub a: [f32; 2],
    pub b: [f32; 2],
    pub half_width: f32,
}

/// Points inside a section, in profile coordinates.
#[derive(Default)]
pub struct ProfileData {
    /// Index of each point in the source cloud.
    pub indices: Vec<u32>,
    /// Distance along the centerline.
    pub s: Vec<f32>,
    /// Signed lateral offset from the centerline.
    pub offset: Vec<f32>,
    pub z: Vec<f32>,
}

impl Section {
    pub fn length(&self) -> f32 {
        let (dx, dy) = (self.b[0] - self.a[0], self.b[1] - self.a[1]);
        (dx * dx + dy * dy).sqrt()
    }

    /// Collect all points inside the slab (0 <= s <= length, |offset| <= half_width).
    pub fn extract(&self, cloud: &PointCloud) -> ProfileData {
        let len = self.length();
        let mut out = ProfileData::default();
        if len < 1e-6 {
            return out;
        }
        let d = [(self.b[0] - self.a[0]) / len, (self.b[1] - self.a[1]) / len];
        for (i, p) in cloud.positions.iter().enumerate() {
            let (rx, ry) = (p[0] - self.a[0], p[1] - self.a[1]);
            let s = rx * d[0] + ry * d[1];
            if s < 0.0 || s > len {
                continue;
            }
            let off = rx * -d[1] + ry * d[0];
            if off.abs() > self.half_width {
                continue;
            }
            out.indices.push(i as u32);
            out.s.push(s);
            out.offset.push(off);
            out.z.push(p[2]);
        }
        out
    }
}

/// Interpolated elevation of a polyline (points as `[s, z]`) at `s`.
/// The polyline must be sorted by `s`. Returns `None` outside its extent.
pub fn polyline_z(poly: &[[f32; 2]], s: f32) -> Option<f32> {
    if poly.len() < 2 || s < poly[0][0] || s > poly[poly.len() - 1][0] {
        return None;
    }
    // First vertex with x >= s.
    let i = poly.partition_point(|v| v[0] < s).max(1);
    let (p0, p1) = (poly[i - 1], poly[i]);
    let dx = p1[0] - p0[0];
    if dx.abs() < 1e-9 {
        return Some(0.5 * (p0[1] + p1[1]));
    }
    Some(p0[1] + (p1[1] - p0[1]) * (s - p0[0]) / dx)
}

impl ProfileData {
    pub fn len(&self) -> usize {
        self.indices.len()
    }

    pub fn is_empty(&self) -> bool {
        self.indices.is_empty()
    }

    /// Positions (into this profile) of points on `side` of the polyline.
    /// Points outside the polyline's horizontal extent are never matched.
    /// `from` restricts matching to points currently of any of those classes;
    /// an empty list means any class.
    pub fn matching(
        &self,
        poly: &[[f32; 2]],
        side: Side,
        classes: &[u8],
        from: &[u8],
    ) -> Vec<usize> {
        let mut poly = poly.to_vec();
        poly.sort_by(|a, b| a[0].total_cmp(&b[0]));
        (0..self.len())
            .filter(|&k| {
                if !from.is_empty() && !from.contains(&classes[self.indices[k] as usize]) {
                    return false;
                }
                match polyline_z(&poly, self.s[k]) {
                    Some(lz) => match side {
                        Side::Above => self.z[k] > lz,
                        Side::Below => self.z[k] < lz,
                    },
                    None => false,
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cloud(points: &[[f32; 3]], classes: &[u8]) -> PointCloud {
        PointCloud::from_parts([0.0; 3], points.to_vec(), classes.to_vec())
    }

    #[test]
    fn slab_selects_and_projects() {
        // Line along +x from (0,0) to (10,0), half width 2.
        let c = cloud(
            &[
                [5.0, 1.0, 3.0],
                [5.0, 3.0, 3.0],
                [11.0, 0.0, 0.0],
                [2.0, -1.5, 7.0],
            ],
            &[2, 2, 2, 2],
        );
        let sec = Section {
            a: [0.0, 0.0],
            b: [10.0, 0.0],
            half_width: 2.0,
        };
        let p = sec.extract(&c);
        assert_eq!(p.indices, vec![0, 3]);
        assert_eq!(p.s, vec![5.0, 2.0]);
        assert_eq!(p.z, vec![3.0, 7.0]);
        assert!((p.offset[0] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn above_below_polyline() {
        let poly = [[0.0, 0.0], [10.0, 10.0]]; // z = s
        assert_eq!(polyline_z(&poly, 5.0), Some(5.0));
        assert_eq!(polyline_z(&poly, 11.0), None);
        let p = ProfileData {
            indices: vec![0, 1, 2, 3],
            s: vec![5.0, 5.0, 5.0, 20.0],
            offset: vec![0.0; 4],
            z: vec![8.0, 2.0, 5.0, 100.0],
        };
        let classes = [1, 1, 1, 1];
        assert_eq!(p.matching(&poly, Side::Above, &classes, &[]), vec![0]);
        assert_eq!(p.matching(&poly, Side::Below, &classes, &[]), vec![1]);
        assert!(p.matching(&poly, Side::Above, &classes, &[2]).is_empty());
        // Several classes at once: points of class 1 match, a list without 1 does not.
        assert_eq!(p.matching(&poly, Side::Above, &classes, &[2, 1]), vec![0]);
        assert!(p.matching(&poly, Side::Above, &classes, &[2, 3]).is_empty());
    }
}
