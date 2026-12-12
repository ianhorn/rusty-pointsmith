//! Fetch the same extent through ArcGIS `export` (server-side reprojection) and through
//! raw Web Mercator tiles (our reprojection), and compare them.
//!   cargo run --release -p pointsmith-imagery --example tile_compare -- OUT_DIR
use std::sync::Arc;

use pointsmith_imagery::{Cache, Extent, Format, Projection, Request, Source, fetch};

fn main() {
    let out = std::path::PathBuf::from(std::env::args().nth(1).unwrap());
    let base = "https://services.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer";
    // A generic Kentucky State Plane (ftUS) extent, 3000 ft square.
    let extent = Extent {
        min: [5200000.0, 3800000.0],
        max: [5203000.0, 3803000.0],
    };
    let proj = Arc::new(Projection::from_epsg(3089).unwrap());
    let cache = Cache::new(out.join("cache"));
    let mk = |source| Request {
        source,
        format: Format::Jpeg,
        epsg: 3089,
        extent,
        size: [768, 768],
        proj: Some(proj.clone()),
    };

    let a = fetch(&mk(Source::ArcGis { url: base.into() }), Some(&cache)).unwrap();
    let t = std::time::Instant::now();
    let b = fetch(
        &mk(Source::Xyz {
            template: format!("{base}/tile/{{z}}/{{y}}/{{x}}"),
            max_zoom: 19,
        }),
        Some(&cache),
    )
    .unwrap();
    println!(
        "tiles: {}x{} in {:.1}s, warning: {:?}",
        b.width,
        b.height,
        t.elapsed().as_secs_f32(),
        b.warning
    );
    let t = std::time::Instant::now();
    let _ = fetch(
        &mk(Source::Xyz {
            template: format!("{base}/tile/{{z}}/{{y}}/{{x}}"),
            max_zoom: 19,
        }),
        Some(&cache),
    )
    .unwrap();
    println!("tiles again (cached): {:.2}s", t.elapsed().as_secs_f32());

    // Compare after averaging 8x8 blocks, so differing sharpness does not matter.
    let block = |img: &pointsmith_imagery::Image| -> Vec<f64> {
        let n = 8usize;
        let (w, h) = (img.width as usize, img.height as usize);
        let mut v = Vec::new();
        for by in 0..h / n {
            for bx in 0..w / n {
                let mut s = 0.0;
                for y in 0..n {
                    for x in 0..n {
                        let i = ((by * n + y) * w + bx * n + x) * 4;
                        s += 0.3 * img.rgba[i] as f64
                            + 0.59 * img.rgba[i + 1] as f64
                            + 0.11 * img.rgba[i + 2] as f64;
                    }
                }
                v.push(s / (n * n) as f64);
            }
        }
        v
    };
    let (va, vb) = (block(&a), block(&b));
    let mad: f64 = va.iter().zip(&vb).map(|(x, y)| (x - y).abs()).sum::<f64>() / va.len() as f64;
    let (ma, mb) = (
        va.iter().sum::<f64>() / va.len() as f64,
        vb.iter().sum::<f64>() / vb.len() as f64,
    );
    let cov: f64 = va.iter().zip(&vb).map(|(x, y)| (x - ma) * (y - mb)).sum();
    let (sa, sb) = (
        va.iter().map(|x| (x - ma).powi(2)).sum::<f64>().sqrt(),
        vb.iter().map(|y| (y - mb).powi(2)).sum::<f64>().sqrt(),
    );
    println!(
        "mean abs difference {mad:.1} (of 255), correlation {:.3}",
        cov / (sa * sb)
    );

    // Side by side for a look.
    let (w, h) = (a.width as usize, a.height as usize);
    let mut sbs = vec![0u8; w * 2 * h * 4];
    for y in 0..h {
        sbs[y * w * 2 * 4..][..w * 4].copy_from_slice(&a.rgba[y * w * 4..][..w * 4]);
        sbs[(y * w * 2 + w) * 4..][..w * 4].copy_from_slice(&b.rgba[y * w * 4..][..w * 4]);
    }
    image::save_buffer(
        out.join("compare.png"),
        &sbs,
        (w * 2) as u32,
        h as u32,
        image::ColorType::Rgba8,
    )
    .unwrap();
}
