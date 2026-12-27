# Changelog

## 0.2.0 — 2026-12-27

New features.

- **Explore Book** screen: a board next to the stored moves of the position, with
  percentages and weights. Play moves by clicking the list or the board, step
  back and forward, flip the board, and enter or copy a FEN.
- Make Book reads several PGN files and whole folders, including subfolders, as
  one archive. Duplicates are found across files, and messages name the file.
- Merge Books accepts any number of books and offers three rules for positions
  found in several of them: the first book wins (as before), weights are added,
  or move probabilities are blended by a share per book.
- Building, checking and merging show the progress in percent and the estimated
  time left.

Data-safety and robustness fixes.

- The source PGN can no longer be emptied when an output path names the same
  file differently (symbolic or hard link, `..`, different letter case).
- One damaged game no longer aborts the whole build or PGN check. Null moves,
  unknown characters, broken tags and unclosed comments or variations only
  invalidate the game they occur in; strict parsing still aborts.
- The application asks before it replaces an existing file.
- Books, cleaned PGNs and text dumps replace existing files only after the
  operation has succeeded. A cancelled dump therefore no longer leaves a partial
  text file.
- A crashed worker is reported as an error instead of blocking the application
  until restart, and oversized counts in a book header no longer cause a crash.
- Latin-1/Windows-1252 archives keep their accented player names, and player
  filters ignore case for all letters, not only A–Z. Cleaned PGNs are UTF-8.
- Cleaned PGNs contain standard SAN, a valid result and consistent `FEN`/`SetUp`
  tags, so they can always be read back and produce the same book.
- An invalid `Result` tag such as `1/2` or `?` no longer counts as a draw
  automatically; the result after the moves is used if there is one.
- "Minimum games" and "Minimum score" are exact for archives of any size.
  Statistics are no longer halved from 16,384 games per move, which silently
  dropped rarer moves; oversized weights are scaled per position instead.
- Merging books can be cancelled.
- Dropped files are assigned by type instead of by an unreliable pointer
  position, several files are accepted, and unsuitable ones are reported.
- Selecting a new input keeps an output path that was chosen by hand and clears
  results that belong to the old input.
- Opening files on Windows no longer goes through `cmd`, which interpreted an `&`
  in a file name as a command separator.
- A dump with exactly as many lines as the limit is no longer marked truncated.
- Analysing very deep books can no longer overflow the stack.
- The sidebar shows the real version.
- En-passant captures written as `exd6 e.p.` or `exd6e.p.` are accepted.

Linux and Windows desktop support.

- `scripts/package-linux.sh` builds a relocatable `tar.gz`, a Debian package
  and SHA-256 checksums, with a desktop entry and themed application icon.
- `scripts/package-windows.ps1` builds a portable Windows zip with the
  executable, icon, documentation and SHA-256 checksum. The release build uses
  the static MSVC runtime and the GUI subsystem, so it runs without a console
  window or a separate Visual C++ Redistributable installation.
- The release workflow now builds and publishes Linux x86_64 and Windows
  x86_64 archives next to the universal macOS app, and CI checks macOS, Linux
  and Windows.
- macOS release archives are named `Polyglot-Studio-<version>-macos.zip` /
  `.dmg` and emit a matching local `.sha256` checksum.
- The Linux window uses the `polyglot-studio` app id so Wayland and X11 group
  it with its launcher and icon.
- "Show in Explorer" now passes the Windows `explorer /select,<path>` switch
  correctly.
- Documented Linux build dependencies and the Vulkan/OpenGL and
  `xdg-desktop-portal` runtime requirements, plus the Windows DX12/Vulkan
  requirements.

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
