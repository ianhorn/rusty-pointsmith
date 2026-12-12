//! Serve one file over local HTTP with Range support, for testing streaming (read only).
//! It writes the total bytes sent so far to SERVED_LOG after every request.
//!   cargo run --release -p pointsmith-imagery --example serve_file -- FILE PORT SERVED_LOG
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let (path, port, log) = (a[1].clone(), a[2].clone(), a[3].clone());
    let len = std::fs::metadata(&path).unwrap().len();
    let sent = Arc::new(AtomicU64::new(0));
    let requests = Arc::new(AtomicU64::new(0));
    let listener = TcpListener::bind(format!("127.0.0.1:{port}")).unwrap();
    eprintln!("serving {path} ({len} bytes) on 127.0.0.1:{port}");
    for stream in listener.incoming().flatten() {
        let (path, log, sent, requests) =
            (path.clone(), log.clone(), sent.clone(), requests.clone());
        std::thread::spawn(move || {
            let mut stream = stream;
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let range = req.lines().find_map(|l| {
                l.to_ascii_lowercase()
                    .strip_prefix("range: bytes=")
                    .map(|r| r.trim().to_string())
            });
            let Some(r) = range else {
                let _ = stream.write_all(
                    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                return;
            };
            let mut it = r.split('-');
            let s: u64 = it.next().unwrap().parse().unwrap();
            let e: u64 = it.next().unwrap().parse::<u64>().unwrap().min(len - 1);
            let mut f = File::open(&path).unwrap();
            f.seek(SeekFrom::Start(s)).unwrap();
            let mut body = vec![0u8; (e - s + 1) as usize];
            f.read_exact(&mut body).unwrap();
            let head = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {s}-{e}/{len}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
            let total = sent.fetch_add(body.len() as u64, Ordering::SeqCst) + body.len() as u64;
            let n = requests.fetch_add(1, Ordering::SeqCst) + 1;
            let _ = std::fs::write(&log, format!("{total} bytes in {n} requests\n"));
        });
    }
}
