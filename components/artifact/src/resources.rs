//! Bounded accumulation and serialization owned by artifact construction.
use crate::{contracts::MAX_ACCUMULATION_BYTES, error::{Error, Result}};
use serde::Serialize;
use std::io::{self, Write};

pub(crate) struct Budget {
    remaining: usize,
}
impl Budget {
    pub(crate) fn new() -> Self { Self { remaining: MAX_ACCUMULATION_BYTES } }
    #[cfg(test)]
    pub(crate) fn with_limit(remaining: usize) -> Self { Self { remaining } }
    pub(crate) fn charge(&mut self, bytes: usize) -> Result<()> {
        self.remaining = self.remaining.checked_sub(bytes)
            .ok_or_else(|| Error::new("metadata_limit", "scan/index accumulation budget reached"))?;
        Ok(())
    }
    pub(crate) fn charge_record<T: Serialize>(&mut self, value: &T) -> Result<()> {
        self.charge(256)?;
        let mut writer = Limited { inner: io::sink(), remaining: self.remaining, exceeded: false };
        serialize(value, &mut writer)?;
        self.remaining = writer.remaining;
        Ok(())
    }
}

struct Limited<W> {
    inner: W,
    remaining: usize,
    exceeded: bool,
}
impl<W: Write> Write for Limited<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.remaining {
            self.exceeded = true;
            return Err(io::Error::other("metadata size limit reached"));
        }
        let n = self.inner.write(bytes)?;
        self.remaining -= n;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> { self.inner.flush() }
}
fn serialize<T: Serialize, W: Write>(value: &T, writer: &mut Limited<W>) -> Result<()> {
    serde_json::to_writer(&mut *writer, value).map_err(|e| {
        if writer.exceeded { Error::new("metadata_limit", "metadata size or accumulation limit reached") }
        else { e.into() }
    })
}
pub(crate) fn serialize_bounded<T: Serialize>(value: &T, limit: usize) -> Result<Vec<u8>> {
    let mut writer = Limited { inner: Vec::new(), remaining: limit, exceeded: false };
    serialize(value, &mut writer)?;
    Ok(writer.inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn serialization_accepts_exact_bound_and_rejects_overflow_without_growing() {
        assert_eq!(serialize_bounded(&"abc", 5).unwrap(), b"\"abc\"");
        let mut writer = Limited { inner: Vec::new(), remaining: 4, exceeded: false };
        assert_eq!(serialize(&"abc", &mut writer).unwrap_err().code, "metadata_limit");
        assert!(writer.inner.len() <= 4);
    }
    #[test]
    fn cumulative_budget_rejects_next_record() {
        let mut budget = Budget { remaining: 261 };
        budget.charge_record(&"abc").unwrap();
        assert_eq!(budget.charge_record(&"abc").unwrap_err().code, "metadata_limit");
    }
}
