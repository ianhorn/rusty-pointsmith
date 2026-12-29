//! Try the online reader: `cargo run --release -p pointsmith-core --example online_clip -- URL OUT.laz`
//! fetches a small square around the middle of the file at coarse detail.
use std::sync::atomic::AtomicBool;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (url, out) = (&args[1], std::path::Path::new(&args[2]));
    let mut file = pointsmith_core::online::OnlineFile::open(url).expect("open");
    let info = file.info().clone();
    println!(
        "{} points, format {}, spacing {:.2}, bounds {:?} to {:?}, crs: {}",
        info.points,
        info.point_format,
        info.spacing,
        info.min,
        info.max,
        info.crs_wkt
            .as_deref()
            .map_or("none", |w| &w[..w.len().min(40)])
    );
    let (cx, cy) = (
        0.5 * (info.min[0] + info.max[0]),
        0.5 * (info.min[1] + info.max[1]),
    );
    let half = 0.05 * (info.max[0] - info.min[0]);
    let area = [cx - half, cy - half, cx + half, cy + half];
    let est = file.estimate(area, None).expect("estimate");
    println!("area {area:?}: up to {est} points");
    let n = file
        .fetch_clip(area, None, out, &AtomicBool::new(false))
        .expect("fetch");
    println!("wrote {n} points to {}", out.display());
}
