//! Dev helper: put a local image into the imagery cache under the key the app
//! will request for a given LAS tile (Tile clip mode), so the app can be run
//! without network access.
//!
//!   cargo run -p pointsmith --example seed_cache -- TILE.las URL IMAGE.png CACHE_DIR

use pointsmith_imagery::{Format, Request, Source};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let cloud = pointsmith_core::PointCloud::load_las(&a[1]).unwrap();
    let extent = pointsmith_imagery::Extent {
        min: [
            cloud.origin[0] + cloud.min[0] as f64,
            cloud.origin[1] + cloud.min[1] as f64,
        ],
        max: [
            cloud.origin[0] + cloud.max[0] as f64,
            cloud.origin[1] + cloud.max[1] as f64,
        ],
    };
    // Same rules as the app: 6473 is requested as 3089, longest side 4096 px.
    let epsg = match cloud.crs_epsg.unwrap_or(3089) {
        6473 => 3089,
        c => c,
    };
    let req = Request {
        source: Source::ArcGis { url: a[2].clone() },
        format: Format::Jpeg,
        epsg,
        extent,
        size: extent.size_for(4096),
        proj: None,
    };
    std::fs::create_dir_all(&a[4]).unwrap();
    let path = std::path::Path::new(&a[4]).join(format!("{}.img", req.cache_key()));
    if a[3] == "GRID" {
        // A test pattern: coloured gradient with a grid line every 64 px.
        let img = image::RgbaImage::from_fn(1024, 1024, |x, y| {
            if x % 64 < 3 || y % 64 < 3 {
                image::Rgba([255, 255, 255, 255])
            } else {
                image::Rgba([(x / 4) as u8, (y / 4) as u8, 160, 255])
            }
        });
        img.save_with_format(&path, image::ImageFormat::Png)
            .unwrap();
    } else {
        std::fs::copy(&a[3], &path).unwrap();
    }
    println!("seeded {}\nfor {}", path.display(), req.url());
}
