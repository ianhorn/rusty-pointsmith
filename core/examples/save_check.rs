//! Safe save check: copies SRC into SCRATCH_DIR and does every edit and save
//! on the copy. The original is only ever read.
//!
//!   cargo run --release -p pointsmith-core --example save_check -- SRC SCRATCH_DIR

use pointsmith_core::PointCloud;
use std::path::Path;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (src, scratch) = (Path::new(&args[1]), Path::new(&args[2]));
    let name = src.file_name().unwrap();
    let work = scratch.join(name);
    assert!(work != src, "scratch dir must differ from the source dir");
    std::fs::copy(src, &work).unwrap();
    println!("working on copy {}", work.display());

    let t = Instant::now();
    let mut cloud = PointCloud::load_las(&work).unwrap();
    println!(
        "loaded {} points in {:.1}s (compressed: {})",
        cloud.len(),
        t.elapsed().as_secs_f32(),
        cloud.source_is_compressed()
    );
    let before = cloud.classes.clone();
    let idx: Vec<u32> = (0..cloud.len() as u32).step_by(1000).collect();
    let rec = cloud.reclassify(&idx, 27);
    println!(
        "changed {} of {} points to class 27",
        rec.indices.len(),
        cloud.len()
    );

    // In-place save of the COPY (COPC files refuse this by design).
    let t = Instant::now();
    match cloud.save() {
        Ok(n) => {
            println!(
                "in-place save of the copy: {n} points in {:.1}s",
                t.elapsed().as_secs_f32()
            );
            let re = PointCloud::load_las(&work).unwrap();
            assert_eq!(re.len(), cloud.len());
            assert_eq!(re.classes, cloud.classes);
            assert_eq!(re.positions, cloud.positions);
            println!("  reload OK");
        }
        Err(e) => println!("in-place save refused: {e}"),
    }

    // Save a copy as .laz and as .las.
    for ext in ["laz", "las"] {
        let dst = scratch.join(format!("converted.{ext}"));
        let t = Instant::now();
        let n = cloud.save_as(&dst).unwrap();
        println!(
            "save_as .{ext}: {n} points in {:.1}s",
            t.elapsed().as_secs_f32()
        );
        let re = PointCloud::load_las(&dst).unwrap();
        assert_eq!(re.len(), cloud.len(), "point count changed");
        assert_eq!(re.classes, cloud.classes, "classes differ after reload");
        assert_eq!(re.positions, cloud.positions, "positions changed");
        let changed = before
            .iter()
            .zip(&re.classes)
            .filter(|(a, b)| a != b)
            .count();
        println!("  reload OK: {changed} classes differ from the original, positions identical");
    }
    let _ = std::fs::remove_file(&work);
    for ext in ["laz", "las"] {
        let _ = std::fs::remove_file(scratch.join(format!("converted.{ext}")));
    }
}
