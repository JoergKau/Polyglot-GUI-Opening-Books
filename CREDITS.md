# Credits and third-party notices

Polyglot Studio is distributed under the **GNU Affero General Public License,
version 3 or later** (`AGPL-3.0-or-later`). See [`LICENSE`](LICENSE).

This project would not exist without the work below. The notices are grouped by
the way each work is used.

## Graphics and fonts

### Lichess

- Project: [lichess-org/lila](https://github.com/lichess-org/lila)
- Assets used:
  - `assets/chess.ttf` — the Lichess chess-piece font, derived from
    `public/font/lichess-chess.ttf`.
  - `assets/icons.ttf` — the Lichess interface icon font, derived from
    `public/font/lichess.ttf`.
- The TTF files are embedded unmodified as application assets. Their
  corresponding FontForge source files are included under
  `assets/font-sources/` (`lichess.sfd`, `lichess-chess.sfd`) for
  GPL/AGPL source-compliance. No Lichess logo, board, piece-set directory or
  server source code is included.

The Lichess font licensing table distinguishes the two fonts:

- **Chess-piece font**: the pgn4web authors, **GPL-2.0-or-later**
  (`licenses/GPL-2.0.txt`). The file metadata also identifies Noto Sans
  (Google, Apache-2.0, `licenses/Apache-2.0.txt`), which the Lichess font is
  based on.
- **Interface icon font**: Dave Gandy (Font Awesome), GitHub (Octicons),
  Webalys, Zurb (Foundation Icon Fonts), Daniel Bruce (Entypo), Shapemade
  (SteadySets), Sergey Shmidt (Linecons) and the Lichess authors. The font is
  offered under **OFL-1.1, MIT, CC BY 3.0 and AGPL-3.0-or-later** terms. The
  relevant texts are in `licenses/OFL-1.1.txt`, `licenses/MIT.txt`,
  `licenses/CC-BY-3.0.txt` and the project's [`LICENSE`](LICENSE). The CC BY
  3.0 license is available at
  <https://creativecommons.org/licenses/by/3.0/>.

Thank you to Lichess and all icon-font contributors for making these assets
freely available. This project is not affiliated with or endorsed by Lichess.

### egui default fonts

The application uses the default font stack bundled by `egui`/`epaint`:

- **Ubuntu Light** — Canonical/Ubuntu, Ubuntu Font Licence 1.0
  (`licenses/UFL-1.0.txt`).
- **Noto Emoji** — Google, SIL Open Font License 1.1
  (`licenses/OFL-1.1.txt`).
- **Hack** — Source Foundry Authors, MIT; includes DejaVu and Bitstream Vera
  terms (`licenses/Hack.txt`).
- **emoji-icon-font / egui-icons** — John Slegers, MIT
  (`licenses/emoji-icon-font-MIT.txt`).

`assets/pieces.ttf`, used for the pieces on the explorer board, is a subset of
the same **emoji-icon-font** with only the chess symbols U+2654 to U+265F. It was
created with `pyftsubset emoji-icon-font.ttf --unicodes=2654-265F --no-hinting
--desubroutinize`.

## Polyglot

- Project: [ddugovic/polyglot](https://github.com/ddugovic/polyglot/tree/master)
- Original author: Fabien Letouzey. Maintained and extended by Michel Van den
  Bergh, Fonzy Bleumers, Huang Chen and other contributors.
- License: **GPL-2.0-or-later** (`licenses/GPL-2.0.txt`).

Polyglot's book format and utility behaviour were used as the reference for this
application. The Rust book engine in `src/book.rs` is an independent
implementation; no Polyglot C source code is included in this repository.
Small reference books and text dumps under `tests/data/` were generated with
Polyglot 1.4.70b to verify byte-level compatibility. Polyglot itself is not
required to build or run this application.

This project is not affiliated with or endorsed by the Polyglot project.

## pgn-extract

- Project: [kentdjb/pgn-extract](https://github.com/kentdjb/pgn-extract/)
- Author: David J. Barnes and contributors.
- License: **GPL-3.0-or-later** (`licenses/GPL-3.0.txt`).

**No pgn-extract code, binary or source file is used, copied, linked or
required by this project.** The native PGN validation, filtering, cleaning and
duplicate-game features were independently implemented in Rust. pgn-extract's
documented feature set inspired some of the available options, and credit is
given here for that inspiration.

This project is not affiliated with or endorsed by pgn-extract or its authors.

## Rust dependencies

Direct dependencies:

| Crate | License | Authors / project |
| --- | --- | --- |
| `eframe`, `egui` | MIT OR Apache-2.0 | Emil Ernerfeldt and egui contributors |
| `wgpu` (via eframe) | MIT OR Apache-2.0 | gfx-rs/wgpu contributors |
| `rfd` | MIT | Polyfloyd and contributors |
| `shakmaty` | GPL-3.0-or-later | Niklas Fiekas |
| `ahash` | MIT OR Apache-2.0 | Amanieu d'Antras and contributors |
| `anyhow` | MIT OR Apache-2.0 | David Tolnay and contributors |

Transitive dependencies are resolved by Cargo and pinned in `Cargo.lock`. Their
license metadata is available from crates.io and from each crate's source
distribution. The project uses the `egui` default font set through `eframe`;
those fonts remain under their upstream licenses.

The application is licensed as AGPL-3.0-or-later because it combines
GPL-3.0-or-later code (`shakmaty`) with Lichess assets that include an
AGPL-3.0-or-later option. If you replace the Lichess interface icon font with a
permissively licensed icon set, the code can be relicensed under GPL-3.0-or-later.

## Test data

- The PGN files under `tests/data/` are synthetic fixtures created for this
  project.
- The `.bin` and `.txt` reference outputs under `tests/data/` are small
  compatibility fixtures generated with Polyglot 1.4.70b. They are not the
  Polyglot source code or a substitute for it.

## Thanks

Thanks to the Polyglot, Lichess, pgn-extract, shakmaty, egui/eframe and Rust
open-source communities for the tools and documentation that made this project
possible.
