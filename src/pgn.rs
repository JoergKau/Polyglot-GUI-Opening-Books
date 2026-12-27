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
//! # Malformed input
//!
//! Only I/O failures are returned as errors. Anything wrong with the text is
//! confined to the game it occurs in: the reader resynchronises at the next tag
//! or game and reports the reason in [`Game::error`]. The engine then skips that
//! game, or aborts if strict parsing is enabled.
//!
//! # Extending the parser
//!
//! To support another PGN feature, start with [`Token`] and [`Lexer`]. Add the
//! smallest token that represents the new syntax, teach [`Lexer::next_token`]
//! to recognise it, and then decide whether [`PgnReader::next_game`] should
//! keep it or ignore it. The book engine only sees [`Game`], so parser changes
//! do not leak into the engine.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use anyhow::{Context, Result};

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
    /// `!`, `?`, `$12`, `±`, `+-`, or a similar annotation.
    Nag,
    /// A move, tag name, or any other word-like symbol.
    ///
    /// Unknown characters also end up here. They never form a legal move, so
    /// the affected game is rejected during move validation.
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
/// The lexer keeps only a few look-ahead bytes, so it is suitable for
/// multi-gigabyte PGN archives.
pub struct Lexer<R: BufRead> {
    reader: R,
    /// Bytes handed back by [`Lexer::at_event_tag`]; read before `reader`.
    unread: VecDeque<u8>,
    /// First syntax problem since the last [`Lexer::take_problem`].
    problem: Option<String>,
    line: u32,
    column: u32,
    /// Bytes taken from `reader`.
    position: u64,
}

impl<R: BufRead> Lexer<R> {
    /// Wraps a buffered reader. The initial position is line 1, column 0.
    pub fn new(reader: R) -> Self {
        Self {
            reader,
            unread: VecDeque::new(),
            problem: None,
            line: 1,
            column: 0,
            position: 0,
        }
    }

    /// The current 1-based source line. Useful for error messages.
    pub fn line(&self) -> u32 {
        self.line
    }

    /// Returns and clears the first syntax problem seen since the last call.
    pub fn take_problem(&mut self) -> Option<String> {
        self.problem.take()
    }

    fn report(&mut self, problem: String) {
        self.problem.get_or_insert(problem);
    }

    fn peek(&mut self) -> Result<Option<u8>> {
        if let Some(&byte) = self.unread.front() {
            return Ok(Some(byte));
        }
        let buf = self.reader.fill_buf().context("reading PGN")?;
        Ok(buf.first().copied())
    }

    fn next_byte(&mut self) -> Result<Option<u8>> {
        let byte = self.peek()?;
        if let Some(b) = byte {
            if self.unread.pop_front().is_none() {
                self.reader.consume(1);
                self.position += 1;
            }
            if b == b'\n' {
                self.line += 1;
                self.column = 0;
            } else {
                self.column += 1;
            }
        }
        Ok(byte)
    }

    /// Checks whether `literal` comes next, without consuming it.
    ///
    /// The literal must not contain a newline.
    fn is_next(&mut self, literal: &[u8]) -> Result<bool> {
        let column = self.column;
        let mut matched = 0;
        while matched < literal.len() && self.peek()? == Some(literal[matched]) {
            self.next_byte()?;
            matched += 1;
        }
        for &byte in literal[..matched].iter().rev() {
            self.unread.push_front(byte);
        }
        self.column = column;
        Ok(matched == literal.len())
    }

    /// Checks for `[Event "` at the start of a line without consuming it.
    ///
    /// PGN games begin with this tag, so finding it inside a comment means that
    /// the comment was never closed.
    fn at_event_tag(&mut self) -> Result<bool> {
        Ok(self.column == 0 && self.is_next(b"[Event \"")?)
    }

    fn skip_comment(&mut self) -> Result<()> {
        let start = self.line;
        loop {
            if self.at_event_tag()? {
                break;
            }
            match self.next_byte()? {
                Some(b'}') => return Ok(()),
                Some(_) => {}
                None => break,
            }
        }
        self.report(format!("unterminated comment at line {start}"));
        Ok(())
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
                // Control characters include the Ctrl-Z that ends old DOS files.
                _ if b == b' ' || b.is_ascii_control() => {
                    self.next_byte()?;
                }
                b'{' => {
                    self.next_byte()?;
                    self.skip_comment()?;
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
        // `e.p.` belongs to the move (`exd6e.p.`) or stands alone (`exd6 e.p.`).
        // Its dots must not be read as move-number punctuation.
        if bytes.last() == Some(&b'e') && self.is_next(b".p")? {
            for _ in 0..2 {
                bytes.extend(self.next_byte()?);
            }
            if self.peek()? == Some(b'.') {
                bytes.extend(self.next_byte()?);
            }
        }
        let text = decode_text(bytes);
        if text.chars().all(|c| c.is_ascii_digit()) {
            Ok(Token::Integer(text))
        } else if let Some(result) = parse_result(&text) {
            Ok(Token::Result(result.to_owned()))
        } else {
            Ok(Token::Symbol(text))
        }
    }

    /// Reads a run that does not start like a move, such as `--`, `±` or `½-½`.
    ///
    /// Known annotations are ignored. Everything else is kept as a symbol, so
    /// a figurine move like `♘f3` can never be mistaken for the pawn move `f3`.
    fn read_other(&mut self) -> Result<Token> {
        let mut bytes = Vec::new();
        while let Some(b) = self.peek()? {
            if !bytes.is_empty() && !is_symbol_next(b) && b.is_ascii() {
                break;
            }
            bytes.push(b);
            self.next_byte()?;
            if b.is_ascii() && !is_symbol_next(b) {
                break;
            }
        }
        let text = decode_text(bytes);
        Ok(if let Some(result) = parse_result(&text) {
            Token::Result(result.to_owned())
        } else if is_annotation(&text) {
            Token::Nag
        } else {
            Token::Symbol(text)
        })
    }

    fn read_string(&mut self) -> Result<String> {
        let start = self.line;
        let mut bytes = Vec::new();
        loop {
            // A tag at the start of a line means the closing quote is missing.
            let next = if self.column == 0 && self.peek()? == Some(b'[') {
                None
            } else {
                self.next_byte()?
            };
            match next {
                None => {
                    self.report(format!("unterminated string at line {start}"));
                    break;
                }
                Some(b'"') => break,
                Some(b'\\') => match self.peek()? {
                    Some(escaped @ (b'"' | b'\\')) => {
                        self.next_byte()?;
                        bytes.push(escaped);
                    }
                    _ => bytes.push(b'\\'),
                },
                Some(b) => bytes.push(b),
            }
        }
        Ok(decode_text(bytes))
    }

    /// Reads the next token, skipping whitespace and comments.
    ///
    /// Comments (`{...}`, `;...`, and line-leading `%...`) are treated as
    /// whitespace. Only I/O failures are errors; an unterminated comment or
    /// string is available from [`Lexer::take_problem`].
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
                while self.peek()?.is_some_and(|d| d.is_ascii_digit()) {
                    digits += 1;
                    self.next_byte()?;
                }
                Ok(if digits == 0 {
                    Token::Symbol("$".to_owned())
                } else {
                    Token::Nag
                })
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
            _ => self.read_other(),
        }
    }
}

fn is_symbol_next(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'#' | b'=' | b':' | b'-' | b'/')
}

/// Decodes text as UTF-8 or, if that is not possible, as Windows-1252.
///
/// The PGN standard prescribes Latin-1, of which Windows-1252 is a superset,
/// while newer files use UTF-8. Deciding per string also handles archives that
/// were concatenated from both kinds.
fn decode_text(bytes: Vec<u8>) -> String {
    /// Characters for 0x80–0x9F. Unassigned bytes keep their code point.
    const WINDOWS: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž',
        '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}',
        'ž', 'Ÿ',
    ];
    String::from_utf8(bytes).unwrap_or_else(|error| {
        error
            .into_bytes()
            .into_iter()
            .map(|byte| match byte {
                0x80..=0x9f => WINDOWS[usize::from(byte - 0x80)],
                _ => char::from(byte),
            })
            .collect()
    })
}

/// Maps the common spellings of a finished game to the PGN result.
fn parse_result(text: &str) -> Option<&'static str> {
    match text {
        "1-0" => Some("1-0"),
        "0-1" => Some("0-1"),
        "1/2-1/2" | "1/2" | "½-½" | "½–½" | "½" => Some("1/2-1/2"),
        _ => None,
    }
}

/// Recognises evaluation signs that some programs write instead of a NAG.
///
/// `--` is deliberately absent: it is a null move, which a book cannot store.
fn is_annotation(text: &str) -> bool {
    const SIGNS: &str = "±∓⩲⩱=∞⯹□■○●⊕⨁⊙⨀⟳↻↑→⇆⇄⇔△∆Δ⌓≥≤‼⁇⁉⁈\u{a0}\u{fe0e}\u{fe0f}\u{feff}";
    matches!(
        text,
        "+" | "++"
            | "#"
            | "+-"
            | "-+"
            | "+/-"
            | "-/+"
            | "+/="
            | "=/+"
            | "+="
            | "=+"
            | "+--"
            | "--+"
    ) || text.chars().all(|character| SIGNS.contains(character))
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
    /// Why the game could not be read completely, if its syntax is broken.
    ///
    /// The other fields then hold whatever was readable and must not be used
    /// for a book.
    pub error: Option<String>,
}

impl Game {
    /// Looks up a tag by name, ignoring ASCII case.
    pub fn tag(&self, name: &str) -> Option<&str> {
        self.tags
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The game result as `1-0`, `0-1`, `1/2-1/2` or `*`.
    ///
    /// The `Result` tag has priority. If it is missing or not a valid result,
    /// the result written after the moves is used.
    pub fn result(&self) -> &'static str {
        match self.tag("Result").map(str::trim) {
            Some("*") => "*",
            tag => tag
                .and_then(parse_result)
                .or_else(|| self.result_token.as_deref().and_then(parse_result))
                .unwrap_or("*"),
        }
    }
}

/// Streaming game reader with token pushback.
///
/// `next_game` is deliberately tolerant: a game without tags is accepted, an
/// unterminated result is accepted at EOF, and a new tag section is treated as
/// the start of the next game. Broken syntax only affects the game it occurs in;
/// see [`Game::error`]. This makes the GUI usable with imperfect
/// real-world PGN collections; strict mode is enforced later by the engine.
pub struct PgnReader<R: BufRead> {
    lexer: Lexer<R>,
    /// Tokens to read again; the last one comes first.
    pushback: Vec<Token>,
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
            pushback: Vec::new(),
            game_number: 0,
        }
    }

    /// Number of bytes read so far, for progress reporting.
    pub fn position(&self) -> u64 {
        self.lexer.position
    }

    fn read_token(&mut self) -> Result<Token> {
        if let Some(token) = self.pushback.pop() {
            Ok(token)
        } else {
            self.lexer.next_token()
        }
    }

    fn push_token(&mut self, token: Token) {
        self.pushback.push(token);
    }

    /// Consumes consecutive tag pairs until the next movetext token.
    ///
    /// The caller has already read the first `[`. A malformed tag is reported
    /// and skipped; the remaining tags are still read.
    fn read_tags(&mut self) -> Result<Vec<(String, String)>> {
        let mut tags: Vec<(String, String)> = Vec::new();
        loop {
            let line = self.lexer.line();
            match self.read_tag()? {
                Ok((name, value)) => {
                    // A broken tag or comment may have swallowed the movetext
                    // after it. An Event tag then belongs to the next game.
                    if self.lexer.problem.is_some() && name == "Event" && !tags.is_empty() {
                        for token in [
                            Token::TagEnd,
                            Token::Str(value),
                            Token::Symbol(name),
                            Token::TagStart,
                        ] {
                            self.push_token(token);
                        }
                        return Ok(tags);
                    }
                    tags.push((name, value));
                }
                Err(unexpected) => {
                    self.lexer.report(format!(
                        "malformed tag at line {line} (expected [Name \"Value\"])"
                    ));
                    if self.lexer.line() == line {
                        self.lexer.skip_line()?;
                    } else {
                        // The tag was cut off; this token follows it.
                        self.push_token(unexpected);
                    }
                }
            }

            let next = self.read_token()?;
            if !matches!(next, Token::TagStart) {
                self.push_token(next);
                return Ok(tags);
            }
        }
    }

    /// Reads `Name "Value"]`, or returns the first token that does not fit.
    fn read_tag(&mut self) -> Result<std::result::Result<(String, String), Token>> {
        let name = match self.read_token()? {
            Token::Symbol(name) => name,
            other => return Ok(Err(other)),
        };
        let value = match self.read_token()? {
            Token::Str(value) => value,
            other => return Ok(Err(other)),
        };
        match self.read_token()? {
            Token::TagEnd => Ok(Ok((name, value))),
            other => Ok(Err(other)),
        }
    }

    /// Skips a parenthesised variation, including nested variations.
    ///
    /// A tag at the start of a line, or the end of the file, means that the
    /// variation was never closed.
    fn skip_variation(&mut self) -> Result<()> {
        let start = self.lexer.line();
        let mut depth = 1usize;
        while depth > 0 {
            match self.read_token()? {
                Token::OpenParen => depth += 1,
                Token::CloseParen => depth -= 1,
                token
                    if token == Token::Eof
                        || (token == Token::TagStart && self.lexer.column == 1) =>
                {
                    self.lexer
                        .report(format!("unterminated variation at line {start}"));
                    self.push_token(token);
                    return Ok(());
                }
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
                // A detached en-passant remark is not a move.
                Token::Symbol(mv) if matches!(mv.as_str(), "e.p." | "e.p" | "ep") => {}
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
    /// Broken syntax is returned as a game with [`Game::error`] set.
    pub fn next_game(&mut self) -> Result<Option<Game>> {
        loop {
            let start_line = self.lexer.line();
            let first = self.read_token()?;
            if let Some(problem) = self.lexer.take_problem() {
                // Broken text between two games, such as an unclosed comment
                // after a result. It must not be blamed on the next game.
                self.push_token(first);
                self.game_number += 1;
                return Ok(Some(Game {
                    line: start_line,
                    error: Some(problem),
                    ..Default::default()
                }));
            }
            match first {
                Token::Eof => return Ok(None),
                Token::TagStart => {
                    let tags = self.read_tags()?;
                    let mut moves = Vec::new();
                    let mut result_token = None;
                    let first_movetext = self.read_token()?;
                    self.read_movetext(first_movetext, &mut moves, &mut result_token)?;
                    let error = self.lexer.take_problem();
                    if error.is_none()
                        && tags.is_empty()
                        && moves.is_empty()
                        && result_token.is_none()
                    {
                        continue;
                    }
                    self.game_number += 1;
                    return Ok(Some(Game {
                        tags,
                        moves,
                        result_token,
                        line: start_line,
                        error,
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
                    let error = self.lexer.take_problem();
                    if error.is_none() && moves.is_empty() && result_token.is_none() {
                        continue;
                    }
                    self.game_number += 1;
                    return Ok(Some(Game {
                        tags: Vec::new(),
                        moves,
                        result_token,
                        line: start_line,
                        error,
                    }));
                }
                Token::TagEnd | Token::CloseParen | Token::Str(_) | Token::Other(_) => {}
            }
        }
    }
}
