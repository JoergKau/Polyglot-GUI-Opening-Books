# Polyglot Studio

A visual opening-book workshop for Polyglot `.bin` books.

The application is a native Rust desktop GUI built with `eframe`/`egui` and the
`wgpu` renderer. It implements the four classic book utilities and adds an
interactive explorer:

| Screen | Equivalent operation |
| --- | --- |
| **Make Book** | Compile PGN files and folders into a weighted opening book |
| **Merge Books** | Merge two or more books by priority, sum or share |
| **Dump Book** | Export White/Black lines as readable SAN text |
| **Info Book** | Count lines, positions, isolated entries and transpositions |
| **Explore Book** | Play through a book on a board (no Polyglot equivalent) |

![Polyglot Studio — Explore Book screen](assets/screenshot-explore.png)

![Polyglot Studio — Make Book screen](assets/screenshot.png)

The UCI adapter and engine-playing features are intentionally out of scope.
No external `polyglot` binary is required: the book engine is implemented in
Rust and reads/writes the standard 16-byte Polyglot record format directly.

## Build and run

```sh
cargo run --release
```

The first build compiles the `wgpu` stack and takes a few minutes. Debug builds
are fine for development:

```sh
cargo run
```

Requirements: a recent Rust toolchain (the GUI stack requires Rust 1.95 or
newer) and a working Metal/Vulkan/DX12 graphics backend. The app builds and
runs natively on macOS, Linux and Windows. On Linux, install the usual winit
development packages once (Debian/Ubuntu):

```sh
sudo apt-get install libxkbcommon-dev libwayland-dev libx11-dev libxi-dev \
  libxcursor-dev libxrandr-dev libxinerama-dev libfontconfig1-dev \
  libgl1-mesa-dev libvulkan-dev
```

On Linux, a Vulkan or OpenGL driver is required at runtime, and native file
dialogs use `xdg-desktop-portal`, which is normally provided by the desktop
environment. On Windows, a DirectX 12 or Vulkan capable graphics adapter is
required; native file dialogs use the standard Windows common dialogs.

## Features

- Native file dialogs for every input and output. Input files can also be dropped
  anywhere into the window. Make Book accepts several PGN files and folders, Merge
  Books any number of books.
- Background workers keep the interface responsive on large PGN archives.
- Live progress with percentage and estimated time left, cancellation and a
  persistent activity log.
- Book explorer with a clickable board, move percentages and FEN input.
- Sensible presets for opening depth, with full access to Polyglot thresholds.
- Optional PGN validation and filtering while loading:
  - minimum Elo for either player, White, or Black,
  - maximum Elo difference and "both ratings required",
  - game length in plies, result type, year range and player-name filters.
- Optional clean PGN export with annotations/variations removed, a seven-tag
  roster mode, and full-game legality checking.
- Duplicate-game removal based on starting position plus complete move
  sequence, keeping the first occurrence.
- A dry-run PGN check reports kept, filtered, duplicate and invalid games before
  building.
- Existing files are never replaced without asking, and only after the operation
  has succeeded. Cancelled or failed jobs leave them untouched.
- Result summaries with entry counts, file sizes, timings and parser warnings.
- Dump preview with probabilities, transposition notes and cycle markers.
- Info screen with line coverage, isolated positions and optional exact pass.
- Custom dark theme, embedded interface icons and chess-piece branding.

## Exploring a book

**Explore Book** shows a position and everything the book stores for it, sorted by
weight. The percentage is the probability with which a book reader picks the move;
`end` marks moves after which the book has no reply. Arrows show the strongest
moves on the board.

- Click a move in the list, or a piece and then its target square. Moves that are
  not in the book can be played as well. A promotion uses the piece that the book
  prefers, otherwise a queen.
- Step through the line with the buttons, by clicking a move of the line, or with
  the Left, Right, Home and End keys. `F` flips the board.
- Paste a FEN and press Enter to start from any standard or Chess960 position;
  **Copy** copies the current one.

Opening another book keeps the position, which makes it easy to compare books. The
explorer only reads; it never changes a book.

## Several PGN files

Make Book treats all sources in its list as one archive. Folders are searched for
`.pgn` files including subfolders, in alphabetical order; hidden files and linked
folders are ignored, and a file that is reachable twice is read once. Thresholds,
filters and duplicate removal apply to all files together.

## Merge rules

Positions that only one book knows are always copied unchanged. For positions
found in several books, choose one of these rules:

| Rule | Effect |
| --- | --- |
| **First book wins** | The topmost book provides all moves. This is what `polyglot merge-book` does. |
| **Add weights** | Weights of equal moves are added. Best for books built with the same settings, for example from parts of one archive. |
| **Blend by share** | Move probabilities are averaged according to the share of each book, no matter how large its weights are. With shares 3 and 1, the first book has three times the influence. |

Adding weights is not identical to building one book from all PGNs, because the
"Minimum games" and "Minimum score" thresholds were already applied to each book.

## PGN preparation

The Make Book screen contains a collapsible **PGN check & filters** panel. It
validates every main-line move with the chess rules engine and can reject games
before they reach the book compiler. Typical uses:

- keep only games where either player is rated 2000+,
- require both `WhiteElo` and `BlackElo` tags,
- limit games to a minimum/maximum number of plies,
- keep only decisive games or a specific result,
- restrict to a year range or player name,
- remove exact duplicate games (same starting position and move sequence;
  comments, NAGs and variations are ignored),
- write a cleaned PGN alongside the book.

The cleaned PGN always drops comments, NAGs and variations. With the seven-tag
option it keeps only the seven roster tags, plus `FEN`, `SetUp` and `Variant`
when needed to preserve a starting position. A cleaned output always uses
full-game validation, even if the book depth is smaller.

The file is written as UTF-8 with standard SAN and one of the four PGN results.
Input may be UTF-8 or Latin-1/Windows-1252. Spellings such as `0-0`, `e8Q`,
`exd6 e.p.` or `1/2` are understood and normalised. If the `Result` tag is
missing or invalid, the result written after the moves is used, both for the
cleaned PGN and for the book weights.

**Use Check PGN** for a dry run. It reports how many games were read, kept,
filtered, duplicated and invalid, and writes the cleaned file if an output path
is set. The same preparation options are applied automatically by **Build
Polyglot Book**.

All of this is implemented natively. The project does not bundle, copy or require
the `pgn-extract` or `polyglot` source trees; the source tree is self-contained.

## Book recipe parameters

The **Book recipe** controls which moves are stored and how strongly they are
weighted.

| Parameter | Meaning |
| --- | --- |
| **Maximum plies** | Deepest line stored in the book. One ply is one half-move by White or Black; moves beyond this depth are not written. The UI default is 40. |
| **Minimum games** | A position/move pair must occur in at least this many games to survive filtering. Default: 3. |
| **Minimum score** | Result-based threshold. A win contributes 2, a draw 1 and a loss 0 from the mover's perspective. `score = (2 × wins + draws) / (2 × games)`, shown as 0–100%. Moves below the threshold are dropped. Default: 0%. |
| **Moves** | Include both sides, White only, or Black only. |
| **Uniform weights** | Store weight 1 for every retained move, so book readers choose moves equally often instead of proportionally to results. |
| **Strict parsing** | Abort on the first malformed or illegal game. Off by default; otherwise bad games are skipped, counted and sampled in the activity log. |
| **Depth presets** | Set Maximum plies to 30 (opening), 40 (standard), 60 (deep) or 1024 (full game). |
| **PGN preparation** | Summary of active filters, cleaning and duplicate removal; configure them in the collapsible panel above. |

Stored weights are the cumulative result score (`2 × wins + draws`). If a score
in a position exceeds the 16-bit limit of the format, all weights of that
position are scaled down by the same factor. Readers use them proportionally
when selecting a move.

Game counts are exact for any archive size. The original Polyglot halves the
statistics of a position once a move reaches 16,384 games, so books from very
large archives differ from its output; smaller books are byte-identical.

## Project layout

```
src/
  main.rs      Window setup, renderer selection and procedural app icon.
  lib.rs       Library entry point and contributor overview.
  app.rs       Tabs, forms, background jobs and the tool screens.
  book.rs      Book engine: make, merge, dump, info and PGN preparation.
  explorer.rs  Board, move list and navigation of the explorer screen.
  output.rs    Atomic output files and file-identity checks.
  pgn.rs       Streaming PGN tokenizer and game reader.
  theme.rs     Palette, typography, embedded fonts and reusable frames.
  widgets.rs   File fields, cards, buttons, badges and metric tiles.
assets/        Embedded TTF fonts, FontForge sources and README screenshots.
licenses/      Third-party license texts.
examples/
  export_icon.rs      PNG/ICO icon exporter used by the packaging scripts.
scripts/
  package-macos.sh    Builds the universal .app, zip and DMG.
  package-linux.sh    Builds the Linux tar.gz, .deb and checksums.
  package-windows.ps1 Builds the Windows portable zip and checksum.
  package-windows.cmd Double-click wrapper for the PowerShell script.
tests/
  book_fidelity.rs   Format and PGN-preparation tests.
  features.rs        PGN lists, progress, merge rules and book lookup.
  robustness.rs      Damaged input and safety of existing files.
  data/              Small PGNs, reference books and expected text output.
```

## Adding a tool

The engine has no UI dependencies, which keeps new operations testable without
a graphics context.

1. Add an options/report pair and a public entry point in `src/book.rs`.
2. Add a form struct, result field and `start_*` function in `src/app.rs`.
3. Add a `Tab` variant and its title, subtitle, icon and sidebar entry.
4. Add the screen method and route it from `PolyglotApp::central`.
5. Add a fixture test under `tests/` and run `cargo test`.

Long-running work must follow the existing job pattern: validate on the UI
thread, spawn a worker with cloned paths/options, send `JobEvent` messages
through a channel, and poll them from `PolyglotApp::poll_job`. Never call
`egui` from a worker.

## Testing

```sh
cargo test
cargo doc --no-deps
```

The fidelity tests cover:

- Polyglot Zobrist keys and 16-bit move encoding,
- byte-identical `make-book` output for normal, white-only and uniform books,
- exact dump output for a single-line book,
- line-set equivalence for a branching book with a cycle and a transposition,
- info-book statistics in normal and exact modes,
- merge priority and skipped-entry counts,
- PGN rating filters, audit counts, duplicate removal, clean-output annotation
  removal, and FEN retention in cleaned files.

`tests/features.rs` covers PGN lists and folders, progress totals, the merge rules,
book lookup and FEN input. `tests/robustness.rs` and the unit tests in `src/` cover damaged games and book
headers, protection of the source PGN, overwrite confirmation, cancelled jobs and
recovery from a crashed worker.

Dump fixtures are compared without their header path, so the tests are portable
between machines.

## Limitations

- The UCI adapter, engine playback and configuration-file handling are out of
  scope by design.
- The engine targets standard chess and Chess960 positions. Games tagged with
  other variants are skipped and reported by the tolerant parser.
- Exact `info-book` explores every legal continuation at book positions. It is
  intentionally much slower and is fully cancellable.
- The application does not edit individual book records; use make, merge and
  dump for the standard workflow.
- The native PGN checker covers move legality, duplicate removal plus rating,
  length, result, year and player filters. It does not attempt to reproduce
  every external PGN tool feature (for example ECO matching or positional
  duplicate/fuzzy matching).

## License

**AGPL-3.0-or-later.** Copyright (c) 2026 Polyglot Studio contributors.
See [`LICENSE`](LICENSE) and [`CREDITS.md`](CREDITS.md) for third-party assets
and dependency notices.

The AGPL choice reflects the combination of GPL-3.0-or-later chess logic
(`shakmaty`) with Lichess graphics that include an AGPL-3.0-or-later option. The
source is fully open, and no network service is required to use the desktop app.

## Packaging for users

macOS users can install a compressed app without the source tree or a Rust
toolchain:

```sh
./scripts/package-macos.sh
```

The script builds the release binary, generates the icon, creates a signed
`.app` bundle, and writes:

```
dist/Polyglot Studio.app
dist/Polyglot-Studio-<version>-macos.zip
dist/Polyglot-Studio-<version>-macos.dmg
dist/Polyglot-Studio-<version>-macos.sha256
```

Use `UNIVERSAL=1` to build a universal Apple Silicon + Intel app:

```sh
UNIVERSAL=1 ./scripts/package-macos.sh
```

The zip and DMG contain the app plus `LICENSE`, `CREDITS.md` and `INSTALL.txt`.
All fonts and assets are embedded in the executable, so no `assets/`, Cargo or
reference source tree is needed at install time.

On Linux, the packaging script builds a relocatable archive and a Debian
package, including a desktop entry and themed icon:

```sh
./scripts/package-linux.sh
```

It writes:

```
dist/Polyglot-Studio-<version>-linux-<arch>.tar.gz
dist/polyglot-studio_<version>_<deb-arch>.deb
dist/Polyglot-Studio-<version>-linux-<arch>.sha256
```

`<arch>` is `x86_64`, `aarch64` or `armv7`; the `.deb` uses `amd64`, `arm64`
or `armhf`. The tarball contains the binary, `polyglot-studio.desktop`, the
512×512 icon, `LICENSE`, `CREDITS.md` and `INSTALL.txt`. Run it directly with
`./polyglot-studio`, or copy the files into `~/.local` as described in
`INSTALL.txt`. The `.deb` installs to `/usr/bin` with the launcher and icon
registered system-wide.

The Debian package is skipped automatically when `dpkg-deb` is unavailable;
set `NO_DEB=1` to skip it explicitly. `SKIP_BUILD=1` reuses an existing
`target/release/polyglot-studio` when you only need to re-stage the archives.

On Windows, the PowerShell script builds a portable release archive and its
checksum:

```powershell
.\scripts\package-windows.ps1
```

You can also double-click `scripts\package-windows.cmd`, which bypasses the
local PowerShell execution policy. It writes:

```
dist/Polyglot-Studio-<version>-windows-<arch>.zip
dist/Polyglot-Studio-<version>-windows-<arch>.sha256
```

`<arch>` is `x86_64`, `aarch64` or `i686`. The zip contains the standalone
`polyglot-studio.exe`, `.ico` and PNG application icons, `LICENSE`, `CREDITS.md`
and `INSTALL.txt`. Extract it and run the executable; no installer, source tree
or Rust toolchain is needed. Release builds link the static MSVC runtime so the
Visual C++ Redistributable is not required either.

Pass `-SkipBuild` (or set `SKIP_BUILD=1`) to reuse an existing
`target\release\polyglot-studio.exe`. Pass `-NoStaticCrt` to link the MSVC
runtime DLL instead of the static CRT.

Pushing a tag such as `v0.2.0` runs the GitHub Actions release workflow. It
builds the universal macOS app, the Linux x86_64 archives and the Windows
x86_64 archive, and attaches the compressed packages to the release.

The macOS bundle is ad-hoc signed, not notarized. On first launch macOS may
require right-click → Open. `INSTALL.txt` also documents the quarantine removal
command.

The Windows executable is not code-signed, so SmartScreen may show a warning on
first launch. `INSTALL.txt` documents the portable workflow for the zip.

## Credits

See [`CREDITS.md`](CREDITS.md) for graphics, font and dependency credits, and
[`licenses/`](licenses/) for the corresponding license texts. This project is
not affiliated with Lichess, Polyglot or pgn-extract.

## Contributing

See [`CONTRIBUTING.md`](CONTRIBUTING.md) for build checks, architecture and the
rules for adding screens, filters or assets. CI runs formatting, clippy, tests,
docs and a release build on macOS, Linux and Windows.

## Notes

- Books use big-endian keys, 16-bit moves and 16-byte records.
- `make-book` scores are computed from the mover's perspective: win = 2,
  draw = 1, loss = 0, then filtered by the configured thresholds.
- Malformed games are skipped by default and reported in the activity log;
  strict mode aborts on the first bad game. Broken tags, unclosed comments or
  variations and unknown characters only affect the game they occur in.
- `dump-book` and exact `info-book` traverse a possibly large graph. Both are
  cancellable and the dump screen has a line limit for safety.
- The embedded TTF files live in `assets/` and are registered in `src/theme.rs` as
  the `icons`, `chess` and `pieces` font families.
