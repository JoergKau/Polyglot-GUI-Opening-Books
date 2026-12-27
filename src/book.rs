// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026 Polyglot Studio contributors

//! Native Rust implementation of the opening-book engine.
//!
//! The module is intentionally self-contained so the GUI can perform book
//! operations without launching an external process. It provides the four
//! operations exposed by the application:
//!
//! * [`make_book`] — compile PGN games into weighted position/move records.
//! * [`merge_books`] — combine books by priority, by sum or by share.
//! * [`dump_book`] — write readable lines for one side.
//! * [`info_book`] — count line coverage and isolated positions.
//!
//! The on-disk representation is a sequence of 16-byte big-endian records:
//! an eight-byte Zobrist key, a two-byte move, a two-byte weight and four
//! bytes of learning data. A short header occupies leading records whose key
//! is zero.

use std::collections::HashSet;
use std::fmt;
use std::fs::{self, File};
use std::hash::{Hash, Hasher};
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ahash::{AHashMap, AHashSet, AHasher};
use anyhow::{anyhow, bail, Context, Result};
use shakmaty::fen::Fen;
use shakmaty::san::{San, SanPlus};
use shakmaty::zobrist::Zobrist64;
use shakmaty::{CastlingMode, Chess, Color, EnPassantMode, Move, Position, Role};

use crate::output::{same_file, OutputFile};
use crate::pgn::{Game, PgnReader};

const HEADER_COMMENT: &str = "Created by Polyglot.";
const MAX_SEARCH_DEPTH: usize = 1024;

/// Stack size for threads that call [`dump_book`] or [`info_book`].
///
/// Both follow book lines recursively, up to 1,024 plies deep. The usual 2 MiB
/// of a spawned thread are not enough for that in every build configuration.
pub const SEARCH_STACK_SIZE: usize = 64 * 1024 * 1024;

/// Marker error returned when a long-running operation observes the cancel flag.
///
/// The UI matches this with [`is_cancelled`] so a cancellation is reported as
/// a warning rather than as an unexpected failure.
#[derive(Debug)]
pub struct Cancelled;

impl fmt::Display for Cancelled {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("operation cancelled")
    }
}

impl std::error::Error for Cancelled {}

/// Creates the marker error used by cancellation paths.
pub fn cancelled() -> anyhow::Error {
    anyhow::Error::new(Cancelled)
}

fn check_cancelled(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(cancelled());
    }
    Ok(())
}

/// Returns `true` if an error was produced by cooperative cancellation.
pub fn is_cancelled(error: &anyhow::Error) -> bool {
    error.downcast_ref::<Cancelled>().is_some()
}

// ---------------------------------------------------------------------------
// Polyglot primitives
// ---------------------------------------------------------------------------

/// Computes the 64-bit Zobrist key used as the position identifier in a book.
///
/// The key includes the pieces, castling rights, side to move and — only when a
/// pawn is actually next to a double-pushed pawn — the en-passant file. That
/// last rule differs from FEN, which always records an en-passant target after
/// a double push. Using [`EnPassantMode::PseudoLegal`] keeps the key compatible
/// with existing books.
pub fn book_key(pos: &Chess) -> u64 {
    u64::from(pos.zobrist_hash::<Zobrist64>(EnPassantMode::PseudoLegal))
}

fn promotion_code(role: Role) -> u16 {
    match role {
        Role::Knight => 1,
        Role::Bishop => 2,
        Role::Rook => 3,
        Role::Queen => 4,
        _ => 0,
    }
}

/// Encodes a legal move in the book's 16-bit representation.
///
/// Layout:
///
/// * bits 0–5: target square (`a1 = 0`, `h8 = 63`)
/// * bits 6–11: origin square
/// * bits 12–14: promotion piece (`1 = knight` … `4 = queen`, `0 = none`)
///
/// Castling is encoded as the king capturing its own rook, which is the
/// convention used by Polyglot. En-passant captures are ordinary `from/to`
/// moves with no promotion bits.
pub fn encode_move(mv: Move) -> u16 {
    let (from, to, promotion) = match mv {
        Move::Normal {
            from,
            to,
            promotion,
            ..
        } => (from, to, promotion.map(promotion_code).unwrap_or(0)),
        Move::EnPassant { from, to } => (from, to, 0),
        Move::Castle { king, rook } => (king, rook, 0),
        Move::Put { .. } => (shakmaty::Square::A1, shakmaty::Square::A1, 0),
    };
    ((from.to_u32() as u16) << 6) | (to.to_u32() as u16) | (promotion << 12)
}

fn legal_move_map(pos: &Chess) -> AHashMap<u16, Move> {
    let mut map = AHashMap::new();
    for &mv in pos.legal_moves().iter() {
        map.insert(encode_move(mv), mv);
    }
    map
}

// ---------------------------------------------------------------------------
// Book file I/O
// ---------------------------------------------------------------------------

/// One on-disk book record.
///
/// The last four bytes are reserved for learning data. They are read and
/// written unchanged so merging books never loses information.
#[derive(Clone, Copy, Debug)]
pub struct BookEntry {
    /// Position key from [`book_key`].
    pub key: u64,
    /// Packed move from [`encode_move`].
    pub raw_move: u16,
    /// Relative move weight used by book readers.
    pub weight: u16,
    /// Opaque learning/comment payload.
    pub learn: u32,
}

impl BookEntry {
    fn new(key: u64, raw_move: u16, weight: u16) -> Self {
        Self {
            key,
            raw_move,
            weight,
            learn: 0,
        }
    }
}

/// Parsed book header metadata.
///
/// Variant names are stored as a list because a merged book can support more
/// than one variant. The comment is preserved for diagnostics and future
/// round-tripping; new books use a short fixed comment.
#[derive(Clone, Debug)]
pub struct BookHeader {
    pub variants: Vec<String>,
    pub comment: String,
}

/// Reads all non-header entries from a book.
///
/// Records with a zero key belong to the header and are skipped. The returned
/// vector preserves file order; callers that need key order should sort it.
pub fn read_book_entries(path: &Path) -> Result<Vec<BookEntry>> {
    let data = fs::read(path).with_context(|| format!("reading book {}", path.display()))?;
    if data.len() % 16 != 0 {
        bail!(
            "{} is not a valid Polyglot book (size is not a multiple of 16 bytes)",
            path.display()
        );
    }
    let mut entries = Vec::with_capacity(data.len() / 16);
    for record in data.as_chunks::<16>().0 {
        let key = u64::from_be_bytes(record[0..8].try_into().unwrap());
        let raw_move = u16::from_be_bytes([record[8], record[9]]);
        let weight = u16::from_be_bytes([record[10], record[11]]);
        let learn = u32::from_be_bytes([record[12], record[13], record[14], record[15]]);
        if key != 0 {
            entries.push(BookEntry {
                key,
                raw_move,
                weight,
                learn,
            });
        }
    }
    Ok(entries)
}

/// Reads the leading header records, if the file has one.
///
/// Books without a header return `Ok(None)`. Malformed headers return an error
/// so the merge operation cannot silently produce a corrupt result.
pub fn read_book_header(path: &Path) -> Result<Option<BookHeader>> {
    let mut reader = BufReader::new(
        File::open(path).with_context(|| format!("opening book {}", path.display()))?,
    );
    let mut text = Vec::new();
    let mut first = true;
    loop {
        let mut record = [0u8; 16];
        let mut read = 0usize;
        while read < record.len() {
            let n = reader.read(&mut record[read..])?;
            if n == 0 {
                break;
            }
            read += n;
        }
        if read == 0 {
            return Ok(None);
        }
        if read < 16 {
            bail!("{} has a truncated header", path.display());
        }
        if record[..8].iter().any(|b| *b != 0) {
            if first {
                return Ok(None);
            }
            bail!("{} has a malformed header", path.display());
        }
        first = false;
        let chunk = &record[8..16];
        if let Some(nul) = chunk.iter().position(|b| *b == 0) {
            text.extend_from_slice(&chunk[..nul]);
            break;
        }
        text.extend_from_slice(chunk);
    }

    let text = String::from_utf8_lossy(&text);
    let lines: Vec<&str> = text.split('\n').collect();
    if lines.first().copied() != Some("@PG@") {
        return Ok(None);
    }
    if lines.len() < 4 {
        bail!("{} has a malformed header", path.display());
    }
    let nbpredef: usize = lines[2].trim().parse().unwrap_or(0);
    let nbvariants: usize = lines[3].trim().parse().unwrap_or(0);
    let variants_start = 4usize;
    // The counts come from the file, so they can be arbitrarily large.
    let variants_end = variants_start.saturating_add(nbvariants).min(lines.len());
    let variants: Vec<String> = lines[variants_start..variants_end]
        .iter()
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty())
        .collect();

    let cf = nbvariants.saturating_add(1);
    let comment_start = variants_end
        .saturating_add(nbpredef.saturating_sub(cf))
        .min(lines.len());
    let comment = lines[comment_start..].join("\n");
    Ok(Some(BookHeader { variants, comment }))
}

/// Normalises variant names for a valid header.
///
/// The format allows lowercase names without spaces. Empty input falls back to
/// `normal` so a generated book always has a usable variant list.
fn sanitise_variants(variants: &[String]) -> Vec<String> {
    let mut result: Vec<String> = variants
        .iter()
        .map(|v| v.trim().to_ascii_lowercase().replace(' ', "-"))
        .filter(|v| !v.is_empty())
        .collect();
    if result.is_empty() {
        result.push("normal".to_owned());
    }
    result
}

/// Builds the textual header that precedes the binary records.
fn make_header(variants: &[String], comment: &str) -> String {
    let variants = sanitise_variants(variants);
    let nbvariants = variants.len();
    format!(
        "@PG@\n1.0\n{}\n{}\n{}\n{}",
        nbvariants + 1,
        nbvariants,
        variants.join("\n"),
        comment
    )
}

/// Packs a header string into the format's padded 16-byte records.
///
/// Each record uses a zero key in its first eight bytes and stores eight text
/// bytes in the second half. The text includes a trailing NUL and is padded to
/// a whole number of records.
fn raw_header(header: &str) -> Vec<u8> {
    let bytes = header.as_bytes();
    let b = bytes.len() + 1;
    let size = 2 * (8 * (b / 8) + if !b.is_multiple_of(8) { 8 } else { 0 });
    let mut out = Vec::with_capacity(size);
    for i in 0..b {
        if i % 8 == 0 {
            out.extend_from_slice(&[0u8; 8]);
        }
        out.push(if i < bytes.len() { bytes[i] } else { 0 });
    }
    while out.len() < size {
        out.push(0);
    }
    out
}

/// Writes the header and all records. The caller commits the file.
fn write_book<W: Write>(
    writer: &mut W,
    variants: &[String],
    entries: &[BookEntry],
    cancel: &AtomicBool,
) -> Result<()> {
    writer.write_all(&raw_header(&make_header(variants, HEADER_COMMENT)))?;
    for entry in entries {
        check_cancelled(cancel)?;
        if entry.key == 0 {
            continue;
        }
        writer.write_all(&entry.key.to_be_bytes())?;
        writer.write_all(&entry.raw_move.to_be_bytes())?;
        writer.write_all(&entry.weight.to_be_bytes())?;
        writer.write_all(&entry.learn.to_be_bytes())?;
    }
    Ok(())
}

/// Opens the optional cleaned PGN, refusing to replace a source archive.
fn create_cleaned_pgn(cleaned: Option<&Path>, sources: &[PathBuf]) -> Result<Option<OutputFile>> {
    let Some(path) = cleaned else {
        return Ok(None);
    };
    if let Some(source) = sources.iter().find(|source| same_file(path, source)) {
        bail!(
            "the cleaned PGN cannot overwrite the source PGN {}",
            source.display()
        );
    }
    let file = OutputFile::create(path)
        .with_context(|| format!("creating cleaned PGN {}", path.display()))?;
    Ok(Some(file))
}

// ---------------------------------------------------------------------------
// PGN sources
// ---------------------------------------------------------------------------

/// Resolves files and folders to the list of PGN files to read.
///
/// Folders are searched recursively for `.pgn` files, in alphabetical order.
/// Hidden files are ignored, which includes the `._*` companions that macOS
/// writes to foreign volumes. Links to folders are not followed. A file that is
/// reachable in several ways is read once.
pub fn collect_pgn_files(sources: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut seen = HashSet::new();
    for source in sources {
        let found = if source.is_dir() {
            pgn_files_in(source)?
        } else {
            vec![source.clone()]
        };
        for file in found {
            if seen.insert(fs::canonicalize(&file).unwrap_or_else(|_| file.clone())) {
                files.push(file);
            }
        }
    }
    if files.is_empty() {
        bail!("no PGN files were found in the selected sources");
    }
    Ok(files)
}

fn pgn_files_in(folder: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let context = || format!("reading folder {}", folder.display());
        for entry in fs::read_dir(&folder).with_context(context)? {
            let entry = entry.with_context(context)?;
            let path = entry.path();
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            if entry.file_type().with_context(context)?.is_dir() {
                folders.push(path);
            } else if path.is_file()
                && path
                    .extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("pgn"))
            {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

/// Reads the games of several PGN files as one continuous archive.
struct Archive {
    files: Vec<PathBuf>,
    /// Size of every file, taken when the archive was opened.
    sizes: Vec<u64>,
    /// Index of the file being read.
    current: usize,
    reader: Option<PgnReader<BufReader<File>>>,
}

impl Archive {
    fn open(sources: &[PathBuf]) -> Result<Self> {
        let files = collect_pgn_files(sources)?;
        let sizes = files
            .iter()
            .map(|file| {
                fs::metadata(file)
                    .map(|metadata| metadata.len())
                    .with_context(|| format!("opening PGN file {}", file.display()))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            files,
            sizes,
            current: 0,
            reader: None,
        })
    }

    fn next_game(&mut self) -> Result<Option<Game>> {
        while let Some(file) = self.files.get(self.current) {
            let reader = match &mut self.reader {
                Some(reader) => reader,
                empty => empty.insert(PgnReader::open(file)?),
            };
            let game = reader
                .next_game()
                .with_context(|| format!("reading {}", file.display()))?;
            if game.is_some() {
                return Ok(game);
            }
            self.reader = None;
            self.current += 1;
        }
        Ok(None)
    }

    /// Bytes read so far and in total.
    fn progress(&self) -> (u64, u64) {
        let finished: u64 = self.sizes[..self.current].iter().sum();
        let current = self.reader.as_ref().map_or(0, PgnReader::position);
        let total = self.sizes.iter().sum();
        // A file can grow while it is being read.
        ((finished + current).min(total), total)
    }

    /// Describes where the most recent game starts.
    fn location(&self, game: &Game) -> String {
        match self.files.get(self.current) {
            Some(file) if self.files.len() > 1 => format!(
                "{}, line {}",
                file.file_name().unwrap_or_default().to_string_lossy(),
                game.line
            ),
            _ => format!("line {}", game.line),
        }
    }
}

// ---------------------------------------------------------------------------
// make-book
// ---------------------------------------------------------------------------

/// Restricts which side's moves are retained in a generated book.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorFilter {
    /// Keep moves for both sides.
    Both,
    /// Keep only moves made by White.
    WhiteOnly,
    /// Keep only moves made by Black.
    BlackOnly,
}

/// Result-based game filter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ResultFilter {
    /// Keep every result, including unknown (`*`).
    #[default]
    Any,
    /// Keep only decisive games (`1-0` and `0-1`).
    Decisive,
    /// Keep only White wins.
    WhiteWins,
    /// Keep only Black wins.
    BlackWins,
    /// Keep only draws.
    Draws,
}

/// Optional tag and length filters applied before a game is compiled.
///
/// The filters mirror the most useful checks from a PGN preparation pass:
/// rating thresholds, game length, result, year and player names. All fields
/// are optional; an empty filter accepts every game and has no cost beyond a
/// few tag lookups.
///
/// Rating filters are deliberately strict about missing tags: once a filter is
/// enabled, a game without the required `WhiteElo`/`BlackElo` tag does not
/// match. Players who want to retain unrated games should leave the rating
/// filters at zero.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PgnFilter {
    /// Keep games where either player has at least this rating.
    pub min_elo: Option<u32>,
    /// Keep games where White has at least this rating.
    pub min_white_elo: Option<u32>,
    /// Keep games where Black has at least this rating.
    pub min_black_elo: Option<u32>,
    /// Keep games where the absolute rating difference is at most this value.
    pub max_elo_diff: Option<u32>,
    /// Require both `WhiteElo` and `BlackElo` tags to be present and numeric.
    pub require_ratings: bool,
    /// Minimum number of main-line plies.
    pub min_plies: Option<u32>,
    /// Maximum number of main-line plies.
    pub max_plies: Option<u32>,
    /// Result filter.
    pub result: ResultFilter,
    /// Earliest game year, parsed from the first four digits of `Date`.
    pub year_from: Option<u32>,
    /// Latest game year, parsed from the first four digits of `Date`.
    pub year_to: Option<u32>,
    /// Case-insensitive substring that must appear in either player name.
    pub player: Option<String>,
    /// Case-insensitive substring that must appear in the White name.
    pub white_player: Option<String>,
    /// Case-insensitive substring that must appear in the Black name.
    pub black_player: Option<String>,
}

impl PgnFilter {
    /// Returns `true` if at least one filter is active.
    pub fn is_active(&self) -> bool {
        self.min_elo.is_some()
            || self.min_white_elo.is_some()
            || self.min_black_elo.is_some()
            || self.max_elo_diff.is_some()
            || self.require_ratings
            || self.min_plies.is_some()
            || self.max_plies.is_some()
            || self.result != ResultFilter::Any
            || self.year_from.is_some()
            || self.year_to.is_some()
            || self
                .player
                .as_ref()
                .is_some_and(|value| !value.trim().is_empty())
            || self
                .white_player
                .as_ref()
                .is_some_and(|value| !value.trim().is_empty())
            || self
                .black_player
                .as_ref()
                .is_some_and(|value| !value.trim().is_empty())
    }

    /// Applies all configured filters to one game.
    ///
    /// The function only reads header tags and the already-collected move
    /// vector, so it is cheap enough to run before SAN parsing.
    pub fn accepts(&self, game: &crate::pgn::Game) -> bool {
        let white_elo = game.tag("WhiteElo").and_then(parse_rating);
        let black_elo = game.tag("BlackElo").and_then(parse_rating);

        if self.require_ratings && (white_elo.is_none() || black_elo.is_none()) {
            return false;
        }
        if let Some(minimum) = self.min_elo {
            if !white_elo.is_some_and(|elo| elo >= minimum)
                && !black_elo.is_some_and(|elo| elo >= minimum)
            {
                return false;
            }
        }
        if let Some(minimum) = self.min_white_elo {
            if !white_elo.is_some_and(|elo| elo >= minimum) {
                return false;
            }
        }
        if let Some(minimum) = self.min_black_elo {
            if !black_elo.is_some_and(|elo| elo >= minimum) {
                return false;
            }
        }
        if let Some(maximum) = self.max_elo_diff {
            match (white_elo, black_elo) {
                (Some(white), Some(black)) if white.abs_diff(black) as u64 <= maximum as u64 => {}
                _ => return false,
            }
        }

        let plies = game.moves.len() as u32;
        if self.min_plies.is_some_and(|minimum| plies < minimum) {
            return false;
        }
        if self.max_plies.is_some_and(|maximum| plies > maximum) {
            return false;
        }

        let result = game.result();
        let result_matches = match self.result {
            ResultFilter::Any => true,
            ResultFilter::Decisive => matches!(result, "1-0" | "0-1"),
            ResultFilter::WhiteWins => result == "1-0",
            ResultFilter::BlackWins => result == "0-1",
            ResultFilter::Draws => result == "1/2-1/2",
        };
        if !result_matches {
            return false;
        }

        if self.year_from.is_some() || self.year_to.is_some() {
            let Some(year) = game.tag("Date").and_then(parse_year) else {
                return false;
            };
            if self.year_from.is_some_and(|minimum| year < minimum) {
                return false;
            }
            if self.year_to.is_some_and(|maximum| year > maximum) {
                return false;
            }
        }

        let name_matches = |filter: &Option<String>, tags: &[&str]| {
            let needle = fold_case(filter.as_deref().unwrap_or("").trim());
            needle.is_empty()
                || tags
                    .iter()
                    .any(|tag| fold_case(game.tag(tag).unwrap_or("")).contains(&needle))
        };
        name_matches(&self.player, &["White", "Black"])
            && name_matches(&self.white_player, &["White"])
            && name_matches(&self.black_player, &["Black"])
    }
}

/// Lowercases text for comparison, including letters such as `Ü` or `Ж`.
///
/// Working character by character avoids context rules like the Greek final
/// sigma, which would make a substring differ from the same letters in a name.
fn fold_case(text: &str) -> String {
    text.chars().flat_map(char::to_lowercase).collect()
}

/// Extracts the first integer from a rating tag such as `2500` or `2500?`.
fn parse_rating(value: &str) -> Option<u32> {
    let mut digits = String::new();
    for character in value.chars() {
        if character.is_ascii_digit() {
            digits.push(character);
        } else if !digits.is_empty() {
            break;
        }
    }
    digits.parse().ok()
}

/// Extracts the four-digit year from a PGN date such as `2026.01.31`.
fn parse_year(value: &str) -> Option<u32> {
    let year: String = value
        .chars()
        .take_while(|character| character.is_ascii_digit())
        .collect();
    if year.len() == 4 {
        year.parse().ok()
    } else {
        None
    }
}

/// Inputs and thresholds for [`make_book`].
#[derive(Clone, Debug)]
pub struct MakeOptions {
    /// Source PGN files, or folders that are searched for them.
    pub sources: Vec<PathBuf>,
    /// Destination `.bin` file.
    pub output: PathBuf,
    /// Ignore moves beyond this ply (1 = only the first move).
    pub max_ply: u32,
    /// A move must occur in at least this many games.
    pub min_game: u32,
    /// Minimum result score, expressed as a percentage (0–100).
    pub min_score_percent: f64,
    /// Side filter.
    pub color: ColorFilter,
    /// Write weight `1` for every retained move.
    pub uniform: bool,
    /// Abort on the first malformed or illegal game instead of skipping it.
    pub strict: bool,
    /// Optional pre-compilation game filter.
    pub filter: PgnFilter,
    /// Drop exact duplicate games, keeping the first occurrence.
    pub deduplicate: bool,
    /// Validate every move, including moves beyond [`Self::max_ply`].
    pub validate_full: bool,
    /// Optional path for a cleaned PGN containing only accepted, valid games.
    pub cleaned_pgn: Option<PathBuf>,
    /// Restrict the cleaned PGN to the seven-tag roster (plus FEN/Variant).
    pub seven_tag_roster: bool,
}

/// Periodic progress emitted during [`make_book`].
#[derive(Clone, Debug, Default)]
pub struct MakeProgress {
    /// Games encountered so far (including skipped ones).
    pub games_read: u64,
    /// Games successfully compiled.
    pub games_used: u64,
    /// Games rejected by the optional tag filters.
    pub games_filtered: u64,
    /// Duplicate games dropped by the optional deduplicator.
    pub games_duplicates: u64,
    /// Distinct position/move pairs discovered so far.
    pub entries: usize,
    /// Bytes of PGN text read so far.
    pub bytes_read: u64,
    /// Total size of all sources in bytes.
    pub bytes_total: u64,
}

/// Summary returned after a successful [`make_book`] run.
#[derive(Clone, Debug)]
pub struct MakeReport {
    /// PGN files read.
    pub files: usize,
    /// Games encountered in the PGN.
    pub games_read: u64,
    /// Games that produced at least one valid move.
    pub games_used: u64,
    /// Games skipped because of a parse or legality error.
    pub skipped: u64,
    /// Games rejected by the optional tag filters.
    pub filtered: u64,
    /// Duplicate games dropped by the optional deduplicator.
    pub duplicates: u64,
    /// Entries written after filtering.
    pub entries: usize,
    /// Distinct position keys discovered before filtering.
    pub positions: usize,
    /// Size of the generated file in bytes.
    pub file_size: u64,
    /// Wall-clock duration.
    pub elapsed: Duration,
    /// Cleaned PGN written alongside the book, if requested.
    pub cleaned_pgn: Option<PathBuf>,
    /// A small sample of skipped-game messages for the activity log.
    pub sample_errors: Vec<String>,
}

#[derive(Clone, Copy, Debug)]
struct MoveStats {
    n: u32,
    sum: u32,
}

#[derive(Debug)]
struct PositionStats {
    color: Color,
    moves: AHashMap<u16, MoveStats>,
}

#[derive(Clone, Copy, Debug)]
struct Record {
    key: u64,
    raw_move: u16,
    color: Color,
    outcome: u32,
}

/// Compiles one or more PGN files into a Polyglot book.
///
/// # Algorithm
///
/// For each game the engine walks the main line from the starting position (or
/// the game's `FEN`). At every ply it:
///
/// 1. computes [`book_key`] for the current position,
/// 2. parses the SAN move and packs it with [`encode_move`],
/// 3. records the game result from the mover's perspective,
/// 4. plays the move.
///
/// A result of `1-0` contributes `2`, a draw contributes `1`, and `0-1`
/// contributes `0` to the mover's score. Moves are grouped by position and
/// move, then filtered by game count, score, colour and the uniform setting.
/// Counts are exact for any number of games. The original utility halves the
/// statistics of a position once a move reaches 16,384 games, which makes its
/// thresholds unreliable for large archives; smaller books are identical.
///
/// # Filters and cleaning
///
/// `options.filter` is applied before SAN parsing. Rejected games are counted
/// in [`MakeReport::filtered`] and do not affect the book. When
/// `options.cleaned_pgn` is set, every accepted and fully valid game is also
/// written as clean PGN; comments, NAGs and variations are absent because the
/// reader does not retain them. A cleaned output forces full-game validation so
/// the file cannot contain an unchecked tail.
///
/// When `options.deduplicate` is true, games are identified by their starting
/// position and complete move sequence. The first occurrence is kept and later
/// exact duplicates are counted in [`MakeReport::duplicates`] and excluded from
/// both the book and the cleaned PGN.
///
/// # Cancellation and progress
///
/// `cancel` is polled every game. `progress` is called approximately every
/// 2,000 games and once at the end. The callback runs on the worker thread, so
/// the UI must forward it through a channel rather than touching `egui` state.
///
/// # Output files
///
/// The book and the cleaned PGN replace existing files only after the whole run
/// has succeeded. A cancelled or failed run leaves them untouched.
///
/// # Strictness
///
/// With `options.strict == false` a bad game is skipped and counted in
/// [`MakeReport::skipped`]. With strict mode the first bad game aborts the
/// operation. Moves beyond `max_ply` are never parsed, matching the reference
/// utility's tolerance for long or truncated continuations.
pub fn make_book(
    options: &MakeOptions,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(MakeProgress),
) -> Result<MakeReport> {
    let started = Instant::now();
    if options.min_game == 0 {
        bail!("minimum games must be at least 1");
    }
    if options.max_ply == 0 {
        bail!("maximum plies must be at least 1");
    }

    if let Some(path) = &options.cleaned_pgn {
        if same_file(path, &options.output) {
            bail!("the cleaned PGN and the book output must use different paths");
        }
    }

    let mut archive = Archive::open(&options.sources)?;
    if let Some(source) = archive
        .files
        .iter()
        .find(|source| same_file(&options.output, source))
    {
        bail!(
            "the output book cannot overwrite the PGN source {}",
            source.display()
        );
    }
    let mut positions: AHashMap<u64, PositionStats> = AHashMap::new();
    let mut clean_writer = create_cleaned_pgn(options.cleaned_pgn.as_deref(), &archive.files)?;
    // Opened early so an unwritable folder is reported before the long scan.
    let mut book_writer = OutputFile::create(&options.output)
        .with_context(|| format!("creating book {}", options.output.display()))?;
    let validate_full =
        options.validate_full || options.cleaned_pgn.is_some() || options.deduplicate;
    let mut seen_games: AHashSet<u64> = AHashSet::new();

    let mut entry_count = 0usize;
    let mut games_read = 0u64;
    let mut games_used = 0u64;
    let mut filtered = 0u64;
    let mut duplicates = 0u64;
    let mut skipped = 0u64;
    let mut sample_errors = Vec::new();

    while let Some(game) = archive.next_game()? {
        games_read += 1;
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }

        // Broken games go to `game_records`, which reports the reason.
        if game.error.is_none() && !options.filter.accepts(&game) {
            filtered += 1;
        } else {
            match game_records(&game, options.max_ply, validate_full) {
                Ok(ValidGame {
                    records,
                    signature,
                    start,
                    moves,
                }) => {
                    if options.deduplicate && !seen_games.insert(signature) {
                        duplicates += 1;
                    } else {
                        games_used += 1;
                        if let Some(writer) = clean_writer.as_mut() {
                            write_clean_game(
                                writer,
                                &game,
                                start,
                                &moves,
                                options.seven_tag_roster,
                            )?;
                        }
                        for record in records {
                            let stats =
                                positions
                                    .entry(record.key)
                                    .or_insert_with(|| PositionStats {
                                        color: record.color,
                                        moves: AHashMap::new(),
                                    });
                            let is_new = !stats.moves.contains_key(&record.raw_move);
                            if is_new {
                                entry_count += 1;
                            }
                            let move_stats = stats
                                .moves
                                .entry(record.raw_move)
                                .or_insert(MoveStats { n: 0, sum: 0 });
                            move_stats.n += 1;
                            move_stats.sum += record.outcome;
                        }
                    }
                }
                Err(error) => {
                    if options.strict {
                        return Err(error
                            .context(format!("game {games_read} ({})", archive.location(&game))));
                    }
                    skipped += 1;
                    if sample_errors.len() < 8 {
                        sample_errors.push(format!(
                            "Game {games_read} ({}): {error}",
                            archive.location(&game)
                        ));
                    }
                }
            }
        }

        if games_read.is_multiple_of(2_000) {
            let (bytes_read, bytes_total) = archive.progress();
            progress(MakeProgress {
                bytes_read,
                bytes_total,
                games_read,
                games_used,
                games_filtered: filtered,
                games_duplicates: duplicates,
                entries: entry_count,
            });
        }
    }

    let (bytes_read, bytes_total) = archive.progress();
    progress(MakeProgress {
        bytes_read,
        bytes_total,
        games_read,
        games_used,
        games_filtered: filtered,
        games_duplicates: duplicates,
        entries: entry_count,
    });

    if cancel.load(Ordering::Relaxed) {
        return Err(cancelled());
    }

    let min_score = options.min_score_percent.clamp(0.0, 100.0) / 100.0;
    let mut output_entries = Vec::new();
    for (key, stats) in &positions {
        let keep_color = match options.color {
            ColorFilter::Both => true,
            ColorFilter::WhiteOnly => stats.color.is_white(),
            ColorFilter::BlackOnly => stats.color.is_black(),
        };
        if !keep_color {
            continue;
        }
        let retained: Vec<(u16, u32)> = stats
            .moves
            .iter()
            .filter(|(_, move_stats)| {
                move_stats.n >= options.min_game
                    && move_stats.sum > 0
                    && f64::from(move_stats.sum) / f64::from(move_stats.n) / 2.0 >= min_score
            })
            .map(|(&raw_move, move_stats)| (raw_move, move_stats.sum))
            .collect();
        let largest = retained.iter().map(|&(_, sum)| sum).max().unwrap_or(0);
        for (raw_move, sum) in retained {
            let weight = if options.uniform {
                1
            } else {
                scale_weight(sum.into(), largest.into())
            };
            output_entries.push(BookEntry::new(*key, raw_move, weight));
        }
    }

    // Same order as Polyglot: key ascending, then weight descending.
    output_entries.sort_by(|a, b| {
        a.key
            .cmp(&b.key)
            .then_with(|| b.weight.cmp(&a.weight))
            .then_with(|| a.raw_move.cmp(&b.raw_move))
    });

    write_book(
        &mut book_writer,
        &["normal".to_owned()],
        &output_entries,
        cancel,
    )?;
    if let Some(writer) = clean_writer {
        writer.commit()?;
    }
    let file_size = book_writer.commit()?;

    Ok(MakeReport {
        files: archive.files.len(),
        games_read,
        games_used,
        skipped,
        filtered,
        duplicates,
        entries: output_entries.len(),
        positions: positions.len(),
        file_size,
        elapsed: started.elapsed(),
        cleaned_pgn: options.cleaned_pgn.clone(),
        sample_errors,
    })
}

/// Fits a result score into the 16-bit weight field of a book record.
///
/// Scores are stored unchanged while the `largest` one of the position fits.
/// Otherwise all of them shrink by the same factor, so the relative frequency
/// of the moves is kept. A playable move never drops to the unplayable weight 0.
fn scale_weight(sum: u64, largest: u64) -> u16 {
    const LIMIT: u64 = u16::MAX as u64;
    let weight = if sum == 0 || largest <= LIMIT {
        sum
    } else {
        ((sum * LIMIT + largest / 2) / largest).max(1)
    };
    weight.min(LIMIT) as u16
}

/// Reads a FEN as typed or pasted by a user.
///
/// `startpos` and an empty text mean the normal starting position. Castling
/// rights that only make sense in Chess960 are accepted.
pub fn parse_fen(text: &str) -> Result<Chess> {
    if text.trim().is_empty() {
        return Ok(Chess::default());
    }
    position_from_fen(text, false).or_else(|error| position_from_fen(text, true).map_err(|_| error))
}

/// `chess960` forces Chess960 castling; otherwise the castling field decides.
fn position_from_fen(fen: &str, chess960: bool) -> Result<Chess> {
    let fen = fen.trim();
    if fen.eq_ignore_ascii_case("startpos") {
        return Ok(Chess::default());
    }
    // Shredder-FEN names the rook files instead of using K and Q.
    let names_files = fen.split_whitespace().nth(2).is_some_and(|castling| {
        castling
            .chars()
            .any(|c| c.is_ascii_alphabetic() && !matches!(c, 'K' | 'Q' | 'k' | 'q'))
    });
    let mode = if chess960 || names_files {
        CastlingMode::Chess960
    } else {
        CastlingMode::Standard
    };
    Fen::from_ascii(fen.as_bytes())
        .map_err(|_| anyhow!("invalid FEN \"{fen}\""))?
        .into_position::<Chess>(mode)
        .map_err(|_| anyhow!("illegal FEN position \"{fen}\""))
}

/// A game whose moves have been checked by the rules engine.
struct ValidGame {
    /// Position/move records up to the requested depth.
    records: Vec<Record>,
    /// Full-game signature used by duplicate detection.
    signature: u64,
    /// Starting position.
    start: Chess,
    /// Every checked move; the complete main line if full validation is on.
    moves: Vec<Move>,
}

/// Converts one PGN game into a transaction of position/move records.
///
/// Records are returned to the caller only after the whole game has been
/// validated, so a skipped game contributes no partial data. This makes the
/// tolerant mode safe: malformed games cannot leave a half-populated line in
/// the book.
fn game_records(game: &crate::pgn::Game, max_ply: u32, validate_full: bool) -> Result<ValidGame> {
    if let Some(problem) = &game.error {
        bail!("{problem}");
    }
    let variant = game.tag("Variant").unwrap_or("standard");
    let variant_lower = variant.trim().to_ascii_lowercase();
    let supported = matches!(
        variant_lower.as_str(),
        "" | "standard"
            | "normal"
            | "chess"
            | "from position"
            | "chess960"
            | "fischerrandom"
            | "fischer random"
    );
    if !supported {
        bail!("unsupported variant \"{variant}\"");
    }

    let fen = game.tag("FEN").filter(|fen| !fen.trim().is_empty());
    let chess960 = matches!(
        variant_lower.as_str(),
        "chess960" | "fischerrandom" | "fischer random"
    );
    let mut pos = match fen {
        Some(fen) => position_from_fen(fen, chess960)?,
        None => Chess::default(),
    };

    let start = pos.clone();
    let mut result = match game.result() {
        "1-0" => 1i32,
        "0-1" => -1i32,
        _ => 0i32,
    };

    let start_key = book_key(&pos);
    let mut signature = AHasher::default();
    start_key.hash(&mut signature);
    (game.moves.len() as u64).hash(&mut signature);

    let mut records = Vec::with_capacity(game.moves.len().min(max_ply as usize));
    let mut moves = Vec::with_capacity(game.moves.len());
    for (ply, san_text) in game.moves.iter().enumerate() {
        if ply as u32 >= max_ply && !validate_full {
            break;
        }
        let mv = parse_san_move(&pos, san_text)?;
        let key = book_key(&pos);
        let raw_move = encode_move(mv);
        key.hash(&mut signature);
        raw_move.hash(&mut signature);
        if (ply as u32) < max_ply {
            records.push(Record {
                key,
                raw_move,
                color: pos.turn(),
                outcome: (result + 1) as u32,
            });
        }
        result = -result;
        moves.push(mv);
        pos.play_unchecked(mv);
    }
    Ok(ValidGame {
        records,
        signature: signature.finish(),
        start,
        moves,
    })
}

/// Writes one validated game as clean PGN.
///
/// Moves are written from `moves` rather than copied, so spellings such as
/// `0-0` or `e8Q` become standard SAN and the result is always valid. Comments,
/// NAGs and variations are already absent because [`crate::pgn::Game`] keeps
/// only the main line. `seven_tag_roster` additionally drops non-roster tags,
/// while always retaining `FEN`, `SetUp` and `Variant` when present so the
/// starting position is not lost.
fn write_clean_game<W: Write>(
    writer: &mut W,
    game: &crate::pgn::Game,
    start: Chess,
    moves: &[Move],
    seven_tag_roster: bool,
) -> Result<()> {
    let result = game.result();
    let mut wrote_result = false;
    // An empty or "startpos" FEN means the normal starting position.
    let has_fen = game.tag("FEN").is_some_and(|fen| {
        let fen = fen.trim();
        !fen.is_empty() && !fen.eq_ignore_ascii_case("startpos")
    });

    for (name, value) in &game.tags {
        if seven_tag_roster && !keep_clean_tag(name) {
            continue;
        }
        if name.eq_ignore_ascii_case("Result") {
            if !wrote_result {
                writeln!(writer, "[Result \"{result}\"]")?;
                wrote_result = true;
            }
            continue;
        }
        // Written below, because it has to agree with the FEN tag.
        if name.eq_ignore_ascii_case("SetUp") || (name.eq_ignore_ascii_case("FEN") && !has_fen) {
            continue;
        }
        writeln!(writer, "[{name} \"{}\"]", escape_tag(value))?;
    }
    if !wrote_result {
        writeln!(writer, "[Result \"{result}\"]")?;
    }
    if has_fen {
        writeln!(writer, "[SetUp \"1\"]")?;
    }
    writeln!(writer)?;

    let mut position = start;
    for (index, &mv) in moves.iter().enumerate() {
        if position.turn().is_white() {
            write!(writer, "{}. ", position.fullmoves())?;
        } else if index == 0 {
            write!(writer, "{}... ", position.fullmoves())?;
        }
        let san = SanPlus::from_move_and_play_unchecked(&mut position, mv);
        write!(writer, "{san} ")?;
    }
    writeln!(writer, "{result}")?;
    writeln!(writer)?;
    Ok(())
}

/// Tags retained by a seven-tag-roster clean-up.
fn keep_clean_tag(name: &str) -> bool {
    const SEVEN: [&str; 7] = ["Event", "Site", "Date", "Round", "White", "Black", "Result"];
    SEVEN.iter().any(|tag| name.eq_ignore_ascii_case(tag))
        || ["FEN", "SetUp", "Variant"]
            .iter()
            .any(|tag| name.eq_ignore_ascii_case(tag))
}

/// Escapes a PGN tag value. Tag values cannot contain line breaks.
fn escape_tag(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace(char::is_control, " ")
}

/// Progress emitted while auditing or cleaning a PGN.
#[derive(Clone, Copy, Debug, Default)]
pub struct PgnAuditProgress {
    /// Games encountered so far.
    pub games_read: u64,
    /// Games accepted by filters and fully validated.
    pub games_kept: u64,
    /// Games rejected by tag/length filters.
    pub games_filtered: u64,
    /// Duplicate games dropped by the optional deduplicator.
    pub games_duplicates: u64,
    /// Games accepted by filters but rejected by move/FEN validation.
    pub games_invalid: u64,
    /// Bytes of PGN text read so far.
    pub bytes_read: u64,
    /// Total size of all sources in bytes.
    pub bytes_total: u64,
}

/// Inputs for [`audit_pgn`].
#[derive(Clone, Debug)]
pub struct PgnAuditOptions {
    /// Source PGN files, or folders that are searched for them.
    pub sources: Vec<PathBuf>,
    /// Optional tag/length filters.
    pub filter: PgnFilter,
    /// Drop exact duplicate games, keeping the first occurrence.
    pub deduplicate: bool,
    /// Optional clean output. When set, accepted valid games are written here.
    pub cleaned_pgn: Option<PathBuf>,
    /// Restrict the cleaned PGN to the seven-tag roster plus FEN/SetUp/Variant.
    pub seven_tag_roster: bool,
}

/// Result of a PGN audit / clean pass.
#[derive(Clone, Debug)]
pub struct PgnAuditReport {
    /// PGN files read.
    pub files: usize,
    /// Total games encountered in the source.
    pub games_read: u64,
    /// Games accepted by filters and fully validated.
    pub games_kept: u64,
    /// Games rejected by tag/length filters.
    pub games_filtered: u64,
    /// Duplicate games dropped by the optional deduplicator.
    pub games_duplicates: u64,
    /// Games accepted by filters but rejected by move/FEN validation.
    pub games_invalid: u64,
    /// A small sample of validation errors for the activity log.
    pub sample_errors: Vec<String>,
    /// Clean PGN written by this pass, if one was requested.
    pub cleaned_pgn: Option<PathBuf>,
    /// Size of the cleaned PGN, or zero when none was written.
    pub file_size: u64,
    /// Wall-clock duration.
    pub elapsed: Duration,
}

/// Checks PGN files, applies filters, and optionally writes a clean file.
///
/// This is the no-book-output counterpart of [`make_book`]. It validates every
/// move in every accepted game, reports invalid games, and writes accepted
/// games to `cleaned_pgn` when requested. Use it for a dry run before building.
/// With `deduplicate` enabled, exact duplicate move sequences are counted and
/// only the first occurrence is kept.
pub fn audit_pgn(
    options: &PgnAuditOptions,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(PgnAuditProgress),
) -> Result<PgnAuditReport> {
    let started = Instant::now();
    let mut archive = Archive::open(&options.sources)?;
    let mut clean_writer = create_cleaned_pgn(options.cleaned_pgn.as_deref(), &archive.files)?;

    let mut seen_games: AHashSet<u64> = AHashSet::new();
    let mut games_read = 0u64;
    let mut games_kept = 0u64;
    let mut games_filtered = 0u64;
    let mut games_duplicates = 0u64;
    let mut games_invalid = 0u64;
    let mut sample_errors = Vec::new();

    while let Some(game) = archive.next_game()? {
        games_read += 1;
        if cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }

        // Broken games go to `game_records`, which reports the reason.
        if game.error.is_none() && !options.filter.accepts(&game) {
            games_filtered += 1;
        } else {
            match game_records(&game, 0, true) {
                Ok(ValidGame {
                    signature,
                    start,
                    moves,
                    ..
                }) => {
                    if options.deduplicate && !seen_games.insert(signature) {
                        games_duplicates += 1;
                    } else {
                        games_kept += 1;
                        if let Some(writer) = clean_writer.as_mut() {
                            write_clean_game(
                                writer,
                                &game,
                                start,
                                &moves,
                                options.seven_tag_roster,
                            )?;
                        }
                    }
                }
                Err(error) => {
                    games_invalid += 1;
                    if sample_errors.len() < 8 {
                        sample_errors.push(format!(
                            "Game {games_read} ({}): {error}",
                            archive.location(&game)
                        ));
                    }
                }
            }
        }

        if games_read.is_multiple_of(2_000) {
            let (bytes_read, bytes_total) = archive.progress();
            progress(PgnAuditProgress {
                bytes_read,
                bytes_total,
                games_read,
                games_kept,
                games_filtered,
                games_duplicates,
                games_invalid,
            });
        }
    }

    if cancel.load(Ordering::Relaxed) {
        return Err(cancelled());
    }
    let file_size = match clean_writer {
        Some(writer) => writer.commit()?,
        None => 0,
    };

    let (bytes_read, bytes_total) = archive.progress();
    progress(PgnAuditProgress {
        bytes_read,
        bytes_total,
        games_read,
        games_kept,
        games_filtered,
        games_duplicates,
        games_invalid,
    });

    Ok(PgnAuditReport {
        files: archive.files.len(),
        games_read,
        games_kept,
        games_filtered,
        games_duplicates,
        games_invalid,
        sample_errors,
        cleaned_pgn: options.cleaned_pgn.clone(),
        file_size,
        elapsed: started.elapsed(),
    })
}

/// Parses a SAN move with a few real-world tolerance rules.
///
/// Handles `0-0`/`o-o` castling spellings, `e.p.`/`ep` suffixes, trailing check
/// markers, and promotions written without `=` (for example `e8Q`). The move is
/// resolved against `pos`, so ambiguous or illegal notation is rejected rather
/// than guessed.
fn parse_san_move(pos: &Chess, text: &str) -> Result<Move> {
    let mut cleaned = text.trim().trim_end_matches(['+', '#']);
    for suffix in ["e.p.", "e.p", "ep"] {
        if let Some(rest) = cleaned.strip_suffix(suffix) {
            cleaned = rest.trim_end_matches(['+', '#']);
            break;
        }
    }
    if cleaned.is_empty() {
        bail!("empty move");
    }

    let lower = cleaned.to_ascii_lowercase();
    let normalised = if lower == "0-0" || lower == "o-o" {
        "O-O".to_owned()
    } else if lower == "0-0-0" || lower == "o-o-o" {
        "O-O-O".to_owned()
    } else {
        cleaned.to_owned()
    };

    if let Ok(san) = San::from_ascii(normalised.as_bytes()) {
        if let Ok(mv) = san.to_move(pos) {
            return Ok(mv);
        }
    }

    // Some PGN writers omit the '=' before a promotion piece (e8Q, exd8Q).
    let without_suffix = normalised;
    if let Some(last) = without_suffix.chars().last() {
        if matches!(last, 'N' | 'B' | 'R' | 'Q' | 'n' | 'b' | 'r' | 'q')
            && !without_suffix.contains('=')
        {
            let candidate = format!(
                "{}={}",
                &without_suffix[..without_suffix.len() - 1],
                last.to_ascii_uppercase()
            );
            if let Ok(san) = San::from_ascii(candidate.as_bytes()) {
                if let Ok(mv) = san.to_move(pos) {
                    return Ok(mv);
                }
            }
        }
    }

    bail!("illegal or unrecognised move \"{text}\"")
}

// ---------------------------------------------------------------------------
// merge-book
// ---------------------------------------------------------------------------

/// How positions that occur in several books are combined.
///
/// A position that occurs in only one book is always copied unchanged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MergeMode {
    /// The first listed book that knows a position provides all its moves. This
    /// is what the original `merge-book` does.
    #[default]
    Priority,
    /// Weights of the same move are added. Suitable for books that were built
    /// with the same settings, for example from separate parts of an archive.
    Add,
    /// Every book contributes its move probabilities according to its share, no
    /// matter how large its weights are.
    Blend,
}

/// One book taking part in a merge.
#[derive(Clone, Debug)]
pub struct MergeInput {
    /// Source book.
    pub path: PathBuf,
    /// Relative influence in [`MergeMode::Blend`]; ignored by the other modes.
    pub share: u32,
}

/// Inputs for [`merge_books`].
#[derive(Clone, Debug)]
pub struct MergeOptions {
    /// Two or more books. The order matters for [`MergeMode::Priority`].
    pub inputs: Vec<MergeInput>,
    /// Rule for positions that occur in several books.
    pub mode: MergeMode,
    /// Destination `.bin` file.
    pub output: PathBuf,
}

/// Progress emitted while merging.
#[derive(Clone, Copy, Debug, Default)]
pub struct MergeProgress {
    /// Input records processed so far.
    pub entries_done: u64,
    /// Records in all inputs.
    pub entries_total: u64,
}

/// Summary returned after a successful merge.
#[derive(Clone, Debug)]
pub struct MergeReport {
    /// Number of data records in every input, in the given order.
    pub in_entries: Vec<usize>,
    /// Number of data records written.
    pub out_entries: usize,
    /// Positions that occurred in more than one book.
    pub shared_positions: usize,
    /// Records dropped because a book with higher priority has the position.
    pub skipped: usize,
    /// Union of the variant lists of all inputs.
    pub variants: Vec<String>,
    /// Size of the merged file in bytes.
    pub file_size: u64,
}

/// Merges two or more books into one.
///
/// All inputs are read fully before the output is created, which makes the
/// operation safe even if the destination happens to be one of them. Keys are
/// emitted in ascending order so the result is a valid searchable book.
/// `cancel` is polled throughout; a cancelled merge leaves an existing
/// destination untouched.
pub fn merge_books(
    options: &MergeOptions,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(MergeProgress),
) -> Result<MergeReport> {
    if options.inputs.len() < 2 {
        bail!("at least two books are needed for a merge");
    }
    if options.mode == MergeMode::Blend && options.inputs.iter().any(|input| input.share == 0) {
        bail!("the share of every book must be at least 1");
    }

    let mut books = Vec::with_capacity(options.inputs.len());
    let mut variants: Vec<String> = Vec::new();
    for input in &options.inputs {
        check_cancelled(cancel)?;
        let mut entries = read_book_entries(&input.path)?;
        check_cancelled(cancel)?;
        // The sort is stable, so moves of a position keep their order.
        entries.sort_by_key(|entry| entry.key);
        books.push(entries);
        let names = read_book_header(&input.path)?
            .map(|header| header.variants)
            .filter(|names| !names.is_empty())
            .unwrap_or_else(|| vec!["normal".to_owned()]);
        for name in names {
            if !variants.contains(&name) {
                variants.push(name);
            }
        }
    }

    let entries_total: usize = books.iter().map(Vec::len).sum();
    let mut merged = Vec::with_capacity(entries_total);
    let mut remaining: Vec<&[BookEntry]> = books.iter().map(Vec::as_slice).collect();
    let mut entries_done = 0usize;
    let mut reported = 0usize;
    let mut shared_positions = 0usize;
    let mut skipped = 0usize;
    while let Some(key) = remaining
        .iter()
        .filter_map(|entries| entries.first().map(|entry| entry.key))
        .min()
    {
        check_cancelled(cancel)?;
        // The moves that every book has for this position.
        let mut groups: Vec<(u32, &[BookEntry])> = Vec::new();
        for (input, entries) in options.inputs.iter().zip(&mut remaining) {
            let count = entries.iter().take_while(|entry| entry.key == key).count();
            if count > 0 {
                let (group, rest) = entries.split_at(count);
                groups.push((input.share, group));
                *entries = rest;
                entries_done += count;
            }
        }
        if groups.len() > 1 {
            shared_positions += 1;
        }
        match options.mode {
            _ if groups.len() == 1 => merged.extend_from_slice(groups[0].1),
            MergeMode::Priority => {
                merged.extend_from_slice(groups[0].1);
                skipped += groups[1..]
                    .iter()
                    .map(|(_, group)| group.len())
                    .sum::<usize>();
            }
            MergeMode::Add => merged.extend(add_moves(&groups)),
            MergeMode::Blend => merged.extend(blend_moves(&groups)),
        }
        if entries_done - reported >= 50_000 {
            reported = entries_done;
            progress(MergeProgress {
                entries_done: entries_done as u64,
                entries_total: entries_total as u64,
            });
        }
    }
    progress(MergeProgress {
        entries_done: entries_total as u64,
        entries_total: entries_total as u64,
    });

    let mut writer = OutputFile::create(&options.output)
        .with_context(|| format!("creating book {}", options.output.display()))?;
    write_book(&mut writer, &variants, &merged, cancel)?;
    let file_size = writer.commit()?;
    Ok(MergeReport {
        in_entries: books.iter().map(Vec::len).collect(),
        out_entries: merged.len(),
        shared_positions,
        skipped,
        variants,
        file_size,
    })
}

/// Adds up the weights of equal moves.
fn add_moves(groups: &[(u32, &[BookEntry])]) -> Vec<BookEntry> {
    let mut moves: Vec<(BookEntry, u64)> = Vec::new();
    for entry in groups.iter().flat_map(|(_, group)| *group) {
        let weight = u64::from(entry.weight);
        match moves
            .iter_mut()
            .find(|(known, _)| known.raw_move == entry.raw_move)
        {
            Some((_, sum)) => *sum += weight,
            None => moves.push((*entry, weight)),
        }
    }
    let largest = moves.iter().map(|&(_, sum)| sum).max().unwrap_or(0);
    by_weight(
        moves
            .into_iter()
            .map(|(entry, sum)| (entry, scale_weight(sum, largest))),
    )
}

/// Averages the move probabilities of all books, weighted by their shares.
fn blend_moves(groups: &[(u32, &[BookEntry])]) -> Vec<BookEntry> {
    let mut moves: Vec<(BookEntry, f64)> = Vec::new();
    for (share, group) in groups {
        let total: u64 = group.iter().map(|entry| u64::from(entry.weight)).sum();
        for entry in *group {
            // A book without playable moves here has no opinion.
            let part = if total == 0 {
                0.0
            } else {
                f64::from(*share) * f64::from(entry.weight) / total as f64
            };
            match moves
                .iter_mut()
                .find(|(known, _)| known.raw_move == entry.raw_move)
            {
                Some((_, sum)) => *sum += part,
                None => moves.push((*entry, part)),
            }
        }
    }
    let largest = moves.iter().map(|&(_, sum)| sum).fold(0.0, f64::max);
    by_weight(moves.into_iter().map(|(entry, sum)| {
        let weight = if sum > 0.0 {
            // Use the full range so that small shares keep their precision.
            (sum / largest * f64::from(u16::MAX)).round().max(1.0) as u16
        } else {
            0
        };
        (entry, weight)
    }))
}

/// Assigns new weights and sorts like `make-book`: strongest move first.
fn by_weight(moves: impl Iterator<Item = (BookEntry, u16)>) -> Vec<BookEntry> {
    let mut entries: Vec<BookEntry> = moves
        .map(|(entry, weight)| BookEntry { weight, ..entry })
        .collect();
    entries.sort_by(|a, b| {
        b.weight
            .cmp(&a.weight)
            .then_with(|| a.raw_move.cmp(&b.raw_move))
    });
    entries
}

// ---------------------------------------------------------------------------
// Reading a book for dump-book / info-book
// ---------------------------------------------------------------------------

/// A move candidate stored at one position key.
#[derive(Clone, Copy, Debug)]
pub struct BookMove {
    /// Packed move from [`encode_move`].
    pub raw_move: u16,
    /// Relative weight. Zero-weight moves are ignored by the search.
    pub weight: u16,
}

/// The stored moves of one position, as returned by [`BookIndex::entries_at`].
#[derive(Clone, Debug, Default)]
pub struct PositionEntries {
    /// Legal moves with their weights, strongest first.
    pub moves: Vec<(Move, u16)>,
    /// Records that are not legal here, for example after a key collision.
    pub illegal: usize,
}

/// In-memory index used by the explorer and by the dump and info traversals.
#[derive(Debug)]
pub struct BookIndex {
    /// Position key → candidate moves, in file order.
    pub positions: AHashMap<u64, Vec<BookMove>>,
    /// Number of distinct position keys in the file.
    pub distinct_positions: usize,
    /// Number of valid move records.
    pub entries: usize,
    /// Size of the source book in bytes.
    pub file_size: u64,
}

impl BookIndex {
    /// Loads and indexes a book.
    ///
    /// Header records and records with a zero move are skipped. Move decoding
    /// and legality checks are deliberately lazy: they happen when a position
    /// is visited, because the same encoded move is meaningless without the
    /// position that gives it context. `cancel` is polled for every record.
    pub fn load(path: &Path, cancel: &AtomicBool) -> Result<Self> {
        check_cancelled(cancel)?;
        let entries = read_book_entries(path)?;
        let file_size = fs::metadata(path)
            .with_context(|| format!("reading size of {}", path.display()))?
            .len();
        let mut positions: AHashMap<u64, Vec<BookMove>> = AHashMap::new();
        let mut distinct = AHashSet::new();
        let mut valid_entries = 0usize;
        for entry in entries {
            check_cancelled(cancel)?;
            distinct.insert(entry.key);
            if entry.raw_move == 0 {
                continue;
            }
            positions.entry(entry.key).or_default().push(BookMove {
                raw_move: entry.raw_move,
                weight: entry.weight,
            });
            valid_entries += 1;
        }
        Ok(Self {
            positions,
            distinct_positions: distinct.len(),
            entries: valid_entries,
            file_size,
        })
    }

    /// Returns everything the book stores for `pos`, strongest move first.
    ///
    /// Unlike [`BookIndex::book_moves`] this includes moves with weight 0, which
    /// book readers never play.
    pub fn entries_at(&self, pos: &Chess) -> PositionEntries {
        let mut result = PositionEntries::default();
        let Some(entries) = self.positions.get(&book_key(pos)) else {
            return result;
        };
        let legal = legal_move_map(pos);
        for entry in entries {
            match legal.get(&entry.raw_move) {
                Some(&mv) => result.moves.push((mv, entry.weight)),
                None => result.illegal += 1,
            }
        }
        result
            .moves
            .sort_by_key(|&(_, weight)| std::cmp::Reverse(weight));
        result
    }

    /// Returns the legal book moves at `pos`, paired with their weights.
    ///
    /// The order follows the source file. Duplicate move encodings are not
    /// merged; callers that sum probabilities see the same values as a book
    /// reader would.
    pub fn book_moves(&self, pos: &Chess) -> Vec<(Move, u16)> {
        let Some(entries) = self.positions.get(&book_key(pos)) else {
            return Vec::new();
        };
        if entries.is_empty() {
            return Vec::new();
        }
        let legal = legal_move_map(pos);
        let mut result = Vec::new();
        for entry in entries {
            if entry.weight == 0 {
                continue;
            }
            if let Some(&mv) = legal.get(&entry.raw_move) {
                result.push((mv, entry.weight));
            }
        }
        result
    }

    /// Fast existence check used when filtering opponent replies.
    ///
    /// This avoids allocating the result vector for positions that are not in
    /// the book at all, which matters in the branching dump/info traversals.
    pub fn has_book_moves(&self, pos: &Chess) -> bool {
        let Some(entries) = self.positions.get(&book_key(pos)) else {
            return false;
        };
        if entries.is_empty() {
            return false;
        }
        let legal = legal_move_map(pos);
        entries
            .iter()
            .any(|entry| entry.weight > 0 && legal.contains_key(&entry.raw_move))
    }
}

// ---------------------------------------------------------------------------
// Common search used by dump-book and info-book
// ---------------------------------------------------------------------------

/// Whose moves the traversal is following.
///
/// `Book` explores only stored moves for the side we are following. `All`
/// explores legal replies that keep a book continuation for the other side.
/// The two modes alternate at every ply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SearchMode {
    Book,
    All,
}

impl SearchMode {
    fn opposite(self) -> Self {
        match self {
            Self::Book => Self::All,
            Self::All => Self::Book,
        }
    }
}

/// Immutable parameters for one dump/info traversal.
#[derive(Clone, Copy, Debug)]
struct SearchSpec {
    /// Side whose book moves define the lines.
    initial_color: Color,
    /// Starting search mode.
    mode: SearchMode,
    /// Explore every legal move at book nodes.
    extended_search: bool,
    /// Insert transposition markers only at book nodes.
    book_trans_only: bool,
    /// Optional safety cap on emitted lines (`0` = unlimited).
    max_lines: u32,
}

/// How a generated line terminated. The payloads are used in the dump text.
#[derive(Clone, Copy, Debug)]
enum LineEnd {
    /// The line ended because the book had no continuation.
    Normal,
    /// A previously seen ancestor position was reached again.
    Cycle(u32),
    /// A position was already visited through a different line.
    Transposition(u32, u32),
}

/// Progress emitted by the dump/info graph traversal.
#[derive(Clone, Copy, Debug, Default)]
pub struct SearchProgress {
    /// Completed lines so far.
    pub lines: u32,
    /// Number of visited search nodes (not book positions).
    pub nodes: u64,
}

/// Result of one complete traversal.
struct SearchResult {
    /// Number of emitted lines.
    lines: u32,
    /// Position keys where the followed side had book moves.
    colored: HashSet<u64>,
    /// Whether a safety limit stopped the traversal early.
    truncated: bool,
}

/// Depth-first book-line traversal shared by dump and info modes.
///
/// # Line semantics
///
/// A line starts at the initial position. At a [`SearchMode::Book`] node the
/// traversal only follows stored moves; at an [`SearchMode::All`] node it
/// follows every legal move that leads to a position with a stored move for the
/// other side. A branch ends when the book runs out, when an ancestor position
/// repeats (a cycle), or when a previously visited position is reached
/// (a transposition).
///
/// # Extended mode
///
/// The exact info pass sets `extended_search`. At book nodes it then explores
/// every legal move rather than only stored moves. This reaches positions that
/// require a player to ignore an available book move and is used to estimate
/// unreachable entries. Progress and cancellation are checked on every node.
struct Searcher<'a> {
    book: &'a BookIndex,
    initial_color: Color,
    extended_search: bool,
    book_trans_only: bool,
    output: Option<&'a mut OutputFile>,
    line: u32,
    moves: Vec<Move>,
    probs: Vec<f64>,
    path_keys: Vec<u64>,
    markers: AHashMap<u64, (u32, u32)>,
    colored: AHashSet<u64>,
    max_lines: u32,
    cancel: &'a AtomicBool,
    progress: &'a mut dyn FnMut(SearchProgress),
    last_progress: Instant,
    nodes: u64,
    stopped: bool,
    truncated: bool,
    cancelled_flag: bool,
    error: Option<anyhow::Error>,
}

impl<'a> Searcher<'a> {
    fn new(
        book: &'a BookIndex,
        spec: SearchSpec,
        output: Option<&'a mut OutputFile>,
        cancel: &'a AtomicBool,
        progress: &'a mut dyn FnMut(SearchProgress),
    ) -> Self {
        let SearchSpec {
            initial_color,
            extended_search,
            book_trans_only,
            max_lines,
            ..
        } = spec;
        Self {
            book,
            initial_color,
            extended_search,
            book_trans_only,
            output,
            line: 1,
            moves: Vec::new(),
            probs: Vec::new(),
            path_keys: Vec::new(),
            markers: AHashMap::new(),
            colored: AHashSet::new(),
            max_lines,
            cancel,
            progress,
            last_progress: Instant::now(),
            nodes: 0,
            stopped: false,
            truncated: false,
            cancelled_flag: false,
            error: None,
        }
    }

    fn halted(&self) -> bool {
        self.stopped || self.error.is_some()
    }

    fn tick(&mut self) {
        self.nodes = self.nodes.saturating_add(1);
        if self.nodes.is_multiple_of(2048)
            || self.last_progress.elapsed() >= Duration::from_millis(250)
        {
            (self.progress)(SearchProgress {
                lines: self.line.saturating_sub(1),
                nodes: self.nodes,
            });
            self.last_progress = Instant::now();
        }
        if self.cancel.load(Ordering::Relaxed) {
            self.stopped = true;
            self.cancelled_flag = true;
        }
    }

    /// Writes the current move stack and advances the line counter.
    ///
    /// The line counter advances even when no output writer is present, which
    /// is what makes the same traversal usable for info statistics.
    fn emit_line(&mut self, end: LineEnd) {
        if self.halted() {
            return;
        }
        // Checked here so that a book with exactly `max_lines` lines is complete.
        if self.max_lines > 0 && self.line > self.max_lines {
            self.stopped = true;
            self.truncated = true;
            return;
        }
        let line_number = self.line;
        self.line = self.line.saturating_add(1);

        if let Some(out) = self.output.as_mut() {
            let moves = &self.moves;
            let probs = &self.probs;
            if let Err(error) = write_line(out, line_number, moves, probs, self.initial_color, end)
            {
                self.error = Some(error.into());
            }
        }
    }

    fn opp_book_moves(&self, pos: &Chess) -> Vec<(Move, u16)> {
        let mut result = Vec::new();
        for &mv in pos.legal_moves().iter() {
            let mut child = pos.clone();
            child.play_unchecked(mv);
            if self.book.has_book_moves(&child) {
                result.push((mv, 1));
            }
        }
        result
    }

    /// Recursively visits `pos` and returns the number of completed lines.
    ///
    /// The return value is used by the parent to decide whether a book move is
    /// a line terminator: a zero result means this book move had no
    /// continuation, so the parent emits the line it just built.
    fn search(&mut self, pos: &Chess, mode: SearchMode) -> u32 {
        self.tick();
        if self.halted() {
            return 0;
        }
        if self.path_keys.len() >= MAX_SEARCH_DEPTH {
            self.stopped = true;
            self.truncated = true;
            return 0;
        }

        let key = book_key(pos);

        if let Some(ply) = self.path_keys.iter().position(|existing| *existing == key) {
            self.emit_line(LineEnd::Cycle(ply as u32));
            return 1;
        }

        if !self.book_trans_only || mode == SearchMode::Book {
            if let Some(&(line, height)) = self.markers.get(&key) {
                self.emit_line(LineEnd::Transposition(line, height));
                return 1;
            }
            self.markers
                .insert(key, (self.line, self.moves.len() as u32));
        }

        let (moves, probabilities) = if mode == SearchMode::Book {
            let mut book_moves = self.book.book_moves(pos);
            let mut probabilities = Vec::new();
            if !book_moves.is_empty() {
                self.colored.insert(key);
                if !self.extended_search {
                    let sum: u64 = book_moves.iter().map(|(_, weight)| *weight as u64).sum();
                    probabilities = book_moves
                        .iter()
                        .map(|(_, weight)| {
                            if sum == 0 {
                                0.0
                            } else {
                                *weight as f64 / sum as f64
                            }
                        })
                        .collect();
                }
            }
            if self.extended_search {
                book_moves = pos.legal_moves().iter().map(|&mv| (mv, 1u16)).collect();
                probabilities = vec![0.0; book_moves.len()];
            }
            (book_moves, probabilities)
        } else {
            (self.opp_book_moves(pos), Vec::new())
        };

        if moves.is_empty() {
            return 0;
        }

        let mut count = 0u32;
        for (index, (mv, _weight)) in moves.into_iter().enumerate() {
            if self.halted() {
                break;
            }
            let mut child = pos.clone();
            child.play_unchecked(mv);

            self.moves.push(mv);
            self.probs
                .push(probabilities.get(index).copied().unwrap_or(0.0));
            self.path_keys.push(key);

            let mut result = self.search(&child, mode.opposite());

            self.path_keys.pop();

            // Polyglot closes a line if a book move has no continuation.
            if result == 0 && mode == SearchMode::Book && !self.halted() {
                self.emit_line(LineEnd::Normal);
                result = 1;
            }

            self.probs.pop();
            self.moves.pop();
            count = count.saturating_add(result);
        }
        count
    }
}

/// Formats one dump line as SAN with move numbers and probabilities.
///
/// Probabilities are printed for moves made by the side being dumped, matching
/// the reference text format. The function also plays the moves on a fresh board
/// so SAN disambiguation and check/mate suffixes are correct.
fn write_line<W: Write>(
    out: &mut W,
    line_number: u32,
    moves: &[Move],
    probs: &[f64],
    initial_color: Color,
    end: LineEnd,
) -> std::io::Result<()> {
    write!(out, "{}: ", line_number)?;
    let mut board = Chess::default();
    for (index, &mv) in moves.iter().enumerate() {
        let white_move = index % 2 == 0;
        if white_move {
            write!(out, "{}. ", index / 2 + 1)?;
        }
        let san = SanPlus::from_move_and_play_unchecked(&mut board, mv);
        write!(out, "{}", san)?;
        let mover = if white_move {
            Color::White
        } else {
            Color::Black
        };
        if mover == initial_color {
            let probability = probs.get(index).copied().unwrap_or(0.0);
            write!(out, "{{{:.0}%}} ", probability * 100.0)?;
        } else {
            write!(out, " ")?;
        }
    }
    match end {
        LineEnd::Normal => writeln!(out),
        LineEnd::Cycle(ply) => writeln!(out, "{{cycle: ply={ply}}}"),
        LineEnd::Transposition(line, ply) => {
            writeln!(out, "{{trans: line={line}, ply={ply}}}")
        }
    }
}

/// Runs one complete traversal and converts its internal result for callers.
fn run_search(
    book: &BookIndex,
    spec: SearchSpec,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(SearchProgress),
    output: Option<&mut OutputFile>,
) -> Result<SearchResult> {
    let mut searcher = Searcher::new(book, spec, output, cancel, progress);
    let _ = searcher.search(&Chess::default(), spec.mode);
    if let Some(error) = searcher.error.take() {
        return Err(error);
    }
    if searcher.cancelled_flag {
        return Err(cancelled());
    }
    Ok(SearchResult {
        lines: searcher.line.saturating_sub(1),
        colored: searcher.colored.into_iter().collect(),
        truncated: searcher.truncated,
    })
}

// ---------------------------------------------------------------------------
// dump-book
// ---------------------------------------------------------------------------

/// Inputs for [`dump_book`].
#[derive(Clone, Debug)]
pub struct DumpOptions {
    /// Source book.
    pub book: PathBuf,
    /// Text destination.
    pub output: PathBuf,
    /// Side whose book moves define the lines.
    pub color: Color,
    /// Safety limit. `0` means unlimited.
    pub max_lines: u32,
}

/// Summary returned after a successful dump.
#[derive(Clone, Debug)]
pub struct DumpReport {
    /// Lines written.
    pub lines: u32,
    /// Size of the text file.
    pub file_size: u64,
    /// Wall-clock duration.
    pub elapsed: Duration,
    /// `true` if `max_lines` or the depth limit stopped the traversal.
    pub truncated: bool,
}

/// Writes readable lines for one side of a book.
///
/// The destination receives a header followed by one line per path through the
/// book. Output is streamed through a buffered writer; only the UI preview is
/// read back after completion. The destination is replaced only after a complete
/// run; cancellation leaves an existing file untouched. Deep books need a thread
/// with [`SEARCH_STACK_SIZE`].
pub fn dump_book(
    options: &DumpOptions,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(SearchProgress),
) -> Result<DumpReport> {
    let started = Instant::now();
    let book = BookIndex::load(&options.book, cancel)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(cancelled());
    }

    if same_file(&options.output, &options.book) {
        bail!("the text dump cannot overwrite the book");
    }
    let mut writer = OutputFile::create(&options.output)?;
    writeln!(
        writer,
        "Dump of \"{}\" for {}.",
        options.book.display(),
        if options.color.is_white() {
            "white"
        } else {
            "black"
        }
    )?;

    let mode = if options.color.is_white() {
        SearchMode::Book
    } else {
        SearchMode::All
    };
    let result = run_search(
        &book,
        SearchSpec {
            initial_color: options.color,
            mode,
            extended_search: false,
            book_trans_only: false,
            max_lines: options.max_lines,
        },
        cancel,
        progress,
        Some(&mut writer),
    )?;

    let file_size = writer.commit()?;
    Ok(DumpReport {
        lines: result.lines,
        file_size,
        elapsed: started.elapsed(),
        truncated: result.truncated,
    })
}

// ---------------------------------------------------------------------------
// info-book
// ---------------------------------------------------------------------------

/// Inputs for [`info_book`].
#[derive(Clone, Debug)]
pub struct InfoOptions {
    /// Source book.
    pub book: PathBuf,
    /// Run the slower extended pass that estimates unreachable positions.
    pub exact: bool,
}

/// Statistics returned by [`info_book`].
#[derive(Clone, Debug)]
pub struct InfoReport {
    /// Lines generated when following White's book moves.
    pub lines_white: u32,
    /// Lines generated when following Black's book moves.
    pub lines_black: u32,
    /// Distinct position keys in the book.
    pub positions_total: usize,
    /// Positions that occur on a White line.
    pub positions_white: usize,
    /// Positions that occur on a Black line.
    pub positions_black: usize,
    /// Positions not on either line. May be negative for unusual merged books.
    pub isolated: i64,
    /// Extended-pass estimate; `None` unless `exact` was requested.
    pub unreachable_white: Option<i64>,
    /// Extended-pass estimate; `None` unless `exact` was requested.
    pub unreachable_black: Option<i64>,
    /// Extended-pass isolated count; `None` unless `exact` was requested.
    pub isolated_exact: Option<i64>,
    /// Number of valid move records.
    pub entries: usize,
    /// Size of the source book.
    pub file_size: u64,
    /// Wall-clock duration.
    pub elapsed: Duration,
    /// Whether a safety limit stopped either traversal.
    pub truncated: bool,
}

/// Analyses line coverage and isolated positions in a book.
///
/// Two normal traversals count lines and mark position keys for White and
/// Black. If `exact` is set, two additional extended traversals estimate how
/// many positions are reachable only by ignoring a book move. Extended passes
/// can be very large; `cancel` is polled throughout and the UI should present
/// them as a long-running operation. Deep books need a thread with
/// [`SEARCH_STACK_SIZE`].
pub fn info_book(
    options: &InfoOptions,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(SearchProgress),
) -> Result<InfoReport> {
    let started = Instant::now();
    let book = BookIndex::load(&options.book, cancel)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(cancelled());
    }

    let white = run_search(
        &book,
        SearchSpec {
            initial_color: Color::White,
            mode: SearchMode::Book,
            extended_search: false,
            book_trans_only: false,
            max_lines: 0,
        },
        cancel,
        progress,
        None,
    )?;
    let black = run_search(
        &book,
        SearchSpec {
            initial_color: Color::Black,
            mode: SearchMode::All,
            extended_search: false,
            book_trans_only: false,
            max_lines: 0,
        },
        cancel,
        progress,
        None,
    )?;

    let positions_total = book.distinct_positions;
    let positions_white = white.colored.len();
    let positions_black = black.colored.len();
    let isolated = positions_total as i64 - positions_white as i64 - positions_black as i64;

    let mut unreachable_white = None;
    let mut unreachable_black = None;
    let mut isolated_exact = None;
    let mut truncated = white.truncated || black.truncated;

    if options.exact {
        let white_extended = run_search(
            &book,
            SearchSpec {
                initial_color: Color::White,
                mode: SearchMode::Book,
                extended_search: true,
                book_trans_only: true,
                max_lines: 0,
            },
            cancel,
            progress,
            None,
        )?;
        let black_extended = run_search(
            &book,
            SearchSpec {
                initial_color: Color::Black,
                mode: SearchMode::All,
                extended_search: true,
                book_trans_only: true,
                max_lines: 0,
            },
            cancel,
            progress,
            None,
        )?;
        unreachable_white = Some(white_extended.colored.len() as i64 - positions_white as i64);
        unreachable_black = Some(black_extended.colored.len() as i64 - positions_black as i64);
        isolated_exact = Some(
            positions_total as i64
                - white_extended.colored.len() as i64
                - black_extended.colored.len() as i64,
        );
        truncated |= white_extended.truncated || black_extended.truncated;
    }

    Ok(InfoReport {
        lines_white: white.lines,
        lines_black: black.lines,
        positions_total,
        positions_white,
        positions_black,
        isolated,
        unreachable_white,
        unreachable_black,
        isolated_exact,
        entries: book.entries,
        file_size: book.file_size,
        elapsed: started.elapsed(),
        truncated,
    })
}
