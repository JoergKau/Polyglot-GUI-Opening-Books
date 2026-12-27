// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026 Polyglot Studio contributors

//! Regression tests for damaged input, text encodings, cleaned PGNs and the
//! safety of existing files.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use polyglot_studio::book::{
    self, ColorFilter, DumpOptions, MakeOptions, MakeReport, MergeInput, MergeMode, MergeOptions,
    PgnAuditOptions, PgnFilter,
};
use polyglot_studio::pgn::{Game, PgnReader};

const GOOD: &str = "[Event \"Good\"]\n[Result \"1-0\"]\n\n1. e4 e5 2. Nf3 1-0\n\n";

fn folder(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!(
        "polyglot-studio-robustness-{}-{name}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&folder);
    fs::create_dir_all(&folder).expect("create temp directory");
    folder
}

fn options(pgn: PathBuf, output: PathBuf) -> MakeOptions {
    MakeOptions {
        sources: vec![pgn],
        output,
        max_ply: 40,
        min_game: 1,
        min_score_percent: 0.0,
        color: ColorFilter::Both,
        uniform: false,
        strict: false,
        filter: PgnFilter::default(),
        deduplicate: false,
        validate_full: true,
        cleaned_pgn: None,
        seven_tag_roster: false,
    }
}

fn audit_options(pgn: PathBuf, cleaned: Option<PathBuf>) -> PgnAuditOptions {
    PgnAuditOptions {
        sources: vec![pgn],
        filter: PgnFilter::default(),
        deduplicate: false,
        cleaned_pgn: cleaned,
        seven_tag_roster: false,
    }
}

fn make(options: &MakeOptions) -> anyhow::Result<MakeReport> {
    book::make_book(options, &AtomicBool::new(false), &mut |_| {})
}

fn read_games(text: &[u8]) -> Vec<Game> {
    let mut reader = PgnReader::new(text);
    let mut games = Vec::new();
    while let Some(game) = reader.next_game().expect("damaged text is not fatal") {
        games.push(game);
        assert!(games.len() < 100, "reader does not advance");
    }
    games
}

/// Asserts that no temporary file was left behind.
fn assert_files(folder: &Path, expected: &[&str]) {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, expected);
}

// --- Damaged games ---------------------------------------------------------

/// Text that makes exactly one game unusable.
const DAMAGED: &[(&str, &str)] = &[
    ("null move", "[Event \"Bad\"]\n\n1. e4 -- 2. d4 1-0"),
    ("figurine", "[Event \"Bad\"]\n\n1. ♘f3 d5 1-0"),
    (
        "stray character",
        "[Event \"Bad\"]\n\n1. e4 e5 } 2. Nf3 1-0",
    ),
    ("empty NAG", "[Event \"Bad\"]\n\n1. e4 $ e5 1-0"),
    (
        "inner quotes",
        "[Event \"A \"Big\" Open\"]\n[Site \"?\"]\n\n1. e4 1-0",
    ),
    (
        "missing bracket",
        "[Event \"Bad\"\n[Site \"?\"]\n\n1. e4 1-0",
    ),
    ("missing last bracket", "[Event \"Bad\"\n\n1. e4 1-0"),
    ("missing quote", "[Event \"Bad\n[Site \"?\"]\n\n1. e4 1-0"),
    (
        "missing last quote",
        "[Event \"Bad\"]\n[Site \"?]\n\n1. e4 1-0",
    ),
    ("empty tag", "[Event \"Bad\"]\n[]\n\n1. e4 1-0"),
    ("open comment", "[Event \"Bad\"]\n\n1. e4 {oops e5 1-0"),
    (
        "open comment in tags",
        "[Event \"Bad\"]\n{oops\n\n1. e4 1-0",
    ),
    (
        "open variation",
        "[Event \"Bad\"]\n\n1. e4 e5 (1... c5 2. Nf3 1-0",
    ),
];

#[test]
fn damaged_game_does_not_affect_its_neighbours() {
    let folder = folder("damaged");
    let pgn = folder.join("games.pgn");
    for (name, bad) in DAMAGED {
        // Also at the end of the file, where nothing can follow it.
        for (text, good) in [
            (format!("{GOOD}{bad}\n\n{GOOD}{GOOD}"), 3),
            (format!("{GOOD}{bad}"), 1),
        ] {
            fs::write(&pgn, text).unwrap();
            let mut options = options(pgn.clone(), folder.join("book.bin"));
            let report = make(&options).unwrap_or_else(|error| panic!("{name}: {error:#}"));
            assert_eq!(
                (report.games_read, report.games_used, report.skipped),
                (good + 1, good, 1),
                "{name}: {:?}",
                report.sample_errors
            );
            assert!(report.sample_errors[0].starts_with("Game 2 "), "{name}");

            let audit = book::audit_pgn(
                &audit_options(pgn.clone(), None),
                &AtomicBool::new(false),
                &mut |_| {},
            )
            .unwrap();
            assert_eq!((audit.games_kept, audit.games_invalid), (good, 1), "{name}");

            // Filters must not hide a broken game from strict mode.
            options.strict = true;
            options.filter.min_elo = Some(1);
            if read_games(&fs::read(&pgn).unwrap())[1].error.is_some() {
                let error = format!("{:#}", make(&options).unwrap_err());
                assert!(error.contains("game 2 "), "{name}: {error}");
            }
        }
    }
    let _ = fs::remove_dir_all(folder);
}

#[test]
fn harmless_annotations_keep_the_game() {
    for movetext in [
        "1. e4 e5 (1... -- 2. d4 (2. ♘f3)) 2. Nf3 1/2-1/2",
        "1. e4 e5± 2. Nf3 ∞ 1/2-1/2",
        "1. e4 +- e5 += 2. Nf3 = 1/2-1/2",
        "1. e4 e5 2. Nf3 ½-½",
        "1. e4 {[%clk 0:01]\n[note] \"x\"} e5 2. Nf3 1/2-1/2",
        "1. e4 e5 ( [%eval 1] 1... c5) 2. Nf3 1/2-1/2",
        "1. e4 e5 2. Nf3 1/2-1/2\n\u{1a}",
    ] {
        let games = read_games(format!("[Event \"x\"]\n\n{movetext}").as_bytes());
        assert_eq!(games.len(), 1, "{movetext}");
        assert_eq!(games[0].error, None, "{movetext}");
        assert_eq!(games[0].moves, ["e4", "e5", "Nf3"], "{movetext}");
        assert_eq!(games[0].result_token.as_deref(), Some("1/2-1/2"));
    }
}

#[test]
fn latin1_symbols_are_understood() {
    let games = read_games(b"[Event \"x\"]\n\n1. e4 \xb1 e5 \xbd-\xbd");
    assert_eq!(games[0].moves, ["e4", "e5"]);
    assert_eq!(games[0].result_token.as_deref(), Some("1/2-1/2"));
    assert_eq!(games[0].error, None);
}

#[test]
fn open_comment_after_a_result_is_not_blamed_on_the_next_game() {
    let games = read_games(format!("{GOOD}{{oops\n\n{GOOD}").as_bytes());
    let broken: Vec<bool> = games.iter().map(|game| game.error.is_some()).collect();
    assert_eq!(broken, [false, true, false]);
    assert!(games[1].moves.is_empty());
}

#[test]
fn tag_values_may_still_span_lines() {
    let games = read_games(b"[Event \"long\nname\"]\n\n1. e4 1-0");
    assert_eq!(games[0].tag("Event"), Some("long\nname"));
    assert_eq!(games[0].error, None);
}

#[test]
fn en_passant_remarks_are_accepted() {
    let folder = folder("en-passant");
    let pgn = folder.join("games.pgn");
    let book = folder.join("book.bin");
    let mut reference = None;
    for capture in [
        "exd6",
        "exd6 e.p.",
        "exd6e.p.",
        "exd6 e.p",
        "exd6e.p",
        "exd6 ep",
        "exd6ep",
        "exd6 e.p.!",
        "exd6 {x} e.p. $1",
    ] {
        fs::write(
            &pgn,
            format!("1. e4 a6 2. e5 d5 3. {capture} cxd6 4. d4 1-0\n"),
        )
        .unwrap();
        let report = make(&options(pgn.clone(), book.clone())).unwrap();
        assert_eq!((report.games_used, report.entries), (1, 4), "{capture}");
        let bytes = fs::read(&book).unwrap();
        assert_eq!(&bytes, reference.get_or_insert(bytes.clone()), "{capture}");
    }
    let _ = fs::remove_dir_all(folder);
}

// --- Text encoding ---------------------------------------------------------

#[test]
fn player_names_survive_both_encodings() {
    let folder = folder("encoding");
    let pgn = folder.join("games.pgn");
    let cleaned = folder.join("clean.pgn");
    // The same archive holds Windows-1252 and UTF-8 games.
    let mut text = b"[White \"M\xfcller\"]\n[Black \"\x8aari\xe6\"]\n\n1. e4 1-0\n\n".to_vec();
    text.extend("[White \"MÜLLER\"]\n[Black \"Жуков\"]\n\n1. d4 1-0\n\n".as_bytes());
    text.extend(b"[White \"Muller\"]\n[Black \"x\"]\n\n1. c4 1-0\n\n");
    fs::write(&pgn, text).unwrap();

    let count = |change: fn(&mut PgnFilter)| {
        let mut options = audit_options(pgn.clone(), None);
        change(&mut options.filter);
        book::audit_pgn(&options, &AtomicBool::new(false), &mut |_| {})
            .unwrap()
            .games_kept
    };
    assert_eq!(count(|filter| filter.player = Some("müller".into())), 2);
    assert_eq!(count(|f| f.white_player = Some(" MÜLLER ".into())), 2);
    assert_eq!(count(|f| f.black_player = Some("müller".into())), 0);
    assert_eq!(count(|f| f.black_player = Some("šariæ".into())), 1);
    assert_eq!(count(|f| f.player = Some("ЖУКОВ".into())), 1);

    book::audit_pgn(
        &audit_options(pgn.clone(), Some(cleaned.clone())),
        &AtomicBool::new(false),
        &mut |_| {},
    )
    .unwrap();
    let clean = fs::read_to_string(&cleaned).expect("cleaned PGN is UTF-8");
    for name in ["Müller", "Šariæ", "MÜLLER", "Жуков"] {
        assert!(clean.contains(name), "{name} in {clean}");
    }
    let _ = fs::remove_dir_all(folder);
}

// --- Cleaned PGN -----------------------------------------------------------

#[test]
fn results_are_normalised() {
    for (tag, movetext, expected) in [
        ("1-0", "*", "1-0"),
        ("*", "1-0", "*"),
        ("1/2", "1/2-1/2", "1/2-1/2"),
        ("½-½", "", "1/2-1/2"),
        ("?", "0-1", "0-1"),
        ("", "1/2", "1/2-1/2"),
        ("unknown", "", "*"),
    ] {
        let games = read_games(format!("[Result \"{tag}\"]\n\n1. e4 e5 {movetext}").as_bytes());
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].result(), expected, "{tag} / {movetext}");
        assert_eq!(games[0].moves, ["e4", "e5"]);
    }
}

#[test]
fn cleaned_pgn_is_valid_and_produces_the_same_book() {
    let folder = folder("roundtrip");
    let pgn = folder.join("games.pgn");
    let cleaned = folder.join("clean.pgn");
    let text = "[Event \"Half\"]\n[Result \"1/2\"]\n\n1. e4 e5 2. Nf3 Nc6 3. Bc4 Bc5 4. 0-0 Nf6 1/2\n\n\
        [Event \"Odd\"]\n[Result \"?\"]\n\n1. e4 a6 2. e5 d5 3. exd6e.p. 1-0\n\n\
        [Event \"Promotion\"]\n[SetUp \"0\"]\n[FEN \"8/P6k/8/8/8/2K5/1p6/8 b - - 0 12\"]\n\n12... Kg7 13. a8Q b1Q 1-0\n\n\
        [Event \"Wrapped\nname \\\"x\\\"\"]\n[FEN \"\"]\n[SetUp \"1\"]\n\n1. Ng1f3 d5 0-1\n\n\
        [Event \"Start\"]\n[FEN \"startpos\"]\n\n1. c4 *\n";
    fs::write(&pgn, text).unwrap();
    let mut options_in = options(pgn, folder.join("a.bin"));
    options_in.cleaned_pgn = Some(cleaned.clone());
    let report = make(&options_in).unwrap();
    let clean = fs::read_to_string(&cleaned).unwrap();
    assert_eq!(report.games_used, 5, "{:?}", report.sample_errors);
    for expected in [
        "[Result \"1/2-1/2\"]",
        "4. O-O Nf6 1/2-1/2\n",
        "3. exd6 1-0\n",
        "[SetUp \"1\"]\n\n12... Kg7 13. a8=Q b1=Q",
        "[Event \"Wrapped name \\\"x\\\"\"]",
        "1. Nf3 d5 0-1\n",
    ] {
        assert!(clean.contains(expected), "missing {expected} in {clean}");
    }
    // Only the promotion game has a real starting position.
    assert_eq!(clean.matches("[FEN ").count(), 1);
    assert_eq!(clean.matches("[SetUp ").count(), 1);

    let mut strict = options(cleaned, folder.join("b.bin"));
    strict.strict = true;
    assert_eq!(make(&strict).unwrap().games_used, 5);
    assert_eq!(
        fs::read(folder.join("a.bin")).unwrap(),
        fs::read(folder.join("b.bin")).unwrap()
    );
    let _ = fs::remove_dir_all(folder);
}

// --- Large archives --------------------------------------------------------

/// More games than the 16-bit weight field can represent directly.
#[test]
fn thresholds_and_weights_are_exact_for_many_games() {
    let folder = folder("many-games");
    let pgn = folder.join("games.pgn");
    let output = folder.join("book.bin");
    let mut text = String::new();
    for index in 0..40_000 {
        text.push_str(match index % 800 {
            // 50 games each, spread over the whole archive.
            0 if index % 1_600 == 0 => "1. a3 1-0\n",
            0 => "1. a3 0-1\n",
            1 => "1. d4 1-0\n",
            _ => "1. e4 1-0\n",
        });
    }
    fs::write(&pgn, text).unwrap();
    // Weights, largest first. Scores: e4 = 2 x 39,900, d4 = 2 x 50, a3 = 2 x 25.
    let weights = |min_game: u32, min_score_percent: f64| -> Vec<u16> {
        let mut options = options(pgn.clone(), output.clone());
        options.min_game = min_game;
        options.min_score_percent = min_score_percent;
        make(&options).unwrap();
        book::read_book_entries(&output)
            .unwrap()
            .iter()
            .map(|entry| entry.weight)
            .collect()
    };
    assert_eq!(weights(1, 0.0), [65_535, 82, 41]);
    assert_eq!(weights(50, 0.0), [65_535, 82, 41]);
    assert_eq!(weights(51, 0.0), [65_535]);
    assert_eq!(weights(39_900, 0.0), [65_535]);
    assert!(weights(39_901, 0.0).is_empty());
    assert_eq!(weights(1, 50.0), [65_535, 82, 41]);
    assert_eq!(weights(1, 51.0), [65_535, 82]);
    let _ = fs::remove_dir_all(folder);
}

// --- Existing files --------------------------------------------------------

/// Other names for `folder/games.pgn` on this platform.
fn aliases(folder: &Path) -> Vec<PathBuf> {
    fs::create_dir_all(folder.join("sub")).unwrap();
    let mut aliases = vec![folder.join("sub/../games.pgn")];
    #[cfg(unix)]
    {
        let link = folder.join("link.pgn");
        std::os::unix::fs::symlink(folder.join("games.pgn"), &link).unwrap();
        aliases.push(link);
    }
    if folder.join("Games.PGN").exists() {
        aliases.push(folder.join("Games.PGN"));
    }
    aliases
}

#[test]
fn source_pgn_survives_every_alias() {
    let folder = folder("alias");
    let pgn = folder.join("games.pgn");
    fs::write(&pgn, GOOD).unwrap();
    for alias in aliases(&folder) {
        let mut as_cleaned = options(pgn.clone(), folder.join("book.bin"));
        as_cleaned.cleaned_pgn = Some(alias.clone());
        assert!(make(&as_cleaned).is_err(), "{}", alias.display());
        assert!(make(&options(pgn.clone(), alias.clone())).is_err());
        assert!(book::audit_pgn(
            &audit_options(pgn.clone(), Some(alias.clone())),
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .is_err());
        assert_eq!(fs::read_to_string(&pgn).unwrap(), GOOD);
    }
    assert!(!folder.join("book.bin").exists());
    let _ = fs::remove_dir_all(folder);
}

#[test]
fn cancelled_or_failed_build_keeps_existing_files() {
    let folder = folder("keep");
    let pgn = folder.join("games.pgn");
    let output = folder.join("book.bin");
    let cleaned = folder.join("clean.pgn");
    fs::write(&pgn, format!("{GOOD}[Event \"Bad\"]\n\n1. e5 1-0\n")).unwrap();
    fs::write(&output, "old book").unwrap();
    fs::write(&cleaned, "old pgn").unwrap();
    let mut options = options(pgn.clone(), output.clone());
    options.cleaned_pgn = Some(cleaned.clone());

    let error = book::make_book(&options, &AtomicBool::new(true), &mut |_| {}).unwrap_err();
    assert!(book::is_cancelled(&error));
    // Cancelled at the last moment, after every game has been read.
    let cancel = AtomicBool::new(false);
    let error = book::make_book(&options, &cancel, &mut |_| {
        cancel.store(true, Ordering::Relaxed)
    })
    .unwrap_err();
    assert!(book::is_cancelled(&error));
    let error = book::audit_pgn(
        &audit_options(pgn, Some(cleaned.clone())),
        &AtomicBool::new(true),
        &mut |_| {},
    )
    .unwrap_err();
    assert!(book::is_cancelled(&error));
    options.strict = true;
    assert!(make(&options).is_err());

    assert_eq!(fs::read(&output).unwrap(), b"old book");
    assert_eq!(fs::read(&cleaned).unwrap(), b"old pgn");
    assert_files(&folder, &["book.bin", "clean.pgn", "games.pgn"]);

    options.strict = false;
    assert_eq!(make(&options).unwrap().games_used, 1);
    assert_ne!(fs::read(&output).unwrap(), b"old book");
    assert!(fs::read_to_string(&cleaned).unwrap().contains("Good"));
    assert_files(&folder, &["book.bin", "clean.pgn", "games.pgn"]);
    let _ = fs::remove_dir_all(folder);
}

/// Pseudo-random legal games, enough for a traversal that reports progress.
fn random_games(count: usize, plies: usize) -> String {
    use shakmaty::{san::SanPlus, Chess, Position};
    let mut seed = 1u64;
    let mut text = String::new();
    for _ in 0..count {
        let mut position = Chess::default();
        text.push_str("[Event \"Random\"]\n\n");
        for _ in 0..plies {
            let moves = position.legal_moves();
            if moves.is_empty() {
                break;
            }
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            let mv = moves[(seed % moves.len() as u64) as usize];
            let san = SanPlus::from_move_and_play_unchecked(&mut position, mv);
            text.push_str(&format!("{san}\n"));
        }
        text.push_str("1/2-1/2\n\n");
    }
    text
}

#[test]
fn dump_cancelled_halfway_keeps_the_existing_text() {
    let folder = folder("dump");
    let pgn = folder.join("games.pgn");
    let book = folder.join("book.bin");
    let output = folder.join("lines.txt");
    fs::write(&pgn, random_games(100, 80)).unwrap();
    make(&options(pgn, book.clone())).unwrap();
    fs::write(&output, "old lines").unwrap();
    let options = DumpOptions {
        book,
        output: output.clone(),
        color: shakmaty::Color::White,
        max_lines: 0,
    };

    let cancel = AtomicBool::new(false);
    let mut nodes = 0;
    let error = book::dump_book(&options, &cancel, &mut |progress| {
        nodes = progress.nodes;
        cancel.store(true, Ordering::Relaxed);
    })
    .unwrap_err();
    assert!(book::is_cancelled(&error) && nodes > 0);
    assert_eq!(fs::read(&output).unwrap(), b"old lines");
    assert_files(&folder, &["book.bin", "games.pgn", "lines.txt"]);

    book::dump_book(&options, &AtomicBool::new(false), &mut |_| {}).unwrap();
    assert!(fs::read_to_string(&output).unwrap().starts_with("Dump of"));
    assert_files(&folder, &["book.bin", "games.pgn", "lines.txt"]);
    let _ = fs::remove_dir_all(folder);
}

#[test]
fn only_an_exceeded_line_limit_counts_as_truncated() {
    let folder = folder("line-limit");
    let output = folder.join("lines.txt");
    let dump = |max_lines| {
        let options = DumpOptions {
            book: Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/complex-ref.bin"),
            output: output.clone(),
            color: shakmaty::Color::White,
            max_lines,
        };
        let report = book::dump_book(&options, &AtomicBool::new(false), &mut |_| {}).unwrap();
        let written = fs::read_to_string(&output).unwrap().lines().count() - 1;
        assert_eq!(written, report.lines as usize);
        (report.lines, report.truncated)
    };
    // The book has exactly five lines for White.
    assert_eq!(dump(0), (5, false));
    assert_eq!(dump(6), (5, false));
    assert_eq!(dump(5), (5, false));
    assert_eq!(dump(4), (4, true));
    assert_eq!(dump(1), (1, true));
    let _ = fs::remove_dir_all(folder);
}

// --- Damaged book headers --------------------------------------------------

#[test]
fn huge_header_counts_do_not_panic() {
    let folder = folder("header");
    let book = folder.join("book.bin");
    for (fields, variants) in [("2", "18446744073709551615"), ("18446744073709551615", "1")] {
        let text = format!("@PG@\n1.0\n{fields}\n{variants}\nnormal\ncomment\0");
        let mut bytes = Vec::new();
        for chunk in text.as_bytes().chunks(8) {
            bytes.extend_from_slice(&[0; 8]);
            bytes.extend_from_slice(chunk);
            bytes.resize(bytes.len().next_multiple_of(16), 0);
        }
        fs::write(&book, bytes).unwrap();
        let header = book::read_book_header(&book).unwrap().unwrap();
        assert_eq!(header.variants[0], "normal");
        let input = MergeInput {
            path: book.clone(),
            share: 1,
        };
        book::merge_books(
            &MergeOptions {
                inputs: vec![input.clone(), input],
                mode: MergeMode::Priority,
                output: folder.join("merged.bin"),
            },
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap();
    }
    let _ = fs::remove_dir_all(folder);
}
