//! Gridding points into a surface raster: bare earth, highest points, chosen
//! classes, or height above ground.
//!
//! A cell with points gets their value directly. Cells without points can be
//! filled by linear interpolation over a Delaunay triangulation of the cells
//! that have them (so the ground continues under buildings and trees).

use delaunator::{Point, triangulate};

use crate::{FLAG_WITHHELD, PointCloud};

/// Value of cells with no data.
pub const NODATA: f32 = -9999.0;
/// Classes never used in a surface model.
pub const NOISE_CLASSES: [u8; 2] = [7, 18];
const GROUND: u8 = 2;
/// Larger grids are refused (this is already 400 MB of cells).
const MAX_CELLS: usize = 100_000_000;

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum SurfaceError {
    #[error("there are no points to build from")]
    NoPoints,
    #[error("there are no ground (class 2) points to build from")]
    NoGround,
    #[error("a {0} x {1} grid is too large; use a bigger cell size")]
    TooLarge(usize, usize),
    #[error("the cell size must be more than zero")]
    BadCell,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// Ground points only (average per cell).
    BareEarth,
    /// The highest point per cell, noise left out.
    HighestPoints,
    /// The highest point per cell among these classes.
    Classes(Box<[bool; 256]>),
    /// Highest point minus bare earth.
    HeightAboveGround,
}

/// Limit the surface to a polygon (or everything outside it) and a height range.
/// Coordinates are relative to the cloud's origin, like its positions.
#[derive(Debug, Clone)]
pub struct Area {
    pub poly: Vec<[f32; 2]>,
    pub zmin: f32,
    pub zmax: f32,
    pub invert: bool,
}

#[derive(Debug, Clone)]
pub struct Options {
    pub kind: Kind,
    /// Cell size in the file's horizontal units.
    pub cell: f64,
    /// Interpolate cells that have no points. Bare earth under height above
    /// ground is always filled.
    pub fill_gaps: bool,
    pub area: Option<Area>,
}

/// A north-up grid of values; row 0 is the northern edge.
#[derive(Debug, Clone)]
pub struct Surface {
    pub cols: usize,
    pub rows: usize,
    /// World X of the western edge.
    pub x0: f64,
    /// World Y of the northern edge.
    pub y0: f64,
    pub cell: f64,
    pub data: Vec<f32>,
}

impl Surface {
    pub fn value(&self, col: usize, row: usize) -> Option<f32> {
        let v = self.data[row * self.cols + col];
        (v != NODATA).then_some(v)
    }

    /// World coordinates of a cell's centre.
    pub fn center(&self, col: usize, row: usize) -> (f64, f64) {
        (
            self.x0 + (col as f64 + 0.5) * self.cell,
            self.y0 - (row as f64 + 0.5) * self.cell,
        )
    }
}

/// The points picked out of a cloud for one export. Gathering them is quick, so
/// the slow part ([`Job::build`]) can run on another thread.
pub struct Job {
    options: Options,
    origin: [f64; 3],
    ground: Vec<[f32; 3]>,
    top: Vec<[f32; 3]>,
}

fn inside_polygon(x: f64, y: f64, poly: &[[f32; 2]]) -> bool {
    let mut inside = false;
    let mut j = poly.len().wrapping_sub(1);
    for i in 0..poly.len() {
        let (a, b) = (poly[i].map(f64::from), poly[j].map(f64::from));
        if (a[1] > y) != (b[1] > y) && x < (b[0] - a[0]) * (y - a[1]) / (b[1] - a[1]) + a[0] {
            inside = !inside;
        }
        j = i;
    }
    inside
}

impl Job {
    pub fn new(cloud: &PointCloud, options: Options) -> Self {
        let (wants_ground, wants_top) = match options.kind {
            Kind::BareEarth => (true, false),
            Kind::HighestPoints | Kind::Classes(_) => (false, true),
            Kind::HeightAboveGround => (true, true),
        };
        // Points a few cells beyond the area still help interpolate along its edge.
        let bounds = options.area.as_ref().filter(|a| !a.invert).map(|a| {
            let margin = (options.cell * 20.0) as f32;
            a.poly
                .iter()
                .fold([f32::MAX, f32::MAX, f32::MIN, f32::MIN], |b, p| {
                    [
                        b[0].min(p[0] - margin),
                        b[1].min(p[1] - margin),
                        b[2].max(p[0] + margin),
                        b[3].max(p[1] + margin),
                    ]
                })
        });
        let (mut ground, mut top) = (Vec::new(), Vec::new());
        for ((p, &class), &flags) in cloud.positions.iter().zip(&cloud.classes).zip(&cloud.flags) {
            if flags & FLAG_WITHHELD != 0 {
                continue;
            }
            if let Some(a) = &options.area {
                // The height range applies to the inside of the box; when the box
                // is inverted, points in it are dropped and everything else kept.
                let in_range = p[2] >= a.zmin && p[2] <= a.zmax;
                if !a.invert && !in_range {
                    continue;
                }
            }
            if bounds.is_some_and(|b| p[0] < b[0] || p[1] < b[1] || p[0] > b[2] || p[1] > b[3]) {
                continue;
            }
            if wants_ground && class == GROUND {
                ground.push(*p);
            }
            let in_top = match &options.kind {
                Kind::Classes(set) => set[class as usize],
                _ => !NOISE_CLASSES.contains(&class),
            };
            if wants_top && in_top {
                top.push(*p);
            }
        }
        Self {
            options,
            origin: cloud.origin,
            ground,
            top,
        }
    }

    pub fn build(&self) -> Result<Surface, SurfaceError> {
        let o = &self.options;
        if o.cell.is_nan() || o.cell <= 0.0 {
            return Err(SurfaceError::BadCell);
        }
        match o.kind {
            Kind::BareEarth if self.ground.is_empty() => return Err(SurfaceError::NoGround),
            Kind::HeightAboveGround if self.ground.is_empty() => {
                return Err(SurfaceError::NoGround);
            }
            Kind::BareEarth => {}
            _ if self.top.is_empty() => return Err(SurfaceError::NoPoints),
            _ => {}
        }
        let frame = self.frame()?;
        let mut data = match o.kind {
            Kind::BareEarth => self.grid(&frame, &self.ground, false, o.fill_gaps),
            Kind::HighestPoints | Kind::Classes(_) => {
                self.grid(&frame, &self.top, true, o.fill_gaps)
            }
            Kind::HeightAboveGround => {
                let top = self.grid(&frame, &self.top, true, o.fill_gaps);
                let ground = self.grid(&frame, &self.ground, false, true);
                top.iter()
                    .zip(&ground)
                    .map(|(&t, &g)| {
                        if t == NODATA || g == NODATA {
                            NODATA
                        } else {
                            (t - g).max(0.0)
                        }
                    })
                    .collect()
            }
        };
        // Heights are stored relative to the origin until here.
        if o.kind != Kind::HeightAboveGround {
            let z0 = self.origin[2];
            for v in data.iter_mut().filter(|v| **v != NODATA) {
                *v = (*v as f64 + z0) as f32;
            }
        }
        self.mask(&frame, &mut data);
        if data.iter().all(|&v| v == NODATA) {
            return Err(SurfaceError::NoPoints);
        }
        Ok(Surface {
            cols: frame.cols,
            rows: frame.rows,
            x0: frame.x0,
            y0: frame.y0,
            cell: o.cell,
            data,
        })
    }

    /// The grid: aligned to multiples of the cell size, covering the points (and
    /// no more than the area box).
    fn frame(&self) -> Result<Surface, SurfaceError> {
        let o = &self.options;
        let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        for p in self.ground.iter().chain(&self.top) {
            let (x, y) = (self.origin[0] + p[0] as f64, self.origin[1] + p[1] as f64);
            b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
        }
        if let Some(a) = o.area.as_ref().filter(|a| !a.invert) {
            let mut area = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
            for p in &a.poly {
                let (x, y) = (self.origin[0] + p[0] as f64, self.origin[1] + p[1] as f64);
                area = [
                    area[0].min(x),
                    area[1].min(y),
                    area[2].max(x),
                    area[3].max(y),
                ];
            }
            b = [
                b[0].max(area[0]),
                b[1].max(area[1]),
                b[2].min(area[2]),
                b[3].min(area[3]),
            ];
            if b[0] > b[2] || b[1] > b[3] {
                return Err(SurfaceError::NoPoints);
            }
        }
        let x0 = (b[0] / o.cell).floor() * o.cell;
        let y0 = (b[3] / o.cell).ceil() * o.cell;
        let cols = (((b[2] - x0) / o.cell).ceil() as usize).max(1);
        let rows = (((y0 - b[1]) / o.cell).ceil() as usize).max(1);
        if cols.saturating_mul(rows) > MAX_CELLS {
            return Err(SurfaceError::TooLarge(cols, rows));
        }
        Ok(Surface {
            cols,
            rows,
            x0,
            y0,
            cell: o.cell,
            data: Vec::new(),
        })
    }

    /// Grid `points` (average, or highest per cell), optionally filling the gaps.
    fn grid(&self, f: &Surface, points: &[[f32; 3]], highest: bool, fill: bool) -> Vec<f32> {
        let n = f.cols * f.rows;
        // Position of each cell's value, in cell units from the grid's top left
        // (x right, y down), with the height as z.
        let mut sum = vec![[0.0f64; 3]; n];
        let mut count = vec![0u32; n];
        let (left, top) = (f.x0 - self.origin[0], f.y0 - self.origin[1]);
        for p in points {
            let u = (p[0] as f64 - left) / f.cell;
            let v = (top - p[1] as f64) / f.cell;
            // Points on the far edge belong to the last cell; others outside don't count.
            if u < 0.0 || v < 0.0 || u > f.cols as f64 || v > f.rows as f64 {
                continue;
            }
            let i = (v as usize).min(f.rows - 1) * f.cols + (u as usize).min(f.cols - 1);
            let z = p[2] as f64;
            if highest {
                if count[i] == 0 || z > sum[i][2] {
                    sum[i] = [u, v, z];
                }
                count[i] = 1;
            } else {
                sum[i] = [sum[i][0] + u, sum[i][1] + v, sum[i][2] + z];
                count[i] += 1;
            }
        }
        let mut data = vec![NODATA; n];
        let mut vertices = Vec::new();
        let mut heights = Vec::new();
        for i in 0..n {
            if count[i] == 0 {
                continue;
            }
            let k = count[i] as f64;
            let [u, v, z] = sum[i].map(|s| s / k);
            data[i] = z as f32;
            if fill {
                vertices.push(Point { x: u, y: v });
                heights.push(z);
            }
        }
        if fill && vertices.len() >= 3 {
            fill_from_triangles(&mut data, f.cols, f.rows, &vertices, &heights);
        }
        data
    }

    /// Clear the cells outside the area box (or inside it, when inverted).
    fn mask(&self, f: &Surface, data: &mut [f32]) {
        let Some(a) = &self.options.area else { return };
        for row in 0..f.rows {
            for col in 0..f.cols {
                let (x, y) = f.center(col, row);
                if inside_polygon(x - self.origin[0], y - self.origin[1], &a.poly) == a.invert {
                    data[row * f.cols + col] = NODATA;
                }
            }
        }
    }
}

/// Set each empty cell whose centre lies in a triangle by linear interpolation.
fn fill_from_triangles(data: &mut [f32], cols: usize, rows: usize, vertices: &[Point], z: &[f64]) {
    for t in triangulate(vertices).triangles.as_chunks::<3>().0 {
        let [a, b, c] = [t[0], t[1], t[2]];
        let (pa, pb, pc) = (&vertices[a], &vertices[b], &vertices[c]);
        let det = (pb.y - pc.y) * (pa.x - pc.x) + (pc.x - pb.x) * (pa.y - pc.y);
        if det.abs() < 1e-12 {
            continue;
        }
        // Cells whose centres (col + 0.5, row + 0.5) fall in the triangle's bounds.
        let span = |lo: f64, hi: f64, len: usize| {
            ((lo - 0.5).ceil().max(0.0) as usize)
                ..(((hi - 0.5).floor() + 1.0).max(0.0) as usize).min(len)
        };
        for row in span(pa.y.min(pb.y).min(pc.y), pa.y.max(pb.y).max(pc.y), rows) {
            for col in span(pa.x.min(pb.x).min(pc.x), pa.x.max(pb.x).max(pc.x), cols) {
                let i = row * cols + col;
                if data[i] != NODATA {
                    continue;
                }
                let (x, y) = (col as f64 + 0.5, row as f64 + 0.5);
                let l1 = ((pb.y - pc.y) * (x - pc.x) + (pc.x - pb.x) * (y - pc.y)) / det;
                let l2 = ((pc.y - pa.y) * (x - pc.x) + (pa.x - pc.x) * (y - pc.y)) / det;
                let l3 = 1.0 - l1 - l2;
                if l1 >= -1e-9 && l2 >= -1e-9 && l3 >= -1e-9 {
                    data[i] = (l1 * z[a] + l2 * z[b] + l3 * z[c]) as f32;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 10 x 10 sloping ground (z = 100 + x) with a hole in the middle that
    /// holds a 20-high roof, plus one noise point far above.
    fn scene() -> PointCloud {
        let (mut pos, mut class) = (Vec::new(), Vec::new());
        for y in 0..10 {
            for x in 0..10 {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                if (3..7).contains(&x) && (3..7).contains(&y) {
                    pos.push([px, py, px + 20.0]);
                    class.push(6);
                } else {
                    pos.push([px, py, px]);
                    class.push(2);
                }
            }
        }
        pos.push([1.5, 1.5, 500.0]);
        class.push(18);
        PointCloud::from_parts([1000.0, 2000.0, 100.0], pos, class)
    }

    fn options(kind: Kind) -> Options {
        Options {
            kind,
            cell: 1.0,
            fill_gaps: true,
            area: None,
        }
    }

    fn at(s: &Surface, x: f64, y: f64) -> Option<f32> {
        s.value(
            ((x - s.x0) / s.cell) as usize,
            ((s.y0 - y) / s.cell) as usize,
        )
    }

    #[test]
    fn bare_earth_continues_under_the_roof() {
        let s = Job::new(&scene(), options(Kind::BareEarth))
            .build()
            .unwrap();
        assert_eq!((s.cols, s.rows, s.x0, s.y0), (10, 10, 1000.0, 2010.0));
        for (x, y) in [(1000.5, 2000.5), (1004.5, 2005.5), (1009.5, 2009.5)] {
            let want = 100.0 + (x - 1000.0) as f32;
            assert!((at(&s, x, y).unwrap() - want).abs() < 1e-3, "{x} {y}");
        }
        let unfilled = Job::new(
            &scene(),
            Options {
                fill_gaps: false,
                ..options(Kind::BareEarth)
            },
        )
        .build()
        .unwrap();
        assert_eq!(at(&unfilled, 1004.5, 2005.5), None);
    }

    #[test]
    fn highest_points_ignore_noise_and_height_above_ground_subtracts() {
        let s = Job::new(&scene(), options(Kind::HighestPoints))
            .build()
            .unwrap();
        assert_eq!(at(&s, 1001.5, 2001.5), Some(101.5));
        assert_eq!(at(&s, 1004.5, 2005.5), Some(124.5));
        let h = Job::new(&scene(), options(Kind::HeightAboveGround))
            .build()
            .unwrap();
        assert_eq!(at(&h, 1001.5, 2001.5), Some(0.0));
        assert!((at(&h, 1004.5, 2005.5).unwrap() - 20.0).abs() < 1e-3);
    }

    #[test]
    fn chosen_classes_and_withheld_points() {
        let mut set = Box::new([false; 256]);
        set[6] = true;
        let mut cloud = scene();
        let s = Job::new(
            &cloud,
            Options {
                fill_gaps: false,
                ..options(Kind::Classes(set.clone()))
            },
        )
        .build()
        .unwrap();
        assert_eq!((s.cols, s.rows), (4, 4));
        cloud.flags.iter_mut().for_each(|f| *f = FLAG_WITHHELD);
        assert_eq!(
            Job::new(&cloud, options(Kind::Classes(set)))
                .build()
                .unwrap_err(),
            SurfaceError::NoPoints
        );
    }

    #[test]
    fn area_box_clips_inside_or_outside() {
        let area = |invert| Area {
            poly: vec![[0.0, 0.0], [5.0, 0.0], [5.0, 10.0], [0.0, 10.0]],
            zmin: -1.0,
            zmax: 100.0,
            invert,
        };
        let s = Job::new(
            &scene(),
            Options {
                area: Some(area(false)),
                ..options(Kind::BareEarth)
            },
        )
        .build()
        .unwrap();
        assert_eq!((s.cols, s.rows), (5, 10));
        let s = Job::new(
            &scene(),
            Options {
                area: Some(area(true)),
                ..options(Kind::BareEarth)
            },
        )
        .build()
        .unwrap();
        assert_eq!(at(&s, 1002.5, 2002.5), None);
        assert!(at(&s, 1007.5, 2002.5).is_some());
    }

    #[test]
    fn refuses_silly_sizes() {
        let job = Job::new(
            &scene(),
            Options {
                cell: 0.0001,
                ..options(Kind::BareEarth)
            },
        );
        assert!(matches!(job.build(), Err(SurfaceError::TooLarge(..))));
        let job = Job::new(
            &scene(),
            Options {
                cell: 0.0,
                ..options(Kind::BareEarth)
            },
        );
        assert_eq!(job.build().unwrap_err(), SurfaceError::BadCell);
    }
}
