// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026 Polyglot Studio contributors

//! The application shell and the four tool screens.
//!
//! # Structure
//!
//! Each screen owns a small form struct (`MakeForm`, `MergeForm`, `DumpForm`,
//! `InfoForm`) and an optional last result. `Tab` selects the visible screen.
//! [`PolyglotApp`] is the only stateful object; it also owns the activity log
//! and at most one running job.
//!
//! # Background jobs
//!
//! Book operations never run on the render thread. A start function:
//!
//! 1. validates the form,
//! 2. calls `PolyglotApp::begin_job` to install a receiver and cancel flag,
//! 3. spawns a worker with cloned paths and options,
//! 4. forwards engine progress through `JobEvent` messages.
//!
//! `PolyglotApp::poll_job` drains those messages at the start of every frame.
//! A finished job stores its report in the matching form, which makes results
//! persist while the user switches tabs.
//!
//! PGN validation and filtering run through the same worker pattern. The Make
//! screen owns a `PgnFilterForm` and can run a dry-run audit, write a cleaned
//! PGN, or apply the filters directly while building. This keeps the source
//! tree self-contained: no external PGN utility is required.
//!
//! # Adding a tool
//!
//! 1. Add an engine entry point and report type in [`crate::book`].
//! 2. Add a form struct and result field here.
//! 3. Add a `Tab` variant, its title/subtitle/icon, and a sidebar entry.
//! 4. Add a `start_*` function following the pattern above.
//! 5. Add a `*_ui` method and route it from `PolyglotApp::central`.
//!
//! Keep progress callbacks cheap: they run on the worker and only send a small
//! message. All `egui` calls stay on the render thread.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Id, Layout, Margin, Order, RichText, Sense,
    Stroke, StrokeKind, Vec2,
};

use crate::book::{
    self, ColorFilter, DumpOptions, DumpReport, InfoOptions, InfoReport, MakeOptions, MakeProgress,
    MakeReport, MergeReport, PgnAuditOptions, PgnAuditProgress, PgnAuditReport, PgnFilter,
    ResultFilter, SearchProgress,
};
use crate::theme;
use crate::widgets::{self, FieldMode, FileKind};

/// The four book utilities exposed by the application.
///
/// The enum is intentionally small and data-free; visual metadata lives in the
/// helper methods below so adding a screen only requires one new match arm in
/// each helper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Make,
    Merge,
    Dump,
    Info,
}

impl Tab {
    fn title(self) -> &'static str {
        match self {
            Self::Make => "Make Book",
            Self::Merge => "Merge Books",
            Self::Dump => "Dump Book",
            Self::Info => "Info Book",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Self::Make => "Compile a PGN archive into a weighted Polyglot opening book.",
            Self::Merge => "Combine two books, giving the first book priority on collisions.",
            Self::Dump => "Export the lines in a book for White or Black as readable SAN.",
            Self::Info => "Measure line coverage, isolated positions and transpositions.",
        }
    }

    fn cli(self) -> &'static str {
        match self {
            Self::Make => "polyglot make-book",
            Self::Merge => "polyglot merge-book",
            Self::Dump => "polyglot dump-book",
            Self::Info => "polyglot info-book",
        }
    }

    fn nav_label(self) -> &'static str {
        match self {
            Self::Make => "Make Book",
            Self::Merge => "Merge Books",
            Self::Dump => "Dump Book",
            Self::Info => "Info Book",
        }
    }

    /// A glyph from the embedded icon font.
    fn icon_glyph(self) -> &'static str {
        match self {
            Self::Make => "\u{e03b}",  // book
            Self::Merge => "\u{e07b}", // switch
            Self::Dump => "\u{e056}",  // download
            Self::Info => "\u{e05f}",  // bar-chart
        }
    }
}

/// Editable PGN filter/clean options for the make-book screen.
///
/// Zero values and empty strings mean "do not filter", which keeps the UI
/// compact and avoids a separate enabled checkbox for every field.
#[derive(Clone)]
struct PgnFilterForm {
    min_elo: u32,
    min_white_elo: u32,
    min_black_elo: u32,
    max_elo_diff: u32,
    require_ratings: bool,
    min_plies: u32,
    max_plies: u32,
    result: ResultFilter,
    year_from: u32,
    year_to: u32,
    player: String,
    white_player: String,
    black_player: String,
    deduplicate: bool,
    validate_full: bool,
    clean_output: String,
    seven_tag_roster: bool,
    filters_open: bool,
    force_open: bool,
}

impl Default for PgnFilterForm {
    fn default() -> Self {
        Self {
            min_elo: 0,
            min_white_elo: 0,
            min_black_elo: 0,
            max_elo_diff: 0,
            require_ratings: false,
            min_plies: 0,
            max_plies: 0,
            result: ResultFilter::Any,
            year_from: 0,
            year_to: 0,
            player: String::new(),
            white_player: String::new(),
            black_player: String::new(),
            deduplicate: true,
            validate_full: true,
            clean_output: String::new(),
            seven_tag_roster: true,
            filters_open: false,
            force_open: false,
        }
    }
}

impl PgnFilterForm {
    /// Rejects obviously contradictory ranges before starting a job.
    fn validate(&self) -> Result<(), String> {
        if self.min_plies > 0 && self.max_plies > 0 && self.min_plies > self.max_plies {
            return Err("Minimum plies cannot be greater than maximum plies.".to_owned());
        }
        if self.year_from > 0 && self.year_to > 0 && self.year_from > self.year_to {
            return Err("Year from cannot be greater than year to.".to_owned());
        }
        Ok(())
    }

    fn to_filter(&self) -> PgnFilter {
        let text = |value: &str| {
            let value = value.trim();
            (!value.is_empty()).then(|| value.to_owned())
        };
        PgnFilter {
            min_elo: (self.min_elo > 0).then_some(self.min_elo),
            min_white_elo: (self.min_white_elo > 0).then_some(self.min_white_elo),
            min_black_elo: (self.min_black_elo > 0).then_some(self.min_black_elo),
            max_elo_diff: (self.max_elo_diff > 0).then_some(self.max_elo_diff),
            require_ratings: self.require_ratings,
            min_plies: (self.min_plies > 0).then_some(self.min_plies),
            max_plies: (self.max_plies > 0).then_some(self.max_plies),
            result: self.result,
            year_from: (self.year_from > 0).then_some(self.year_from),
            year_to: (self.year_to > 0).then_some(self.year_to),
            player: text(&self.player),
            white_player: text(&self.white_player),
            black_player: text(&self.black_player),
        }
    }

    fn summary(&self) -> String {
        let mut parts = Vec::new();
        if self.min_elo > 0 {
            parts.push(format!("Elo ≥ {}", self.min_elo));
        }
        if self.min_white_elo > 0 {
            parts.push(format!("WhiteElo ≥ {}", self.min_white_elo));
        }
        if self.min_black_elo > 0 {
            parts.push(format!("BlackElo ≥ {}", self.min_black_elo));
        }
        if self.max_elo_diff > 0 {
            parts.push(format!("Elo diff ≤ {}", self.max_elo_diff));
        }
        if self.require_ratings {
            parts.push("both rated".to_owned());
        }
        if self.min_plies > 0 {
            parts.push(format!("≥ {} plies", self.min_plies));
        }
        if self.max_plies > 0 {
            parts.push(format!("≤ {} plies", self.max_plies));
        }
        if self.result != ResultFilter::Any {
            parts.push(
                match self.result {
                    ResultFilter::Any => "",
                    ResultFilter::Decisive => "decisive",
                    ResultFilter::WhiteWins => "White wins",
                    ResultFilter::BlackWins => "Black wins",
                    ResultFilter::Draws => "draws",
                }
                .to_owned(),
            );
        }
        if self.deduplicate {
            parts.push("deduplicate".to_owned());
        }
        if self.year_from > 0 || self.year_to > 0 {
            parts.push(format!(
                "years {}–{}",
                if self.year_from > 0 {
                    self.year_from.to_string()
                } else {
                    "…".to_owned()
                },
                if self.year_to > 0 {
                    self.year_to.to_string()
                } else {
                    "…".to_owned()
                }
            ));
        }
        for (label, value) in [
            ("player", &self.player),
            ("White", &self.white_player),
            ("Black", &self.black_player),
        ] {
            let value = value.trim();
            if !value.is_empty() {
                parts.push(format!("{label} ~ “{value}”"));
            }
        }
        if parts.is_empty() {
            "No PGN filters".to_owned()
        } else {
            parts.join(" · ")
        }
    }
}

/// Editable state for the make-book screen.
///
/// The form is cloned for one frame of rendering, then written back. This keeps
/// borrows local and makes it easy to add controls without touching the job
/// plumbing.
#[derive(Clone)]
struct MakeForm {
    pgn: String,
    output: String,
    max_ply: u32,
    min_game: u32,
    min_score: f64,
    color: ColorFilter,
    uniform: bool,
    strict: bool,
    filter: PgnFilterForm,
    result: Option<MakeReport>,
    output_path: Option<PathBuf>,
    audit_result: Option<PgnAuditReport>,
    audit_focus: bool,
}

impl Default for MakeForm {
    fn default() -> Self {
        Self {
            pgn: String::new(),
            output: String::new(),
            max_ply: 40,
            min_game: 3,
            min_score: 0.0,
            color: ColorFilter::Both,
            uniform: false,
            strict: false,
            filter: PgnFilterForm::default(),
            result: None,
            output_path: None,
            audit_result: None,
            audit_focus: false,
        }
    }
}

/// Editable state for the merge-book screen.
#[derive(Clone, Default)]
struct MergeForm {
    in1: String,
    in2: String,
    output: String,
    result: Option<MergeReport>,
    output_path: Option<PathBuf>,
}

/// Editable state for the dump-book screen.
#[derive(Clone)]
struct DumpForm {
    book: String,
    output: String,
    color: shakmaty::Color,
    max_lines: u32,
    result: Option<DumpView>,
}

/// Presentation state kept after a dump job completes.
#[derive(Clone)]
struct DumpView {
    report: DumpReport,
    /// First chunk of the text file, read on the worker thread.
    preview: String,
    path: PathBuf,
}

impl Default for DumpForm {
    fn default() -> Self {
        Self {
            book: String::new(),
            output: String::new(),
            color: shakmaty::Color::White,
            max_lines: 100_000,
            result: None,
        }
    }
}

/// Editable state for the info-book screen.
#[derive(Clone, Default)]
struct InfoForm {
    book: String,
    exact: bool,
    result: Option<InfoReport>,
}

/// Identifies which screen owns the currently running worker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JobKind {
    Make,
    Merge,
    Dump,
    Info,
    Audit,
}

impl JobKind {
    fn label(self) -> &'static str {
        match self {
            Self::Make => "Building book",
            Self::Merge => "Merging books",
            Self::Dump => "Dumping lines",
            Self::Info => "Analysing book",
            Self::Audit => "Checking PGN",
        }
    }
}

/// Messages sent from a worker thread to the UI thread.
///
/// Exactly one terminal event (`Done`, `Failed` or `Cancelled`) is sent per
/// job. Phase and progress events may arrive in any order between them.
enum JobEvent {
    /// Human-readable stage update.
    Phase(String),
    /// PGN compilation progress.
    Make(MakeProgress),
    /// PGN audit progress.
    Audit(PgnAuditProgress),
    /// Dump/info traversal progress.
    Search(SearchProgress),
    /// Successful completion.
    Done(JobResult),
    /// A real error; the string is already formatted for the activity log.
    Failed(String),
    /// Cooperative cancellation observed by the engine.
    Cancelled,
}

/// Completed payload for one job kind.
///
/// Output paths travel with the result so the UI can reveal the exact file that
/// was written even if the user edits the form while the job is running.
enum JobResult {
    Make(MakeReport, PathBuf),
    Merge(MergeReport, PathBuf),
    Dump(DumpReport, PathBuf, String),
    Info(InfoReport),
    Audit(PgnAuditReport),
}

/// UI-side handle for a worker that is currently running.
struct RunningJob {
    kind: JobKind,
    phase: String,
    cancel: Arc<AtomicBool>,
    rx: Receiver<JobEvent>,
    make_progress: Option<MakeProgress>,
    audit_progress: Option<PgnAuditProgress>,
    search_progress: Option<SearchProgress>,
    started: Instant,
}

/// Severity used for the coloured activity-log dots.
#[derive(Clone, Copy, Debug)]
enum LogLevel {
    Info,
    Success,
    Warn,
    Error,
}

impl LogLevel {
    fn color(self) -> Color32 {
        match self {
            Self::Info => theme::MUTED,
            Self::Success => theme::SUCCESS,
            Self::Warn => theme::WARN,
            Self::Error => theme::DANGER,
        }
    }
}

/// One line in the persistent activity panel.
struct LogEntry {
    /// Time since application start.
    at: Duration,
    level: LogLevel,
    message: String,
}

/// Deferred action produced by a form while it is borrowed for rendering.
///
/// This avoids calling `self.log`, `self.open` or `self.start_*` from inside a
/// closure that already borrows another field of the application.
enum UiAction {
    Start,
    Audit,
    Open(PathBuf),
    Reveal(PathBuf),
}

/// Root application state.
///
/// All persistent UI state lives here. Keeping the forms and the single running
/// job together makes it straightforward to add persistence or a second
/// concurrent job later (the latter would require turning `job` into a map).
pub struct PolyglotApp {
    tab: Tab,
    make: MakeForm,
    merge: MergeForm,
    dump: DumpForm,
    info: InfoForm,
    job: Option<RunningJob>,
    log: Vec<LogEntry>,
    pending_drop: Option<PathBuf>,
    show_about: bool,
    /// Set when a job finishes so the next matching screen scrolls to its result.
    focus_result: Option<Tab>,
    started: Instant,
}

impl PolyglotApp {
    /// Creates the application, installs the theme and writes the first log line.
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::apply(&cc.egui_ctx);
        let mut app = Self {
            tab: Tab::Make,
            make: MakeForm::default(),
            merge: MergeForm::default(),
            dump: DumpForm::default(),
            info: InfoForm::default(),
            job: None,
            log: Vec::new(),
            pending_drop: None,
            show_about: false,
            focus_result: None,
            started: Instant::now(),
        };
        app.log(
            LogLevel::Info,
            "Ready. Native Polyglot book engine — no UCI adapter required.",
        );
        app
    }

    /// Appends a timestamped message and bounds the log length.
    fn log(&mut self, level: LogLevel, message: impl Into<String>) {
        self.log.push(LogEntry {
            at: self.started.elapsed(),
            level,
            message: message.into(),
        });
        if self.log.len() > 240 {
            self.log.remove(0);
        }
    }

    /// Drains all currently available worker messages without blocking.
    fn poll_job(&mut self) {
        let mut events = Vec::new();
        if let Some(job) = &self.job {
            while let Ok(event) = job.rx.try_recv() {
                events.push(event);
            }
        }
        if events.is_empty() {
            return;
        }
        let mut finished = false;
        for event in events {
            self.handle_event(event, &mut finished);
        }
        if finished {
            self.job = None;
        }
    }

    /// Applies one worker message to the UI state.
    ///
    /// `finished` is set for terminal events; the caller clears `self.job`
    /// afterwards so the activity banner disappears on the same frame.
    fn handle_event(&mut self, event: JobEvent, finished: &mut bool) {
        match event {
            JobEvent::Phase(phase) => {
                if let Some(job) = &mut self.job {
                    job.phase = phase;
                }
            }
            JobEvent::Make(progress) => {
                if let Some(job) = &mut self.job {
                    job.make_progress = Some(progress);
                }
            }
            JobEvent::Audit(progress) => {
                if let Some(job) = &mut self.job {
                    job.audit_progress = Some(progress);
                }
            }
            JobEvent::Search(progress) => {
                if let Some(job) = &mut self.job {
                    job.search_progress = Some(progress);
                }
            }
            JobEvent::Done(result) => {
                *finished = true;
                match result {
                    JobResult::Make(report, path) => {
                        self.log(
                            LogLevel::Success,
                            format!(
                                "Book written: {} — {} entries, {}, {}.",
                                path.display(),
                                report.entries,
                                widgets::human_bytes(report.file_size),
                                widgets::human_duration(report.elapsed)
                            ),
                        );
                        if report.skipped > 0 {
                            self.log(
                                LogLevel::Warn,
                                format!(
                                    "{} game{} skipped while parsing.",
                                    report.skipped,
                                    if report.skipped == 1 { "" } else { "s" }
                                ),
                            );
                        }
                        if report.filtered > 0 {
                            self.log(
                                LogLevel::Info,
                                format!(
                                    "{} game{} rejected by PGN filters.",
                                    report.filtered,
                                    if report.filtered == 1 { "" } else { "s" }
                                ),
                            );
                        }
                        if report.duplicates > 0 {
                            self.log(
                                LogLevel::Info,
                                format!(
                                    "{} duplicate game{} removed.",
                                    report.duplicates,
                                    if report.duplicates == 1 { "" } else { "s" }
                                ),
                            );
                        }
                        for sample in report.sample_errors.iter().take(3) {
                            self.log(LogLevel::Warn, sample.clone());
                        }
                        if let Some(cleaned) = &report.cleaned_pgn {
                            self.log(
                                LogLevel::Success,
                                format!("Cleaned PGN written: {}.", cleaned.display()),
                            );
                        }
                        self.make.output_path = Some(path);
                        self.make.result = Some(report);
                        self.focus_result = Some(Tab::Make);
                    }
                    JobResult::Merge(report, path) => {
                        self.log(
                            LogLevel::Success,
                            format!(
                                "Merged book written: {} — {} entries, {}.",
                                path.display(),
                                report.out_entries,
                                widgets::human_bytes(report.file_size)
                            ),
                        );
                        if report.skipped > 0 {
                            self.log(
                                LogLevel::Info,
                                format!(
                                    "{} lower-priority entr{} skipped.",
                                    report.skipped,
                                    if report.skipped == 1 { "y" } else { "ies" }
                                ),
                            );
                        }
                        self.merge.output_path = Some(path);
                        self.merge.result = Some(report);
                        self.focus_result = Some(Tab::Merge);
                    }
                    JobResult::Dump(report, path, preview) => {
                        self.log(
                            LogLevel::Success,
                            format!(
                                "Dumped {} line{} to {} — {}, {}.",
                                report.lines,
                                if report.lines == 1 { "" } else { "s" },
                                path.display(),
                                widgets::human_bytes(report.file_size),
                                widgets::human_duration(report.elapsed)
                            ),
                        );
                        if report.truncated {
                            self.log(
                                LogLevel::Warn,
                                "Line limit reached; dump output was truncated.",
                            );
                        }
                        self.dump.result = Some(DumpView {
                            report,
                            preview,
                            path,
                        });
                        self.focus_result = Some(Tab::Dump);
                    }
                    JobResult::Info(report) => {
                        self.log(
                            LogLevel::Success,
                            format!(
                                "Analysis complete — {} positions, {} isolated, {}.",
                                report.positions_total,
                                report.isolated,
                                widgets::human_duration(report.elapsed)
                            ),
                        );
                        if report.truncated {
                            self.log(
                                LogLevel::Warn,
                                "Search hit its safety limit; results may be incomplete.",
                            );
                        }
                        self.info.result = Some(report);
                        self.focus_result = Some(Tab::Info);
                    }
                    JobResult::Audit(report) => {
                        self.log(
                            LogLevel::Success,
                            format!(
                                "PGN check complete — {} games, {} kept, {} filtered, {} duplicates, {} invalid, {}.",
                                report.games_read,
                                report.games_kept,
                                report.games_filtered,
                                report.games_duplicates,
                                report.games_invalid,
                                widgets::human_duration(report.elapsed)
                            ),
                        );
                        if report.games_duplicates > 0 {
                            self.log(
                                LogLevel::Info,
                                format!(
                                    "{} duplicate game{} removed.",
                                    report.games_duplicates,
                                    if report.games_duplicates == 1 {
                                        ""
                                    } else {
                                        "s"
                                    }
                                ),
                            );
                        }
                        if report.games_invalid > 0 {
                            self.log(
                                LogLevel::Warn,
                                format!(
                                    "{} game{} failed move validation.",
                                    report.games_invalid,
                                    if report.games_invalid == 1 { "" } else { "s" }
                                ),
                            );
                        }
                        if let Some(path) = &report.cleaned_pgn {
                            self.log(
                                LogLevel::Success,
                                format!(
                                    "Cleaned PGN written: {} — {}.",
                                    path.display(),
                                    widgets::human_bytes(report.file_size)
                                ),
                            );
                        }
                        for sample in report.sample_errors.iter().take(3) {
                            self.log(LogLevel::Warn, sample.clone());
                        }
                        self.make.filter.filters_open = true;
                        self.make.filter.force_open = true;
                        self.make.audit_focus = true;
                        self.make.audit_result = Some(report);
                        self.focus_result = None;
                    }
                }
            }
            JobEvent::Failed(message) => {
                *finished = true;
                self.log(LogLevel::Error, message);
            }
            JobEvent::Cancelled => {
                *finished = true;
                self.log(LogLevel::Warn, "Operation cancelled.");
            }
        }
    }

    /// Installs a fresh receiver/cancel pair and returns the sender side.
    ///
    /// The returned [`AtomicBool`] must be cloned into the worker. The job owns
    /// the receiver, so no worker needs a reference to the application.
    fn begin_job(&mut self, kind: JobKind, phase: &str) -> (Sender<JobEvent>, Arc<AtomicBool>) {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.job = Some(RunningJob {
            kind,
            phase: phase.to_owned(),
            cancel: cancel.clone(),
            rx,
            make_progress: None,
            audit_progress: None,
            search_progress: None,
            started: Instant::now(),
        });
        (tx, cancel)
    }

    /// Validates the make-book form and spawns a compilation worker.
    fn start_make(&mut self) {
        let pgn = PathBuf::from(self.make.pgn.trim());
        let output = PathBuf::from(self.make.output.trim());
        if pgn.as_os_str().is_empty() || !pgn.is_file() {
            self.log(LogLevel::Error, "Choose a readable PGN source file first.");
            return;
        }
        if output.as_os_str().is_empty() {
            self.log(LogLevel::Error, "Choose an output .bin path first.");
            return;
        }
        if output == pgn {
            self.log(
                LogLevel::Error,
                "The output book cannot overwrite the PGN source.",
            );
            return;
        }
        if let Some(parent) = output.parent() {
            if !parent.as_os_str().is_empty() && !parent.is_dir() {
                self.log(
                    LogLevel::Error,
                    format!("Output folder does not exist: {}", parent.display()),
                );
                return;
            }
        }
        if self.make.max_ply == 0 || self.make.min_game == 0 {
            self.log(
                LogLevel::Error,
                "Maximum plies and minimum games must both be at least 1.",
            );
            return;
        }
        if let Err(error) = self.make.filter.validate() {
            self.log(LogLevel::Error, error);
            return;
        }

        let cleaned_pgn = {
            let path = PathBuf::from(self.make.filter.clean_output.trim());
            (!path.as_os_str().is_empty()).then_some(path)
        };
        if let Some(cleaned) = &cleaned_pgn {
            if cleaned == &pgn {
                self.log(
                    LogLevel::Error,
                    "The cleaned PGN cannot overwrite the source PGN.",
                );
                return;
            }
            if cleaned == &output {
                self.log(
                    LogLevel::Error,
                    "The cleaned PGN and the book output must use different paths.",
                );
                return;
            }
            if let Some(parent) = cleaned.parent() {
                if !parent.as_os_str().is_empty() && !parent.is_dir() {
                    self.log(
                        LogLevel::Error,
                        format!("Cleaned PGN folder does not exist: {}", parent.display()),
                    );
                    return;
                }
            }
        }

        let filter = self.make.filter.to_filter();
        let options = MakeOptions {
            pgn: pgn.clone(),
            output: output.clone(),
            max_ply: self.make.max_ply,
            min_game: self.make.min_game,
            min_score_percent: self.make.min_score,
            color: self.make.color,
            uniform: self.make.uniform,
            strict: self.make.strict,
            filter,
            deduplicate: self.make.filter.deduplicate,
            validate_full: self.make.filter.validate_full,
            cleaned_pgn,
            seven_tag_roster: self.make.filter.seven_tag_roster,
        };
        self.make.result = None;
        self.make.output_path = None;

        let (tx, cancel) = self.begin_job(JobKind::Make, "Scanning PGN games…");
        self.log(
            LogLevel::Info,
            format!("Building book from {}…", pgn.display()),
        );
        if options.filter.is_active() {
            self.log(
                LogLevel::Info,
                format!("PGN preparation: {}.", self.make.filter.summary()),
            );
        }

        thread::spawn(move || {
            let progress_tx = tx.clone();
            let mut progress = move |update: MakeProgress| {
                let _ = progress_tx.send(JobEvent::Make(update));
            };
            let result = book::make_book(&options, &cancel, &mut progress);
            match result {
                Ok(report) => {
                    let _ = tx.send(JobEvent::Done(JobResult::Make(report, output)));
                }
                Err(error) => {
                    if book::is_cancelled(&error) {
                        let _ = tx.send(JobEvent::Cancelled);
                    } else {
                        let _ = tx.send(JobEvent::Failed(format!("{error:#}")));
                    }
                }
            }
        });
    }

    /// Validates the PGN and, when requested, writes a cleaned PGN.
    fn start_audit(&mut self) {
        let pgn = PathBuf::from(self.make.pgn.trim());
        if !pgn.is_file() {
            self.log(LogLevel::Error, "Choose a readable PGN source file first.");
            return;
        }
        if let Err(error) = self.make.filter.validate() {
            self.log(LogLevel::Error, error);
            return;
        }
        let cleaned_pgn = {
            let path = PathBuf::from(self.make.filter.clean_output.trim());
            (!path.as_os_str().is_empty()).then_some(path)
        };
        if let Some(cleaned) = &cleaned_pgn {
            if cleaned == &pgn {
                self.log(
                    LogLevel::Error,
                    "The cleaned PGN cannot overwrite the source PGN.",
                );
                return;
            }
            if let Some(parent) = cleaned.parent() {
                if !parent.as_os_str().is_empty() && !parent.is_dir() {
                    self.log(
                        LogLevel::Error,
                        format!("Cleaned PGN folder does not exist: {}", parent.display()),
                    );
                    return;
                }
            }
        }

        let options = PgnAuditOptions {
            pgn: pgn.clone(),
            filter: self.make.filter.to_filter(),
            deduplicate: self.make.filter.deduplicate,
            cleaned_pgn,
            seven_tag_roster: self.make.filter.seven_tag_roster,
        };
        self.make.audit_result = None;
        self.make.audit_focus = false;
        let (tx, cancel) = self.begin_job(JobKind::Audit, "Reading PGN games…");
        self.log(
            LogLevel::Info,
            if options.cleaned_pgn.is_some() {
                format!("Checking and cleaning {}…", pgn.display())
            } else {
                format!("Checking {}…", pgn.display())
            },
        );
        if options.filter.is_active() {
            self.log(
                LogLevel::Info,
                format!("PGN preparation: {}.", self.make.filter.summary()),
            );
        }

        thread::spawn(move || {
            let progress_tx = tx.clone();
            let mut progress = move |update: PgnAuditProgress| {
                let _ = progress_tx.send(JobEvent::Audit(update));
            };
            match book::audit_pgn(&options, &cancel, &mut progress) {
                Ok(report) => {
                    let _ = tx.send(JobEvent::Done(JobResult::Audit(report)));
                }
                Err(error) => {
                    if book::is_cancelled(&error) {
                        let _ = tx.send(JobEvent::Cancelled);
                    } else {
                        let _ = tx.send(JobEvent::Failed(format!("{error:#}")));
                    }
                }
            }
        });
    }

    /// Validates the merge form and spawns a merge worker.
    fn start_merge(&mut self) {
        let in1 = PathBuf::from(self.merge.in1.trim());
        let in2 = PathBuf::from(self.merge.in2.trim());
        let output = PathBuf::from(self.merge.output.trim());
        if !in1.is_file() || !in2.is_file() {
            self.log(LogLevel::Error, "Choose two readable .bin books to merge.");
            return;
        }
        if output.as_os_str().is_empty() {
            self.log(LogLevel::Error, "Choose an output .bin path first.");
            return;
        }
        if output == in1 || output == in2 {
            self.log(
                LogLevel::Error,
                "The merged book must use a new path, not one of the inputs.",
            );
            return;
        }
        if let Some(parent) = output.parent() {
            if !parent.as_os_str().is_empty() && !parent.is_dir() {
                self.log(
                    LogLevel::Error,
                    format!("Output folder does not exist: {}", parent.display()),
                );
                return;
            }
        }

        self.merge.result = None;
        self.merge.output_path = None;
        let (tx, cancel) = self.begin_job(JobKind::Merge, "Reading book entries…");
        self.log(
            LogLevel::Info,
            format!(
                "Merging {} and {}…",
                in1.file_name().unwrap_or_default().to_string_lossy(),
                in2.file_name().unwrap_or_default().to_string_lossy()
            ),
        );

        thread::spawn(move || {
            if cancel.load(Ordering::Relaxed) {
                let _ = tx.send(JobEvent::Cancelled);
                return;
            }
            let _ = tx.send(JobEvent::Phase("Merging positions…".to_owned()));
            match book::merge_books(&in1, &in2, &output) {
                Ok(report) => {
                    let _ = tx.send(JobEvent::Done(JobResult::Merge(report, output)));
                }
                Err(error) => {
                    let _ = tx.send(JobEvent::Failed(format!("{error:#}")));
                }
            }
        });
    }

    /// Validates the dump form and spawns a line-generation worker.
    fn start_dump(&mut self) {
        let input = PathBuf::from(self.dump.book.trim());
        let output = PathBuf::from(self.dump.output.trim());
        if !input.is_file() {
            self.log(
                LogLevel::Error,
                "Choose a readable Polyglot .bin book first.",
            );
            return;
        }
        if output.as_os_str().is_empty() {
            self.log(LogLevel::Error, "Choose an output .txt path first.");
            return;
        }
        if output == input {
            self.log(LogLevel::Error, "The text dump cannot overwrite the book.");
            return;
        }
        if let Some(parent) = output.parent() {
            if !parent.as_os_str().is_empty() && !parent.is_dir() {
                self.log(
                    LogLevel::Error,
                    format!("Output folder does not exist: {}", parent.display()),
                );
                return;
            }
        }

        let options = DumpOptions {
            book: input.clone(),
            output: output.clone(),
            color: self.dump.color,
            max_lines: self.dump.max_lines,
        };
        self.dump.result = None;
        let side = if self.dump.color.is_white() {
            "white"
        } else {
            "black"
        };
        let (tx, cancel) = self.begin_job(JobKind::Dump, "Generating lines…");
        self.log(
            LogLevel::Info,
            format!("Dumping {side} lines from {}…", input.display()),
        );

        thread::spawn(move || {
            let progress_tx = tx.clone();
            let mut progress = move |update: SearchProgress| {
                let _ = progress_tx.send(JobEvent::Search(update));
            };
            match book::dump_book(&options, &cancel, &mut progress) {
                Ok(report) => {
                    let preview = read_preview(&output);
                    let _ = tx.send(JobEvent::Done(JobResult::Dump(report, output, preview)));
                }
                Err(error) => {
                    if book::is_cancelled(&error) {
                        let _ = tx.send(JobEvent::Cancelled);
                    } else {
                        let _ = tx.send(JobEvent::Failed(format!("{error:#}")));
                    }
                }
            }
        });
    }

    /// Validates the info form and spawns an analysis worker.
    fn start_info(&mut self) {
        let input = PathBuf::from(self.info.book.trim());
        if !input.is_file() {
            self.log(
                LogLevel::Error,
                "Choose a readable Polyglot .bin book first.",
            );
            return;
        }
        let options = InfoOptions {
            book: input.clone(),
            exact: self.info.exact,
        };
        self.info.result = None;
        let (tx, cancel) = self.begin_job(JobKind::Info, "Analysing lines…");
        self.log(
            LogLevel::Info,
            format!(
                "Analysing {} ({} pass)…",
                input.display(),
                if self.info.exact { "exact" } else { "standard" }
            ),
        );

        thread::spawn(move || {
            let progress_tx = tx.clone();
            let mut progress = move |update: SearchProgress| {
                let _ = progress_tx.send(JobEvent::Search(update));
            };
            match book::info_book(&options, &cancel, &mut progress) {
                Ok(report) => {
                    let _ = tx.send(JobEvent::Done(JobResult::Info(report)));
                }
                Err(error) => {
                    if book::is_cancelled(&error) {
                        let _ = tx.send(JobEvent::Cancelled);
                    } else {
                        let _ = tx.send(JobEvent::Failed(format!("{error:#}")));
                    }
                }
            }
        });
    }

    /// Routes a file dropped outside a specific file field to the active tab.
    ///
    /// A drop on a concrete field is consumed by
    /// [`widgets::file_field`] before this fallback runs.
    fn assign_drop(&mut self, path: PathBuf) {
        let display = path.display().to_string();
        match self.tab {
            Tab::Make => {
                self.make.pgn = display.clone();
                self.make.output = derive_bin(&display);
            }
            Tab::Merge => {
                if self.merge.in1.trim().is_empty() {
                    self.merge.in1 = display.clone();
                    if self.merge.output.trim().is_empty() {
                        self.merge.output = derive_merge(&display);
                    }
                } else {
                    self.merge.in2 = display.clone();
                }
            }
            Tab::Dump => {
                self.dump.book = display.clone();
                if self.dump.output.trim().is_empty() || is_auto_dump_name(&self.dump.output) {
                    self.dump.output = derive_dump(&display, self.dump.color);
                }
            }
            Tab::Info => {
                self.info.book = display.clone();
            }
        }
        self.log(LogLevel::Info, format!("Imported {display}."));
    }

    /// Opens the platform file manager with `path` selected.
    fn reveal(&mut self, path: &Path) {
        if let Err(error) = reveal_in_file_manager(path) {
            self.log(LogLevel::Error, error);
        }
    }

    /// Opens `path` with the platform's default application.
    fn open(&mut self, path: &Path) {
        if let Err(error) = open_with_default_app(path) {
            self.log(LogLevel::Error, error);
        }
    }

    /// Draws the fixed navigation rail and engine status footer.
    fn sidebar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::left("sidebar")
            .exact_size(254.0)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(theme::SIDEBAR)
                    .inner_margin(Margin::symmetric(16, 18)),
            )
            .show(ui, |ui| {
                ui.painter().line_segment(
                    [
                        egui::Pos2::new(ui.max_rect().right() + 16.0, ui.max_rect().top()),
                        egui::Pos2::new(ui.max_rect().right() + 16.0, ui.max_rect().bottom()),
                    ],
                    Stroke::new(1.0, theme::BORDER_SOFT),
                );

                self.draw_logo(ui);
                ui.add_space(26.0);

                for tab in [Tab::Make, Tab::Merge, Tab::Dump, Tab::Info] {
                    if self.nav_item(ui, tab) {
                        self.tab = tab;
                    }
                    ui.add_space(2.0);
                }

                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    ui.label(
                        RichText::new("v0.1.0  ·  wgpu / egui")
                            .size(10.5)
                            .color(theme::FAINT),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("PolyGlot 1.4.70b compatible")
                            .size(10.5)
                            .color(theme::FAINT),
                    );
                    ui.add_space(10.0);
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("About this app")
                                    .size(11.0)
                                    .color(theme::MUTED),
                            )
                            .frame(false),
                        )
                        .clicked()
                    {
                        self.show_about = true;
                    }
                    ui.add_space(8.0);
                    let (rect, _) = ui
                        .allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
                    ui.painter().line_segment(
                        [rect.left_center(), rect.right_center()],
                        Stroke::new(1.0, theme::BORDER_SOFT),
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let color = if self.job.is_some() {
                            theme::ACCENT
                        } else {
                            theme::SUCCESS
                        };
                        let (dot, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                        ui.painter().circle_filled(dot.center(), 3.5, color);
                        ui.label(
                            RichText::new(if self.job.is_some() {
                                "Book engine working"
                            } else {
                                "Book engine ready"
                            })
                            .size(11.5)
                            .color(theme::MUTED),
                        );
                    });
                });
            });
    }

    fn draw_logo(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
            let painter = ui.painter();
            painter.rect_filled(rect, CornerRadius::same(13), theme::ACCENT);
            painter.text(
                rect.center() + Vec2::new(0.0, 1.0),
                Align2::CENTER_CENTER,
                "N",
                theme::chess_font(33.0),
                theme::BG,
            );

            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("Polyglot")
                        .size(18.0)
                        .strong()
                        .color(theme::TEXT),
                );
                ui.label(
                    RichText::new("S T U D I O")
                        .size(9.5)
                        .color(theme::ACCENT)
                        .strong(),
                );
            });
        });
    }

    fn nav_item(&self, ui: &mut egui::Ui, tab: Tab) -> bool {
        let selected = self.tab == tab;
        let (rect, response) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 44.0), Sense::click());
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        let fill = if selected {
            theme::CARD_HOVER
        } else if response.hovered() {
            theme::CARD
        } else {
            Color32::TRANSPARENT
        };
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(10), fill);
        if selected {
            painter.rect_filled(
                egui::Rect::from_min_size(
                    egui::Pos2::new(rect.left(), rect.center().y - 12.0),
                    Vec2::new(3.0, 24.0),
                ),
                CornerRadius::same(2),
                theme::ACCENT,
            );
        }
        let color = if selected {
            theme::ACCENT
        } else if response.hovered() {
            theme::TEXT
        } else {
            theme::MUTED
        };
        painter.text(
            egui::Pos2::new(rect.left() + 24.0, rect.center().y),
            Align2::CENTER_CENTER,
            tab.icon_glyph(),
            theme::icon_font(17.0),
            color,
        );
        painter.text(
            egui::Pos2::new(rect.left() + 44.0, rect.center().y),
            Align2::LEFT_CENTER,
            tab.nav_label(),
            FontId::proportional(13.5),
            if selected { theme::TEXT } else { color },
        );
        response.clicked()
    }

    /// Draws the resizable activity log at the bottom of the content area.
    fn activity_panel(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("activity")
            .resizable(true)
            .default_size(96.0)
            .min_size(76.0)
            .max_size(170.0)
            .frame(
                egui::Frame::new()
                    .fill(theme::SIDEBAR)
                    .inner_margin(Margin::symmetric(20, 10)),
            )
            .show(ui, |ui| {
                ui.painter().line_segment(
                    [
                        egui::Pos2::new(ui.max_rect().left(), ui.max_rect().top()),
                        egui::Pos2::new(ui.max_rect().right(), ui.max_rect().top()),
                    ],
                    Stroke::new(1.0, theme::BORDER_SOFT),
                );
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("ACTIVITY")
                            .size(10.5)
                            .strong()
                            .color(theme::FAINT),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Clear").size(10.5).color(theme::MUTED),
                                )
                                .frame(false),
                            )
                            .clicked()
                        {
                            self.log.clear();
                        }
                        if let Some(job) = &self.job {
                            ui.label(
                                RichText::new(format!(
                                    "{} · {:.0?}",
                                    job.kind.label(),
                                    job.started.elapsed()
                                ))
                                .size(10.5)
                                .color(theme::ACCENT),
                            );
                        }
                    });
                });
                ui.add_space(4.0);
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for entry in &self.log {
                            ui.horizontal(|ui| {
                                let (dot, _) =
                                    ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                                ui.painter()
                                    .circle_filled(dot.center(), 2.7, entry.level.color());
                                ui.label(
                                    RichText::new(format_elapsed(entry.at))
                                        .monospace()
                                        .size(10.0)
                                        .color(theme::FAINT),
                                );
                                ui.label(
                                    RichText::new(&entry.message).size(11.5).color(theme::MUTED),
                                );
                            });
                        }
                    });
            });
    }

    /// Draws the active tool inside a scroll area.
    ///
    /// The running-job banner appears above the content regardless of the tab,
    /// so switching tabs never hides an operation's cancel button.
    fn central(&mut self, ui: &mut egui::Ui) {
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(theme::BG)
                    .inner_margin(Margin::symmetric(30, 22)),
            )
            .show(ui, |ui| {
                self.header(ui);
                ui.add_space(10.0);
                let (line, _) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), Sense::hover());
                ui.painter().line_segment(
                    [line.left_center(), line.right_center()],
                    Stroke::new(1.0, theme::BORDER_SOFT),
                );
                ui.add_space(16.0);

                // Keep the running-job card outside the scroll area so its
                // cancel button never scrolls out of reach.
                if self.job.is_some() {
                    self.job_banner(ui);
                    ui.add_space(12.0);
                }

                // The scroll area must not invent its own width. Using the
                // outer content width keeps the left and right gutters equal.
                let content_width = ui.available_width();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_width(content_width);
                        match self.tab {
                            Tab::Make => self.make_ui(ui),
                            Tab::Merge => self.merge_ui(ui),
                            Tab::Dump => self.dump_ui(ui),
                            Tab::Info => self.info_ui(ui),
                        }
                        if let Some(path) = self.pending_drop.take() {
                            self.assign_drop(path);
                        }
                        ui.add_space(18.0);
                    });
            });
    }

    /// Draws the tool title, description, icon and command badge.
    fn header(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(42.0), Sense::hover());
            ui.painter()
                .rect_filled(icon_rect, CornerRadius::same(12), theme::ACCENT_SOFT);
            ui.painter().text(
                icon_rect.center(),
                Align2::CENTER_CENTER,
                self.tab.icon_glyph(),
                theme::icon_font(20.0),
                theme::ACCENT,
            );
            ui.vertical(|ui| {
                ui.label(theme::heading(self.tab.title()));
                ui.label(theme::subheading(self.tab.subtitle()));
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                theme::tiny_badge(ui, self.tab.cli(), theme::ACCENT);
                if let Some(job) = &self.job {
                    ui.add(egui::Spinner::new().size(15.0).color(theme::ACCENT));
                    ui.label(
                        RichText::new(job.phase.clone())
                            .size(11.5)
                            .color(theme::MUTED),
                    );
                }
            });
        });
    }

    /// Draws the running-job card with live progress and a cancel action.
    fn job_banner(&mut self, ui: &mut egui::Ui) {
        let mut cancel_clicked = false;
        if let Some(job) = &self.job {
            widgets::card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new().size(20.0).color(theme::ACCENT));
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(job.kind.label())
                                .size(13.5)
                                .strong()
                                .color(theme::TEXT),
                        );
                        let detail = match job.kind {
                            JobKind::Make => job.make_progress.as_ref().map(|p| {
                                format!(
                                    "{} read · {} used · {} filtered · {} duplicates · {} entries",
                                    p.games_read,
                                    p.games_used,
                                    p.games_filtered,
                                    p.games_duplicates,
                                    p.entries
                                )
                            }),
                            JobKind::Audit => job.audit_progress.map(|p| {
                                format!(
                                    "{} games · {} kept · {} filtered · {} duplicates · {} invalid",
                                    p.games_read,
                                    p.games_kept,
                                    p.games_filtered,
                                    p.games_duplicates,
                                    p.games_invalid
                                )
                            }),
                            JobKind::Dump | JobKind::Info => job.search_progress.map(|p| {
                                format!(
                                    "{} lines generated · {} positions explored",
                                    p.lines, p.nodes
                                )
                            }),
                            JobKind::Merge => Some("Merging position ranges…".to_owned()),
                        };
                        ui.label(
                            RichText::new(detail.unwrap_or_else(|| job.phase.clone()))
                                .size(11.5)
                                .color(theme::MUTED),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::danger_button(ui, "Cancel").clicked() {
                            cancel_clicked = true;
                        }
                    });
                });
                ui.add_space(6.0);
                activity_bar(ui);
            });
        }
        if cancel_clicked {
            if let Some(job) = &self.job {
                job.cancel.store(true, Ordering::Relaxed);
            }
            self.log(LogLevel::Warn, "Cancelling…");
        }
    }

    /// Make-book screen: source, recipe and build result.
    fn make_ui(&mut self, ui: &mut egui::Ui) {
        let mut form = self.make.clone();
        let job_free = self.job.is_none();
        let mut action = None;
        let focus_result = self.focus_result == Some(Tab::Make);
        let audit_focus = form.audit_focus;
        let filter_before = form.filter.to_filter();
        let clean_before = form.filter.clean_output.clone();
        let validate_before = form.filter.validate_full;
        let seven_before = form.filter.seven_tag_roster;
        let dedup_before = form.filter.deduplicate;

        widgets::card(ui, |ui| {
            widgets::section_heading(ui, "Source & destination", None);
            ui.add_space(2.0);
            let pgn_changed = widgets::file_field(
                ui,
                "",
                &mut form.pgn,
                FileKind::Pgn,
                FieldMode::Open,
                &mut self.pending_drop,
            );
            if pgn_changed {
                form.audit_result = None;
                form.result = None;
                form.output_path = None;
                form.output = derive_bin(&form.pgn);
            }
            ui.add_space(2.0);
            let output_changed = widgets::file_field(
                ui,
                "",
                &mut form.output,
                FileKind::Book,
                FieldMode::Save,
                &mut self.pending_drop,
            );
            if output_changed {
                form.result = None;
                form.output_path = None;
            }
        });

        ui.add_space(14.0);

        let filter_rect =
            pgn_filter_card(ui, &mut form, job_free, &mut self.pending_drop, &mut action);
        if form.filter.to_filter() != filter_before
            || form.filter.clean_output != clean_before
            || form.filter.validate_full != validate_before
            || form.filter.seven_tag_roster != seven_before
            || form.filter.deduplicate != dedup_before
        {
            form.audit_result = None;
            form.audit_focus = false;
        }

        ui.add_space(14.0);

        widgets::card(ui, |ui| {
            widgets::section_heading(
                ui,
                "Book recipe",
                Some("Weights are based on results: win = 2, draw = 1, loss = 0."),
            );
            ui.add_space(4.0);
            ui.columns(3, |columns| {
                columns[0].label(theme::muted("Maximum plies"));
                columns[0]
                    .add(
                        egui::DragValue::new(&mut form.max_ply)
                            .range(1..=1024)
                            .speed(1.0),
                    )
                    .on_hover_text("Deepest line stored in the book.");

                columns[1].label(theme::muted("Minimum games"));
                columns[1]
                    .add(
                        egui::DragValue::new(&mut form.min_game)
                            .range(1..=1_000_000)
                            .speed(1.0),
                    )
                    .on_hover_text("A move must occur in at least this many games.");

                columns[2].label(theme::muted("Minimum score"));
                columns[2]
                    .add(
                        egui::Slider::new(&mut form.min_score, 0.0..=100.0)
                            .suffix("%")
                            .fixed_decimals(0),
                    )
                    .on_hover_text("Result score required for a move (0–100%).");
            });
            ui.add_space(2.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::muted("Depth presets"));
                for (label, ply) in [
                    ("Opening · 30", 30u32),
                    ("Standard · 40", 40),
                    ("Deep · 60", 60),
                    ("Full game · 1024", 1024),
                ] {
                    if ui
                        .add(
                            egui::Button::new(RichText::new(label).size(10.5).color(theme::MUTED))
                                .fill(theme::INPUT)
                                .stroke(Stroke::new(1.0, theme::BORDER))
                                .corner_radius(99),
                        )
                        .clicked()
                    {
                        form.max_ply = ply;
                    }
                }
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::label("Moves"));
                widgets::segmented(
                    ui,
                    &mut form.color,
                    &[
                        (ColorFilter::Both, "Both"),
                        (ColorFilter::WhiteOnly, "White only"),
                        (ColorFilter::BlackOnly, "Black only"),
                    ],
                );
                ui.add_space(12.0);
                ui.checkbox(&mut form.uniform, "Uniform weights")
                    .on_hover_text("Give every retained move the same weight.");
                ui.add_space(12.0);
                ui.checkbox(&mut form.strict, "Strict parsing")
                    .on_hover_text("Abort on the first malformed or illegal game.");
            });
            ui.add_space(8.0);
            let ready = job_free && !form.pgn.trim().is_empty() && !form.output.trim().is_empty();
            if widgets::primary_button(ui, "Build Polyglot Book", ready).clicked() {
                action = Some(UiAction::Start);
            }
            if !ready {
                ui.add_space(2.0);
                ui.label(theme::muted(if job_free {
                    "Choose a PGN source and an output path to continue."
                } else {
                    "Another book operation is currently running."
                }));
            }
            ui.add_space(2.0);
            ui.label(theme::muted(
                "Bad games are skipped and listed after the build; strict mode aborts instead.",
            ));
            ui.add_space(4.0);
            ui.label(theme::muted(format!(
                "PGN preparation: {}",
                form.filter.summary()
            )));
            if !form.filter.clean_output.trim().is_empty() {
                ui.label(theme::muted(format!(
                    "Cleaned PGN: {}",
                    form.filter.clean_output
                )));
            }
        });

        let result_top = ui.cursor().min;
        if let Some(result) = &form.result {
            ui.add_space(14.0);
            widgets::card(ui, |ui| {
                ui.horizontal(|ui| {
                    widgets::section_heading(ui, "Book created", None);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        theme::tiny_badge(ui, "READY", theme::SUCCESS);
                    });
                });
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let width = 166.0;
                    widgets::stat_card(
                        ui,
                        &result.entries.to_string(),
                        "book entries",
                        theme::ACCENT,
                        width,
                    );
                    widgets::stat_card(
                        ui,
                        &result.positions.to_string(),
                        "positions",
                        theme::TEXT,
                        width,
                    );
                    widgets::stat_card(
                        ui,
                        &result.games_used.to_string(),
                        "games used",
                        theme::TEXT,
                        width,
                    );
                    widgets::stat_card(
                        ui,
                        &widgets::human_bytes(result.file_size),
                        "file size",
                        theme::TEXT,
                        width,
                    );
                });
                ui.add_space(8.0);
                widgets::key_value(ui, "Games read", result.games_read.to_string());
                widgets::key_value(ui, "Games skipped", result.skipped.to_string());
                widgets::key_value(ui, "Games filtered", result.filtered.to_string());
                widgets::key_value(ui, "Duplicates removed", result.duplicates.to_string());
                widgets::key_value(ui, "Build time", widgets::human_duration(result.elapsed));
                if let Some(path) = &form.output_path {
                    widgets::key_value(ui, "Output", path.display().to_string());
                }
                if let Some(path) = &result.cleaned_pgn {
                    widgets::key_value(ui, "Cleaned PGN", path.display().to_string());
                }
                if !result.sample_errors.is_empty() {
                    ui.add_space(6.0);
                    egui::CollapsingHeader::new(
                        RichText::new(format!(
                            "{} parser warning{}",
                            result.sample_errors.len(),
                            if result.sample_errors.len() == 1 {
                                ""
                            } else {
                                "s"
                            }
                        ))
                        .size(11.5)
                        .color(theme::WARN),
                    )
                    .show(ui, |ui| {
                        for error in &result.sample_errors {
                            ui.label(theme::muted(error));
                        }
                    });
                }
                if let Some(path) = &form.output_path {
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(reveal_label()).size(12.0).color(theme::TEXT),
                                )
                                .fill(theme::INPUT)
                                .stroke(Stroke::new(1.0, theme::BORDER))
                                .corner_radius(8),
                            )
                            .clicked()
                        {
                            action = Some(UiAction::Reveal(path.clone()));
                        }
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Open book folder")
                                        .size(12.0)
                                        .color(theme::MUTED),
                                )
                                .frame(false),
                            )
                            .clicked()
                        {
                            if let Some(parent) = path.parent() {
                                action = Some(UiAction::Open(parent.to_path_buf()));
                            }
                        }
                    });
                }
                if let Some(cleaned) = &result.cleaned_pgn {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Open cleaned PGN")
                                        .size(12.0)
                                        .color(theme::TEXT),
                                )
                                .fill(theme::INPUT)
                                .stroke(Stroke::new(1.0, theme::BORDER))
                                .corner_radius(8),
                            )
                            .clicked()
                        {
                            action = Some(UiAction::Open(cleaned.clone()));
                        }
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new(reveal_label()).size(12.0).color(theme::MUTED),
                                )
                                .frame(false),
                            )
                            .clicked()
                        {
                            action = Some(UiAction::Reveal(cleaned.clone()));
                        }
                    });
                }
            });
        }

        let result_rect = form
            .result
            .as_ref()
            .map(|_| egui::Rect::from_min_max(result_top, ui.cursor().min));

        self.make = form;
        match action {
            Some(UiAction::Start) => self.start_make(),
            Some(UiAction::Audit) => self.start_audit(),
            Some(UiAction::Open(path)) => self.open(&path),
            Some(UiAction::Reveal(path)) => self.reveal(&path),
            None => {}
        }
        if audit_focus {
            ui.scroll_to_rect(filter_rect, Some(Align::Min));
            self.make.audit_focus = false;
        }
        if focus_result {
            if let Some(rect) = result_rect {
                ui.scroll_to_rect(rect, Some(Align::Center));
            }
            self.focus_result = None;
        }
    }

    /// Merge-book screen: two inputs, output and collision note.
    fn merge_ui(&mut self, ui: &mut egui::Ui) {
        let mut form = self.merge.clone();
        let job_free = self.job.is_none();
        let mut action = None;
        let focus_result = self.focus_result == Some(Tab::Merge);

        widgets::card(ui, |ui| {
            widgets::section_heading(
                ui,
                "Input books",
                Some("Both inputs must be Polyglot .bin books. The first book wins on collisions."),
            );
            ui.add_space(4.0);
            let changed1 = widgets::file_field(
                ui,
                "First book (priority)",
                &mut form.in1,
                FileKind::Book,
                FieldMode::Open,
                &mut self.pending_drop,
            );
            if changed1 && form.output.trim().is_empty() {
                form.output = derive_merge(&form.in1);
            }
            ui.add_space(4.0);
            widgets::file_field(
                ui,
                "Second book",
                &mut form.in2,
                FileKind::Book,
                FieldMode::Open,
                &mut self.pending_drop,
            );
        });

        ui.add_space(14.0);

        widgets::card(ui, |ui| {
            widgets::section_heading(ui, "Output book", None);
            ui.add_space(2.0);
            widgets::file_field(
                ui,
                "Merged book (.bin)",
                &mut form.output,
                FileKind::Book,
                FieldMode::Save,
                &mut self.pending_drop,
            );
            ui.add_space(8.0);
            let ready = job_free
                && !form.in1.trim().is_empty()
                && !form.in2.trim().is_empty()
                && !form.output.trim().is_empty();
            if widgets::primary_button(ui, "Merge Books", ready).clicked() {
                action = Some(UiAction::Start);
            }
            ui.add_space(2.0);
            ui.label(theme::muted(
                "On a collision, every move from the second book is discarded.",
            ));
        });

        let result_top = ui.cursor().min;
        if let Some(result) = &form.result {
            ui.add_space(14.0);
            widgets::card(ui, |ui| {
                ui.horizontal(|ui| {
                    widgets::section_heading(ui, "Books merged", None);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        theme::tiny_badge(ui, "READY", theme::SUCCESS);
                    });
                });
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let width = 166.0;
                    widgets::stat_card(
                        ui,
                        &result.out_entries.to_string(),
                        "output entries",
                        theme::ACCENT,
                        width,
                    );
                    widgets::stat_card(
                        ui,
                        &result.in1_entries.to_string(),
                        "first book",
                        theme::TEXT,
                        width,
                    );
                    widgets::stat_card(
                        ui,
                        &result.in2_entries.to_string(),
                        "second book",
                        theme::TEXT,
                        width,
                    );
                    widgets::stat_card(
                        ui,
                        &result.skipped.to_string(),
                        "entries skipped",
                        theme::TEXT,
                        width,
                    );
                });
                ui.add_space(8.0);
                widgets::key_value(ui, "Variants", result.variants.join(", "));
                widgets::key_value(ui, "File size", widgets::human_bytes(result.file_size));
                if let Some(path) = &form.output_path {
                    widgets::key_value(ui, "Output", path.display().to_string());
                    ui.add_space(8.0);
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(reveal_label()).size(12.0).color(theme::TEXT),
                            )
                            .fill(theme::INPUT)
                            .stroke(Stroke::new(1.0, theme::BORDER))
                            .corner_radius(8),
                        )
                        .clicked()
                    {
                        action = Some(UiAction::Reveal(path.clone()));
                    }
                }
            });
        }

        let result_rect = form
            .result
            .as_ref()
            .map(|_| egui::Rect::from_min_max(result_top, ui.cursor().min));

        self.merge = form;
        match action {
            Some(UiAction::Start) => self.start_merge(),
            Some(UiAction::Audit) => {}
            Some(UiAction::Open(path)) => self.open(&path),
            Some(UiAction::Reveal(path)) => self.reveal(&path),
            None => {}
        }
        if focus_result {
            if let Some(rect) = result_rect {
                ui.scroll_to_rect(rect, Some(Align::Center));
            }
            self.focus_result = None;
        }
    }

    /// Dump-book screen: side selection, output limit and text preview.
    fn dump_ui(&mut self, ui: &mut egui::Ui) {
        let mut form = self.dump.clone();
        let job_free = self.job.is_none();
        let mut action = None;
        let focus_result = self.focus_result == Some(Tab::Dump);

        widgets::card(ui, |ui| {
            widgets::section_heading(
                ui,
                "Book & colour",
                Some("Lines follow the chosen side's book moves; the other side may play any move that keeps a book continuation."),
            );
            ui.add_space(4.0);
            let book_changed = widgets::file_field(
                ui,
                "Polyglot book (.bin)",
                &mut form.book,
                FileKind::Book,
                FieldMode::Open,
                &mut self.pending_drop,
            );
            if book_changed && (form.output.trim().is_empty() || is_auto_dump_name(&form.output)) {
                form.output = derive_dump(&form.book, form.color);
            }
            ui.add_space(6.0);
            ui.label(theme::muted("Side to follow"));
            let old_color = form.color;
            widgets::segmented(
                ui,
                &mut form.color,
                &[
                    (shakmaty::Color::White, "White"),
                    (shakmaty::Color::Black, "Black"),
                ],
            );
            if form.color != old_color
                && (form.output.trim().is_empty() || is_auto_dump_name(&form.output))
            {
                form.output = derive_dump(&form.book, form.color);
            }
        });

        ui.add_space(14.0);

        widgets::card(ui, |ui| {
            widgets::section_heading(
                ui,
                "Output",
                Some("The dump is written as SAN with move numbers and probabilities."),
            );
            ui.add_space(4.0);
            widgets::file_field(
                ui,
                "Text output (.txt)",
                &mut form.output,
                FileKind::Text,
                FieldMode::Save,
                &mut self.pending_drop,
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label(theme::label("Line limit"));
                ui.add(
                    egui::DragValue::new(&mut form.max_lines)
                        .range(0..=10_000_000)
                        .speed(100.0),
                )
                .on_hover_text("Safety limit. Set to 0 for no limit.");
                ui.label(theme::muted(if form.max_lines == 0 {
                    "unlimited"
                } else {
                    "lines max"
                }));
            });
            ui.add_space(6.0);
            let ready = job_free && !form.book.trim().is_empty() && !form.output.trim().is_empty();
            if widgets::primary_button(ui, "Generate Book Lines", ready).clicked() {
                action = Some(UiAction::Start);
            }
        });

        let result_top = ui.cursor().min;
        if let Some(view) = &form.result {
            ui.add_space(14.0);
            widgets::card(ui, |ui| {
                ui.horizontal(|ui| {
                    widgets::section_heading(ui, "Dump complete", None);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        theme::tiny_badge(
                            ui,
                            if view.report.truncated {
                                "TRUNCATED"
                            } else {
                                "READY"
                            },
                            if view.report.truncated {
                                theme::WARN
                            } else {
                                theme::SUCCESS
                            },
                        );
                    });
                });
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let width = 166.0;
                    widgets::stat_card(
                        ui,
                        &view.report.lines.to_string(),
                        "lines",
                        theme::ACCENT,
                        width,
                    );
                    widgets::stat_card(
                        ui,
                        &widgets::human_bytes(view.report.file_size),
                        "file size",
                        theme::TEXT,
                        width,
                    );
                    widgets::stat_card(
                        ui,
                        &widgets::human_duration(view.report.elapsed),
                        "elapsed",
                        theme::TEXT,
                        width,
                    );
                });
                ui.add_space(8.0);
                widgets::key_value(ui, "Output", view.path.display().to_string());
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Open text file")
                                    .size(12.0)
                                    .color(theme::TEXT),
                            )
                            .fill(theme::INPUT)
                            .stroke(Stroke::new(1.0, theme::BORDER))
                            .corner_radius(8),
                        )
                        .clicked()
                    {
                        action = Some(UiAction::Open(view.path.clone()));
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(reveal_label()).size(12.0).color(theme::MUTED),
                            )
                            .frame(false),
                        )
                        .clicked()
                    {
                        action = Some(UiAction::Reveal(view.path.clone()));
                    }
                });
                ui.add_space(8.0);
                theme::subtle_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("PREVIEW")
                                .size(10.0)
                                .strong()
                                .color(theme::FAINT),
                        );
                        if (view.preview.len() as u64) < view.report.file_size {
                            ui.label(
                                RichText::new("· first 64 KB")
                                    .size(10.0)
                                    .color(theme::FAINT),
                            );
                        }
                    });
                    egui::ScrollArea::vertical()
                        .max_height(280.0)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&view.preview)
                                        .monospace()
                                        .size(11.0)
                                        .color(theme::TEXT),
                                )
                                .wrap(),
                            );
                        });
                });
            });
        }

        let result_rect = form
            .result
            .as_ref()
            .map(|_| egui::Rect::from_min_max(result_top, ui.cursor().min));

        self.dump = form;
        match action {
            Some(UiAction::Start) => self.start_dump(),
            Some(UiAction::Audit) => {}
            Some(UiAction::Open(path)) => self.open(&path),
            Some(UiAction::Reveal(path)) => self.reveal(&path),
            None => {}
        }
        if focus_result {
            if let Some(rect) = result_rect {
                ui.scroll_to_rect(rect, Some(Align::Center));
            }
            self.focus_result = None;
        }
    }

    /// Info-book screen: analysis controls, statistics and raw report.
    fn info_ui(&mut self, ui: &mut egui::Ui) {
        let mut form = self.info.clone();
        let job_free = self.job.is_none();
        let mut action = None;
        let focus_result = self.focus_result == Some(Tab::Info);
        let mut copied = false;

        widgets::card(ui, |ui| {
            widgets::section_heading(
                ui,
                "Book to analyse",
                Some("Counts lines for White and Black plus positions not reachable through a book line."),
            );
            ui.add_space(4.0);
            widgets::file_field(
                ui,
                "Polyglot book (.bin)",
                &mut form.book,
                FileKind::Book,
                FieldMode::Open,
                &mut self.pending_drop,
            );
            ui.add_space(6.0);
            ui.checkbox(
                &mut form.exact,
                "Exact analysis (also estimate provably unreachable positions)",
            )
            .on_hover_text(
                "Extended search explores every legal move at book positions. It can take a long time.",
            );
            if form.exact {
                ui.add_space(4.0);
                widgets::note(
                    ui,
                    "Exact mode is much slower than the normal Polyglot info-book pass. Cancel at any time.",
                    theme::WARN,
                );
            }
            ui.add_space(6.0);
            let ready = job_free && !form.book.trim().is_empty();
            if widgets::primary_button(ui, "Analyse Book", ready).clicked() {
                action = Some(UiAction::Start);
            }
        });

        let result_top = ui.cursor().min;
        if let Some(result) = &form.result {
            ui.add_space(14.0);
            widgets::card(ui, |ui| {
                ui.horizontal(|ui| {
                    widgets::section_heading(ui, "Book report", None);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        theme::tiny_badge(
                            ui,
                            if result.truncated {
                                "PARTIAL"
                            } else {
                                "ANALYSED"
                            },
                            if result.truncated {
                                theme::WARN
                            } else {
                                theme::SUCCESS
                            },
                        );
                    });
                });
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    let width = 160.0;
                    widgets::stat_card(
                        ui,
                        &result.positions_total.to_string(),
                        "positions",
                        theme::ACCENT,
                        width,
                    );
                    widgets::stat_card(
                        ui,
                        &result.isolated.max(0).to_string(),
                        "isolated",
                        theme::WARN,
                        width,
                    );
                    widgets::stat_card(
                        ui,
                        &result.lines_white.to_string(),
                        "white lines",
                        theme::TEXT,
                        width,
                    );
                    widgets::stat_card(
                        ui,
                        &result.lines_black.to_string(),
                        "black lines",
                        theme::TEXT,
                        width,
                    );
                    widgets::stat_card(
                        ui,
                        &result.entries.to_string(),
                        "entries",
                        theme::TEXT,
                        width,
                    );
                });
                ui.add_space(12.0);
                composition_bar(ui, result);
                ui.add_space(10.0);
                egui::Grid::new("info_details")
                    .num_columns(2)
                    .spacing([28.0, 8.0])
                    .show(ui, |ui| {
                        ui.label(theme::muted("Positions on white lines"));
                        ui.label(
                            RichText::new(result.positions_white.to_string())
                                .color(theme::TEXT)
                                .strong(),
                        );
                        ui.end_row();
                        ui.label(theme::muted("Positions on black lines"));
                        ui.label(
                            RichText::new(result.positions_black.to_string())
                                .color(theme::TEXT)
                                .strong(),
                        );
                        ui.end_row();
                        if let Some(value) = result.unreachable_white {
                            ui.label(theme::muted("Unreachable white positions (?)"));
                            ui.label(RichText::new(value.to_string()).color(theme::WARN));
                            ui.end_row();
                        }
                        if let Some(value) = result.unreachable_black {
                            ui.label(theme::muted("Unreachable black positions (?)"));
                            ui.label(RichText::new(value.to_string()).color(theme::WARN));
                            ui.end_row();
                        }
                        if let Some(value) = result.isolated_exact {
                            ui.label(theme::muted("Isolated positions (exact)"));
                            ui.label(RichText::new(value.to_string()).color(theme::WARN));
                            ui.end_row();
                        }
                        ui.label(theme::muted("Book file"));
                        ui.label(
                            RichText::new(format!(
                                "{} · {}",
                                widgets::human_bytes(result.file_size),
                                widgets::human_duration(result.elapsed)
                            ))
                            .color(theme::TEXT),
                        );
                        ui.end_row();
                    });
                ui.add_space(8.0);
                egui::CollapsingHeader::new(
                    RichText::new("Raw Polyglot-style report")
                        .size(11.5)
                        .color(theme::MUTED),
                )
                .show(ui, |ui| {
                    let raw = raw_info_report(result);
                    theme::subtle_frame().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.add(
                            egui::Label::new(
                                RichText::new(&raw)
                                    .monospace()
                                    .size(11.0)
                                    .color(theme::TEXT),
                            )
                            .wrap(),
                        );
                    });
                    ui.add_space(6.0);
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Copy report").size(11.5).color(theme::MUTED),
                            )
                            .frame(false),
                        )
                        .clicked()
                    {
                        ui.ctx().copy_text(raw);
                        copied = true;
                    }
                });
            });
        }

        let result_rect = form
            .result
            .as_ref()
            .map(|_| egui::Rect::from_min_max(result_top, ui.cursor().min));

        self.info = form;
        if copied {
            self.log(LogLevel::Success, "Raw report copied to clipboard.");
        }
        match action {
            Some(UiAction::Start) => self.start_info(),
            Some(UiAction::Audit) => {}
            Some(UiAction::Open(path)) => self.open(&path),
            Some(UiAction::Reveal(path)) => self.reveal(&path),
            None => {}
        }
        if focus_result {
            if let Some(rect) = result_rect {
                ui.scroll_to_rect(rect, Some(Align::Center));
            }
            self.focus_result = None;
        }
    }

    /// Paints a full-window drop affordance while the OS reports hovered files.
    fn drop_overlay(&self, ctx: &egui::Context) {
        let hovering = ctx.input(|input| !input.raw.hovered_files.is_empty());
        if !hovering {
            return;
        }
        let expected = match self.tab {
            Tab::Make => "PGN game archive",
            _ => "Polyglot .bin book",
        };
        let rect = ctx.content_rect();
        let painter = ctx.layer_painter(egui::LayerId::new(
            Order::Foreground,
            Id::unique("drop_overlay"),
        ));
        painter.rect_filled(rect, 0.0, Color32::from_black_alpha(176));
        let card = egui::Rect::from_center_size(rect.center(), Vec2::new(430.0, 158.0));
        painter.rect(
            card,
            CornerRadius::same(18),
            theme::PANEL,
            Stroke::new(2.0, theme::ACCENT),
            StrokeKind::Inside,
        );
        painter.text(
            card.center() - Vec2::new(0.0, 20.0),
            Align2::CENTER_CENTER,
            "Drop to import",
            FontId::proportional(22.0),
            theme::TEXT,
        );
        painter.text(
            card.center() + Vec2::new(0.0, 15.0),
            Align2::CENTER_CENTER,
            expected,
            FontId::proportional(14.0),
            theme::ACCENT,
        );
        ctx.request_repaint();
    }

    /// Draws the small about window and keeps its open state in sync.
    fn about_window(&mut self, ctx: &egui::Context) {
        if !self.show_about {
            return;
        }
        let mut open = true;
        let mut close_clicked = false;
        egui::Window::new("About Polyglot Studio")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(440.0)
            .show(ctx, |ui| {
                ui.set_max_width(440.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("N")
                            .family(egui::FontFamily::Name("chess".into()))
                            .size(36.0)
                            .color(theme::ACCENT),
                    );
                    ui.vertical(|ui| {
                        ui.label(theme::heading("Polyglot Studio"));
                        ui.label(theme::muted("A visual opening-book workshop"));
                    });
                });
                ui.add_space(8.0);
                ui.label(
                    "A native Rust application for Polyglot's book utilities: \
                     make-book, merge-book, dump-book and info-book.",
                );
                ui.add_space(8.0);
                ui.label(theme::muted(
                    "Books use the standard Polyglot format: big-endian Zobrist keys, \
                     16-bit move encodings and 16-byte records.",
                ));
                ui.add_space(10.0);
                ui.separator();
                ui.label(theme::muted(
                    "Copyright (c) 2026 Polyglot Studio contributors.",
                ));
                ui.label(theme::muted(
                    "Licensed under AGPL-3.0-or-later. This program comes with ABSOLUTELY NO WARRANTY.",
                ));
                ui.label(theme::muted(
                    "See LICENSE and CREDITS.md in the repository for license texts, graphics credits and dependency notices.",
                ));
                ui.add_space(6.0);
                if ui.button("Close").clicked() {
                    close_clicked = true;
                }
            });
        self.show_about = open && !close_clicked;
    }
}

impl eframe::App for PolyglotApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_job();

        let dropped = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .next()
        });
        if let Some(path) = dropped {
            self.pending_drop = Some(path);
        }

        if ctx.input(|input| input.modifiers.command) {
            if ctx.input(|input| input.key_pressed(egui::Key::Num1)) {
                self.tab = Tab::Make;
            }
            if ctx.input(|input| input.key_pressed(egui::Key::Num2)) {
                self.tab = Tab::Merge;
            }
            if ctx.input(|input| input.key_pressed(egui::Key::Num3)) {
                self.tab = Tab::Dump;
            }
            if ctx.input(|input| input.key_pressed(egui::Key::Num4)) {
                self.tab = Tab::Info;
            }
        }

        self.sidebar(ui);
        self.activity_panel(ui);
        self.central(ui);
        self.drop_overlay(&ctx);
        self.about_window(&ctx);

        if self.job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
    }
}

/// Draws the collapsible PGN validation and filtering panel.
///
/// Returns the card rectangle so the screen can scroll to an audit report after
/// a background check finishes. All filter values are optional: zero and empty
/// inputs mean "off".
fn pgn_filter_card(
    ui: &mut egui::Ui,
    form: &mut MakeForm,
    job_free: bool,
    pending_drop: &mut Option<PathBuf>,
    action: &mut Option<UiAction>,
) -> egui::Rect {
    let mut audit_rect: Option<egui::Rect> = None;
    let card = ui.scope(|ui| {
        widgets::card(ui, |ui| {
            let mut title = "PGN check & filters".to_owned();
            if form.filter.to_filter().is_active() {
                title.push_str(" · active");
            }
            if form.audit_result.is_some() {
                title.push_str(" · checked");
            }
            let open_override = if form.filter.force_open {
                Some(true)
            } else {
                None
            };
            egui::CollapsingHeader::new(
                RichText::new(title)
                    .size(15.0)
                    .strong()
                    .color(theme::TEXT),
            )
            .id_salt("pgn_check_filters")
            .default_open(form.filter.filters_open)
            .open(open_override)
            .show(ui, |ui| {
                ui.label(theme::muted(
                    "Validate moves, filter games by rating/result/length, and optionally write a cleaned PGN. The same filters are applied when building the book.",
                ));
                ui.add_space(8.0);

                ui.label(theme::label("Rating filters"));
                ui.columns(4, |columns| {
                    columns[0].label(theme::muted("Min Elo (either)"));
                    columns[0]
                        .add(
                            egui::DragValue::new(&mut form.filter.min_elo)
                                .range(0..=4000)
                                .speed(10.0),
                        )
                        .on_hover_text("0 = off. Either player's Elo must meet this value.");
                    columns[1].label(theme::muted("Min White Elo"));
                    columns[1]
                        .add(
                            egui::DragValue::new(&mut form.filter.min_white_elo)
                                .range(0..=4000)
                                .speed(10.0),
                        )
                        .on_hover_text("0 = off. WhiteElo must meet this value.");
                    columns[2].label(theme::muted("Min Black Elo"));
                    columns[2]
                        .add(
                            egui::DragValue::new(&mut form.filter.min_black_elo)
                                .range(0..=4000)
                                .speed(10.0),
                        )
                        .on_hover_text("0 = off. BlackElo must meet this value.");
                    columns[3].label(theme::muted("Max Elo difference"));
                    columns[3]
                        .add(
                            egui::DragValue::new(&mut form.filter.max_elo_diff)
                                .range(0..=4000)
                                .speed(10.0),
                        )
                        .on_hover_text("0 = off. Both ratings are required for this filter.");
                });
                ui.checkbox(
                    &mut form.filter.require_ratings,
                    "Require both WhiteElo and BlackElo tags",
                )
                .on_hover_text("Games with missing or non-numeric ratings are rejected.");

                ui.add_space(6.0);
                ui.label(theme::label("Game filters"));
                ui.columns(4, |columns| {
                    columns[0].label(theme::muted("Min plies"));
                    columns[0]
                        .add(
                            egui::DragValue::new(&mut form.filter.min_plies)
                                .range(0..=1000)
                                .speed(1.0),
                        )
                        .on_hover_text("0 = off. Number of main-line plies.");
                    columns[1].label(theme::muted("Max plies"));
                    columns[1]
                        .add(
                            egui::DragValue::new(&mut form.filter.max_plies)
                                .range(0..=1000)
                                .speed(1.0),
                        )
                        .on_hover_text("0 = off. Number of main-line plies.");
                    columns[2].label(theme::muted("Year from"));
                    columns[2]
                        .add(
                            egui::DragValue::new(&mut form.filter.year_from)
                                .range(0..=3000)
                                .speed(1.0),
                        )
                        .on_hover_text("0 = off. Uses the first four digits of the Date tag.");
                    columns[3].label(theme::muted("Year to"));
                    columns[3]
                        .add(
                            egui::DragValue::new(&mut form.filter.year_to)
                                .range(0..=3000)
                                .speed(1.0),
                        )
                        .on_hover_text("0 = off. Uses the first four digits of the Date tag.");
                });

                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(theme::label("Result"));
                    widgets::segmented(
                        ui,
                        &mut form.filter.result,
                        &[
                            (ResultFilter::Any, "Any"),
                            (ResultFilter::Decisive, "Decisive"),
                            (ResultFilter::WhiteWins, "White wins"),
                            (ResultFilter::BlackWins, "Black wins"),
                            (ResultFilter::Draws, "Draws"),
                        ],
                    );
                });

                ui.add_space(6.0);
                ui.label(theme::label("Player filters (case-insensitive substring)"));
                ui.columns(3, |columns| {
                    columns[0].label(theme::muted("Either player"));
                    columns[0].add(
                        egui::TextEdit::singleline(&mut form.filter.player)
                            .desired_width(f32::INFINITY)
                            .hint_text("Any player"),
                    );
                    columns[1].label(theme::muted("White player"));
                    columns[1].add(
                        egui::TextEdit::singleline(&mut form.filter.white_player)
                            .desired_width(f32::INFINITY)
                            .hint_text("Any White player"),
                    );
                    columns[2].label(theme::muted("Black player"));
                    columns[2].add(
                        egui::TextEdit::singleline(&mut form.filter.black_player)
                            .desired_width(f32::INFINITY)
                            .hint_text("Any Black player"),
                    );
                });

                ui.add_space(8.0);
                ui.label(theme::label("Validation & cleaned PGN"));
                ui.checkbox(
                    &mut form.filter.deduplicate,
                    "Remove duplicate games (keep first occurrence)",
                )
                .on_hover_text(
                    "A duplicate has the same starting position and complete move sequence. Player, event, result and annotation tags are ignored.",
                );
                ui.checkbox(
                    &mut form.filter.validate_full,
                    "Validate every move, including moves beyond the book depth",
                )
                .on_hover_text(
                    "A cleaned PGN is always fully validated. Turn this off for faster book-only builds.",
                );
                ui.checkbox(
                    &mut form.filter.seven_tag_roster,
                    "Use only the seven-tag roster in the cleaned PGN",
                )
                .on_hover_text("FEN, SetUp and Variant are retained so starting positions are preserved.");
                widgets::file_field(
                    ui,
                    "Cleaned PGN output (optional)",
                    &mut form.filter.clean_output,
                    FileKind::Pgn,
                    FieldMode::Save,
                    pending_drop,
                );
                ui.label(theme::muted(
                    "Comments, NAGs and variations are always removed from the cleaned file.",
                ));

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let ready = job_free && !form.pgn.trim().is_empty();
                    let check_label = if form.filter.clean_output.trim().is_empty() {
                        "Check PGN"
                    } else {
                        "Check & Clean PGN"
                    };
                    if ui
                        .add_enabled(
                            ready,
                            egui::Button::new(
                                RichText::new(check_label).size(13.0).color(theme::TEXT),
                            )
                            .fill(theme::CARD)
                            .stroke(Stroke::new(1.0, theme::BORDER))
                            .corner_radius(9),
                        )
                        .clicked()
                    {
                        *action = Some(UiAction::Audit);
                    }
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("Reset filters").size(12.0).color(theme::MUTED),
                            )
                            .frame(false),
                        )
                        .clicked()
                    {
                        let open = form.filter.filters_open;
                        form.filter = PgnFilterForm::default();
                        form.filter.filters_open = open;
                        form.filter.force_open = open;
                        form.audit_result = None;
                        form.audit_focus = false;
                    }
                });
                ui.label(theme::muted(format!(
                    "Active PGN preparation: {}",
                    form.filter.summary()
                )));

                if let Some(audit) = &form.audit_result {
                    let audit_top = ui.cursor().min;
                    ui.add_space(10.0);
                    ui.separator();
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Last PGN check")
                            .size(14.0)
                            .strong()
                            .color(theme::TEXT),
                    );
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        let width = 160.0;
                        widgets::stat_card(
                            ui,
                            &audit.games_read.to_string(),
                            "games read",
                            theme::TEXT,
                            width,
                        );
                        widgets::stat_card(
                            ui,
                            &audit.games_kept.to_string(),
                            "kept",
                            theme::SUCCESS,
                            width,
                        );
                        widgets::stat_card(
                            ui,
                            &audit.games_filtered.to_string(),
                            "filtered",
                            theme::WARN,
                            width,
                        );
                        widgets::stat_card(
                            ui,
                            &audit.games_duplicates.to_string(),
                            "duplicates",
                            theme::ACCENT,
                            width,
                        );
                        widgets::stat_card(
                            ui,
                            &audit.games_invalid.to_string(),
                            "invalid",
                            theme::DANGER,
                            width,
                        );
                    });
                    ui.add_space(4.0);
                    ui.label(theme::muted(
                        "Invalid games failed FEN or move validation; duplicate games keep their first occurrence.",
                    ));
                    if audit.games_invalid > 0 {
                        widgets::note(
                            ui,
                            "Invalid games are excluded from the cleaned PGN and from the book. Open the log for details.",
                            theme::WARN,
                        );
                    }
                    ui.add_space(2.0);
                    widgets::key_value(ui, "Duration", widgets::human_duration(audit.elapsed));
                    if let Some(path) = &audit.cleaned_pgn {
                        widgets::key_value(ui, "Cleaned PGN", path.display().to_string());
                        widgets::key_value(
                            ui,
                            "Cleaned size",
                            widgets::human_bytes(audit.file_size),
                        );
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Open cleaned PGN")
                                            .size(12.0)
                                            .color(theme::TEXT),
                                    )
                                    .fill(theme::INPUT)
                                    .stroke(Stroke::new(1.0, theme::BORDER))
                                    .corner_radius(8),
                                )
                                .clicked()
                            {
                                *action = Some(UiAction::Open(path.clone()));
                            }
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(reveal_label())
                                            .size(12.0)
                                            .color(theme::MUTED),
                                    )
                                    .frame(false),
                                )
                                .clicked()
                            {
                                *action = Some(UiAction::Reveal(path.clone()));
                            }
                        });
                    }
                    if !audit.sample_errors.is_empty() {
                        ui.add_space(4.0);
                        egui::CollapsingHeader::new(
                            RichText::new(format!(
                                "{} validation error{}",
                                audit.sample_errors.len(),
                                if audit.sample_errors.len() == 1 { "" } else { "s" }
                            ))
                            .size(11.5)
                            .color(theme::WARN),
                        )
                        .show(ui, |ui| {
                            for error in &audit.sample_errors {
                                ui.label(theme::muted(error));
                            }
                        });
                    }
                    audit_rect = Some(egui::Rect::from_min_max(audit_top, ui.cursor().min));
                }
            });
            form.filter.force_open = false;
        });
    });
    audit_rect.unwrap_or(card.response.rect)
}

/// Animated indeterminate activity bar for jobs that have no total.
fn activity_bar(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 4.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(2), theme::BORDER_SOFT);
    let time = ui.input(|input| input.time) as f32;
    let travel = rect.width() + 140.0;
    let x = (time * 0.42).rem_euclid(1.0) * travel - 140.0;
    let bar = egui::Rect::from_min_size(
        egui::Pos2::new(rect.left() + x, rect.top()),
        Vec2::new(140.0, rect.height()),
    )
    .intersect(rect);
    if bar.width() > 0.0 {
        painter.rect_filled(bar, CornerRadius::same(2), theme::ACCENT);
    }
    ui.ctx().request_repaint_after(Duration::from_millis(33));
}

/// Stacked white/black/isolated composition bar used by the info screen.
fn composition_bar(ui: &mut egui::Ui, report: &InfoReport) {
    let total = report.positions_total.max(1) as f32;
    let segments = [
        (report.positions_white as f32, theme::ACCENT),
        (
            report.positions_black as f32,
            Color32::from_rgb(102, 135, 214),
        ),
        (report.isolated.max(0) as f32, theme::BORDER),
    ];
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 16.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(8), theme::INPUT);
    let inner = rect.shrink(2.0);
    let mut x = inner.left();
    for (count, color) in segments {
        let width = inner.width() * (count / total);
        if width > 0.0 {
            let segment = egui::Rect::from_min_size(
                egui::Pos2::new(x, inner.top()),
                Vec2::new(width, inner.height()),
            )
            .intersect(inner);
            painter.rect_filled(segment, CornerRadius::same(1), color);
            x += width;
        }
    }
    ui.add_space(6.0);
    ui.horizontal_wrapped(|ui| {
        legend_dot(ui, theme::ACCENT, "White", report.positions_white);
        legend_dot(
            ui,
            Color32::from_rgb(102, 135, 214),
            "Black",
            report.positions_black,
        );
        legend_dot(
            ui,
            theme::BORDER,
            "Isolated",
            report.isolated.max(0) as usize,
        );
    });
}

fn legend_dot(ui: &mut egui::Ui, color: Color32, label: &str, value: usize) {
    ui.horizontal(|ui| {
        let (dot, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
        ui.painter().circle_filled(dot.center(), 3.0, color);
        ui.label(
            RichText::new(format!("{label} {value}"))
                .size(10.5)
                .color(theme::MUTED),
        );
    });
}

/// Renders the familiar fixed-width info-book summary for copy/paste.
fn raw_info_report(report: &InfoReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Lines for white                : {:>8}\n",
        report.lines_white
    ));
    out.push_str(&format!(
        "Lines for black                : {:>8}\n",
        report.lines_black
    ));
    out.push_str(&format!(
        "Positions on lines for white   : {:>8}\n",
        report.positions_white
    ));
    out.push_str(&format!(
        "Positions on lines for black   : {:>8}\n",
        report.positions_black
    ));
    if let Some(value) = report.unreachable_white {
        out.push_str(&format!("Unreachable white positions(?) : {:>8}\n", value));
    }
    if let Some(value) = report.unreachable_black {
        out.push_str(&format!("Unreachable black positions(?) : {:>8}\n", value));
    }
    let isolated = report.isolated_exact.unwrap_or(report.isolated);
    out.push_str(&format!(
        "Isolated positions             : {:>8}\n",
        isolated
    ));
    out
}

fn derive_bin(pgn: &str) -> String {
    let path = Path::new(pgn.trim());
    if path.as_os_str().is_empty() {
        return String::new();
    }
    path.with_extension("bin").display().to_string()
}

fn derive_merge(book: &str) -> String {
    let path = Path::new(book.trim());
    if path.as_os_str().is_empty() {
        return String::new();
    }
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "merged".to_owned());
    path.with_file_name(format!("{stem}-merged.bin"))
        .display()
        .to_string()
}

fn derive_dump(book: &str, color: shakmaty::Color) -> String {
    let path = Path::new(book.trim());
    if path.as_os_str().is_empty() {
        return String::new();
    }
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "book".to_owned());
    path.with_file_name(format!(
        "{stem}_{}.txt",
        if color.is_white() { "white" } else { "black" }
    ))
    .display()
    .to_string()
}

fn is_auto_dump_name(path: &str) -> bool {
    let name = Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    name.ends_with("_white.txt") || name.ends_with("_black.txt")
}

fn read_preview(path: &Path) -> String {
    const LIMIT: u64 = 64 * 1024;
    let mut preview = String::new();
    if let Ok(file) = std::fs::File::open(path) {
        let mut limited = file.take(LIMIT);
        let mut bytes = Vec::new();
        if limited.read_to_end(&mut bytes).is_ok() {
            preview = String::from_utf8_lossy(&bytes).into_owned();
            if let Some(last_newline) = preview.rfind('\n') {
                preview.truncate(last_newline + 1);
            }
            if bytes.len() as u64 == LIMIT {
                preview.push_str("…\n");
            }
        }
    }
    preview
}

fn format_elapsed(duration: Duration) -> String {
    let seconds = duration.as_secs();
    format!("{:02}:{:02}", seconds / 60, seconds % 60)
}

fn reveal_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "Show in Finder"
    } else if cfg!(target_os = "windows") {
        "Show in Explorer"
    } else {
        "Open containing folder"
    }
}

fn reveal_in_file_manager(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("Could not open Finder: {error}"))
    }
    #[cfg(target_os = "windows")]
    {
        // Explorer expects the /select, switch and the path as one argument;
        // passing them separately selects nothing on most Windows versions.
        std::process::Command::new("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("Could not open Explorer: {error}"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let target = path.parent().unwrap_or(path);
        std::process::Command::new("xdg-open")
            .arg(target)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("Could not open file manager: {error}"))
    }
}

fn open_with_default_app(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("Could not open file: {error}"))
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("Could not open file: {error}"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map(|_| ())
            .map_err(|error| format!("Could not open file: {error}"))
    }
}
