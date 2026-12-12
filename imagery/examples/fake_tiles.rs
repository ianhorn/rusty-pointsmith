//! A local stand-in tile server for testing: serves a distinctly coloured PNG for every
//! /{z}/{x}/{y}.png, so the tile grid is visible. Never talks to the network.
//!   cargo run --release -p pointsmith-imagery --example fake_tiles -- PORT
use std::io::{Read, Write};
use std::net::TcpListener;

fn main() {
    let port = std::env::args().nth(1).unwrap_or_else(|| "8765".into());
    let listener = TcpListener::bind(format!("127.0.0.1:{port}")).unwrap();
    eprintln!("fake tiles on 127.0.0.1:{port}");
    for stream in listener.incoming().flatten() {
        std::thread::spawn(move || {
            let mut stream = stream;
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let path = req.split_whitespace().nth(1).unwrap_or("/");
            let nums: Vec<u32> = path
                .trim_start_matches('/')
                .trim_end_matches(".png")
                .split('/')
                .filter_map(|s| s.parse().ok())
                .collect();
            let (z, x, y) = (
                nums.first().copied().unwrap_or(0),
                nums.get(1).copied().unwrap_or(0),
                nums.get(2).copied().unwrap_or(0),
            );
            let h = (x.wrapping_mul(73856093) ^ y.wrapping_mul(19349663) ^ z.wrapping_mul(83492791))
                as u64;
            let base = [
                60 + (h % 150) as u8,
                60 + ((h >> 8) % 150) as u8,
                60 + ((h >> 16) % 150) as u8,
            ];
            let img = image::RgbaImage::from_fn(256, 256, |px, py| {
                if px < 2 || py < 2 {
                    image::Rgba([255, 255, 255, 255]) // tile edge
                } else if (px as i32 - py as i32).abs() < 2 {
                    image::Rgba([20, 20, 20, 255]) // diagonal, to show orientation
                } else {
                    image::Rgba([base[0], base[1], base[2], 255])
                }
            });
            let mut png = Vec::new();
            img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
                .unwrap();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                png.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&png);
        });
    }
}
