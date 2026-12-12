//! Fetch a window of a GeoTIFF the way the app does, and save it as a PNG (read only).
//!   cargo run --release -p pointsmith-imagery --example geotiff_demo -- FILE.tif xmin ymin xmax ymax PX OUT.png
use std::sync::Arc;

use pointsmith_imagery::{Extent, Format, Projection, Request, Source, fetch};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let extent = Extent {
        min: [a[2].parse().unwrap(), a[3].parse().unwrap()],
        max: [a[4].parse().unwrap(), a[5].parse().unwrap()],
    };
    let req = Request {
        source: Source::GeoTiff { path: a[1].clone() },
        format: Format::Jpeg,
        epsg: 3089,
        extent,
        size: extent.size_for(a[6].parse().unwrap()),
        proj: Some(Arc::new(Projection::from_epsg(3089).unwrap())),
    };
    let t = std::time::Instant::now();
    let cache = a.get(8).map(pointsmith_imagery::Cache::new);
    match fetch(&req, cache.as_ref()) {
        Ok(img) => {
            println!(
                "{}x{} px in {:.2}s",
                img.width,
                img.height,
                t.elapsed().as_secs_f32()
            );
            let opaque = img.rgba.chunks(4).filter(|p| p[3] > 0).count();
            println!(
                "{:.1}% of pixels have data",
                100.0 * opaque as f64 / (img.width * img.height) as f64
            );
            image::save_buffer(
                &a[7],
                &img.rgba,
                img.width,
                img.height,
                image::ColorType::Rgba8,
            )
            .unwrap();
        }
        Err(e) => println!("error: {e}"),
    }
}
