//! Bounded, streaming JSONL line reader that tolerates partial writes.
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;

/// Upper bound on decompressed bytes read from one `.zst` file (the largest real rollout seen is ~80 MB). Exceeding
/// it is an error, never a silently truncated conversation; nothing is buffered (streaming, 128 MiB zstd window cap).
pub const MAX_DECOMPRESSED: u64 = 1 << 30;

/// Passes at most `left` bytes through; one more byte of input is an error instead of a quiet cut-off.
struct Capped<R> {
    inner: R,
    left: u64,
}

impl<R: Read> Read for Capped<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let room = usize::try_from(self.left.min(buf.len() as u64)).unwrap_or(buf.len());
        if room == 0 {
            let mut probe = [0u8; 1];
            return match self.inner.read(&mut probe)? {
                0 => Ok(0),
                _ => Err(io::Error::new(io::ErrorKind::InvalidData, "decompressed size exceeds the safety limit")),
            };
        }
        let n = self.inner.read(&mut buf[..room])?;
        self.left -= n as u64;
        Ok(n)
    }
}

/// True for `*.jsonl.zst`, the compressed rollout format Codex 0.175 writes for older conversations.
pub fn is_zst(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zst"))
        && path.file_stem().map(Path::new).and_then(Path::extension).is_some_and(|e| e.eq_ignore_ascii_case("jsonl"))
}

type Frames = ruzstd::decoding::StreamingDecoder<BufReader<File>, ruzstd::decoding::FrameDecoder>;

/// Reads every concatenated zstd frame of a file in order (a decoder stops after one frame).
struct ZstdFrames {
    current: Option<Frames>,
}

impl ZstdFrames {
    fn frame(source: BufReader<File>) -> io::Result<Frames> {
        ruzstd::decoding::StreamingDecoder::new(source)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("not a valid zstd stream: {e}")))
    }
}

impl Read for ZstdFrames {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let Some(cur) = self.current.as_mut() else { return Ok(0) };
            let n = cur.read(buf)?;
            if n > 0 || buf.is_empty() {
                return Ok(n);
            }
            // The frame ended: continue with the next one when bytes remain, otherwise this is the end.
            let mut source = self.current.take().expect("checked above").into_inner();
            if source.fill_buf()?.is_empty() {
                return Ok(0);
            }
            self.current = Some(Self::frame(source)?);
        }
    }
}

/// Opens a session file for streaming: plain, or transparently zstd-decoded with a window and size limit.
pub fn open_stream(path: &Path) -> io::Result<Box<dyn Read>> {
    let file = File::open(path)?;
    if !is_zst(path) {
        return Ok(Box::new(file));
    }
    let first = ZstdFrames::frame(BufReader::with_capacity(64 * 1024, file))?;
    Ok(Box::new(Capped { inner: ZstdFrames { current: Some(first) }, left: MAX_DECOMPRESSED }))
}

/// Calls `f` for every complete line no longer than `max_line` bytes.
/// Longer lines are skipped without being buffered; `f` returns `false` to stop.
pub fn for_each_line(path: &Path, max_line: usize, mut f: impl FnMut(&[u8]) -> bool) -> io::Result<()> {
    let mut r = BufReader::with_capacity(64 * 1024, open_stream(path)?);
    let mut line: Vec<u8> = Vec::new();
    let mut over = false;
    loop {
        let buf = r.fill_buf()?;
        if buf.is_empty() {
            break;
        }
        let (chunk, found) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (&buf[..i], true),
            None => (buf, false),
        };
        if !over {
            if line.len() + chunk.len() > max_line {
                over = true;
                line.clear();
            } else {
                line.extend_from_slice(chunk);
            }
        }
        let consumed = chunk.len() + usize::from(found);
        r.consume(consumed);
        if found {
            if !over {
                let l = line.strip_suffix(b"\r").unwrap_or(&line);
                if !l.is_empty() && !f(l) {
                    return Ok(());
                }
            }
            line.clear();
            over = false;
        }
    }
    if !over && !line.is_empty() && !f(&line) {
        return Ok(());
    }
    Ok(())
}

/// Provably safe prefilter for a line that can only matter when one of `words` is the value of some field.
/// Without a backslash every string in the line is literal, so a field value equal to a word must contain that word
/// byte-for-byte whatever the whitespace, property order or serializer; lines containing a backslash (JSON escapes
/// could spell a word differently) are never rejected here and go to the real parser.
pub fn may_contain_any(line: &[u8], words: &[&[u8]]) -> bool {
    line.contains(&0x5c_u8) || words.iter().any(|w| line.windows(w.len()).any(|x| x == *w))
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_output_cap_is_an_error_not_a_silent_truncation() {
        let mut ok = Capped { inner: &b"0123456789"[..], left: 10 };
        let mut v = Vec::new();
        assert_eq!(ok.read_to_end(&mut v).unwrap(), 10, "exactly at the cap is fine");
        let mut over = Capped { inner: &b"0123456789X"[..], left: 10 };
        let e = over.read_to_end(&mut Vec::new()).unwrap_err();
        assert!(e.to_string().contains("safety limit"), "{e}");
    }

    use super::*;
    use std::io::Write;

    #[test]
    fn handles_long_partial_and_crlf_lines() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.jsonl");
        let mut f = File::create(&p).unwrap();
        write!(f, "one\r\n{}\nthree\n\npartial", "x".repeat(500)).unwrap();
        drop(f);
        let mut got = Vec::new();
        for_each_line(&p, 100, |l| {
            got.push(String::from_utf8_lossy(l).into_owned());
            true
        })
        .unwrap();
        assert_eq!(got, ["one", "three", "partial"]);
    }

    #[test]
    fn can_stop_early() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.jsonl");
        std::fs::write(&p, "a\nb\nc\n").unwrap();
        let mut n = 0;
        for_each_line(&p, 100, |_| {
            n += 1;
            false
        })
        .unwrap();
        assert_eq!(n, 1);
    }
}
