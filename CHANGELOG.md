# Changelog

## 0.1.1 — 2026-11-30

First packaged macOS release.

- Universal Apple Silicon + Intel `.app`, zip and DMG.
- macOS packaging script and GitHub Actions release workflow.
- README screenshot and Book recipe parameter documentation.
- Duplicate-game detection plus native PGN filters, cleaning and validation
  (first included in the 0.1.0 source release).

## 0.1.0 — 2026-11-30

Initial source release.

- Four GUI utilities: make-book, merge-book, dump-book and info-book.
- Native Rust Polyglot book engine with byte-level compatibility tests.
- Background jobs with progress, cancellation and an activity log.
- Drag-and-drop and native file dialogs.
- Native PGN validation, tag/length/rating/result/year/player filters.
- Clean PGN export with annotation removal, seven-tag roster mode and FEN/SetUp
  retention.
- Exact duplicate-game removal (same starting position and move sequence).
- Dump preview with probabilities, transpositions and cycle markers.
- Info view with line coverage, isolated positions, exact pass and raw report.
- Dark gold-accent theme with embedded Lichess chess/icon fonts.
- AGPL-3.0-or-later licensing, credits and third-party license texts.
