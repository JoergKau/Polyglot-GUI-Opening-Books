// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (c) 2026 Polyglot Studio contributors

//! The application shell and the tool screens.
//!
//! # Structure
//!
//! Each screen owns a small form struct (`MakeForm`, `MergeForm`, `DumpForm`,
//! `InfoForm`) and an optional last result. The explorer screen has its own module,
//! `crate::explorer`. `Tab` selects the visible screen.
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
//! persist while the user switches tabs. A worker that dies without a terminal
//! message is reported as a failure, so the application never stays busy.
//!
//! Before a job replaces an existing file, `PolyglotApp::needs_overwrite_consent`
//! asks the user. A confirmed start passes the accepted paths to the same
//! `start_*` function, which repeats all checks.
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
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Id, Layout, Margin, Order, RichText, Sense,
    Stroke, StrokeKind, Vec2,
};

use crate::book::{
    self, BookIndex, ColorFilter, DumpOptions, DumpReport, InfoOptions, InfoReport, MakeOptions,
    MakeProgress, MakeReport, MergeInput, MergeMode, MergeOptions, MergeProgress, MergeReport,
    PgnAuditOptions, PgnAuditProgress, PgnAuditReport, PgnFilter, ResultFilter, SearchProgress,
};
use crate::explorer::{Explorer, ExplorerAction};
use crate::output::same_file;
use crate::theme;
use crate::widgets::{self, FieldMode, FileKind};

/// The book utilities exposed by the application.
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
    Explore,
}

impl Tab {
    /// All screens in sidebar and shortcut order.
    const ALL: [Self; 5] = [
        Self::Make,
        Self::Merge,
        Self::Dump,
        Self::Info,
        Self::Explore,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Make => "Make Book",
            Self::Merge => "Merge Books",
            Self::Dump => "Dump Book",
            Self::Info => "Info Book",
            Self::Explore => "Explore Book",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Self::Make => "Compile PGN files into a weighted Polyglot opening book.",
            Self::Merge => "Combine two or more books by priority, by sum or by share.",
            Self::Dump => "Export the lines in a book for White or Black as readable SAN.",
            Self::Info => "Measure line coverage, isolated positions and transpositions.",
            Self::Explore => "Play through a book and see its moves on the board.",
        }
    }

    fn cli(self) -> &'static str {
        match self {
            Self::Make => "polyglot make-book",
            Self::Merge => "polyglot merge-book",
            Self::Dump => "polyglot dump-book",
            Self::Info => "polyglot info-book",
            Self::Explore => "book explorer",
        }
    }

    fn nav_label(self) -> &'static str {
        match self {
            Self::Make => "Make Book",
            Self::Merge => "Merge Books",
            Self::Dump => "Dump Book",
            Self::Info => "Info Book",
            Self::Explore => "Explore Book",
        }
    }

    /// A glyph from the embedded icon font.
    fn icon_glyph(self) -> &'static str {
        match self {
            Self::Make => "\u{e03b}",    // book
            Self::Merge => "\u{e07b}",   // switch
            Self::Dump => "\u{e056}",    // download
            Self::Info => "\u{e05f}",    // bar-chart
            Self::Explore => "\u{e012}", // study-board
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

/// One entry of the PGN source list.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PgnSource {
    path: PathBuf,
    /// Whether `path` is a folder that is searched for PGN files. Kept here so
    /// that drawing the list does not touch the disk.
    folder: bool,
}

impl From<PathBuf> for PgnSource {
    fn from(path: PathBuf) -> Self {
        Self {
            folder: path.is_dir(),
            path,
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
    sources: Vec<PgnSource>,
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
            sources: Vec::new(),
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

impl MakeForm {
    /// Appends sources that are not in the list yet.
    fn add_sources(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        let before = derive_bin(&self.sources);
        for path in paths {
            if !self.sources.iter().any(|source| source.path == path) {
                self.sources.push(path.into());
            }
        }
        self.sources_changed(before);
    }

    /// Updates everything that depends on the sources. `suggested` is the output
    /// name that was derived from the old list.
    fn sources_changed(&mut self, suggested: String) {
        self.audit_result = None;
        self.audit_focus = false;
        self.result = None;
        self.output_path = None;
        follow_input(&mut self.output, suggested, derive_bin(&self.sources));
    }

    /// The source list, or a message explaining why it cannot be used.
    fn checked_sources(&self) -> Result<Vec<PathBuf>, String> {
        if self.sources.is_empty() {
            return Err("Add at least one PGN file or folder first.".to_owned());
        }
        match self.sources.iter().find(|source| !source.path.exists()) {
            Some(missing) => Err(format!(
                "The PGN source does not exist: {}",
                missing.path.display()
            )),
            None => Ok(self
                .sources
                .iter()
                .map(|source| source.path.clone())
                .collect()),
        }
    }
}

/// Editable state for the merge-book screen.
#[derive(Clone, Default)]
struct MergeForm {
    inputs: Vec<MergeInput>,
    mode: MergeMode,
    output: String,
    result: Option<MergeReport>,
    output_path: Option<PathBuf>,
}

impl MergeForm {
    /// Appends books that are not in the list yet.
    fn add_books(&mut self, paths: impl IntoIterator<Item = PathBuf>) {
        let before = derive_merge(&self.inputs);
        for path in paths {
            if !self.inputs.iter().any(|input| input.path == path) {
                self.inputs.push(MergeInput { path, share: 1 });
            }
        }
        self.inputs_changed(before);
    }

    /// Updates everything that depends on the inputs. `suggested` is the output
    /// name that was derived from the old list.
    fn inputs_changed(&mut self, suggested: String) {
        self.result = None;
        self.output_path = None;
        follow_input(&mut self.output, suggested, derive_merge(&self.inputs));
    }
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

impl DumpForm {
    /// Updates everything that depends on the book path. `before` is the old one.
    fn book_changed(&mut self, before: &str) {
        self.result = None;
        follow_input(
            &mut self.output,
            derive_dump(before, self.color),
            derive_dump(&self.book, self.color),
        );
    }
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
    Explore,
}

impl JobKind {
    fn label(self) -> &'static str {
        match self {
            Self::Make => "Building book",
            Self::Merge => "Merging books",
            Self::Dump => "Dumping lines",
            Self::Info => "Analysing book",
            Self::Audit => "Checking PGN",
            Self::Explore => "Opening book",
        }
    }
}

/// Messages sent from a worker thread to the UI thread.
///
/// Exactly one terminal event (`Done`, `Failed` or `Cancelled`) is sent per
/// job. Progress events may arrive before it.
enum JobEvent {
    /// PGN compilation progress.
    Make(MakeProgress),
    /// PGN audit progress.
    Audit(PgnAuditProgress),
    /// Merge progress.
    Merge(MergeProgress),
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
    Explore(BookIndex, PathBuf),
}

/// UI-side handle for a worker that is currently running.
struct RunningJob {
    kind: JobKind,
    phase: String,
    cancel: Arc<AtomicBool>,
    rx: Receiver<JobEvent>,
    make_progress: Option<MakeProgress>,
    audit_progress: Option<PgnAuditProgress>,
    merge_progress: Option<MergeProgress>,
    search_progress: Option<SearchProgress>,
    started: Instant,
}

impl RunningJob {
    /// Finished share of the input between 0 and 1, if the total is known.
    fn fraction(&self) -> Option<f32> {
        let (done, total) = match self.kind {
            JobKind::Make => self
                .make_progress
                .as_ref()
                .map(|p| (p.bytes_read, p.bytes_total))?,
            JobKind::Audit => self.audit_progress.map(|p| (p.bytes_read, p.bytes_total))?,
            JobKind::Merge => self
                .merge_progress
                .map(|p| (p.entries_done, p.entries_total))?,
            JobKind::Dump | JobKind::Info | JobKind::Explore => return None,
        };
        (total > 0).then(|| (done as f64 / total as f64).clamp(0.0, 1.0) as f32)
    }
}

/// Estimates the time left from the speed so far.
///
/// Returns `None` while the estimate would still jump around, and at the end.
fn time_left(elapsed: Duration, fraction: f32) -> Option<Duration> {
    if elapsed < Duration::from_millis(1_500) || !(0.02..1.0).contains(&fraction) {
        return None;
    }
    Some(elapsed.mul_f32((1.0 - fraction) / fraction))
}

fn format_time_left(left: Duration) -> String {
    match left.as_secs() + 1 {
        seconds @ 0..=59 => format!("about {seconds} s left"),
        seconds @ 60..=3_599 => format!("about {} min left", (seconds + 30) / 60),
        seconds => format!(
            "about {} h {:02} min left",
            seconds / 3_600,
            seconds / 60 % 60
        ),
    }
}

/// A start request waiting for permission to replace existing files.
struct OverwritePrompt {
    kind: JobKind,
    files: Vec<PathBuf>,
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
    /// Show a finished book in the explorer.
    Explore(PathBuf),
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
    explorer: Explorer,
    job: Option<RunningJob>,
    log: Vec<LogEntry>,
    overwrite_prompt: Option<OverwritePrompt>,
    show_about: bool,
    /// Set when a job finishes so the next matching screen scrolls to its result.
    focus_result: Option<Tab>,
    started: Instant,
}

impl PolyglotApp {
    /// Creates the application, installs the theme and writes the first log line.
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::apply(&cc.egui_ctx);
        let mut app = Self::with_defaults();
        app.log(
            LogLevel::Info,
            "Ready. Native Polyglot book engine — no UCI adapter required.",
        );
        app
    }

    fn with_defaults() -> Self {
        Self {
            tab: Tab::Make,
            make: MakeForm::default(),
            merge: MergeForm::default(),
            dump: DumpForm::default(),
            info: InfoForm::default(),
            explorer: Explorer::default(),
            job: None,
            log: Vec::new(),
            overwrite_prompt: None,
            show_about: false,
            focus_result: None,
            started: Instant::now(),
        }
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
        let Some(job) = &self.job else {
            return;
        };
        let kind = job.kind;
        let mut events = Vec::new();
        let worker_gone = loop {
            match job.rx.try_recv() {
                Ok(event) => events.push(event),
                Err(TryRecvError::Empty) => break false,
                Err(TryRecvError::Disconnected) => break true,
            }
        };
        let mut finished = false;
        for event in events {
            self.handle_event(event, &mut finished);
        }
        if worker_gone && !finished {
            // The worker panicked before it could send a terminal event.
            finished = true;
            self.log(
                LogLevel::Error,
                format!(
                    "{} stopped because of an internal error. Existing output files were not changed.",
                    kind.label()
                ),
            );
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
            JobEvent::Merge(progress) => {
                if let Some(job) = &mut self.job {
                    job.merge_progress = Some(progress);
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
                        self.forget_replaced_book(&path);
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
                        self.forget_replaced_book(&path);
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
                                "Line or depth limit reached; dump output was truncated.",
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
                    JobResult::Explore(index, path) => {
                        self.log(
                            LogLevel::Success,
                            format!(
                                "Opened {} — {} entries in {} positions.",
                                path.display(),
                                index.entries,
                                index.distinct_positions
                            ),
                        );
                        self.explorer.open(index, path);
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
            merge_progress: None,
            search_progress: None,
            started: Instant::now(),
        });
        (tx, cancel)
    }

    /// Runs a job on its own thread, with enough stack for deep book lines.
    fn spawn_worker(&mut self, work: impl FnOnce() + Send + 'static) {
        let spawned = thread::Builder::new()
            .name("book-worker".to_owned())
            .stack_size(book::SEARCH_STACK_SIZE)
            .spawn(work);
        if let Err(error) = spawned {
            self.job = None;
            self.log(
                LogLevel::Error,
                format!("Could not start the operation: {error}"),
            );
        }
    }

    /// Opens the overwrite dialog if a job would replace unconfirmed files.
    ///
    /// Output names are often derived from the input, so an existing book could
    /// otherwise be replaced without the user ever having chosen that path.
    /// Returns `true` if the job must wait for an answer.
    fn needs_overwrite_consent(
        &mut self,
        kind: JobKind,
        outputs: &[&Path],
        confirmed: &[PathBuf],
    ) -> bool {
        let files: Vec<PathBuf> = outputs
            .iter()
            .filter(|path| path.exists() && !confirmed.iter().any(|file| file == *path))
            .map(|path| path.to_path_buf())
            .collect();
        if files.is_empty() {
            return false;
        }
        self.overwrite_prompt = Some(OverwritePrompt { kind, files });
        true
    }

    /// Applies the answer given in the overwrite dialog.
    fn answer_overwrite(&mut self, replace: bool) {
        let Some(prompt) = self.overwrite_prompt.take() else {
            return;
        };
        if !replace {
            self.log(LogLevel::Info, "Nothing was started; existing files kept.");
            return;
        }
        match prompt.kind {
            JobKind::Make => self.start_make(&prompt.files),
            JobKind::Audit => self.start_audit(&prompt.files),
            JobKind::Merge => self.start_merge(&prompt.files),
            JobKind::Dump => self.start_dump(&prompt.files),
            JobKind::Info | JobKind::Explore => {}
        }
    }

    /// Validates the make-book form and spawns a compilation worker.
    ///
    /// `confirmed` lists existing files that the user agreed to replace.
    fn start_make(&mut self, confirmed: &[PathBuf]) {
        let sources = match self.make.checked_sources() {
            Ok(sources) => sources,
            Err(error) => return self.log(LogLevel::Error, error),
        };
        let output = PathBuf::from(self.make.output.trim());
        if output.as_os_str().is_empty() {
            self.log(LogLevel::Error, "Choose an output .bin path first.");
            return;
        }
        if sources.iter().any(|source| same_file(&output, source)) {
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
            if sources.iter().any(|source| same_file(cleaned, source)) {
                self.log(
                    LogLevel::Error,
                    "The cleaned PGN cannot overwrite the source PGN.",
                );
                return;
            }
            if same_file(cleaned, &output) {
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

        let mut outputs = vec![output.as_path()];
        outputs.extend(cleaned_pgn.as_deref());
        if self.needs_overwrite_consent(JobKind::Make, &outputs, confirmed) {
            return;
        }

        let filter = self.make.filter.to_filter();
        let options = MakeOptions {
            sources,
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
            format!(
                "Building book from {}…",
                describe_sources(&self.make.sources)
            ),
        );
        if options.filter.is_active() {
            self.log(
                LogLevel::Info,
                format!("PGN preparation: {}.", self.make.filter.summary()),
            );
        }

        self.spawn_worker(move || {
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
    fn start_audit(&mut self, confirmed: &[PathBuf]) {
        let sources = match self.make.checked_sources() {
            Ok(sources) => sources,
            Err(error) => return self.log(LogLevel::Error, error),
        };
        if let Err(error) = self.make.filter.validate() {
            self.log(LogLevel::Error, error);
            return;
        }
        let cleaned_pgn = {
            let path = PathBuf::from(self.make.filter.clean_output.trim());
            (!path.as_os_str().is_empty()).then_some(path)
        };
        if let Some(cleaned) = &cleaned_pgn {
            if sources.iter().any(|source| same_file(cleaned, source)) {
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

        let outputs: Vec<&Path> = cleaned_pgn.as_deref().into_iter().collect();
        if self.needs_overwrite_consent(JobKind::Audit, &outputs, confirmed) {
            return;
        }

        let options = PgnAuditOptions {
            sources,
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
                format!(
                    "Checking and cleaning {}…",
                    describe_sources(&self.make.sources)
                )
            } else {
                format!("Checking {}…", describe_sources(&self.make.sources))
            },
        );
        if options.filter.is_active() {
            self.log(
                LogLevel::Info,
                format!("PGN preparation: {}.", self.make.filter.summary()),
            );
        }

        self.spawn_worker(move || {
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
    fn start_merge(&mut self, confirmed: &[PathBuf]) {
        let inputs = self.merge.inputs.clone();
        let output = PathBuf::from(self.merge.output.trim());
        if inputs.len() < 2 {
            self.log(LogLevel::Error, "Add at least two .bin books to merge.");
            return;
        }
        if let Some(missing) = inputs.iter().find(|input| !input.path.is_file()) {
            self.log(
                LogLevel::Error,
                format!("The book cannot be read: {}", missing.path.display()),
            );
            return;
        }
        if output.as_os_str().is_empty() {
            self.log(LogLevel::Error, "Choose an output .bin path first.");
            return;
        }
        if inputs.iter().any(|input| same_file(&output, &input.path)) {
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

        if self.needs_overwrite_consent(JobKind::Merge, &[&output], confirmed) {
            return;
        }

        let options = MergeOptions {
            inputs,
            mode: self.merge.mode,
            output: output.clone(),
        };
        self.merge.result = None;
        self.merge.output_path = None;
        let (tx, cancel) = self.begin_job(JobKind::Merge, "Reading book entries…");
        self.log(
            LogLevel::Info,
            format!(
                "Merging {} books into {}…",
                options.inputs.len(),
                output.display()
            ),
        );

        self.spawn_worker(move || {
            let progress_tx = tx.clone();
            let mut progress = move |update: MergeProgress| {
                let _ = progress_tx.send(JobEvent::Merge(update));
            };
            match book::merge_books(&options, &cancel, &mut progress) {
                Ok(report) => {
                    let _ = tx.send(JobEvent::Done(JobResult::Merge(report, output)));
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

    /// Validates the dump form and spawns a line-generation worker.
    fn start_dump(&mut self, confirmed: &[PathBuf]) {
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
        if same_file(&output, &input) {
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

        if self.needs_overwrite_consent(JobKind::Dump, &[&output], confirmed) {
            return;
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

        self.spawn_worker(move || {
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

        self.spawn_worker(move || {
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

    /// Loads a book for the explorer screen.
    fn start_explore(&mut self, path: PathBuf) {
        if self.job.is_some() {
            self.log(
                LogLevel::Warn,
                "Wait for the running operation before opening a book.",
            );
            return;
        }
        if !path.is_file() {
            self.log(
                LogLevel::Error,
                "Choose a readable Polyglot .bin book first.",
            );
            return;
        }
        let (tx, cancel) = self.begin_job(JobKind::Explore, "Reading book entries…");
        self.spawn_worker(move || {
            let _ = tx.send(match BookIndex::load(&path, &cancel) {
                Ok(index) => JobEvent::Done(JobResult::Explore(index, path)),
                Err(error) if book::is_cancelled(&error) => JobEvent::Cancelled,
                Err(error) => JobEvent::Failed(format!("{error:#}")),
            });
        });
    }

    /// Switches to the explorer and opens `path` there.
    fn explore(&mut self, path: PathBuf) {
        self.tab = Tab::Explore;
        self.explorer.path = path.display().to_string();
        self.explorer.close();
        self.start_explore(path);
    }

    /// Closes the explored book after its file was written again.
    fn forget_replaced_book(&mut self, path: &Path) {
        if self
            .explorer
            .loaded()
            .is_some_and(|loaded| same_file(loaded, path))
        {
            self.explorer.close();
        }
    }

    /// Assigns dropped files to the inputs of the active tab.
    ///
    /// Only the file type decides, because the window system does not report the
    /// drop position. Lists are extended, single fields are replaced. Outputs
    /// are never set this way.
    fn assign_drops(&mut self, paths: Vec<PathBuf>) {
        let (wrong_extension, expected, capacity) = match self.tab {
            Tab::Make => ("bin", "PGN files or folders", usize::MAX),
            Tab::Merge => ("pgn", "Polyglot .bin books", usize::MAX),
            Tab::Dump | Tab::Info | Tab::Explore => ("pgn", "a Polyglot .bin book", 1),
        };
        let mut accepted = Vec::new();
        for path in paths {
            let unsuitable = if path.is_dir() {
                self.tab != Tab::Make
            } else {
                path.extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case(wrong_extension))
            };
            if unsuitable {
                self.log(
                    LogLevel::Warn,
                    format!("Ignored {}: this screen needs {expected}.", path.display()),
                );
            } else if accepted.len() == capacity {
                self.log(
                    LogLevel::Warn,
                    format!("Ignored {}: too many files dropped.", path.display()),
                );
            } else {
                accepted.push(path);
            }
        }
        for path in &accepted {
            self.log(LogLevel::Info, format!("Imported {}.", path.display()));
        }
        if self.tab == Tab::Make && !accepted.is_empty() {
            return self.make.add_sources(accepted);
        }
        if self.tab == Tab::Merge && !accepted.is_empty() {
            return self.merge.add_books(accepted);
        }
        let Some(path) = accepted.pop() else {
            return;
        };
        let name = path.display().to_string();
        match self.tab {
            Tab::Dump => {
                let before = std::mem::replace(&mut self.dump.book, name);
                self.dump.book_changed(&before);
            }
            Tab::Info => {
                self.info.book = name;
                self.info.result = None;
            }
            Tab::Explore => self.explore(path),
            Tab::Make | Tab::Merge => {}
        }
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

                for tab in Tab::ALL {
                    if self.nav_item(ui, tab) {
                        self.tab = tab;
                    }
                    ui.add_space(2.0);
                }

                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    ui.label(
                        RichText::new(concat!("v", env!("CARGO_PKG_VERSION"), "  ·  wgpu / egui"))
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
                            Tab::Explore => self.explore_ui(ui),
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
            let fraction = job.fraction();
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
                            JobKind::Merge => job.merge_progress.map(|p| {
                                format!("{} of {} entries", p.entries_done, p.entries_total)
                            }),
                            JobKind::Explore => None,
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
                        if let Some(fraction) = fraction {
                            ui.add_space(8.0);
                            ui.with_layout(Layout::top_down(Align::Max), |ui| {
                                ui.label(
                                    RichText::new(format!("{:.0} %", (fraction * 100.0).floor()))
                                        .size(13.5)
                                        .strong()
                                        .color(theme::ACCENT),
                                );
                                let left = time_left(job.started.elapsed(), fraction);
                                ui.label(theme::muted(if fraction >= 1.0 {
                                    "Writing…".to_owned()
                                } else {
                                    left.map(format_time_left).unwrap_or_default()
                                }));
                            });
                        }
                    });
                });
                ui.add_space(6.0);
                match fraction {
                    Some(fraction) if fraction < 1.0 => progress_bar(ui, fraction),
                    _ => activity_bar(ui),
                }
            });
        }
        if cancel_clicked {
            if let Some(job) = &self.job {
                job.cancel.store(true, Ordering::Relaxed);
            }
            self.log(LogLevel::Warn, "Cancelling…");
        }
    }

    /// Explorer screen, implemented in `crate::explorer`.
    fn explore_ui(&mut self, ui: &mut egui::Ui) {
        if let Some(ExplorerAction::Load(path)) = self.explorer.ui(ui, self.job.is_some()) {
            self.start_explore(path);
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
            widgets::section_heading(ui, "Sources & destination", None);
            ui.add_space(2.0);
            source_list(ui, &mut form);
            ui.add_space(6.0);
            let output_changed =
                widgets::file_field(ui, "", &mut form.output, FileKind::Book, FieldMode::Save);
            if output_changed {
                form.result = None;
                form.output_path = None;
            }
        });

        ui.add_space(14.0);

        let filter_rect = pgn_filter_card(ui, &mut form, job_free, &mut action);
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
            let ready = job_free && !form.sources.is_empty() && !form.output.trim().is_empty();
            if widgets::primary_button(ui, "Build Polyglot Book", ready).clicked() {
                action = Some(UiAction::Start);
            }
            if !ready {
                ui.add_space(2.0);
                ui.label(theme::muted(if job_free {
                    "Add a PGN source and choose an output path to continue."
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
                widgets::key_value(ui, "PGN files", result.files.to_string());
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
                        if widgets::small_button(ui, "Open in Explorer").clicked() {
                            action = Some(UiAction::Explore(path.clone()));
                        }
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
            Some(UiAction::Start) => self.start_make(&[]),
            Some(UiAction::Audit) => self.start_audit(&[]),
            Some(UiAction::Open(path)) => self.open(&path),
            Some(UiAction::Reveal(path)) => self.reveal(&path),
            Some(UiAction::Explore(path)) => self.explore(path),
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

    /// Merge-book screen: input list, rule for shared positions and output.
    fn merge_ui(&mut self, ui: &mut egui::Ui) {
        let mut form = self.merge.clone();
        let job_free = self.job.is_none();
        let mut action = None;
        let focus_result = self.focus_result == Some(Tab::Merge);

        widgets::card(ui, |ui| {
            widgets::section_heading(ui, "Input books", None);
            ui.add_space(4.0);
            merge_list(ui, &mut form);
        });

        ui.add_space(14.0);

        widgets::card(ui, |ui| {
            widgets::section_heading(
                ui,
                "Positions found in several books",
                Some("Positions that only one book knows are always copied unchanged."),
            );
            ui.add_space(4.0);
            let mode_before = form.mode;
            ui.horizontal(|ui| {
                widgets::segmented(
                    ui,
                    &mut form.mode,
                    &[
                        (MergeMode::Priority, "First book wins"),
                        (MergeMode::Add, "Add weights"),
                        (MergeMode::Blend, "Blend by share"),
                    ],
                );
            });
            if form.mode != mode_before {
                form.result = None;
                form.output_path = None;
            }
            ui.add_space(4.0);
            ui.label(theme::muted(match form.mode {
                MergeMode::Priority => {
                    "The topmost book that knows a position provides all of its moves."
                }
                MergeMode::Add => {
                    "Weights of equal moves are added. Best for books built with the same settings."
                }
                MergeMode::Blend => {
                    "Move probabilities are averaged by share, no matter how large the weights are."
                }
            }));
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
            );
            ui.add_space(8.0);
            let ready = job_free && form.inputs.len() >= 2 && !form.output.trim().is_empty();
            if widgets::primary_button(ui, "Merge Books", ready).clicked() {
                action = Some(UiAction::Start);
            }
            if form.inputs.len() < 2 {
                ui.add_space(2.0);
                ui.label(theme::muted("Add at least two books to continue."));
            }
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
                        &result.in_entries.iter().sum::<usize>().to_string(),
                        "input entries",
                        theme::TEXT,
                        width,
                    );
                    widgets::stat_card(
                        ui,
                        &result.shared_positions.to_string(),
                        "shared positions",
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
                for (input, entries) in form.inputs.iter().zip(&result.in_entries) {
                    let name = input.path.file_name().unwrap_or_default();
                    widgets::key_value(
                        ui,
                        "Input",
                        format!("{} — {entries} entries", name.to_string_lossy()),
                    );
                }
                widgets::key_value(ui, "Variants", result.variants.join(", "));
                widgets::key_value(ui, "File size", widgets::human_bytes(result.file_size));
                if let Some(path) = &form.output_path {
                    widgets::key_value(ui, "Output", path.display().to_string());
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if widgets::small_button(ui, "Open in Explorer").clicked() {
                            action = Some(UiAction::Explore(path.clone()));
                        }
                        if widgets::small_button(ui, reveal_label()).clicked() {
                            action = Some(UiAction::Reveal(path.clone()));
                        }
                    });
                }
            });
        }

        let result_rect = form
            .result
            .as_ref()
            .map(|_| egui::Rect::from_min_max(result_top, ui.cursor().min));

        self.merge = form;
        match action {
            Some(UiAction::Start) => self.start_merge(&[]),
            Some(UiAction::Audit) => {}
            Some(UiAction::Open(path)) => self.open(&path),
            Some(UiAction::Reveal(path)) => self.reveal(&path),
            Some(UiAction::Explore(path)) => self.explore(path),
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
            let book_before = form.book.clone();
            let book_changed = widgets::file_field(
                ui,
                "Polyglot book (.bin)",
                &mut form.book,
                FileKind::Book,
                FieldMode::Open,
            );
            if book_changed {
                form.book_changed(&book_before);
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
            if form.color != old_color {
                follow_input(
                    &mut form.output,
                    derive_dump(&form.book, old_color),
                    derive_dump(&form.book, form.color),
                );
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
            Some(UiAction::Start) => self.start_dump(&[]),
            Some(UiAction::Audit) => {}
            Some(UiAction::Open(path)) => self.open(&path),
            Some(UiAction::Reveal(path)) => self.reveal(&path),
            Some(UiAction::Explore(path)) => self.explore(path),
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
            if widgets::file_field(
                ui,
                "Polyglot book (.bin)",
                &mut form.book,
                FileKind::Book,
                FieldMode::Open,
            ) {
                form.result = None;
            }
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
            Some(UiAction::Explore(path)) => self.explore(path),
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
            Tab::Make => "PGN files or folders",
            Tab::Merge => "Polyglot .bin books",
            Tab::Dump | Tab::Info | Tab::Explore => "Polyglot .bin book",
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

    /// Asks before existing files are replaced. Escape and a click on the
    /// backdrop count as "keep".
    fn overwrite_dialog(&mut self, ctx: &egui::Context) {
        let Some(prompt) = &self.overwrite_prompt else {
            return;
        };
        let mut answer = None;
        let modal = egui::Modal::new(Id::unique("overwrite_dialog")).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.label(theme::heading(if prompt.files.len() == 1 {
                "Replace existing file?"
            } else {
                "Replace existing files?"
            }));
            ui.add_space(4.0);
            for file in &prompt.files {
                ui.add(egui::Label::new(file.display().to_string()).wrap());
            }
            ui.add_space(4.0);
            ui.label(theme::muted(
                "The current contents are replaced once the operation has finished successfully.",
            ));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if widgets::danger_button(ui, "Replace").clicked() {
                    answer = Some(true);
                }
                if ui.button("Keep").clicked() {
                    answer = Some(false);
                }
            });
        });
        if answer.is_none() && modal.should_close() {
            answer = Some(false);
        }
        if let Some(replace) = answer {
            self.answer_overwrite(replace);
        }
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

        let dropped: Vec<PathBuf> = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect()
        });
        // An open question must not have its form changed underneath it.
        if !dropped.is_empty() && self.overwrite_prompt.is_none() {
            self.assign_drops(dropped);
        }

        if ctx.input(|input| input.modifiers.command) {
            let keys = [
                egui::Key::Num1,
                egui::Key::Num2,
                egui::Key::Num3,
                egui::Key::Num4,
                egui::Key::Num5,
            ];
            for (tab, key) in Tab::ALL.into_iter().zip(keys) {
                if ctx.input(|input| input.key_pressed(key)) {
                    self.tab = tab;
                }
            }
        }

        self.sidebar(ui);
        self.activity_panel(ui);
        self.central(ui);
        self.drop_overlay(&ctx);
        self.about_window(&ctx);
        self.overwrite_dialog(&ctx);

        if self.job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
    }
}

/// Names the sources for the activity log.
fn describe_sources(sources: &[PgnSource]) -> String {
    match sources {
        [source] => source.path.display().to_string(),
        _ => format!("{} sources", sources.len()),
    }
}

/// Lays out the rows of a path list; long lists scroll on their own.
fn list_area(ui: &mut egui::Ui, id: &str, rows: impl FnOnce(&mut egui::Ui)) {
    egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(210.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 5.0;
            rows(ui);
        });
}

/// Editable list of PGN files and folders.
fn source_list(ui: &mut egui::Ui, form: &mut MakeForm) {
    let mut added = Vec::new();
    let mut removed = None;
    if form.sources.is_empty() {
        let text = "Choose PGN files, or drop files and folders here";
        if widgets::empty_list(ui, FileKind::Pgn, text).clicked() {
            added = widgets::choose_files(FileKind::Pgn);
        }
    } else {
        list_area(ui, "pgn_sources", |ui| {
            for (index, source) in form.sources.iter().enumerate() {
                if widgets::path_row(ui, &source.path, source.folder, |_| {}) {
                    removed = Some(index);
                }
            }
        });
    }
    let mut clear = false;
    ui.horizontal(|ui| {
        if widgets::small_button(ui, "Add PGN files…").clicked() {
            added = widgets::choose_files(FileKind::Pgn);
        }
        if widgets::small_button(ui, "Add folder…")
            .on_hover_text("All .pgn files in the folder and its subfolders are read.")
            .clicked()
        {
            added.extend(widgets::choose_folder());
        }
        clear = form.sources.len() > 1 && widgets::small_button(ui, "Clear").clicked();
    });
    if !added.is_empty() {
        form.add_sources(added);
    }
    if clear || removed.is_some() {
        let before = derive_bin(&form.sources);
        match removed {
            Some(index) if !clear => {
                form.sources.remove(index);
            }
            _ => form.sources.clear(),
        }
        form.sources_changed(before);
    }
}

/// Editable list of the books to merge.
fn merge_list(ui: &mut egui::Ui, form: &mut MergeForm) {
    let mut added = Vec::new();
    let mut removed = None;
    let mut raised = None;
    let mut share_changed = false;
    if form.inputs.is_empty() {
        let text = "Choose Polyglot books, or drop them here";
        if widgets::empty_list(ui, FileKind::Book, text).clicked() {
            added = widgets::choose_files(FileKind::Book);
        }
    } else {
        let mode = form.mode;
        list_area(ui, "merge_inputs", |ui| {
            for (index, input) in form.inputs.iter_mut().enumerate() {
                let share = &mut input.share;
                let remove = widgets::path_row(ui, &input.path, false, |ui| match mode {
                    MergeMode::Blend => {
                        share_changed |= ui
                            .add(egui::DragValue::new(share).range(1..=100).speed(0.1))
                            .on_hover_text("Influence relative to the other books.")
                            .changed();
                        ui.label(theme::muted("Share"));
                    }
                    MergeMode::Priority if index > 0 => {
                        if widgets::small_button(ui, "Move up")
                            .on_hover_text("Books further up win.")
                            .clicked()
                        {
                            raised = Some(index);
                        }
                    }
                    MergeMode::Priority | MergeMode::Add => {}
                });
                if remove {
                    removed = Some(index);
                }
            }
        });
    }
    let mut clear = false;
    ui.horizontal(|ui| {
        if widgets::small_button(ui, "Add books…").clicked() {
            added = widgets::choose_files(FileKind::Book);
        }
        clear = form.inputs.len() > 1 && widgets::small_button(ui, "Clear").clicked();
    });
    if !added.is_empty() {
        form.add_books(added);
    }
    if clear || share_changed || removed.is_some() || raised.is_some() {
        let before = derive_merge(&form.inputs);
        if clear {
            form.inputs.clear();
        } else if let Some(index) = removed {
            form.inputs.remove(index);
        } else if let Some(index) = raised {
            form.inputs.swap(index - 1, index);
        }
        form.inputs_changed(before);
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
                );
                ui.label(theme::muted(
                    "Comments, NAGs and variations are always removed from the cleaned file.",
                ));

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let ready = job_free && !form.sources.is_empty();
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

/// Bar for jobs that know how much of their input is done.
fn progress_bar(ui: &mut egui::Ui, fraction: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 4.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(2), theme::BORDER_SOFT);
    let mut bar = rect;
    bar.set_width(rect.width() * fraction);
    painter.rect_filled(bar, CornerRadius::same(2), theme::ACCENT);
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

/// Suggests a book next to the first source.
fn derive_bin(sources: &[PgnSource]) -> String {
    let Some(PgnSource { path, folder }) = sources.first() else {
        return String::new();
    };
    let name = if *folder {
        path.file_name()
    } else {
        path.file_stem()
    };
    let name = name.unwrap_or("book".as_ref()).to_string_lossy();
    path.with_file_name(format!("{name}.bin"))
        .display()
        .to_string()
}

/// Suggests a merged book next to the first input.
fn derive_merge(inputs: &[MergeInput]) -> String {
    let Some(MergeInput { path, .. }) = inputs.first() else {
        return String::new();
    };
    let stem = path.file_stem().unwrap_or("books".as_ref());
    path.with_file_name(format!("{}-merged.bin", stem.to_string_lossy()))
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

/// Replaces a suggested output name when its input changes.
///
/// `suggested` is the name derived from the old input. Any other text was
/// chosen by the user and is kept.
fn follow_input(output: &mut String, suggested: String, replacement: String) {
    if output.trim().is_empty() || *output == suggested {
        *output = replacement;
    }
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

/// Opens `path` through the Windows shell, without a command interpreter.
///
/// On failure the shell's error code (32 or less) is returned.
#[cfg(target_os = "windows")]
fn shell_open(path: &Path) -> Result<(), usize> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    #[link(name = "shell32")]
    extern "system" {
        fn ShellExecuteW(
            window: *mut c_void,
            operation: *const u16,
            file: *const u16,
            parameters: *const u16,
            directory: *const u16,
            show: i32,
        ) -> *mut c_void;
    }
    const SW_SHOWNORMAL: i32 = 1;

    let file: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `file` is NUL-terminated and outlives the call. The API documents
    // null as "use the default" for all other pointers.
    let code = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            ptr::null(),
            file.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    } as usize;
    if code > 32 {
        Ok(())
    } else {
        Err(code)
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
        // `cmd /C start` would run anything after an `&` in the file name.
        shell_open(path).map_err(|code| format!("Could not open file (Windows error {code})"))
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const GAME: &str = "[Event \"A\"]\n[Result \"1-0\"]\n\n1. e4 e5 2. Nf3 1-0\n\n";

    fn folder(name: &str) -> PathBuf {
        let folder =
            std::env::temp_dir().join(format!("polyglot-studio-app-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn make_app(folder: &Path) -> PolyglotApp {
        let pgn = folder.join("games.pgn");
        fs::write(&pgn, GAME).unwrap();
        let mut app = PolyglotApp::with_defaults();
        app.make.add_sources([pgn]);
        app.make.min_game = 1;
        app
    }

    fn wait(app: &mut PolyglotApp) {
        let started = Instant::now();
        while app.job.is_some() {
            assert!(started.elapsed() < Duration::from_secs(20), "job is stuck");
            app.poll_job();
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn twice(book: &str) -> Vec<MergeInput> {
        let input = MergeInput {
            path: book.into(),
            share: 1,
        };
        vec![input.clone(), input]
    }

    fn logged(app: &PolyglotApp, text: &str) -> bool {
        app.log.iter().any(|entry| entry.message.contains(text))
    }

    #[test]
    fn existing_book_is_replaced_only_after_consent() {
        let folder = folder("consent");
        let mut app = make_app(&folder);
        let book = folder.join("games.bin");
        fs::write(&book, "precious").unwrap();

        app.start_make(&[]);
        assert!(app.job.is_none());
        assert_eq!(
            app.overwrite_prompt.as_ref().unwrap().files.as_slice(),
            std::slice::from_ref(&book)
        );

        app.answer_overwrite(false);
        assert!(app.job.is_none() && app.overwrite_prompt.is_none());
        assert_eq!(fs::read(&book).unwrap(), b"precious");

        app.start_make(&[]);
        app.answer_overwrite(true);
        assert!(app.overwrite_prompt.is_none());
        wait(&mut app);
        assert!(app.make.result.is_some());
        assert_ne!(fs::read(&book).unwrap(), b"precious");
        let _ = fs::remove_dir_all(folder);
    }

    #[test]
    fn new_output_starts_without_a_question() {
        let folder = folder("new-output");
        let mut app = make_app(&folder);
        app.start_make(&[]);
        assert!(app.overwrite_prompt.is_none() && app.job.is_some());
        wait(&mut app);
        assert!(folder.join("games.bin").is_file());
        let _ = fs::remove_dir_all(folder);
    }

    #[test]
    fn every_writing_job_asks_before_replacing() {
        let folder = folder("all-jobs");
        let mut app = make_app(&folder);
        app.start_make(&[]);
        wait(&mut app);
        let book = folder.join("games.bin").display().to_string();
        let old = folder.join("old");
        fs::write(&old, "precious").unwrap();
        let old_name = old.display().to_string();

        app.make.filter.clean_output = old_name.clone();
        app.start_audit(&[]);
        assert_eq!(app.overwrite_prompt.take().unwrap().kind, JobKind::Audit);

        // A second existing file needs its own consent.
        app.start_make(&[folder.join("games.bin")]);
        assert_eq!(
            app.overwrite_prompt.take().unwrap().files.as_slice(),
            std::slice::from_ref(&old)
        );

        app.merge.inputs = twice(&book);
        app.merge.output = old_name.clone();
        app.start_merge(&[]);
        assert_eq!(app.overwrite_prompt.take().unwrap().kind, JobKind::Merge);

        app.dump.book = book;
        app.dump.output = old_name;
        app.start_dump(&[]);
        assert_eq!(app.overwrite_prompt.take().unwrap().kind, JobKind::Dump);

        assert!(app.job.is_none());
        assert_eq!(fs::read(&old).unwrap(), b"precious");
        let _ = fs::remove_dir_all(folder);
    }

    #[test]
    fn overwrite_dialog_is_drawn_and_escape_keeps_the_file() {
        let folder = folder("dialog");
        let mut app = make_app(&folder);
        let book = folder.join("games.bin");
        fs::write(&book, "precious").unwrap();
        app.start_make(&[]);

        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let frame = |app: &mut PolyglotApp, input| {
            let mut output = ctx.run_ui(input, |ui| app.overwrite_dialog(&ui.ctx().clone()));
            // Nothing is painted, so the font textures are discarded.
            output.textures_delta.clear();
        };
        frame(&mut app, egui::RawInput::default());
        frame(&mut app, egui::RawInput::default());
        assert!(app.overwrite_prompt.is_some());

        let escape = egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        frame(&mut app, escape);
        assert!(app.overwrite_prompt.is_none() && app.job.is_none());
        assert_eq!(fs::read(&book).unwrap(), b"precious");
        let _ = fs::remove_dir_all(folder);
    }

    #[test]
    fn dropped_files_are_assigned_by_type() {
        let mut app = PolyglotApp::with_defaults();
        let drop = |app: &mut PolyglotApp, names: &[&str]| {
            app.assign_drops(names.iter().map(PathBuf::from).collect());
        };

        drop(&mut app, &["x/book.bin", "x/a.PGN", "x/b.pgn"]);
        drop(&mut app, &["x/a.PGN", "x/c.pgn"]);
        let sources: Vec<_> = app.make.sources.iter().map(|s| s.path.as_path()).collect();
        let expected = ["x/a.PGN", "x/b.pgn", "x/c.pgn"].map(Path::new);
        assert_eq!(sources, expected);
        assert!(logged(&app, "Ignored x/book.bin"));

        app.tab = Tab::Merge;
        drop(&mut app, &["a.pgn", "a.bin"]);
        drop(&mut app, &["b.bin", "c.bin"]);
        let books: Vec<_> = app.merge.inputs.iter().map(|i| i.path.as_path()).collect();
        assert_eq!(books, ["a.bin", "b.bin", "c.bin"].map(Path::new));
        assert_eq!(app.merge.output, "a-merged.bin");
        let folder = std::env::temp_dir();
        app.assign_drops(vec![folder.clone()]);
        assert_eq!(app.merge.inputs.len(), 3);
        app.tab = Tab::Make;
        app.assign_drops(vec![folder.clone()]);
        assert!(app.make.sources.last().unwrap().folder);

        app.tab = Tab::Info;
        drop(&mut app, &["games.pgn"]);
        assert!(app.info.book.is_empty());
        drop(&mut app, &["g.bin"]);
        assert_eq!(app.info.book, "g.bin");
    }

    #[test]
    fn only_suggested_output_names_follow_the_input() {
        let mut app = PolyglotApp::with_defaults();
        app.assign_drops(vec!["a.pgn".into()]);
        assert_eq!(app.make.output, "a.bin");
        let before = derive_bin(&app.make.sources);
        app.make.sources = vec![PathBuf::from("b.pgn").into()];
        app.make.sources_changed(before);
        assert_eq!(app.make.output, "b.bin");
        app.make.output = "mine.bin".to_owned();
        app.assign_drops(vec!["c.pgn".into()]);
        assert_eq!(app.make.output, "mine.bin");

        app.tab = Tab::Dump;
        app.assign_drops(vec!["a.bin".into()]);
        assert_eq!(app.dump.output, "a_white.txt");
        app.dump.output = "my_white.txt".to_owned();
        app.assign_drops(vec!["b.bin".into()]);
        assert_eq!(app.dump.output, "my_white.txt");
    }

    #[test]
    fn a_new_source_clears_old_results() {
        let folder = folder("stale");
        let mut app = make_app(&folder);
        app.start_make(&[]);
        wait(&mut app);
        app.start_audit(&[]);
        wait(&mut app);
        assert!(app.make.result.is_some() && app.make.audit_result.is_some());
        app.assign_drops(vec!["other.pgn".into()]);
        assert!(app.make.result.is_none() && app.make.audit_result.is_none());
        let _ = fs::remove_dir_all(folder);
    }

    #[test]
    fn cancelled_merge_keeps_the_old_book() {
        let folder = folder("merge-cancel");
        let mut app = make_app(&folder);
        app.start_make(&[]);
        wait(&mut app);
        let old = folder.join("old.bin");
        fs::write(&old, "precious").unwrap();
        let cancel = AtomicBool::new(true);
        let book = folder.join("games.bin");
        let options = MergeOptions {
            inputs: twice(&book.display().to_string()),
            mode: MergeMode::Add,
            output: old.clone(),
        };
        let error = book::merge_books(&options, &cancel, &mut |_| {}).unwrap_err();
        assert!(book::is_cancelled(&error));
        assert_eq!(fs::read(&old).unwrap(), b"precious");
        let _ = fs::remove_dir_all(folder);
    }

    /// A legal game that never repeats a position, so its line is not cut short.
    fn long_game(plies: usize) -> String {
        use shakmaty::{san::SanPlus, Chess, Position};
        let mut seed = 1u64;
        'game: loop {
            let mut position = Chess::default();
            let mut seen = std::collections::HashSet::new();
            let mut text = String::new();
            for _ in 0..plies {
                let mut moves = position.legal_moves();
                moves.retain(|mv| {
                    let mut next = position.clone();
                    next.play_unchecked(*mv);
                    !seen.contains(&book::book_key(&next)) && !next.legal_moves().is_empty()
                });
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                if moves.is_empty() {
                    continue 'game;
                }
                let mv = moves[(seed % moves.len() as u64) as usize];
                let san = SanPlus::from_move_and_play_unchecked(&mut position, mv);
                text.push_str(&format!("{san}\n"));
                seen.insert(book::book_key(&position));
            }
            return text + "1/2-1/2\n";
        }
    }

    #[test]
    fn exact_analysis_of_a_very_deep_book_does_not_overflow_the_stack() {
        let folder = folder("deep");
        let mut app = make_app(&folder);
        fs::write(folder.join("games.pgn"), long_game(1_020)).unwrap();
        app.make.max_ply = 1_024;
        app.start_make(&[]);
        wait(&mut app);
        app.info.book = folder.join("games.bin").display().to_string();
        app.info.exact = true;
        app.start_info();
        wait(&mut app);
        let report = app.info.result.as_ref().expect("analysis succeeds");
        assert_eq!((report.positions_total, report.truncated), (1_020, false));
        let _ = fs::remove_dir_all(folder);
    }

    #[test]
    fn every_screen_is_drawn_with_and_without_results() {
        let folder = folder("screens");
        let mut app = make_app(&folder);
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let draw_all = |app: &mut PolyglotApp| {
            for tab in Tab::ALL {
                app.tab = tab;
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    app.sidebar(ui);
                    app.activity_panel(ui);
                    app.central(ui);
                });
                output.textures_delta.clear();
            }
        };
        draw_all(&mut app);

        let book = folder.join("games.bin").display().to_string();
        app.start_make(&[]);
        draw_all(&mut app);
        wait(&mut app);
        app.start_audit(&[]);
        wait(&mut app);
        app.merge.inputs = twice(&book);
        app.merge.output = derive_merge(&app.merge.inputs);
        app.start_merge(&[]);
        wait(&mut app);
        app.dump.output = derive_dump(&book, app.dump.color);
        app.dump.book = book.clone();
        app.start_dump(&[]);
        wait(&mut app);
        app.info.book = book.clone();
        app.start_info();
        wait(&mut app);
        app.start_explore(book.into());
        wait(&mut app);
        draw_all(&mut app);
        // Drawing must not discard results.
        assert!(app.make.result.is_some() && app.make.audit_result.is_some());
        assert!(app.merge.result.is_some() && app.dump.result.is_some());
        assert!(app.info.result.is_some() && app.explorer.loaded().is_some());
        let _ = fs::remove_dir_all(folder);
    }

    #[test]
    fn rebuilding_a_book_closes_it_in_the_explorer() {
        let folder = folder("explore");
        let mut app = make_app(&folder);
        let book = folder.join("games.bin");
        app.start_make(&[]);
        wait(&mut app);
        app.explore(book.clone());
        wait(&mut app);
        assert_eq!(app.tab, Tab::Explore);
        assert_eq!(app.explorer.loaded(), Some(book.as_path()));
        app.start_make(&[book]);
        wait(&mut app);
        assert!(app.explorer.loaded().is_none());
        let _ = fs::remove_dir_all(folder);
    }

    #[test]
    fn a_folder_is_a_source_and_names_the_book() {
        let parent = folder("folder-source");
        let games = parent.join("my.games");
        fs::create_dir(&games).unwrap();
        let mut app = make_app(&games);
        app.make.sources = vec![games.clone().into()];
        app.make.output = derive_bin(&app.make.sources);
        assert_eq!(
            app.make.output,
            parent.join("my.games.bin").display().to_string()
        );
        app.start_make(&[]);
        wait(&mut app);
        assert_eq!(app.make.result.as_ref().unwrap().games_used, 1);
        let _ = fs::remove_dir_all(parent);
    }

    #[test]
    fn remaining_time_is_estimated_from_the_speed_so_far() {
        let seconds = Duration::from_secs;
        assert_eq!(time_left(seconds(10), 0.25), Some(seconds(30)));
        assert_eq!(time_left(seconds(1), 0.5), None);
        assert_eq!(time_left(seconds(10), 0.01), None);
        assert_eq!(time_left(seconds(10), 1.0), None);
        assert_eq!(format_time_left(seconds(29)), "about 30 s left");
        assert_eq!(format_time_left(seconds(299)), "about 5 min left");
        assert_eq!(format_time_left(seconds(7_379)), "about 2 h 03 min left");
    }

    #[test]
    fn dead_worker_releases_the_application() {
        let mut app = PolyglotApp::with_defaults();
        let (tx, _cancel) = app.begin_job(JobKind::Merge, "Merging…");
        app.poll_job();
        assert!(app.job.is_some(), "a silent worker is still running");
        tx.send(JobEvent::Merge(MergeProgress::default())).unwrap();
        // A panicking worker drops its sender without a terminal event.
        drop(tx);
        app.poll_job();
        assert!(app.job.is_none());
        assert!(logged(&app, "internal error"));
    }

    #[test]
    fn finished_worker_is_not_reported_as_dead() {
        let mut app = PolyglotApp::with_defaults();
        let (tx, _cancel) = app.begin_job(JobKind::Make, "Scanning…");
        tx.send(JobEvent::Cancelled).unwrap();
        drop(tx);
        app.poll_job();
        assert!(app.job.is_none());
        assert!(logged(&app, "cancelled") && !logged(&app, "internal error"));
    }
}
