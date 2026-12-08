//! Line framing only: no commands, history, or execution policy.
#[derive(Debug, PartialEq, Eq)]
pub enum Line<'a> {
    Blank,
    Prompt(&'a str),
}
pub fn line(raw: &str) -> Line<'_> {
    let text = raw.strip_suffix('\n').unwrap_or(raw);
    let text = if raw.ends_with('\n') {
        text.strip_suffix('\r').unwrap_or(text)
    } else {
        text
    };
    if text.trim().is_empty() {
        Line::Blank
    } else {
        Line::Prompt(text)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn framing_preserves_prompt_whitespace() {
        assert_eq!(line("  hello  \r\n"), Line::Prompt("  hello  "));
        assert_eq!(line("last"), Line::Prompt("last"));
        assert_eq!(line("  \t\n"), Line::Blank);
        assert_eq!(line("hello\r"), Line::Prompt("hello\r"));
    }
}

#[derive(Debug)]
pub enum ReadError {Io(std::io::Error),TooLong,InvalidUtf8(std::str::Utf8Error)}
impl std::fmt::Display for ReadError{fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result{match self{Self::Io(error)=>error.fmt(f),Self::TooLong=>f.write_str("input line exceeds declared bound"),Self::InvalidUtf8(error)=>error.fmt(f)}}}
impl std::error::Error for ReadError{fn source(&self)->Option<&(dyn std::error::Error+'static)>{match self{Self::Io(error)=>Some(error),Self::InvalidUtf8(error)=>Some(error),_=>None}}}
/// Bounded input adapter. Reject and consume the entire bad line, never submit a
/// prefix as a separate prompt. EOF after a last unterminated line is supported.
pub async fn read_line(
    input: &mut (impl tokio::io::AsyncBufRead + Unpin),
    limit: usize,
) -> Result<Option<String>, ReadError> {
    use tokio::io::AsyncBufReadExt;
    let mut bytes = Vec::new();
    let mut too_long = false;
    let mut seen = false;
    loop {
        let buffer = input.fill_buf().await.map_err(ReadError::Io)?;
        if buffer.is_empty() {
            break;
        }
        let end = buffer.iter().position(|b| *b == b'\n');
        let n = end.map_or(buffer.len(), |i| i + 1);
        seen = true;
        if !too_long {
            if bytes.len() + n > limit {
                bytes.clear();
                too_long = true;
            } else {
                bytes.extend_from_slice(&buffer[..n]);
            }
        }
        input.consume(n);
        if end.is_some() {
            break;
        }
    }
    if !seen {
        return Ok(None);
    }
    if too_long {
        return Err(ReadError::TooLong);
    }
    String::from_utf8(bytes)
        .map(Some)
        .map_err(|error|ReadError::InvalidUtf8(error.utf8_error()))
}
#[cfg(test)]
mod adapter_tests {
    use super::*;
    #[tokio::test]
    async fn rejects_whole_line_then_preserves_next_prompt_and_last_line() {
        let data: &[u8] = b"oversized line\nok\nlast";
        let mut reader = tokio::io::BufReader::with_capacity(2, data);
        assert!(matches!(read_line(&mut reader, 5).await, Err(ReadError::TooLong)));
        assert_eq!(
            read_line(&mut reader, 5).await.unwrap().as_deref(),
            Some("ok\n")
        );
        assert_eq!(
            read_line(&mut reader, 5).await.unwrap().as_deref(),
            Some("last")
        );
        assert_eq!(read_line(&mut reader, 5).await.unwrap(), None);
    }
    #[tokio::test]
    async fn invalid_utf8_is_not_lossily_submitted() {
        let mut reader: &[u8] = b"\xff\nok\n";
        assert!(matches!(read_line(&mut reader, 5).await, Err(ReadError::InvalidUtf8(_))));
        assert_eq!(
            read_line(&mut reader, 5).await.unwrap().as_deref(),
            Some("ok\n")
        );
    }
}

/// Escape input control characters without changing ordinary multiline text.
pub fn safe(text: &str) -> String {
    text.chars()
        .flat_map(|c| {
            if c.is_control() && !matches!(c, '\n' | '\t') {
                c.escape_default().collect::<Vec<_>>()
            } else {
                vec![c]
            }
        })
        .collect()
}
