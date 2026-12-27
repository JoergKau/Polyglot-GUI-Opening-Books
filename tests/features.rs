// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026 Polyglot Studio contributors

//! Tests for PGN source lists, progress totals, merge modes and book lookup.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use polyglot_studio::book::{
    self, book_key, collect_pgn_files, parse_fen, BookIndex, ColorFilter, MakeOptions,
    MakeProgress, MakeReport, MergeInput, MergeMode, MergeOptions, MergeProgress, MergeReport,
    PgnAuditOptions, PgnFilter,
};
use shakmaty::{san::San, Chess, Position};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "polyglot-studio-features-{}-{name}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn write(&self, name: &str, contents: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, contents).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn game(moves: &str) -> String {
    format!("[Event \"{moves}\"]\n[Result \"1-0\"]\n\n{moves} 1-0\n\n")
}

fn options(sources: Vec<PathBuf>, output: PathBuf) -> MakeOptions {
    MakeOptions {
        sources,
        output,
        max_ply: 40,
        min_game: 1,
        min_score_percent: 0.0,
        color: ColorFilter::Both,
        uniform: false,
        strict: false,
        filter: PgnFilter::default(),
        deduplicate: true,
        validate_full: true,
        cleaned_pgn: None,
        seven_tag_roster: false,
    }
}

fn make(options: &MakeOptions) -> anyhow::Result<(MakeReport, Vec<MakeProgress>)> {
    let mut updates = Vec::new();
    let report = book::make_book(options, &AtomicBool::new(false), &mut |update| {
        updates.push(update)
    })?;
    Ok((report, updates))
}

fn after(moves: &[&str]) -> Chess {
    moves.iter().fold(Chess::default(), |position, san| {
        let mv = san.parse::<San>().unwrap().to_move(&position).unwrap();
        position.play(mv).unwrap()
    })
}

/// Encodes a move given in coordinates the way the book format stores it.
fn raw(coordinates: &str) -> u16 {
    let b: Vec<u16> = coordinates.bytes().map(u16::from).collect();
    let (file, rank) = (|c: u16| c - 97, |c: u16| c - 49);
    file(b[2]) | rank(b[3]) << 3 | file(b[0]) << 6 | rank(b[1]) << 9
}

/// Writes a book without a header.
fn write_book(path: &Path, entries: &[(&Chess, &str, u16)]) {
    let mut records: Vec<_> = entries
        .iter()
        .map(|(position, mv, weight)| (book_key(position), raw(mv), *weight))
        .collect();
    records.sort_by_key(|record| record.0);
    let mut bytes = Vec::new();
    for (key, mv, weight) in records {
        bytes.extend(key.to_be_bytes());
        bytes.extend(mv.to_be_bytes());
        bytes.extend(weight.to_be_bytes());
        bytes.extend([0; 4]);
    }
    fs::write(path, bytes).unwrap();
}

/// Everything stored for a position, in file order.
fn stored(path: &Path, position: &Chess) -> Vec<(u16, u16)> {
    let number = |bytes: &[u8]| u16::from_be_bytes([bytes[0], bytes[1]]);
    fs::read(path)
        .unwrap()
        .chunks(16)
        .filter(|record| record[..8] == book_key(position).to_be_bytes())
        .map(|record| (number(&record[8..]), number(&record[10..])))
        .collect()
}

fn merge(
    books: &[(&Path, u32)],
    mode: MergeMode,
    output: &Path,
) -> anyhow::Result<(MergeReport, Vec<MergeProgress>)> {
    let mut updates = Vec::new();
    let options = MergeOptions {
        inputs: books
            .iter()
            .map(|&(path, share)| MergeInput {
                path: path.to_owned(),
                share,
            })
            .collect(),
        mode,
        output: output.to_owned(),
    };
    let report = book::merge_books(&options, &AtomicBool::new(false), &mut |update| {
        updates.push(update)
    })?;
    Ok((report, updates))
}

#[test]
fn folders_are_searched_recursively_in_a_stable_order() {
    let folder = Folder::new("collect");
    let b = folder.write("b.pgn", "");
    let a = folder.write("sub/deep/a.PGN", "");
    let c = folder.write("sub/c.pgn", "");
    let text = folder.write("notes.txt", "");
    folder.write("._b.pgn", "");
    folder.write(".hidden/d.pgn", "");
    let root = folder.0.clone();
    let expected = vec![b.clone(), c, a.clone()];
    assert_eq!(
        collect_pgn_files(std::slice::from_ref(&root)).unwrap(),
        expected
    );

    // A file that is listed itself comes first and only once, whatever its name.
    let files = collect_pgn_files(&[a.clone(), text.clone(), root]).unwrap();
    assert_eq!(files.len(), 4);
    assert_eq!(files[..2], [a, text]);

    let empty = Folder::new("collect-empty");
    let error = collect_pgn_files(std::slice::from_ref(&empty.0)).unwrap_err();
    assert!(error.to_string().contains("no PGN files"));
}

#[cfg(unix)]
#[test]
fn linked_folders_cannot_cause_an_endless_search() {
    let folder = Folder::new("links");
    let file = folder.write("a.pgn", "");
    std::os::unix::fs::symlink(&folder.0, folder.0.join("loop")).unwrap();
    std::os::unix::fs::symlink(&file, folder.0.join("z.pgn")).unwrap();
    assert_eq!(
        collect_pgn_files(std::slice::from_ref(&folder.0)).unwrap(),
        [file]
    );
}

#[test]
fn several_files_build_the_same_book_as_one() {
    let folder = Folder::new("several");
    let games = [game("1. e4 e5"), game("1. d4 d5 2. c4"), game("1. e4 c5")];
    let single = folder.write("single.pgn", games.concat());
    // The last file has no final newline and an unfinished move text.
    folder.write("parts/1.pgn", games[0].trim_end());
    folder.write("parts/2.pgn", &games[1]);
    folder.write("parts/3.pgn", games[2].clone() + &games[0]);
    let (one, _) = make(&options(vec![single], folder.0.join("one.bin"))).unwrap();
    let parts = folder.0.join("parts");
    let (many, _) = make(&options(vec![parts], folder.0.join("many.bin"))).unwrap();
    assert_eq!((one.files, many.files), (1, 3));
    // Duplicates are found across files.
    assert_eq!((one.duplicates, many.duplicates), (0, 1));
    assert_eq!((one.games_used, many.games_used), (3, 3));
    assert_eq!(
        fs::read(folder.0.join("one.bin")).unwrap(),
        fs::read(folder.0.join("many.bin")).unwrap()
    );
}

#[test]
fn problems_name_the_file_only_if_there_are_several() {
    let folder = Folder::new("names");
    let good = folder.write("good.pgn", game("1. e4"));
    let bad = folder.write("bad.pgn", game("1. e5"));
    let mut both = options(vec![good, bad.clone()], folder.0.join("x.bin"));
    let (report, _) = make(&both).unwrap();
    assert!(report.sample_errors[0].starts_with("Game 2 (bad.pgn, line 1): "));
    both.strict = true;
    let error = format!("{:#}", make(&both).unwrap_err());
    assert!(error.starts_with("game 2 (bad.pgn, line 1)"), "{error}");
    both.strict = false;
    both.sources = vec![bad];
    let (report, _) = make(&both).unwrap();
    assert!(report.sample_errors[0].starts_with("Game 1 (line 1): "));
}

#[test]
fn files_inside_a_source_folder_are_never_overwritten() {
    let folder = Folder::new("protect");
    let source = folder.write("in/a.pgn", game("1. e4"));
    let before = fs::read(&source).unwrap();
    let sources = vec![folder.0.join("in")];
    let error = make(&options(sources.clone(), source.clone())).unwrap_err();
    assert!(error.to_string().contains("cannot overwrite"));
    let mut cleaned = options(sources.clone(), folder.0.join("a.bin"));
    cleaned.cleaned_pgn = Some(source.clone());
    assert!(make(&cleaned).is_err());
    let audit = PgnAuditOptions {
        sources,
        filter: PgnFilter::default(),
        deduplicate: true,
        cleaned_pgn: Some(source.clone()),
        seven_tag_roster: true,
    };
    assert!(book::audit_pgn(&audit, &AtomicBool::new(false), &mut |_| {}).is_err());
    assert_eq!(fs::read(&source).unwrap(), before);
    assert!(!folder.0.join("a.bin").exists());
}

#[test]
fn progress_grows_to_the_total_size_of_all_files() {
    let folder = Folder::new("progress");
    let text = game("1. e4 {a comment} e5").repeat(2_500);
    let sources = vec![folder.write("a.pgn", &text), folder.write("b.pgn", &text)];
    let mut options = options(sources, folder.0.join("a.bin"));
    options.deduplicate = false;
    let (_, updates) = make(&options).unwrap();
    let total = 2 * text.len() as u64;
    assert!(updates.len() >= 3);
    assert!(updates.iter().all(|update| update.bytes_total == total));
    assert!(updates
        .windows(2)
        .all(|pair| pair[0].bytes_read <= pair[1].bytes_read));
    let first = updates[0].bytes_read as f64 / total as f64;
    assert!((first - 0.4).abs() < 0.01, "2,000 of 5,000 games: {first}");
    assert_eq!(updates.last().unwrap().bytes_read, total);
}

#[test]
fn priority_merge_uses_the_first_book_that_knows_a_position() {
    let folder = Folder::new("priority");
    let [a, b, c, out] = ["a", "b", "c", "out"].map(|name| folder.0.join(name));
    let (start, e4, d4) = (after(&[]), after(&["e4"]), after(&["d4"]));
    write_book(&a, &[(&start, "e2e4", 1), (&start, "d2d4", 9)]);
    write_book(&b, &[(&start, "c2c4", 7), (&e4, "e7e5", 7)]);
    write_book(&c, &[(&e4, "c7c5", 5), (&d4, "d7d5", 0)]);
    let books = [(a.as_path(), 1), (b.as_path(), 1), (c.as_path(), 1)];
    let (report, updates) = merge(&books, MergeMode::Priority, &out).unwrap();
    // Copied moves keep their order and weights, even a weight of 0.
    assert_eq!(stored(&out, &start), [(raw("e2e4"), 1), (raw("d2d4"), 9)]);
    assert_eq!(stored(&out, &e4), [(raw("e7e5"), 7)]);
    assert_eq!(stored(&out, &d4), [(raw("d7d5"), 0)]);
    assert_eq!(report.in_entries, [2, 2, 2]);
    assert_eq!(
        (report.out_entries, report.shared_positions, report.skipped),
        (4, 2, 2)
    );
    let last = updates.last().unwrap();
    assert_eq!((last.entries_done, last.entries_total), (6, 6));
}

#[test]
fn adding_sums_equal_moves_and_scales_to_sixteen_bits() {
    let folder = Folder::new("add");
    let [a, b, out] = ["a", "b", "out"].map(|name| folder.0.join(name));
    let (start, e4) = (after(&[]), after(&["e4"]));
    write_book(
        &a,
        &[
            (&start, "e2e4", 10),
            (&start, "a2a3", 0),
            (&e4, "e7e5", 60_000),
            (&e4, "a7a6", 1),
        ],
    );
    write_book(
        &b,
        &[
            (&start, "d2d4", 25),
            (&start, "e2e4", 20),
            (&start, "a2a3", 0),
            (&e4, "e7e5", 60_000),
            (&e4, "c7c5", 60_000),
        ],
    );
    let books = [(a.as_path(), 1), (b.as_path(), 1)];
    let (report, _) = merge(&books, MergeMode::Add, &out).unwrap();
    assert_eq!(
        stored(&out, &start),
        [(raw("e2e4"), 30), (raw("d2d4"), 25), (raw("a2a3"), 0)]
    );
    let moves = stored(&out, &e4);
    assert_eq!(moves[0], (raw("e7e5"), 65_535));
    assert!((32_767..=32_768).contains(&moves[1].1));
    assert_eq!(moves[2], (raw("a7a6"), 1), "a playable move stays playable");
    assert_eq!((report.shared_positions, report.skipped), (2, 0));
}

#[test]
fn blending_ignores_the_scale_of_the_books() {
    let folder = Folder::new("blend");
    let [a, b, out] = ["a", "b", "out"].map(|name| folder.0.join(name));
    let (start, e4) = (after(&[]), after(&["e4"]));
    // Both books are certain, but their weights differ by a factor of 1,000.
    write_book(&a, &[(&start, "e2e4", 50_000), (&e4, "e7e5", 3)]);
    write_book(&b, &[(&start, "d2d4", 50)]);
    let books = [(a.as_path(), 3), (b.as_path(), 1)];
    merge(&books, MergeMode::Blend, &out).unwrap();
    let moves = stored(&out, &start);
    assert_eq!(moves, [(raw("e2e4"), 65_535), (raw("d2d4"), 21_845)]);
    assert_eq!(stored(&out, &e4), [(raw("e7e5"), 3)]);

    // A book that only has unplayable moves here does not change the others.
    write_book(&b, &[(&start, "d2d4", 0)]);
    merge(&books, MergeMode::Blend, &out).unwrap();
    assert_eq!(
        stored(&out, &start),
        [(raw("e2e4"), 65_535), (raw("d2d4"), 0)]
    );
    write_book(&a, &[(&start, "e2e4", 0)]);
    merge(&books, MergeMode::Blend, &out).unwrap();
    assert!(stored(&out, &start).iter().all(|&(_, weight)| weight == 0));
}

#[test]
fn unusable_merge_settings_are_refused() {
    let folder = Folder::new("refuse");
    let [a, out] = ["a", "out"].map(|name| folder.0.join(name));
    write_book(&a, &[(&after(&[]), "e2e4", 1)]);
    assert!(merge(&[(&a, 1)], MergeMode::Add, &out).is_err());
    assert!(merge(&[(&a, 1), (&a, 0)], MergeMode::Blend, &out).is_err());
    assert!(!out.exists());
}

#[test]
fn lookup_shows_unplayable_and_illegal_records() {
    let folder = Folder::new("lookup");
    let book = folder.0.join("a.bin");
    let start = after(&[]);
    write_book(
        &book,
        &[
            (&start, "a2a3", 0),
            (&start, "d2d4", 3),
            (&start, "e2e5", 8),
            (&start, "e2e4", 5),
        ],
    );
    let index = BookIndex::load(&book, &AtomicBool::new(false)).unwrap();
    let entries = index.entries_at(&start);
    let moves: Vec<_> = entries
        .moves
        .iter()
        .map(|(mv, weight)| (San::from_move(&start, *mv).to_string(), *weight))
        .collect();
    assert_eq!(
        moves,
        [("e4".into(), 5), ("d4".into(), 3), ("a3".into(), 0)]
    );
    assert_eq!(entries.illegal, 1);
    assert!(index.entries_at(&after(&["h4"])).moves.is_empty());
    let error = BookIndex::load(&book, &AtomicBool::new(true))
        .err()
        .unwrap();
    assert!(book::is_cancelled(&error));
}

#[test]
fn fen_input_accepts_the_usual_spellings() {
    let start = Chess::default();
    for text in [
        "",
        "  startpos ",
        "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1\n",
        "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq -",
        "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w HAha - 0 1",
    ] {
        assert_eq!(
            book_key(&parse_fen(text).unwrap()),
            book_key(&start),
            "{text}"
        );
    }
    // Castling from f1 is only possible in Chess960.
    parse_fen("4k3/8/8/8/8/8/8/5K1R w K - 0 1").unwrap();
    for text in ["hello", "8/8/8/8/8/8/8/8 w - - 0 1"] {
        assert!(parse_fen(text).is_err(), "{text}");
    }
}
