//! The subset of Perl an Athena project is written in, parsed without running
//! it: `$name = value;`, `@name = (list);`, `%name = (list);`, the `[record]`
//! line that closes a record, and any other statement kept as text. An
//! assignment whose value is not data (a blessed object, a call) is kept as
//! text with the reason, for the reader to refuse only if it needs the value.

use super::PerlValue;

/// One statement of a project file.
#[derive(Debug)]
pub(super) enum Statement<'a> {
    /// `$name = value;`, `@name = (...);` or `%name = (...);`, with its text
    /// (without the `;`) for statements kept verbatim.
    Assign {
        sigil: char,
        name: &'a str,
        value: PerlValue,
        text: &'a str,
    },
    /// An assignment whose value is not data, with why and its text.
    Unread {
        sigil: char,
        name: &'a str,
        text: &'a str,
        error: SyntaxError,
    },
    /// The `[record]` line that closes a record.
    RecordEnd,
    /// Any other statement, without its `;` (the closing `1`, for one).
    Other(&'a str),
}

#[derive(Debug)]
pub(super) struct SyntaxError {
    pub line: usize,
    pub message: String,
}

/// How deep lists may lie in one another; those of Demeter's examples lie
/// seven deep at most.
const MAX_DEPTH: usize = 64;

pub(super) struct Parser<'a> {
    s: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    pub fn new(s: &'a str) -> Self {
        Self { s, pos: 0 }
    }

    fn err<T>(&self, message: impl Into<String>) -> Result<T, SyntaxError> {
        Err(SyntaxError {
            line: self.s[..self.pos].matches('\n').count() + 1,
            message: message.into(),
        })
    }

    fn peek(&self) -> Option<char> {
        self.s[self.pos..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn eat(&mut self, token: &str) -> bool {
        let found = self.s[self.pos..].starts_with(token);
        if found {
            self.pos += token.len();
        }
        found
    }

    /// Skip white space and `#` comments.
    fn skip_space(&mut self) {
        while let Some(c) = self.peek() {
            if c == '#' {
                self.pos = self.s[self.pos..]
                    .find('\n')
                    .map_or(self.s.len(), |n| self.pos + n);
            } else if c.is_whitespace() {
                self.pos += c.len_utf8();
            } else {
                break;
            }
        }
    }

    pub fn next_statement(&mut self) -> Result<Option<Statement<'a>>, SyntaxError> {
        self.skip_space();
        let start = self.pos;
        match self.peek() {
            None => Ok(None),
            Some('[') => {
                if self.eat("[record]") {
                    Ok(Some(Statement::RecordEnd))
                } else {
                    self.err("expected `[record]`")
                }
            }
            Some(sigil @ ('$' | '@' | '%')) => {
                self.pos += 1;
                let name_start = self.pos;
                while self
                    .peek()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    self.pos += 1;
                }
                let name = &self.s[name_start..self.pos];
                if name.is_empty() {
                    return self.err(format!("expected a name after `{sigil}`"));
                }
                self.skip_space();
                if !self.eat("=") {
                    return self.err(format!("expected `=` after `{sigil}{name}`"));
                }
                self.skip_space();
                let value_start = self.pos;
                match self.assigned(sigil, name) {
                    Ok((value, end)) => Ok(Some(Statement::Assign {
                        sigil,
                        name,
                        value,
                        text: self.s[start..end].trim_end(),
                    })),
                    Err(error) => {
                        self.pos = value_start;
                        Ok(Some(Statement::Unread {
                            sigil,
                            name,
                            text: self.statement_text(start)?,
                            error,
                        }))
                    }
                }
            }
            Some(_) => self
                .statement_text(start)
                .map(|t| Some(Statement::Other(t))),
        }
    }

    /// The value of `{sigil}{name} = ` and where it ends, its `;` read.
    fn assigned(&mut self, sigil: char, name: &str) -> Result<(PerlValue, usize), SyntaxError> {
        let value = if sigil == '$' {
            self.value(MAX_DEPTH)?
        } else if self.peek() == Some('(') {
            self.list(MAX_DEPTH)?
        } else {
            return self.err(format!("expected `(` after `{sigil}{name} =`"));
        };
        let end = self.pos;
        self.skip_space();
        if !self.eat(";") {
            self.pos = end;
            return self.err(format!("expected `;` after `{sigil}{name}`"));
        }
        Ok((value, end))
    }

    /// The statement begun at `start`, up to its `;`, which is read.
    fn statement_text(&mut self, start: usize) -> Result<&'a str, SyntaxError> {
        loop {
            match self.peek() {
                None => return self.err("statement without `;`"),
                Some(';') => {
                    let text = self.s[start..self.pos].trim_end();
                    self.pos += 1;
                    return Ok(text);
                }
                Some('\'') => {
                    self.single_quoted()?;
                }
                Some('"') => {
                    self.double_quoted()?;
                }
                Some(_) => {
                    self.bump();
                }
            }
        }
    }

    /// A list `( … )`, `[ … ]` or `{ … }`; items are separated by `,` or `=>`.
    /// It may hold lists `depth` deep.
    fn list(&mut self, depth: usize) -> Result<PerlValue, SyntaxError> {
        let Some(depth) = depth.checked_sub(1) else {
            return self.err(format!("lists nested more than {MAX_DEPTH} deep"));
        };
        let close = match self.bump() {
            Some('(') => ')',
            Some('[') => ']',
            Some('{') => '}',
            _ => return self.err("expected a list"),
        };
        let mut items = Vec::new();
        loop {
            self.skip_space();
            if self.peek() == Some(close) {
                self.pos += 1;
                return Ok(PerlValue::List(items));
            }
            items.push(self.value(depth)?);
            self.skip_space();
            if !(self.eat(",") || self.eat("=>")) && self.peek() != Some(close) {
                return self.err(format!("expected `,` or `{close}` in a list"));
            }
        }
    }

    fn value(&mut self, depth: usize) -> Result<PerlValue, SyntaxError> {
        match self.peek() {
            Some('\'') => self.single_quoted().map(PerlValue::Str),
            Some('"') => self.double_quoted().map(PerlValue::Str),
            Some('(' | '[' | '{') => self.list(depth),
            _ => {
                let start = self.pos;
                while self
                    .peek()
                    .is_some_and(|c| c.is_alphanumeric() || matches!(c, '.' | '+' | '-' | '_'))
                {
                    self.bump();
                }
                match &self.s[start..self.pos] {
                    "" => self.err("expected a value"),
                    "undef" => Ok(PerlValue::Undef),
                    word => Ok(PerlValue::Str(word.to_owned())),
                }
            }
        }
    }

    /// `'…'`: only `\\` and `\'` are escapes, as in Perl.
    fn single_quoted(&mut self) -> Result<String, SyntaxError> {
        let start = self.pos;
        self.pos += 1;
        let mut out = String::new();
        loop {
            match self.bump() {
                None => return self.unterminated(start),
                Some('\'') => return Ok(out),
                Some('\\') if matches!(self.peek(), Some('\\' | '\'')) => {
                    out.extend(self.bump());
                }
                Some(c) => out.push(c),
            }
        }
    }

    /// `"…"` as Data::Dumper writes it: `$` and `@` come escaped, so nothing
    /// interpolates; `\x{…}` carries the characters outside ASCII and `\NNN`
    /// (octal) the control characters.
    fn double_quoted(&mut self) -> Result<String, SyntaxError> {
        let start = self.pos;
        self.pos += 1;
        let mut out = String::new();
        loop {
            match self.bump() {
                None => return self.unterminated(start),
                Some('"') => return Ok(out),
                Some('\\') => match self.bump() {
                    None => return self.unterminated(start),
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('f') => out.push('\x0c'),
                    Some('a') => out.push('\x07'),
                    Some('e') => out.push('\x1b'),
                    Some('b') => out.push('\x08'),
                    Some(d @ '0'..='7') => out.push(self.octal_escape(d)),
                    Some('x') => out.push(self.hex_escape()?),
                    Some(c) => out.push(c),
                },
                Some(c) => out.push(c),
            }
        }
    }

    /// The error for a string opened at `start` and never closed.
    fn unterminated<T>(&mut self, start: usize) -> Result<T, SyntaxError> {
        self.pos = start;
        self.err("unterminated string")
    }

    /// The character of an octal escape of up to three digits, `first` the
    /// one already read.
    fn octal_escape(&mut self, first: char) -> char {
        let mut code = first as u32 - '0' as u32;
        for _ in 0..2 {
            match self.peek().and_then(|c| c.to_digit(8)) {
                Some(d) => {
                    code = code * 8 + d;
                    self.pos += 1;
                }
                None => break,
            }
        }
        char::from_u32(code).unwrap_or(char::REPLACEMENT_CHARACTER)
    }

    /// The character of a `\x{HEX}` or `\xHH` escape, the `\x` already read.
    fn hex_escape(&mut self) -> Result<char, SyntaxError> {
        let digits = if self.eat("{") {
            let start = self.pos;
            let Some(n) = self.s[start..].find('}') else {
                return self.err("unterminated `\\x{`");
            };
            self.pos = start + n + 1;
            &self.s[start..start + n]
        } else {
            let start = self.pos;
            while self.pos - start < 2 && self.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
                self.pos += 1;
            }
            &self.s[start..self.pos]
        };
        match u32::from_str_radix(digits, 16)
            .ok()
            .and_then(char::from_u32)
        {
            Some(c) => Ok(c),
            None => self.err(format!("bad `\\x` escape `{digits}`")),
        }
    }
}
