// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026 Polyglot Studio contributors

//! A small, tolerant PGN tokenizer and game reader.
//!
//! Book compilation only needs four things from a PGN archive:
//!
//! 1. the `Result` tag,
//! 2. the optional `FEN` and `Variant` tags,
//! 3. the moves of the main line,
//! 4. enough source information to report a useful error.
//!
//! Comments, variations, NAGs and move numbers are intentionally skipped. The
//! reader is streaming, so a large PGN archive is never loaded into memory as a
//! whole.
//!
//! # Extending the parser
//!
//! To support another PGN feature, start with [`Token`] and [`Lexer`]. Add the
//! smallest token that represents the new syntax, teach [`Lexer::next_token`]
//! to recognise it, and then decide whether [`PgnReader::next_game`] should
//! keep it or ignore it. The book engine only sees [`Game`], so parser changes
//! do not leak into the engine.

use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use anyhow::{bail, Context, Result};

/// The lexical units understood by the reader.
///
/// `Symbol` is deliberately broad: it covers SAN moves, tag names and the
/// result spellings `1-0`, `0-1` and `1/2-1/2` (which are promoted to
/// [`Token::Result`]). This keeps the lexer independent of the move parser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Token {
    /// `[`
    TagStart,
    /// `]`
    TagEnd,
    /// `(`
    OpenParen,
    /// `)`
    CloseParen,
    /// `.` — move-number punctuation.
    Dot,
    /// `!`, `?`, `$12`, or a similar annotation.
    Nag,
    /// A move, tag name, or any other word-like symbol.
    Symbol(String),
    /// A decimal integer, usually a move number.
    Integer(String),
    /// A quoted tag value.
    Str(String),
    /// A game result token.
    Result(String),
    /// `<` or `>` (accepted and ignored for tolerance).
    Other(char),
    /// End of input.
    Eof,
}

/// A streaming byte lexer with line/column tracking for diagnostics.
///
/// The lexer keeps only a single look-ahead byte through [`BufRead`], so it is
/// suitable for multi-gigabyte PGN archives.
pub struct Lexer<R: BufRead> {
    reader: R,
    line: u32,
    column: u32,
}

impl<R: BufRead> Lexer<R> {
    /// Wraps a buffered reader. The initial position is line 1, column 0.
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            line: 1,
            column: 0,
        }
    }

    /// The current 1-based source line. Useful for error messages.
    pub fn line(&self) -> u32 {
        self.line
    }

    fn peek(&mut self) -> Result<Option<u8>> {
        let byte = {
            let buf = self.reader.fill_buf().context("reading PGN")?;
            buf.first().copied()
        };
        Ok(byte)
    }

    fn next_byte(&mut self) -> Result<Option<u8>> {
        let byte = {
            let buf = self.reader.fill_buf().context("reading PGN")?;
            buf.first().copied()
        };
        if let Some(b) = byte {
            self.reader.consume(1);
            if b == b'\n' {
                self.line += 1;
                self.column = 0;
            } else {
                self.column += 1;
            }
        }
        Ok(byte)
    }

    fn skip_line(&mut self) -> Result<()> {
        while let Some(b) = self.next_byte()? {
            if b == b'\n' {
                break;
            }
        }
        Ok(())
    }

    fn skip_ignored(&mut self) -> Result<()> {
        // Tolerate a UTF-8 byte-order mark at the very beginning.
        if self.line == 1 && self.column == 0 && self.peek()? == Some(0xEF) {
            self.next_byte()?;
            if self.peek()? == Some(0xBB) {
                self.next_byte()?;
                if self.peek()? == Some(0xBF) {
                    self.next_byte()?;
                }
            }
        }
        loop {
            let Some(b) = self.peek()? else {
                return Ok(());
            };
            match b {
                b' ' | b'\t' | b'\r' | b'\n' => {
                    self.next_byte()?;
                }
                b'{' => {
                    self.next_byte()?;
                    loop {
                        match self.next_byte()? {
                            Some(b'}') => break,
                            Some(_) => {}
                            None => bail!("unterminated comment at line {}", self.line),
                        }
                    }
                }
                b';' => {
                    self.next_byte()?;
                    self.skip_line()?;
                }
                b'%' if self.column == 0 => {
                    self.next_byte()?;
                    self.skip_line()?;
                }
                _ => return Ok(()),
            }
        }
    }

    fn read_symbol(&mut self) -> Result<Token> {
        let mut bytes = Vec::with_capacity(16);
        while let Some(b) = self.peek()? {
            if is_symbol_next(b) {
                bytes.push(b);
                self.next_byte()?;
            } else {
                break;
            }
        }
        let text = String::from_utf8_lossy(&bytes).into_owned();
        if text.is_empty() {
            bail!("empty symbol at line {}", self.line);
        }
        if text.chars().all(|c| c.is_ascii_digit()) {
            Ok(Token::Integer(text))
        } else if matches!(text.as_str(), "1-0" | "0-1" | "1/2-1/2") {
            Ok(Token::Result(text))
        } else {
            Ok(Token::Symbol(text))
        }
    }

    fn read_string(&mut self) -> Result<String> {
        let mut bytes = Vec::new();
        loop {
            let Some(b) = self.next_byte()? else {
                bail!("unterminated string at line {}", self.line);
            };
            match b {
                b'"' => break,
                b'\\' => {
                    let Some(escaped) = self.next_byte()? else {
                        bail!("unterminated escape at line {}", self.line);
                    };
                    if escaped == b'"' || escaped == b'\\' {
                        bytes.push(escaped);
                    } else {
                        bytes.push(b'\\');
                        bytes.push(escaped);
                    }
                }
                _ => bytes.push(b),
            }
        }
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    /// Reads the next token, skipping whitespace and comments.
    ///
    /// Comments (`{...}`, `;...`, and line-leading `%...`) are treated as
    /// whitespace. An unterminated comment or string is reported as an error
    /// with the current line number.
    pub fn next_token(&mut self) -> Result<Token> {
        self.skip_ignored()?;
        let Some(b) = self.peek()? else {
            return Ok(Token::Eof);
        };

        match b {
            b'[' => {
                self.next_byte()?;
                Ok(Token::TagStart)
            }
            b']' => {
                self.next_byte()?;
                Ok(Token::TagEnd)
            }
            b'(' => {
                self.next_byte()?;
                Ok(Token::OpenParen)
            }
            b')' => {
                self.next_byte()?;
                Ok(Token::CloseParen)
            }
            b'.' => {
                self.next_byte()?;
                Ok(Token::Dot)
            }
            b'*' => {
                self.next_byte()?;
                Ok(Token::Result("*".to_owned()))
            }
            b'<' | b'>' => {
                self.next_byte()?;
                Ok(Token::Other(b as char))
            }
            b'"' => {
                self.next_byte()?;
                Ok(Token::Str(self.read_string()?))
            }
            b'$' => {
                self.next_byte()?;
                let mut digits = 0;
                while let Some(d) = self.peek()? {
                    if d.is_ascii_digit() {
                        digits += 1;
                        self.next_byte()?;
                    } else {
                        break;
                    }
                }
                if digits == 0 {
                    bail!("malformed NAG at line {}", self.line);
                }
                Ok(Token::Nag)
            }
            b'!' | b'?' => {
                let first = b;
                self.next_byte()?;
                if let Some(second) = self.peek()? {
                    let pair = match first {
                        b'!' => second == b'!' || second == b'?',
                        b'?' => second == b'?' || second == b'!',
                        _ => false,
                    };
                    if pair {
                        self.next_byte()?;
                    }
                }
                Ok(Token::Nag)
            }
            _ if b.is_ascii_alphanumeric() => self.read_symbol(),
            _ => bail!("unexpected character {:?} at line {}", b as char, self.line),
        }
    }
}

fn is_symbol_next(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'#' | b'=' | b':' | b'-' | b'/')
}

/// One PGN game, reduced to the parts the book engine needs.
#[derive(Clone, Debug, Default)]
pub struct Game {
    /// Tag pairs in source order. Look them up with [`Game::tag`].
    pub tags: Vec<(String, String)>,
    /// Main-line moves as written in the source (still SAN strings).
    pub moves: Vec<String>,
    /// The result token found in the movetext, if any.
    pub result_token: Option<String>,
    /// Source line where the game started, for diagnostics.
    pub line: u32,
}

impl Game {
    /// Looks up a tag by name, ignoring ASCII case.
    pub fn tag(&self, name: &str) -> Option<&str> {
        self.tags
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// Streaming game reader with one token of pushback.
///
/// `next_game` is deliberately tolerant: a game without tags is accepted, an
/// unterminated result is accepted at EOF, and a new tag section is treated as
/// the start of the next game. This makes the GUI usable with imperfect
/// real-world PGN collections; strict mode is enforced later by the engine.
pub struct PgnReader<R: BufRead> {
    lexer: Lexer<R>,
    pushback: Option<Token>,
    /// 1-based number of games yielded so far.
    pub game_number: u64,
}

impl PgnReader<BufReader<File>> {
    /// Opens a PGN file with a buffered reader.
    pub fn open(path: &Path) -> Result<Self> {
        let file =
            File::open(path).with_context(|| format!("opening PGN file {}", path.display()))?;
        Ok(Self::new(BufReader::new(file)))
    }
}

impl<R: BufRead> PgnReader<R> {
    /// Creates a reader over any buffered byte source.
    pub fn new(reader: R) -> Self {
        Self {
            lexer: Lexer::new(reader),
            pushback: None,
            game_number: 0,
        }
    }

    fn read_token(&mut self) -> Result<Token> {
        if let Some(token) = self.pushback.take() {
            Ok(token)
        } else {
            self.lexer.next_token()
        }
    }

    fn push_token(&mut self, token: Token) {
        self.pushback = Some(token);
    }

    /// Consumes consecutive tag pairs until the next movetext token.
    fn read_tags(&mut self) -> Result<Vec<(String, String)>> {
        let mut tags = Vec::new();
        loop {
            let name = self.read_token()?;
            let value = self.read_token()?;
            let end = self.read_token()?;
            match (name, value, end) {
                (Token::Symbol(name), Token::Str(value), Token::TagEnd) => {
                    tags.push((name, value));
                }
                _ => {
                    bail!(
                        "malformed tag near line {} (expected [Name \"Value\"])",
                        self.lexer.line()
                    )
                }
            }

            let next = self.read_token()?;
            if !matches!(next, Token::TagStart) {
                self.push_token(next);
                return Ok(tags);
            }
        }
    }

    /// Skips a parenthesised variation, including nested variations.
    fn skip_variation(&mut self) -> Result<()> {
        let mut depth = 1usize;
        while depth > 0 {
            match self.read_token()? {
                Token::Eof => bail!("unterminated variation at line {}", self.lexer.line()),
                Token::OpenParen => depth += 1,
                Token::CloseParen => depth -= 1,
                _ => {}
            }
        }
        Ok(())
    }

    /// Collects main-line symbols until the game ends.
    ///
    /// `first` is passed in because the caller has already read the token that
    /// follows the tag block (or the first token of a tagless game).
    fn read_movetext(
        &mut self,
        first: Token,
        moves: &mut Vec<String>,
        result_token: &mut Option<String>,
    ) -> Result<()> {
        let mut token = first;
        loop {
            match token {
                Token::Eof => return Ok(()),
                Token::TagStart => {
                    self.push_token(Token::TagStart);
                    return Ok(());
                }
                Token::Result(result) => {
                    *result_token = Some(result);
                    return Ok(());
                }
                Token::Symbol(mv) => moves.push(mv),
                Token::OpenParen => self.skip_variation()?,
                Token::Integer(_)
                | Token::Dot
                | Token::Nag
                | Token::CloseParen
                | Token::TagEnd
                | Token::Str(_)
                | Token::Other(_) => {}
            }
            token = self.read_token()?;
        }
    }

    /// Reads the next game, or returns `None` at end of input.
    ///
    /// Tag parsing consumes complete `[Name "Value"]` triplets. Movetext parsing
    /// walks tokens until a result token, EOF, or the next tag section. Variation
    /// trees are skipped recursively so only the main line reaches the engine.
    pub fn next_game(&mut self) -> Result<Option<Game>> {
        loop {
            let start_line = self.lexer.line();
            let first = self.read_token()?;
            match first {
                Token::Eof => return Ok(None),
                Token::TagStart => {
                    let tags = self.read_tags()?;
                    let mut moves = Vec::new();
                    let mut result_token = None;
                    let first_movetext = self.read_token()?;
                    self.read_movetext(first_movetext, &mut moves, &mut result_token)?;
                    if tags.is_empty() && moves.is_empty() && result_token.is_none() {
                        continue;
                    }
                    self.game_number += 1;
                    return Ok(Some(Game {
                        tags,
                        moves,
                        result_token,
                        line: start_line,
                    }));
                }
                Token::Symbol(_)
                | Token::Integer(_)
                | Token::Dot
                | Token::Nag
                | Token::OpenParen
                | Token::Result(_) => {
                    let mut moves = Vec::new();
                    let mut result_token = None;
                    self.read_movetext(first, &mut moves, &mut result_token)?;
                    if moves.is_empty() && result_token.is_none() {
                        continue;
                    }
                    self.game_number += 1;
                    return Ok(Some(Game {
                        tags: Vec::new(),
                        moves,
                        result_token,
                        line: start_line,
                    }));
                }
                Token::TagEnd | Token::CloseParen | Token::Str(_) | Token::Other(_) => {}
            }
        }
    }
}
