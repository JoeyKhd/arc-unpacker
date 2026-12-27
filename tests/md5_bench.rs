//! Throughput of the pieces a file writer and the final MD5 check spend their time on, to see
//! whether moving MD5 to its own thread (writer) or reading ahead (check) pays. Run by hand:
//! cargo test --release --test md5_bench -- --ignored --nocapture

use std::io::{Read, Write};
use std::sync::Arc;
use std::time::Instant;

const CHUNK: usize = 4 << 20;
const TOTAL: usize = 1 << 30;

fn data() -> Vec<Arc<Vec<u8>>> {
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    (0..TOTAL / CHUNK)
        .map(|_| {
            let mut v = vec![0u8; CHUNK];
            for w in v.chunks_exact_mut(8) {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                w.copy_from_slice(&x.to_le_bytes());
            }
            Arc::new(v)
        })
        .collect()
}

fn rate(what: &str, secs: f64) {
    println!("{what:<44} {:7.0} MB/s  ({secs:.3} s)", TOTAL as f64 / secs / 1e6);
}

#[test]
#[ignore]
fn md5_writer_bench() {
    // As arc-unpack runs: without it Windows may put the bench on slowed-down E-cores (half the speed).
    arc_unpack::perf::tune_self();
    let chunks = data();
    let t = Instant::now();
    let mut m = md5::Context::new();
    chunks.iter().for_each(|c| m.consume(&c[..]));
    let want = m.finalize().0;
    rate("md5 0.8.1 in memory", t.elapsed().as_secs_f64());
    let t = Instant::now();
    let mut h = arc_unpack::fgcrc::Hasher::new();
    chunks.iter().for_each(|c| h.update(&c[..]));
    std::hint::black_box(h.finalize());
    rate("FitGirl CRC in memory", t.elapsed().as_secs_f64());
    let t = Instant::now();
    let mut h = crc32fast::Hasher::new();
    chunks.iter().for_each(|c| h.update(&c[..]));
    std::hint::black_box(h.finalize());
    rate("crc32fast in memory", t.elapsed().as_secs_f64());

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big.bin");
    let create = || {
        let f = std::fs::File::create(&path).unwrap();
        f.set_len(TOTAL as u64).unwrap();
        f
    };
    for round in 0..2 {
        let f = create();
        let t = Instant::now();
        chunks.iter().for_each(|c| (&f).write_all(&c[..]).unwrap());
        drop(f);
        rate(&format!("write only (round {round})"), t.elapsed().as_secs_f64());

        let f = create();
        let t = Instant::now();
        let mut h = arc_unpack::fgcrc::Hasher::new();
        let mut m = md5::Context::new();
        for c in &chunks {
            h.update(&c[..]);
            m.consume(&c[..]);
            (&f).write_all(&c[..]).unwrap();
        }
        drop(f);
        std::hint::black_box(h.finalize());
        assert_eq!(m.finalize().0, want);
        rate(&format!("writer serial: CRC+MD5+write (round {round})"), t.elapsed().as_secs_f64());

        let f = create();
        let t = Instant::now();
        let got = std::thread::scope(|s| {
            let (tx, rx) = crossbeam_channel::bounded::<Arc<Vec<u8>>>(4);
            let md5 = s.spawn(move || {
                let mut m = md5::Context::new();
                rx.iter().for_each(|c| m.consume(&c[..]));
                m.finalize().0
            });
            let mut h = arc_unpack::fgcrc::Hasher::new();
            for c in &chunks {
                h.update(&c[..]);
                (&f).write_all(&c[..]).unwrap();
                tx.send(c.clone()).unwrap();
            }
            drop(tx);
            std::hint::black_box(h.finalize());
            md5.join().unwrap()
        });
        drop(f);
        assert_eq!(got, want);
        rate(&format!("writer, MD5 on its own thread (round {round})"), t.elapsed().as_secs_f64());

        let t = Instant::now();
        let mut f = std::fs::File::open(&path).unwrap();
        let mut buf = vec![0u8; 1 << 20];
        let mut m = md5::Context::new();
        loop {
            let n = f.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            m.consume(&buf[..n]);
        }
        assert_eq!(m.finalize().0, want);
        rate(&format!("re-hash: read 1 MiB then MD5 (round {round})"), t.elapsed().as_secs_f64());

        let t = Instant::now();
        let got = std::thread::scope(|s| {
            let (tx, rx) = crossbeam_channel::bounded::<Vec<u8>>(3);
            let (back_tx, back_rx) = crossbeam_channel::bounded::<Vec<u8>>(4);
            for _ in 0..4 {
                back_tx.send(vec![0u8; CHUNK]).unwrap();
            }
            let path = &path;
            s.spawn(move || {
                let mut f = std::fs::File::open(path).unwrap();
                while let Ok(mut b) = back_rx.recv() {
                    b.resize(CHUNK, 0);
                    let mut n = 0;
                    while n < CHUNK {
                        let r = f.read(&mut b[n..]).unwrap();
                        if r == 0 {
                            break;
                        }
                        n += r;
                    }
                    b.truncate(n);
                    let last = n == 0;
                    let _ = tx.send(b);
                    if last {
                        return;
                    }
                }
            });
            let mut m = md5::Context::new();
            for b in rx.iter() {
                if b.is_empty() {
                    break;
                }
                m.consume(&b[..]);
                let _ = back_tx.send(b);
            }
            m.finalize().0
        });
        assert_eq!(got, want);
        rate(&format!("re-hash: read ahead on a thread (round {round})"), t.elapsed().as_secs_f64());
    }
}
