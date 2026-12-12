//! Reading a remote file through HTTP range requests, so a cloud-optimized GeoTIFF
//! can be streamed: only the parts that are looked at are downloaded. Downloaded
//! blocks are kept in memory for the session and, when a cache folder is given,
//! also on disk, so later sessions (even offline) reuse them.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::{Cache, Error, fnv_hex};

/// Size of one downloaded block.
pub(crate) const BLOCK: u64 = 256 * 1024;
/// Blocks kept in memory (256 MB).
const MAX_MEM_BLOCKS: usize = 1024;
const PREFETCH_WORKERS: usize = 8;

#[derive(Default)]
struct Mem {
    map: HashMap<u64, Arc<Vec<u8>>>,
    order: VecDeque<u64>,
}

/// One remote file, shared by every reader of it in this process.
pub(crate) struct Shared {
    url: String,
    key: String,
    len: u64,
    disk: Option<PathBuf>,
    mem: Mutex<Mem>,
}

fn registry() -> &'static Mutex<HashMap<String, Arc<Shared>>> {
    static R: OnceLock<Mutex<HashMap<String, Arc<Shared>>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// One `Range` request. Returns the bytes and the file's total length.
fn http_range(url: &str, start: u64, end: u64) -> Result<(Vec<u8>, u64), Error> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(60)))
        .http_status_as_error(false)
        .build()
        .into();
    let mut resp = agent
        .get(url)
        .header("User-Agent", "lidar-editor")
        .header("Range", &format!("bytes={start}-{end}"))
        .call()
        .map_err(|e| Error::Http(e.to_string()))?;
    let status = resp.status().as_u16();
    if status == 200 {
        return Err(Error::Service(
            "this server does not support range requests, so the file cannot be streamed".into(),
        ));
    }
    if status != 206 {
        return Err(Error::Service(format!(
            "server returned HTTP {status} for {url}"
        )));
    }
    let total = resp
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit('/').next())
        .and_then(|t| t.trim().parse::<u64>().ok())
        .ok_or_else(|| Error::Service("the server did not say how large the file is".into()))?;
    let body = resp
        .body_mut()
        .with_config()
        .limit(BLOCK * 4)
        .read_to_vec()
        .map_err(|e| Error::Http(e.to_string()))?;
    Ok((body, total))
}

impl Shared {
    /// Open (or reuse) a remote file. With `cache`, blocks are also stored on disk.
    pub(crate) fn open(url: &str, cache: Option<&Cache>) -> Result<Arc<Shared>, Error> {
        let disk = cache.map(|c| c.dir.clone());
        let reg_key = format!(
            "{url}|{}",
            disk.as_ref()
                .map_or(String::new(), |d| d.display().to_string())
        );
        if let Some(s) = registry().lock().unwrap().get(&reg_key) {
            return Ok(s.clone());
        }
        let key = fnv_hex(url);
        let meta = disk.as_ref().map(|d| d.join(format!("{key}.meta")));
        let cached_len = meta
            .as_ref()
            .and_then(|m| std::fs::read_to_string(m).ok())
            .and_then(|t| t.trim().parse::<u64>().ok());
        let (len, first) = match cached_len {
            Some(l) => (l, None),
            None => {
                let (bytes, total) = http_range(url, 0, BLOCK - 1)?;
                if let Some(m) = &meta {
                    if let Some(dir) = m.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    let _ = std::fs::write(m, total.to_string());
                }
                (total, Some(bytes))
            }
        };
        let shared = Arc::new(Shared {
            url: url.to_string(),
            key,
            len,
            disk,
            mem: Mutex::new(Mem::default()),
        });
        if let Some(bytes) = first {
            shared.store(0, bytes);
        }
        registry().lock().unwrap().insert(reg_key, shared.clone());
        Ok(shared)
    }

    pub(crate) fn len(&self) -> u64 {
        self.len
    }

    fn block_path(&self, idx: u64) -> Option<PathBuf> {
        self.disk
            .as_ref()
            .map(|d| d.join(format!("{}_{idx}.blk", self.key)))
    }

    fn expected_len(&self, idx: u64) -> u64 {
        (self.len - idx * BLOCK).min(BLOCK)
    }

    /// Keep a downloaded block in memory and on disk.
    fn store(&self, idx: u64, bytes: Vec<u8>) -> Arc<Vec<u8>> {
        if let Some(p) = self.block_path(idx) {
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let tmp = p.with_extension("part");
            if std::fs::write(&tmp, &bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &p);
            }
        }
        let block = Arc::new(bytes);
        let mut mem = self.mem.lock().unwrap();
        if mem.map.insert(idx, block.clone()).is_none() {
            mem.order.push_back(idx);
        }
        while mem.order.len() > MAX_MEM_BLOCKS {
            if let Some(old) = mem.order.pop_front() {
                mem.map.remove(&old);
            }
        }
        block
    }

    /// One block: from memory, else disk, else the network.
    pub(crate) fn block(&self, idx: u64) -> Result<Arc<Vec<u8>>, Error> {
        if let Some(b) = self.mem.lock().unwrap().map.get(&idx) {
            return Ok(b.clone());
        }
        let want = self.expected_len(idx);
        if let Some(p) = self.block_path(idx) {
            if let Ok(bytes) = std::fs::read(&p) {
                if bytes.len() as u64 == want {
                    let mut mem = self.mem.lock().unwrap();
                    let b = Arc::new(bytes);
                    if mem.map.insert(idx, b.clone()).is_none() {
                        mem.order.push_back(idx);
                    }
                    return Ok(b);
                }
            }
        }
        let start = idx * BLOCK;
        let (bytes, total) = http_range(&self.url, start, start + want - 1)?;
        if total != self.len || bytes.len() as u64 != want {
            return Err(Error::Service(
                "the remote file changed while it was being read".into(),
            ));
        }
        Ok(self.store(idx, bytes))
    }

    /// Fetch many blocks at once (in parallel), so a window needing dozens of tiles
    /// does not pay one round trip after another. Errors surface later, on read.
    pub(crate) fn prefetch(&self, blocks: &[u64]) {
        let mut todo: Vec<u64> = blocks
            .iter()
            .copied()
            .filter(|&b| b * BLOCK < self.len)
            .collect();
        todo.sort_unstable();
        todo.dedup();
        todo.retain(|b| !self.mem.lock().unwrap().map.contains_key(b));
        if todo.is_empty() {
            return;
        }
        let next = Mutex::new(0usize);
        std::thread::scope(|s| {
            for _ in 0..PREFETCH_WORKERS.min(todo.len()) {
                s.spawn(|| {
                    loop {
                        let k = {
                            let mut n = next.lock().unwrap();
                            let k = *n;
                            *n += 1;
                            k
                        };
                        let Some(&idx) = todo.get(k) else { break };
                        let _ = self.block(idx);
                    }
                });
            }
        });
    }
}

/// A `Read + Seek` view of a remote file.
pub(crate) struct RangeReader {
    shared: Arc<Shared>,
    pos: u64,
}

impl RangeReader {
    pub(crate) fn new(shared: Arc<Shared>) -> Self {
        Self { shared, pos: 0 }
    }
}

impl Read for RangeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.shared.len() || buf.is_empty() {
            return Ok(0);
        }
        let idx = self.pos / BLOCK;
        let block = self.shared.block(idx).map_err(io::Error::other)?;
        let off = (self.pos - idx * BLOCK) as usize;
        let n = buf.len().min(block.len().saturating_sub(off));
        buf[..n].copy_from_slice(&block[off..off + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for RangeReader {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let target = match from {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::End(d) => self.shared.len().checked_add_signed(d),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        };
        match target {
            Some(p) => {
                self.pos = p;
                Ok(p)
            }
            None => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before the start of the file",
            )),
        }
    }
}

#[cfg(test)]
pub(crate) mod test_server {
    //! A tiny HTTP server for tests that supports `Range` and counts requests.
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub struct Server {
        pub url: String,
        pub requests: Arc<AtomicUsize>,
        pub bytes_sent: Arc<AtomicUsize>,
    }

    pub fn serve(data: Vec<u8>, ranges: bool) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (requests, bytes_sent) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let (rq, bs) = (requests.clone(), bytes_sent.clone());
        let data = Arc::new(data);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (data, rq, bs) = (data.clone(), rq.clone(), bs.clone());
                std::thread::spawn(move || {
                    let mut stream = stream;
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    rq.fetch_add(1, Ordering::SeqCst);
                    let range = req.lines().find_map(|l| {
                        let l = l.to_ascii_lowercase();
                        l.strip_prefix("range: bytes=")
                            .map(|r| r.trim().to_string())
                    });
                    let (status, body, extra) = match (ranges, range) {
                        (true, Some(r)) => {
                            let mut it = r.split('-');
                            let s: usize = it.next().unwrap().parse().unwrap();
                            let e: usize = it.next().unwrap().parse().unwrap();
                            let e = e.min(data.len() - 1);
                            (
                                "206 Partial Content",
                                data[s..=e].to_vec(),
                                format!("Content-Range: bytes {s}-{e}/{}\r\n", data.len()),
                            )
                        }
                        _ => ("200 OK", data.to_vec(), String::new()),
                    };
                    bs.fetch_add(body.len(), Ordering::SeqCst);
                    let head = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&body);
                });
            }
        });
        Server {
            url: format!("http://127.0.0.1:{port}/file.bin"),
            requests,
            bytes_sent,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    fn data(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 7 % 251) as u8).collect()
    }

    #[test]
    fn reads_and_seeks_across_blocks_and_reuses_them() {
        let bytes = data(BLOCK as usize * 3 + 1234);
        let srv = test_server::serve(bytes.clone(), true);
        let shared = Shared::open(&srv.url, None).unwrap();
        assert_eq!(shared.len(), bytes.len() as u64);
        let mut r = RangeReader::new(shared);
        // A read that straddles the first block boundary.
        r.seek(SeekFrom::Start(BLOCK - 10)).unwrap();
        let mut buf = vec![0u8; 100];
        r.read_exact(&mut buf).unwrap();
        assert_eq!(buf, &bytes[BLOCK as usize - 10..BLOCK as usize + 90]);
        // The last, short block, read from the end.
        r.seek(SeekFrom::End(-50)).unwrap();
        let mut tail = Vec::new();
        r.read_to_end(&mut tail).unwrap();
        assert_eq!(tail, &bytes[bytes.len() - 50..]);
        // Reading the same places again costs no more requests.
        let before = srv.requests.load(Ordering::SeqCst);
        r.seek(SeekFrom::Start(BLOCK - 10)).unwrap();
        r.read_exact(&mut buf).unwrap();
        assert_eq!(srv.requests.load(Ordering::SeqCst), before);
        // Only the blocks that were touched were downloaded.
        assert!(srv.bytes_sent.load(Ordering::SeqCst) < bytes.len());
    }

    #[test]
    fn a_server_without_range_support_is_refused() {
        let srv = test_server::serve(data(1000), false);
        let err = Shared::open(&srv.url, None).err().expect("should fail");
        assert!(err.to_string().contains("range requests"), "{err}");
    }

    #[test]
    fn disk_cache_serves_later_sessions_without_the_network() {
        let bytes = data(BLOCK as usize * 2 + 77);
        let dir = std::env::temp_dir().join("lidar_rangeio_cache_test");
        let _ = std::fs::remove_dir_all(&dir);
        let cache = Cache::new(&dir);
        {
            let srv = test_server::serve(bytes.clone(), true);
            let shared = Shared::open(&srv.url, Some(&cache)).unwrap();
            let mut r = RangeReader::new(shared);
            let mut all = Vec::new();
            r.read_to_end(&mut all).unwrap();
            assert_eq!(all, bytes);
            // The server (and this process's memory cache) go away.
            let url = srv.url.clone();
            registry()
                .lock()
                .unwrap()
                .retain(|k, _| !k.starts_with(&url));
            // Keep the URL for the second part by leaking it into the dir name.
            std::fs::write(dir.join("url.txt"), url).unwrap();
        }
        // A new session: the server is gone, but the blocks are on disk.
        let url = std::fs::read_to_string(dir.join("url.txt")).unwrap();
        let shared = Shared::open(&url, Some(&cache)).unwrap();
        let mut r = RangeReader::new(shared);
        let mut all = Vec::new();
        r.read_to_end(&mut all).unwrap();
        assert_eq!(all, bytes);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
