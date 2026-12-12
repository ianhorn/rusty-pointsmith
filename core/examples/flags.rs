//! Print a LAS file's point format, class counts, and flag counts (read only).
//!   cargo run --release -p pointsmith-core --example flags -- FILE.las
use std::fs::File;

fn main() {
    let path = std::env::args().nth(1).expect("path");
    let file = File::open(&path).unwrap();
    // SAFETY: read-only map of a file this process does not modify.
    let map = unsafe { memmap2::Mmap::map(&file).unwrap() };
    let h = &map[..375.min(map.len())];
    let (major, minor) = (h[24], h[25]);
    let offset = u32::from_le_bytes(h[96..100].try_into().unwrap()) as usize;
    let format = h[104] & 0x3F;
    let rec = u16::from_le_bytes(h[105..107].try_into().unwrap()) as usize;
    let count = if major == 1 && minor >= 4 {
        u64::from_le_bytes(h[247..255].try_into().unwrap()) as usize
    } else {
        u32::from_le_bytes(h[107..111].try_into().unwrap()) as usize
    };
    println!(
        "LAS {major}.{minor}, point format {format}, record {rec} bytes, {count} points, data at {offset}"
    );
    let extended = format >= 6;
    let mut classes = [0usize; 256];
    let (mut synth, mut key, mut withheld, mut overlap) = (0usize, 0usize, 0usize, 0usize);
    for i in 0..count {
        let r = &map[offset + i * rec..];
        if extended {
            classes[r[16] as usize] += 1;
            let f = r[15];
            synth += (f & 1) as usize;
            key += ((f >> 1) & 1) as usize;
            withheld += ((f >> 2) & 1) as usize;
            overlap += ((f >> 3) & 1) as usize;
        } else {
            let b = r[15];
            classes[(b & 0x1F) as usize] += 1;
            synth += ((b >> 5) & 1) as usize;
            key += ((b >> 6) & 1) as usize;
            withheld += ((b >> 7) & 1) as usize;
        }
    }
    for (c, n) in classes.iter().enumerate().filter(|(_, n)| **n > 0) {
        println!("  class {c}: {n}");
    }
    if extended {
        let mut src = std::collections::BTreeMap::<u16, usize>::new();
        let mut by_class_src = std::collections::BTreeMap::<(u8, u16), usize>::new();
        for i in 0..count {
            let r = &map[offset + i * rec..];
            let id = u16::from_le_bytes([r[20], r[21]]);
            *src.entry(id).or_default() += 1;
            if r[15] & 4 != 0 {
                *by_class_src.entry((r[16], id)).or_default() += 1;
            }
        }
        println!("point source IDs: {} distinct", src.len());
        for (id, n) in src.iter().take(12) {
            println!("  source {id}: {n}");
        }
        println!("withheld points by (class, source), first few:");
        for ((c, id), n) in by_class_src.iter().take(8) {
            println!("  class {c} source {id}: {n}");
        }
    }
    println!(
        "flags: synthetic {synth}, key-point {key}, withheld {withheld}, overlap(flag) {overlap}"
    );
}
