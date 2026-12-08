//! Styling helpers for full-screen terminal interfaces.

/// Apply an ANSI style without altering uncoloured text.
pub fn highlight(text: &str, code: &str, colored: bool) -> String {
    if colored { format!("\x1b[{code}m{text}\x1b[0m") } else { text.into() }
}

#[cfg(test)]
mod tests {
    #[test] fn styling_is_optional() {
        assert_eq!(super::highlight("OK", "92", false), "OK");
        assert_eq!(super::highlight("OK", "92", true), "\x1b[92mOK\x1b[0m");
    }
}
