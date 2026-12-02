//! cargo run -p pointsmith-imagery --example fetch_demo -- URL EPSG xmin ymin xmax ymax PX OUT.png CACHE_DIR
use pointsmith_imagery::{fetch, Cache, Extent, Format, Request, Source};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let extent = Extent {
        min: [a[3].parse().unwrap(), a[4].parse().unwrap()],
        max: [a[5].parse().unwrap(), a[6].parse().unwrap()],
    };
    let px: u32 = a[7].parse().unwrap();
    let req = Request {
        source: Source::ArcGis { url: a[1].clone() },
        format: Format::Jpeg,
        epsg: a[2].parse().unwrap(),
        extent,
        size: extent.size_for(px),
        proj: None,
    };
    println!("GET {}", req.url());
    let cache = Cache::new(&a[9]);
    for pass in 1..=2 {
        let t = std::time::Instant::now();
        let cached = cache.contains(&req);
        let img = fetch(&req, Some(&cache)).unwrap();
        println!("pass {pass}: {}x{} in {:.2}s (from cache: {cached}); cache {} bytes", img.width, img.height, t.elapsed().as_secs_f32(), cache.size_bytes());
        if pass == 1 {
            image::save_buffer(&a[8], &img.rgba, img.width, img.height, image::ColorType::Rgba8).unwrap();
        }
    }
}
