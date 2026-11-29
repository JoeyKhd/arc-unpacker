//! In-process pipe made of large chunks over a bounded channel. Used between built-in stages,
//! so data moves in megabyte-sized pieces instead of tiny OS pipe writes.
//!
//! The writer must call `finish()` for a clean end of stream. If it is dropped without that
//! (its stage failed or panicked), the reader gets an error instead of a silent short stream.
//!
//! The reader hands each chunk's buffer back once it has read it, and the writer fills it again.
//! A fresh 1 MiB buffer per chunk is above the x64 NT heap's VirtualAlloc threshold (0xFE00
//! blocks of 16 bytes, 1,016 KiB), so each one was a VirtualAlloc, 256 demand-zero page faults
//! as it was filled, and a VirtualFree. (`arc-unpack test` of FS17 setup-fitgirl-03, 808.7 MB of
//! LZMA output through one pipe: 336,000 page faults before, 138,000 now, most of them the
//! LZMA window's.)

use crossbeam_channel::{Receiver, Sender, TryRecvError, bounded};
use std::io::{self, Read, Write};

pub const CHUNK: usize = 1 << 20;

/// Emptied buffers a pipe keeps for its writer. The reader gives one back before it waits for the
/// next, so one or two go round when the stages keep pace; a deep read-ahead that empties at
/// once (`stage::readahead`, up to 512 chunks) gives the rest back to the system, as before.
const SPARE: usize = 4;

enum Msg {
    Data(Vec<u8>),
    End,
}

pub struct PipeWriter {
    tx: Sender<Msg>,
    /// The chunk being filled; no buffer (capacity 0) until the next write.
    buf: Vec<u8>,
    spare: Receiver<Vec<u8>>,
    finished: bool,
    /// New buffers made.
    #[cfg(test)]
    made: usize,
}

pub struct PipeReader {
    rx: Receiver<Msg>,
    cur: Vec<u8>,
    off: usize,
    done: bool,
    spare: Sender<Vec<u8>>,
}

pub fn pipe(depth: usize) -> (PipeWriter, PipeReader) {
    let (tx, rx) = bounded(depth.max(1));
    let (spare_tx, spare_rx) = bounded(SPARE);
    (
        PipeWriter {
            tx,
            buf: Vec::new(),
            spare: spare_rx,
            finished: false,
            #[cfg(test)]
            made: 0,
        },
        PipeReader { rx, cur: Vec::new(), off: 0, done: false, spare: spare_tx },
    )
}

fn broken() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "downstream stage stopped reading")
}

impl PipeWriter {
    fn send_buf(&mut self) -> io::Result<()> {
        if !self.buf.is_empty() {
            let full = std::mem::take(&mut self.buf);
            self.tx.send(Msg::Data(full)).map_err(|_| broken())?;
        }
        Ok(())
    }

    /// A buffer to fill: one the reader gave back (emptied: only what is written next is ever
    /// read from it), or a new one. Taken only when there is data for it, so the reader has had
    /// the longest time to give one back. (A new buffer is made only when none is spare, so a
    /// pipe never holds more than before: the writer's, `depth` in the channel and the reader's.)
    fn fresh_buf(&mut self) {
        self.buf = match self.spare.try_recv() {
            Ok(b) => b,
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => {
                #[cfg(test)]
                {
                    self.made += 1;
                }
                Vec::with_capacity(CHUNK)
            }
        };
        debug_assert!(self.buf.is_empty() && self.buf.capacity() >= CHUNK);
    }

    pub fn finish(mut self) -> io::Result<()> {
        self.send_buf()?;
        self.finished = true;
        self.tx.send(Msg::End).map_err(|_| broken())
    }
}

impl Write for PipeWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        if self.buf.capacity() == 0 {
            self.fresh_buf();
        }
        let n = data.len().min(CHUNK - self.buf.len());
        self.buf.extend_from_slice(&data[..n]);
        if self.buf.len() == CHUNK {
            self.send_buf()?;
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.send_buf()
    }
}

impl Read for PipeReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.off == self.cur.len() {
            if self.done {
                return Ok(0);
            }
            if self.cur.capacity() > 0 {
                // Read to the end: back to the writer (or dropped, when it has enough spare or
                // is gone).
                let mut b = std::mem::take(&mut self.cur);
                b.clear();
                let _ = self.spare.try_send(b);
                self.off = 0;
            }
            match self.rx.recv() {
                Ok(Msg::Data(d)) => {
                    self.cur = d;
                    self.off = 0;
                }
                Ok(Msg::End) => self.done = true,
                Err(_) => {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "upstream stage ended without finishing"));
                }
            }
        }
        let n = out.len().min(self.cur.len() - self.off);
        out[..n].copy_from_slice(&self.cur[self.off..self.off + n]);
        self.off += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_failure() {
        let (mut w, mut r) = pipe(2);
        let t = std::thread::spawn(move || {
            let data: Vec<u8> = (0..3 * CHUNK + 17).map(|i| i as u8).collect();
            w.write_all(&data).unwrap();
            w.finish().unwrap();
        });
        let mut got = Vec::new();
        r.read_to_end(&mut got).unwrap();
        t.join().unwrap();
        assert_eq!(got.len(), 3 * CHUNK + 17);
        assert!(got.iter().enumerate().all(|(i, &b)| b == i as u8));

        let (mut w, mut r) = pipe(2);
        w.write_all(b"partial").unwrap();
        w.flush().unwrap();
        drop(w); // no finish(): simulated stage failure
        let mut got = Vec::new();
        assert!(r.read_to_end(&mut got).is_err());
    }

    /// Through a pipe of `depth`, writes of every size (some flushed early: short chunks), none
    /// containing the byte 0xEE; with `old`, the pipe starts with spare buffers full of 0xEE, as
    /// reused ones are. Returns whether the output is exactly what was written, how many chunks
    /// went through and how many buffers the writer made.
    fn through_pipe(depth: usize, old: bool) -> (bool, usize, usize) {
        let (mut w, mut r) = pipe(depth);
        if old {
            for _ in 0..SPARE {
                let mut b = vec![0xEEu8; CHUNK];
                b.clear();
                r.spare.try_send(b).unwrap();
            }
        }
        let reader = std::thread::spawn(move || {
            let mut got = Vec::new();
            let mut piece = vec![0u8; 77_777];
            loop {
                match r.read(&mut piece).unwrap() {
                    0 => break,
                    n => got.extend_from_slice(&piece[..n]),
                }
            }
            got
        });
        let (mut want, mut chunks) = (Vec::new(), 0);
        for i in 0..120usize {
            let len = [1, 999, CHUNK - 1, CHUNK, CHUNK + 1, 3 * CHUNK + 5][i % 6] + i;
            let data: Vec<u8> = (0..len).map(|j| ((i * 131 + j * 7) % 0xEE) as u8).collect();
            w.write_all(&data).unwrap();
            if i % 5 == 0 {
                w.flush().unwrap();
                chunks += 1;
            }
            want.extend_from_slice(&data);
        }
        chunks += want.len() / CHUNK;
        let made = w.made;
        w.finish().unwrap();
        let got = reader.join().unwrap();
        (got == want, chunks, made)
    }

    /// Buffers go round: the writer makes no more than the pipe holds at once (its own, `depth`
    /// in the channel, the reader's; when all of them fit in its spare list none is ever let
    /// go), and what a buffer held before never reaches the output.
    #[test]
    fn buffers_are_reused_without_old_bytes() {
        for depth in [1, 2, 8] {
            let (same, chunks, made) = through_pipe(depth, false);
            assert!(same, "depth {depth}: the output differs from what was written");
            assert!(chunks > 100, "{chunks}");
            if depth + 2 <= SPARE {
                assert!(made <= depth + 2, "depth {depth}: {made} buffers made for {chunks} chunks");
            }
        }
        // With as many spare buffers as the pipe ever holds at once (2 + 2), none is made, so
        // every chunk went through a buffer full of 0xEE.
        let (same, _, made) = through_pipe(2, true);
        assert!(same, "bytes a buffer held before reached the output");
        assert_eq!(made, 0);
    }

    /// A reader that is dropped, or a writer that is gone: the buffers just go, nothing blocks.
    #[test]
    fn giving_back_never_blocks() {
        let (mut w, mut r) = pipe(1);
        let t = std::thread::spawn(move || {
            for _ in 0..(SPARE + 4) {
                w.write_all(&vec![1u8; CHUNK]).unwrap();
            }
            drop(w); // gone before the reader has read everything: not finished
        });
        let mut got = Vec::new();
        assert!(r.read_to_end(&mut got).is_err());
        t.join().unwrap();
        assert_eq!(got.len(), (SPARE + 4) * CHUNK);
        assert!(got.iter().all(|&b| b == 1));
    }
}
