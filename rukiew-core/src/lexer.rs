//! A lossless Rust tokenizer that keeps comments and source positions.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delim {
    Paren,
    Bracket,
    Brace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokKind {
    Ident,
    Lifetime,
    Str,
    Char,
    Number,
    Punct,
    Open(Delim),
    Close(Delim),
    Comment,
}

#[derive(Debug, Clone)]
pub struct Token {
    pub kind: TokKind,
    /// Byte range in the source.
    pub start: usize,
    pub end: usize,
    /// Zero based line of the first byte.
    pub line: usize,
    /// Byte column of the first byte.
    pub col: usize,
    /// Zero based line of the last byte.
    pub end_line: usize,
}

/// A tokenized source file.
#[derive(Debug)]
pub struct Source {
    pub text: String,
    pub tokens: Vec<Token>,
    line_starts: Vec<usize>,
    /// Set for tokens that are list separators, filled in by the syntax tree builder.
    pub is_sep: Vec<bool>,
}

impl Source {
    pub fn new(text: String) -> Result<Source, String> {
        let mut line_starts = vec![0];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(i + 1);
            }
        }
        let mut source = Source {
            text,
            tokens: Vec::new(),
            line_starts,
            is_sep: Vec::new(),
        };
        source.tokens = Lexer {
            src: &source,
            bytes: source.text.as_bytes(),
            pos: 0,
        }
        .run()?;
        source.is_sep = vec![false; source.tokens.len()];
        Ok(source)
    }

    pub fn text(&self, tok: usize) -> &str {
        let t = &self.tokens[tok];
        &self.text[t.start..t.end]
    }

    /// Token text, with trailing whitespace removed from comments.
    pub fn key_text(&self, tok: usize) -> &str {
        let text = self.text(tok);
        if self.tokens[tok].kind == TokKind::Comment {
            text.trim_end()
        } else {
            text
        }
    }

    pub fn is(&self, tok: usize, text: &str) -> bool {
        self.text(tok) == text
    }

    pub fn line_of(&self, byte: usize) -> usize {
        match self.line_starts.binary_search(&byte) {
            Ok(line) => line,
            Err(line) => line - 1,
        }
    }

    pub fn line_start(&self, line: usize) -> usize {
        self.line_starts[line]
    }

    /// The text of a line, without its newline.
    pub fn line_text(&self, line: usize) -> &str {
        let start = self.line_starts[line];
        let end = self
            .line_starts
            .get(line + 1)
            .map(|e| e - 1)
            .unwrap_or(self.text.len());
        self.text[start..end].trim_end_matches('\r')
    }

    /// Number of leading spaces of a line.
    pub fn line_indent(&self, line: usize) -> usize {
        let text = self.line_text(line);
        text.len() - text.trim_start().len()
    }

    /// The blank lines between two tokens.
    pub fn blank_lines(&self, a: usize, b: usize) -> impl Iterator<Item = usize> + '_ {
        (self.tokens[a].end_line + 1..self.tokens[b].line)
            .filter(|&l| self.line_text(l).trim().is_empty())
    }

    /// Whether the token is the first token on its line.
    pub fn starts_line(&self, tok: usize) -> bool {
        tok == 0 || self.tokens[tok - 1].end_line < self.tokens[tok].line
    }
}

struct Lexer<'a> {
    src: &'a Source,
    bytes: &'a [u8],
    pos: usize,
}

const PUNCTS: &[&str] = &[
    "<<=", "...", "..=", "::", "->", "=>", "==", "!=", "<=", ">=", "&&", "||", "+=", "-=", "*=",
    "/=", "%=", "^=", "&=", "|=", "<<", "..",
];

fn is_ident_start(c: char) -> bool {
    c == '_' || c.is_alphabetic()
}

fn is_ident_continue(c: char) -> bool {
    c == '_' || c.is_alphanumeric()
}

impl Lexer<'_> {
    fn peek(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn char_at(&self, pos: usize) -> Option<char> {
        self.src.text.get(pos..).and_then(|s| s.chars().next())
    }

    fn err(&self, msg: &str) -> String {
        let line = self.src.line_of(self.pos);
        format!("{msg} at line {}", line + 1)
    }

    fn run(mut self) -> Result<Vec<Token>, String> {
        let mut tokens = Vec::new();
        while self.pos < self.bytes.len() {
            let c = self.char_at(self.pos).unwrap();
            if c.is_whitespace() {
                self.pos += c.len_utf8();
                continue;
            }
            let start = self.pos;
            let kind = self.token(c)?;
            let line = self.src.line_of(start);
            tokens.push(Token {
                kind,
                start,
                end: self.pos,
                line,
                col: start - self.src.line_start(line),
                end_line: self.src.line_of(self.pos.saturating_sub(1).max(start)),
            });
        }
        Ok(tokens)
    }

    fn token(&mut self, c: char) -> Result<TokKind, String> {
        let b = self.bytes[self.pos];
        if b == b'/' && self.peek(1) == Some(b'/') {
            while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
                self.pos += 1;
            }
            // exclude a trailing \r, it is left for the whitespace skipper
            while self.pos > 0 && self.bytes[self.pos - 1] == b'\r' {
                self.pos -= 1;
            }
            return Ok(TokKind::Comment);
        }
        if b == b'/' && self.peek(1) == Some(b'*') {
            self.pos += 2;
            let mut depth = 1;
            while depth > 0 {
                if self.pos >= self.bytes.len() {
                    return Err(self.err("unterminated block comment"));
                }
                if self.bytes[self.pos] == b'/' && self.peek(1) == Some(b'*') {
                    depth += 1;
                    self.pos += 2;
                } else if self.bytes[self.pos] == b'*' && self.peek(1) == Some(b'/') {
                    depth -= 1;
                    self.pos += 2;
                } else {
                    self.pos += 1;
                }
            }
            return Ok(TokKind::Comment);
        }
        // raw strings, byte strings, c strings, raw identifiers
        if b == b'r' || b == b'b' || b == b'c' {
            let mut p = self.pos;
            if (b == b'b' || b == b'c') && self.bytes.get(p + 1) == Some(&b'r') {
                p += 2;
            } else if b == b'r' {
                p += 1;
            } else {
                p += 1;
                if self.bytes.get(p) == Some(&b'"') {
                    self.pos = p;
                    self.string()?;
                    return Ok(TokKind::Str);
                }
                if b == b'b' && self.bytes.get(p) == Some(&b'\'') {
                    self.pos = p;
                    self.char_literal()?;
                    return Ok(TokKind::Char);
                }
                p = usize::MAX;
            }
            if p != usize::MAX {
                let mut hashes = 0;
                let mut q = p;
                while self.bytes.get(q) == Some(&b'#') {
                    hashes += 1;
                    q += 1;
                }
                if self.bytes.get(q) == Some(&b'"') {
                    self.pos = q + 1;
                    loop {
                        if self.pos >= self.bytes.len() {
                            return Err(self.err("unterminated raw string"));
                        }
                        if self.bytes[self.pos] == b'"'
                            && (0..hashes).all(|i| self.bytes.get(self.pos + 1 + i) == Some(&b'#'))
                        {
                            self.pos += 1 + hashes;
                            break;
                        }
                        self.pos += 1;
                    }
                    return Ok(TokKind::Str);
                }
                if b == b'r' && hashes == 1 && self.char_at(q).is_some_and(is_ident_start) {
                    self.pos = q;
                    self.ident();
                    return Ok(TokKind::Ident);
                }
            }
        }
        if is_ident_start(c) {
            self.ident();
            return Ok(TokKind::Ident);
        }
        if c.is_ascii_digit() {
            self.number();
            return Ok(TokKind::Number);
        }
        match b {
            b'"' => {
                self.string()?;
                return Ok(TokKind::Str);
            }
            b'\'' => {
                // lifetime or char literal
                if self.peek(1) == Some(b'\\') {
                    self.char_literal()?;
                    return Ok(TokKind::Char);
                }
                let next = self.char_at(self.pos + 1);
                let after = next.and_then(|n| self.char_at(self.pos + 1 + n.len_utf8()));
                if after == Some('\'') {
                    self.char_literal()?;
                    return Ok(TokKind::Char);
                }
                if next.is_some_and(is_ident_start) {
                    self.pos += 1;
                    self.ident();
                    return Ok(TokKind::Lifetime);
                }
                self.char_literal()?;
                return Ok(TokKind::Char);
            }
            b'(' | b'[' | b'{' => {
                self.pos += 1;
                return Ok(TokKind::Open(match b {
                    b'(' => Delim::Paren,
                    b'[' => Delim::Bracket,
                    _ => Delim::Brace,
                }));
            }
            b')' | b']' | b'}' => {
                self.pos += 1;
                return Ok(TokKind::Close(match b {
                    b')' => Delim::Paren,
                    b']' => Delim::Bracket,
                    _ => Delim::Brace,
                }));
            }
            _ => {}
        }
        for p in PUNCTS {
            if self.bytes[self.pos..].starts_with(p.as_bytes()) {
                self.pos += p.len();
                return Ok(TokKind::Punct);
            }
        }
        if b.is_ascii_punctuation() {
            self.pos += 1;
            return Ok(TokKind::Punct);
        }
        Err(self.err(&format!("unexpected character {c:?}")))
    }

    fn ident(&mut self) {
        while let Some(c) = self.char_at(self.pos) {
            if is_ident_continue(c) {
                self.pos += c.len_utf8();
            } else {
                break;
            }
        }
    }

    fn number(&mut self) {
        let hex = self.bytes[self.pos] == b'0' && matches!(self.peek(1), Some(b'x' | b'X'));
        let mut seen_dot = false;
        while let Some(&b) = self.bytes.get(self.pos) {
            if b.is_ascii_alphanumeric() || b == b'_' {
                if !hex && (b == b'e' || b == b'E') && matches!(self.peek(1), Some(b'+' | b'-')) {
                    self.pos += 2;
                    continue;
                }
                self.pos += 1;
            } else if b == b'.' && !seen_dot && self.peek(1).is_some_and(|n| n.is_ascii_digit()) {
                seen_dot = true;
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn string(&mut self) -> Result<(), String> {
        debug_assert_eq!(self.bytes[self.pos], b'"');
        self.pos += 1;
        loop {
            match self.bytes.get(self.pos) {
                None => return Err(self.err("unterminated string")),
                Some(b'\\') => self.pos += 2,
                Some(b'"') => {
                    self.pos += 1;
                    // literal suffix
                    self.ident();
                    return Ok(());
                }
                Some(_) => self.pos += 1,
            }
        }
    }

    fn char_literal(&mut self) -> Result<(), String> {
        self.pos += 1;
        loop {
            match self.bytes.get(self.pos) {
                None | Some(b'\n') => return Err(self.err("unterminated char literal")),
                Some(b'\\') => self.pos += 2,
                Some(b'\'') => {
                    self.pos += 1;
                    return Ok(());
                }
                Some(_) => self.pos += 1,
            }
        }
    }
}
