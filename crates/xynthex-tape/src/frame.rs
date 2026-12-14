//! Frames: `[len u32 LE][kind u16 LE][payload][crc32c u32 LE]` (CORE 10.1).
//!
//! - `len` counts the kind and the payload: `2 + payload.len()`, from 2 to
//!   [`MAX_FRAME_LEN`].
//! - The checksum is `crc32c(len || kind || payload)`: it covers the
//!   length, so a damaged length is caught by the checksum of the frame it
//!   claims instead of being read as a valid boundary.
//! - A file is a concatenation of frames. Reading stops cleanly at the end
//!   of the last complete frame ([`Next::End`]); a file that ends inside a
//!   frame has a torn tail ([`Next::TornTail`]); a complete frame with a bad
//!   length or checksum is corrupt ([`TapeError::Corrupt`]) and is never
//!   treated as a recoverable tail.

use crate::error::{Result, TapeError};
use std::io::Read;

/// The largest `len`: 16 MiB.
pub const MAX_FRAME_LEN: u32 = 16 * 1024 * 1024;

/// Bytes a frame adds around its payload.
pub const FRAME_OVERHEAD: usize = 10;

/// Appends one frame to `out`.
///
/// # Errors
///
/// [`TapeError::Corrupt`] if the payload is longer than
/// `MAX_FRAME_LEN - 2` (a frame that could not be read back).
pub fn put_frame(out: &mut Vec<u8>, kind: u16, payload: &[u8]) -> Result<()> {
    let len = payload
        .len()
        .checked_add(2)
        .and_then(|l| u32::try_from(l).ok())
        .filter(|l| *l <= MAX_FRAME_LEN)
        .ok_or(TapeError::Corrupt {
            file: "frame",
            offset: 0,
            reason: "payload longer than the frame limit",
        })?;
    let start = out.len();
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(payload);
    let crc = crc32c::crc32c(&out[start..]);
    out.extend_from_slice(&crc.to_le_bytes());
    Ok(())
}

/// One frame read from a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame<'a> {
    /// The frame kind.
    pub kind: u16,
    /// The payload.
    pub payload: &'a [u8],
    /// The whole frame, length and checksum included (what the hashes
    /// cover).
    pub bytes: &'a [u8],
    /// Its byte offset in the file.
    pub offset: u64,
}

/// What follows in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next<'a> {
    /// A complete, checked frame.
    Frame(Frame<'a>),
    /// The end of the file, after a complete frame (or at offset 0).
    End,
    /// The file ends inside a frame starting at `offset`.
    TornTail {
        /// Where the incomplete frame starts.
        offset: u64,
    },
}

/// A frame reader over any byte source; it holds one frame at a time.
#[derive(Debug)]
pub struct FrameReader<R> {
    source: R,
    file: &'static str,
    offset: u64,
    frames: u64,
    buf: Vec<u8>,
}

impl<R: Read> FrameReader<R> {
    /// A reader at the start of `source`, named `file` in errors.
    pub fn new(source: R, file: &'static str) -> Self {
        Self {
            source,
            file,
            offset: 0,
            frames: 0,
            buf: Vec::new(),
        }
    }

    /// Bytes of complete frames read so far.
    #[must_use]
    pub fn offset(&self) -> u64 {
        self.offset
    }

    /// Complete frames read so far.
    #[must_use]
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// The file name used in errors.
    #[must_use]
    pub fn file(&self) -> &'static str {
        self.file
    }

    /// Reads up to `n` bytes onto the buffer; returns how many arrived.
    fn fill(&mut self, n: usize) -> Result<usize> {
        let start = self.buf.len();
        self.buf.resize(start + n, 0);
        let mut got = 0;
        while got < n {
            match self.source.read(&mut self.buf[start + got..]) {
                Ok(0) => break,
                Ok(k) => got += k,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(TapeError::io("read", &e)),
            }
        }
        self.buf.truncate(start + got);
        Ok(got)
    }

    /// The next frame.
    ///
    /// # Errors
    ///
    /// [`TapeError::Corrupt`] for a bad length or checksum, and IO errors.
    pub fn next_frame(&mut self) -> Result<Next<'_>> {
        self.buf.clear();
        let at = self.offset;
        let file = self.file;
        let corrupt = move |reason| TapeError::Corrupt {
            file,
            offset: at,
            reason,
        };
        match self.fill(4)? {
            0 => return Ok(Next::End),
            4 => {}
            _ => return Ok(Next::TornTail { offset: at }),
        }
        let len = u32::from_le_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]);
        if !(2..=MAX_FRAME_LEN).contains(&len) {
            return Err(corrupt("frame length outside [2, 16 MiB]"));
        }
        // len <= 16 MiB, so the sum fits a usize.
        let rest = usize::try_from(len).map_err(|_| corrupt("frame length"))? + 4;
        if self.fill(rest)? < rest {
            return Ok(Next::TornTail { offset: at });
        }
        let body_end = self.buf.len() - 4;
        let stored = u32::from_le_bytes([
            self.buf[body_end],
            self.buf[body_end + 1],
            self.buf[body_end + 2],
            self.buf[body_end + 3],
        ]);
        if crc32c::crc32c(&self.buf[..body_end]) != stored {
            return Err(corrupt("frame checksum"));
        }
        let size = u64::try_from(self.buf.len()).map_err(|_| corrupt("frame length"))?;
        self.offset = self.offset.saturating_add(size);
        self.frames = self.frames.saturating_add(1);
        Ok(Next::Frame(Frame {
            kind: u16::from_le_bytes([self.buf[4], self.buf[5]]),
            payload: &self.buf[6..body_end],
            bytes: &self.buf,
            offset: at,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(kind: u16, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        put_frame(&mut out, kind, payload).unwrap();
        out
    }

    #[test]
    fn golden_frame() {
        let f = frame(7, b"ab");
        // len 4, kind 7, "ab", crc32c of the first 8 bytes.
        assert_eq!(&f[..8], &[4, 0, 0, 0, 7, 0, b'a', b'b']);
        assert_eq!(f[8..], crc32c::crc32c(&f[..8]).to_le_bytes());
        let mut r = FrameReader::new(f.as_slice(), "t");
        match r.next_frame().unwrap() {
            Next::Frame(fr) => {
                assert_eq!((fr.kind, fr.payload, fr.offset), (7, &b"ab"[..], 0));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(r.next_frame().unwrap(), Next::End);
    }

    #[test]
    fn every_truncation_is_a_torn_tail_and_every_damage_is_corrupt() {
        let mut file = frame(1, b"first");
        let second = file.len();
        file.extend(frame(2, b"second frame"));
        for cut in second + 1..file.len() {
            let mut r = FrameReader::new(&file[..cut], "t");
            assert!(matches!(r.next_frame().unwrap(), Next::Frame(_)));
            assert_eq!(
                r.next_frame().unwrap(),
                Next::TornTail {
                    offset: u64::try_from(second).unwrap()
                }
            );
        }
        // Flipping any bit of the second frame is caught, length included.
        for byte in second..file.len() {
            for bit in 0..8 {
                let mut bad = file.clone();
                bad[byte] ^= 1 << bit;
                let mut r = FrameReader::new(bad.as_slice(), "t");
                assert!(matches!(r.next_frame().unwrap(), Next::Frame(_)));
                match r.next_frame() {
                    Err(TapeError::Corrupt { .. }) | Ok(Next::TornTail { .. }) => {}
                    other => panic!("byte {byte} bit {bit}: {other:?}"),
                }
            }
        }
    }

    #[test]
    fn a_damaged_length_is_caught_by_the_checksum() {
        // Shrink the length of a frame by 2: the reader takes a shorter
        // frame, whose checksum then fails.
        let mut f = frame(1, b"abcdefgh");
        f[0] -= 2;
        let mut r = FrameReader::new(f.as_slice(), "t");
        assert!(matches!(
            r.next_frame(),
            Err(TapeError::Corrupt {
                reason: "frame checksum",
                ..
            })
        ));
    }

    #[test]
    fn the_length_of_the_last_frame() {
        let mut file = frame(1, b"first");
        let last = file.len();
        file.extend(frame(2, b"last"));
        let next = |bytes: &[u8]| {
            let mut r = FrameReader::new(bytes, "t");
            assert!(matches!(r.next_frame().unwrap(), Next::Frame(_)));
            r.next_frame().map(|n| matches!(n, Next::TornTail { .. }))
        };
        for (len, torn) in [
            (0u32, false),
            (1, false),
            (MAX_FRAME_LEN + 1, false),
            (u32::MAX, false),
            (7, true),
            (MAX_FRAME_LEN, true),
        ] {
            let mut bad = file.clone();
            bad[last..last + 4].copy_from_slice(&len.to_le_bytes());
            match next(&bad) {
                Ok(true) => assert!(torn, "len {len}"),
                Err(TapeError::Corrupt { .. }) => assert!(!torn, "len {len}"),
                other => panic!("len {len}: {other:?}"),
            }
        }
        // Fewer than 4 bytes of length: a torn tail.
        for cut in last + 1..last + 4 {
            assert!(next(&file[..cut]).unwrap());
        }
    }

    #[test]
    fn length_limits() {
        for len in [0u32, 1, MAX_FRAME_LEN + 1, u32::MAX] {
            let mut f = len.to_le_bytes().to_vec();
            f.extend_from_slice(&[0; 16]);
            let mut r = FrameReader::new(f.as_slice(), "t");
            assert!(matches!(r.next_frame(), Err(TapeError::Corrupt { .. })));
        }
        let max = vec![0u8; usize::try_from(MAX_FRAME_LEN).unwrap() - 2];
        assert!(put_frame(&mut Vec::new(), 0, &max).is_ok());
        assert!(put_frame(&mut Vec::new(), 0, &[max.as_slice(), &[0]].concat()).is_err());
    }
}
