fn main() {
    let path = std::env::args().nth(1).expect("path");
    let c = pointsmith_core::PointCloud::load_las(&path).unwrap();
    let mut h = [0usize; 256];
    for &k in &c.classes {
        h[k as usize] += 1;
    }
    println!(
        "{} points, EPSG {:?}, origin {:?}",
        c.len(),
        c.crs_epsg,
        c.origin
    );
    for (k, n) in h.iter().enumerate().filter(|(_, n)| **n > 0) {
        println!("class {k}: {n}");
    }
}
