//! Incremental JSON grammar. Only the current token and container stack are retained.
//! Open tokens/containers are legitimate stream prefixes, not syntax errors.
use super::JsonError;

pub(super) enum Event<'a> {
    Key(&'a str),
    ObjectStart,
    ArrayStart,
    ContainerEnd,
    ValueStart { is_null: bool, is_string: bool },
    Text(char),
    ValueEnd,
}

#[derive(Clone, Copy)]
enum Context {
    RootValue,
    RootEnd,
    ObjectFirst,
    ObjectKey,
    Colon,
    ObjectValue,
    ObjectEnd,
    ArrayFirst,
    ArrayValue,
    ArrayEnd,
}
#[derive(Default)]
enum Token {
    #[default]
    None,
    String {
        key: bool,
        decoder: StringDecoder,
        name: String,
    },
    Scalar(String),
}

pub(super) struct Parser {
    stack: Vec<Context>,
    token: Token,
    offset: usize,
}
impl Default for Parser {
    fn default() -> Self {
        Self {
            stack: vec![Context::RootValue],
            token: Token::None,
            offset: 0,
        }
    }
}
impl Parser {
    pub fn append(
        &mut self,
        bytes: &[u8],
        mut emit: impl FnMut(Event<'_>),
    ) -> Result<(), JsonError> {
        for &byte in bytes {
            self.offset += 1;
            self.byte(byte, &mut emit).map_err(|message| JsonError {
                offset: self.offset,
                message,
            })?;
        }
        Ok(())
    }
    fn byte(&mut self, byte: u8, emit: &mut impl FnMut(Event<'_>)) -> Result<(), &'static str> {
        match &mut self.token {
            Token::String { key, decoder, name } => {
                match decoder.byte(byte)? {
                    StringPart::Pending => {}
                    StringPart::Char(c) => {
                        if *key {
                            name.push(c);
                        } else {
                            emit(Event::Text(c));
                        }
                    }
                    StringPart::End => {
                        if *key {
                            emit(Event::Key(name));
                            *self.stack.last_mut().unwrap() = Context::Colon;
                        } else {
                            emit(Event::ValueEnd);
                        }
                        self.token = Token::None;
                    }
                }
                return Ok(());
            }
            Token::Scalar(value) => {
                if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'+' | b'.') {
                    value.push(char::from(byte));
                    emit(Event::Text(char::from(byte)));
                    return Ok(());
                }
                Self::scalar(value, emit)?;
                self.token = Token::None;
                // Process the delimiter as grammar, not as part of the scalar.
            }
            Token::None => {}
        }
        if matches!(byte, b' ' | b'\t' | b'\r' | b'\n') {
            return Ok(());
        }
        let context = *self.stack.last().unwrap();
        match (context, byte) {
            (Context::ObjectFirst | Context::ObjectKey, b'"') => {
                self.token = Token::String {
                    key: true,
                    decoder: StringDecoder::default(),
                    name: String::new(),
                };
            }
            (Context::ObjectFirst | Context::ObjectEnd, b'}')
            | (Context::ArrayFirst | Context::ArrayEnd, b']') => {
                self.stack.pop();
                emit(Event::ContainerEnd);
            }
            (Context::Colon, b':') => *self.stack.last_mut().unwrap() = Context::ObjectValue,
            (Context::ObjectEnd, b',') => *self.stack.last_mut().unwrap() = Context::ObjectKey,
            (Context::ArrayEnd, b',') => *self.stack.last_mut().unwrap() = Context::ArrayValue,
            (
                Context::RootValue
                | Context::ObjectValue
                | Context::ArrayFirst
                | Context::ArrayValue,
                _,
            ) => {
                *self.stack.last_mut().unwrap() = match context {
                    Context::RootValue => Context::RootEnd,
                    Context::ObjectValue => Context::ObjectEnd,
                    _ => Context::ArrayEnd,
                };
                match byte {
                    b'{' | b'[' => {
                        if self.stack.len() > 128 {
                            return Err("JSON nesting exceeds 128 levels");
                        }
                        if byte == b'{' {
                            self.stack.push(Context::ObjectFirst);
                            emit(Event::ObjectStart);
                        } else {
                            self.stack.push(Context::ArrayFirst);
                            emit(Event::ArrayStart);
                        }
                    }
                    b'"' => {
                        self.token = Token::String {
                            key: false,
                            decoder: StringDecoder::default(),
                            name: String::new(),
                        };
                        emit(Event::ValueStart {
                            is_null: false,
                            is_string: true,
                        });
                    }
                    b'-' | b'0'..=b'9' | b't' | b'f' | b'n' => {
                        self.token = Token::Scalar(char::from(byte).to_string());
                        emit(Event::ValueStart {
                            is_null: byte == b'n',
                            is_string: false,
                        });
                        emit(Event::Text(char::from(byte)));
                    }
                    _ => return Err("expected a JSON value"),
                }
            }
            _ => return Err("unexpected JSON token"),
        }
        Ok(())
    }
    fn scalar(value: &str, emit: &mut impl FnMut(Event<'_>)) -> Result<(), &'static str> {
        // Use the JSON library for number/literal grammar, not ad hoc permissive parsing.
        match serde_json::from_str::<serde_json::Value>(value) {
            Ok(
                serde_json::Value::Number(_) | serde_json::Value::Bool(_) | serde_json::Value::Null,
            ) => {
                emit(Event::ValueEnd);
                Ok(())
            }
            _ => Err("invalid JSON number or literal"),
        }
    }
    /// EOF does not discard useful partial content or manufacture missing values.
    pub fn finish(&mut self, mut emit: impl FnMut(Event<'_>)) -> Result<bool, JsonError> {
        if let Token::Scalar(value) = &self.token {
            if Self::scalar(value, &mut emit).is_ok() {
                self.token = Token::None;
            } else if serde_json::from_str::<serde_json::Value>(value).is_err_and(|e| e.is_eof()) {
                return Ok(false);
            } else {
                return Err(JsonError {
                    offset: self.offset,
                    message: "invalid JSON number or literal",
                });
            }
        }
        Ok(
            matches!(self.token, Token::None)
                && matches!(self.stack.as_slice(), [Context::RootEnd]),
        )
    }
}

// Decode one JSON string incrementally, including UTF-8 and surrogate pairs split
// at any byte. Escapes never reach the terminal as terminal-control sequences.
#[derive(Default)]
struct StringDecoder {
    pending: Vec<u8>,
}
enum StringPart {
    Pending,
    Char(char),
    End,
}
impl StringDecoder {
    fn byte(&mut self, byte: u8) -> Result<StringPart, &'static str> {
        if self.pending.is_empty() {
            match byte {
                b'"' => return Ok(StringPart::End),
                b'\\' => {
                    self.pending.push(byte);
                    return Ok(StringPart::Pending);
                }
                0..=31 => return Err("unescaped control character in JSON string"),
                32..=127 => return Ok(StringPart::Char(char::from(byte))),
                _ => {}
            }
        }
        self.pending.push(byte);
        if self.pending[0] == b'\\' {
            if self.pending.len() == 2 && self.pending[1] != b'u' {
                let c = match byte {
                    b'"' => '"',
                    b'\\' => '\\',
                    b'/' => '/',
                    b'b' => '\u{8}',
                    b'f' => '\u{c}',
                    b'n' => '\n',
                    b'r' => '\r',
                    b't' => '\t',
                    _ => return Err("invalid JSON string escape"),
                };
                self.pending.clear();
                return Ok(StringPart::Char(c));
            }
            let len = self.pending.len();
            match len {
                3..=6 | 9..=12 if !byte.is_ascii_hexdigit() => {
                    return Err("invalid Unicode escape");
                }
                7 if byte != b'\\' => return Err("expected low surrogate escape"),
                8 if byte != b'u' => return Err("expected low surrogate escape"),
                _ => {}
            }
            if len == 6 {
                let hex = std::str::from_utf8(&self.pending[2..]).unwrap();
                let code = u16::from_str_radix(hex, 16).unwrap();
                if (0xd800..=0xdbff).contains(&code) {
                    return Ok(StringPart::Pending);
                }
            }
            if len == 6 || len == 12 {
                let quoted = format!("\"{}\"", std::str::from_utf8(&self.pending).unwrap());
                let decoded: String =
                    serde_json::from_str(&quoted).map_err(|_| "invalid Unicode surrogate")?;
                self.pending.clear();
                return Ok(StringPart::Char(decoded.chars().next().unwrap()));
            }
            Ok(StringPart::Pending)
        } else {
            match std::str::from_utf8(&self.pending) {
                Ok(s) => {
                    let c = s.chars().next().unwrap();
                    self.pending.clear();
                    Ok(StringPart::Char(c))
                }
                Err(e) if e.error_len().is_none() => Ok(StringPart::Pending),
                Err(_) => Err("invalid UTF-8 in JSON string"),
            }
        }
    }
}
