//! Bounded incremental newline framing; no component event-schema knowledge.
#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    FrameLimit,
    Truncated,
    Rejected,
}
pub struct Frames {
    pending: Vec<u8>,
    limit: usize,
}
impl Frames {
    pub fn new(limit: usize) -> Self {
        assert!(limit > 0);
        Self {
            pending: vec![],
            limit,
        }
    }
    pub fn feed(
        &mut self,
        mut bytes: &[u8],
        mut emit: impl FnMut(&[u8]) -> Result<(), Error>,
    ) -> Result<(), Error> {
        while !bytes.is_empty() {
            let end = bytes.iter().position(|b| *b == b'\n');
            let n = end.unwrap_or(bytes.len());
            if self.pending.len() + n > self.limit {
                return Err(Error::FrameLimit);
            }
            self.pending.extend_from_slice(&bytes[..n]);
            if end.is_some() {
                emit(&self.pending)?;
                self.pending.clear();
                bytes = &bytes[n + 1..];
            } else {
                break;
            }
        }
        Ok(())
    }
    pub fn finish(&self) -> Result<(), Error> {
        if self.pending.is_empty() {
            Ok(())
        } else {
            Err(Error::Truncated)
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn incremental_including_split_utf8() {
        let data = "{\"text\":\"你好\"}\n{}\n".as_bytes();
        let mut frames = Frames::new(100);
        let mut got = vec![];
        for b in data {
            frames
                .feed(&[*b], |f| {
                    got.push(f.to_vec());
                    Ok(())
                })
                .unwrap();
        }
        frames.finish().unwrap();
        assert_eq!(got, vec!["{\"text\":\"你好\"}".as_bytes(), b"{}"]);
    }
    #[test]
    fn bounds_truncation_and_rejection() {
        let mut frames = Frames::new(3);
        frames.feed(b"abc", |_| Ok(())).unwrap();
        assert_eq!(frames.finish(), Err(Error::Truncated));
        assert_eq!(frames.feed(b"d", |_| Ok(())), Err(Error::FrameLimit));
        let mut frames = Frames::new(3);
        assert_eq!(
            frames.feed(b"{}\n", |_| Err(Error::Rejected)),
            Err(Error::Rejected)
        );
    }
}
