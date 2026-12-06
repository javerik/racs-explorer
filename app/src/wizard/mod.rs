//! Image Wizard and 3D Wizard (F-801..F-803).
//!
//! The GUI thread never waits for the camera: every camera access goes through [`FeatureRequest`]s
//! that the app forwards to the CameraWorker in order, and values come back a frame or more later.
//! Each page action (init, validate, cancel-restore) is therefore a small script of [`Op`]s run by
//! [`Wizard::show`] across frames:
//! - `Write` sends a write;
//! - `Sync(names)` reads features and waits for the reply (a barrier: the worker handles commands
//!   in order, so the reply also means every earlier write was processed);
//! - `Then(f)` runs `f` on the freshly read values and may queue further ops.
//!
//! Replies are recognised through [`Wizard::note_states`] / [`Wizard::note_written`], which the
//! app should call for every `Event::States` / `Event::Written` while a wizard is open. Without
//! them the wizard falls back to the shared `states` map after a short delay and to changes of
//! `last_write_error` (good enough for single reads, not for the per-AOI reads of the Image
//! Wizard result page).
//!
//! The wizard nodes (`ImageWizard_*`, `ThreeDWizard_*`) are selectors with a `pAlias`: the page
//! writes the user's value to the alias, then copies each selected feature's value to *its* alias
//! (`writeSelectedProperties`). Page init snapshots the aliases (`saveProperties`); Cancel writes
//! the snapshot back.

// The Wizards menu is wired by app.rs in a follow-up; until then nothing outside the tests uses
// this module.
#![allow(dead_code)]

pub(crate) mod diagrams;
mod image;
mod logic;
mod three_d;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rx_camera::feature_model::{format_g6, format_value, FeatureState, Value};
use rx_camera::genicam_meta::GenicamMeta;

use crate::features::FeatureRequest;
use logic::Snapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WizardKind {
    Image,
    ThreeD,
}

impl WizardKind {
    fn category(self) -> &'static str {
        match self {
            Self::Image => "ImageWizard",
            Self::ThreeD => "ThreeDWizard",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Image => "Image Wizard",
            Self::ThreeD => "3D Wizard",
        }
    }
}

/// Available when the camera has the category `ImageWizard` / `ThreeDWizard`.
pub fn available(meta: &GenicamMeta, kind: WizardKind) -> bool {
    meta.get(kind.category())
        .is_some_and(|n| n.kind == "Category")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WizardOutcome {
    Running,
    Finished,
    Cancelled,
}

/// One step of a page script.
pub(crate) enum Op {
    /// Write a value. `quiet`: a failure does not stop the page (the app still reports it through
    /// its write-error dialog).
    Write {
        name: String,
        value: Value,
        quiet: bool,
    },
    /// Read these features and wait for the values.
    Sync(Vec<String>),
    /// Continue with the values read so far.
    Then(Thunk),
}

pub(crate) type Thunk = Box<dyn FnOnce(&mut Ctx<'_>) -> Vec<Op>>;

impl Op {
    pub fn write(name: impl Into<String>, value: Value) -> Self {
        Self::Write {
            name: name.into(),
            value,
            quiet: false,
        }
    }

    pub fn quiet(name: impl Into<String>, value: Value) -> Self {
        Self::Write {
            name: name.into(),
            value,
            quiet: true,
        }
    }

    pub fn then(f: impl FnOnce(&mut Ctx<'_>) -> Vec<Op> + 'static) -> Self {
        Self::Then(Box::new(f))
    }
}

/// What a `Then` step sees.
pub(crate) struct Ctx<'a> {
    pub v: Values<'a>,
    pub snapshot: &'a mut Snapshot,
    /// The page the running script belongs to.
    pub page: &'a mut Page,
    /// Validation failures and write errors so far; non-empty keeps the wizard on the page.
    pub errors: &'a mut Vec<String>,
}

impl Ctx<'_> {
    /// Snapshot the `saveProperties` targets of these wizard nodes (values must have been read,
    /// see [`save_names`]).
    pub fn save(&mut self, nodes: &[&str]) {
        for node in nodes {
            for t in logic::save_targets(self.v.meta, node) {
                if let Some(val) = self.v.value(&t) {
                    self.snapshot.push_value(&t, val);
                }
            }
        }
    }

    /// Snapshot plain features (RW only).
    pub fn save_plain(&mut self, names: &[&str]) {
        for n in names {
            if self.v.meta.get(n).is_some() && self.v.meta.access_mode(n) == "RW" {
                if let Some(val) = self.v.value(n) {
                    self.snapshot.push_value(n, val);
                }
            }
        }
    }
}

/// Values read by this wizard (latest reply wins) plus the metadata.
#[derive(Clone, Copy)]
pub(crate) struct Values<'a> {
    pub meta: &'a GenicamMeta,
    pub fresh: &'a HashMap<String, FeatureState>,
}

impl Values<'_> {
    pub fn state(&self, name: &str) -> Option<&FeatureState> {
        self.fresh.get(name)
    }

    /// A readable value (not `Value::None`).
    pub fn value(&self, name: &str) -> Option<Value> {
        self.fresh
            .get(name)
            .map(|s| s.value.clone())
            .filter(|v| !matches!(v, Value::None))
    }

    pub fn int(&self, name: &str) -> Option<i64> {
        match self.value(name)? {
            Value::Int(i) => Some(i),
            Value::Float(f) => Some(f as i64),
            _ => None,
        }
    }

    pub fn num(&self, name: &str) -> Option<f64> {
        match self.value(name)? {
            Value::Int(i) => Some(i as f64),
            Value::Float(f) => Some(f),
            _ => None,
        }
    }

    pub fn bool(&self, name: &str) -> Option<bool> {
        match self.value(name)? {
            Value::Bool(b) => Some(b),
            Value::Int(i) => Some(i != 0),
            _ => None,
        }
    }

    pub fn sym(&self, name: &str) -> Option<String> {
        match self.value(name)? {
            Value::Enum(s) | Value::Str(s) => Some(s),
            _ => None,
        }
    }

    /// Available entries of an enumeration as (symbolic, display name).
    pub fn entries(&self, name: &str) -> Vec<(String, String)> {
        enum_entries(self.meta, name, self.fresh.get(name))
    }

    /// Integer / float range from the feature info.
    pub fn range(&self, name: &str) -> Option<(f64, f64)> {
        let info = self.fresh.get(name)?.info.as_ref()?;
        Some((as_f64(info.min.as_ref()?)?, as_f64(info.max.as_ref()?)?))
    }

    /// Value formatted like the feature tree (display names, units).
    pub fn text(&self, name: &str) -> String {
        match self.fresh.get(name) {
            Some(s) => format_value(self.meta, name, &s.value),
            None => "-".to_string(),
        }
    }

    /// Plain number text (`QString::number`).
    pub fn num_text(&self, name: &str) -> String {
        match self.value(name) {
            Some(Value::Int(i)) => i.to_string(),
            Some(Value::Float(f)) => format_g6(f),
            _ => String::new(),
        }
    }
}

fn as_f64(v: &rx_camera::aravis_port::genicam::Value) -> Option<f64> {
    use rx_camera::aravis_port::genicam::Value as V;
    match v {
        V::Int(i) => Some(*i as f64),
        V::Float(f) => Some(*f),
        #[allow(unreachable_patterns)]
        _ => None,
    }
}

/// Entries of an enumeration as (symbolic, display), without those the device marks unavailable.
pub(crate) fn enum_entries(
    meta: &GenicamMeta,
    name: &str,
    state: Option<&FeatureState>,
) -> Vec<(String, String)> {
    let Some(n) = meta.get(name) else {
        return Vec::new();
    };
    let avail = state
        .and_then(|s| s.info.as_ref())
        .and_then(|i| i.entries.as_ref());
    n.entries
        .iter()
        .filter(|e| avail.is_none_or(|a| a.iter().any(|x| x.name == e.name && x.available)))
        .map(|e| (e.name.clone(), e.display().to_string()))
        .collect()
}

/// Names to read before [`Ctx::save`] can snapshot these wizard nodes: the nodes themselves,
/// their aliases and their save targets.
pub(crate) fn save_names(meta: &GenicamMeta, nodes: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for node in nodes {
        if meta.get(node).is_none() {
            continue;
        }
        out.push(node.to_string());
        out.push(logic::alias_target(meta, node));
        out.extend(logic::save_targets(meta, node));
    }
    dedup(out)
}

pub(crate) fn dedup(names: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    names
        .into_iter()
        .filter(|n| seen.insert(n.clone()))
        .collect()
}

/// Write `value` to the alias of wizard node `node` (fails the page on error).
pub(crate) fn write_alias(meta: &GenicamMeta, node: &str, value: Value) -> Op {
    Op::write(logic::alias_target(meta, node), value)
}

/// `writeSelectedProperties(node)`: read the selected features, write each to its alias.
pub(crate) fn copy_selected(meta: &GenicamMeta, node: &str) -> Vec<Op> {
    let pairs = logic::selected_copies(meta, node);
    if pairs.is_empty() {
        return Vec::new();
    }
    let sources = pairs.iter().map(|(s, _)| s.clone()).collect();
    vec![
        Op::Sync(sources),
        Op::then(move |c| {
            // Only copy when all writes worked. The Sync above is a barrier, so errors of all
            // earlier writes are known here.
            if !c.errors.is_empty() {
                return Vec::new();
            }
            pairs
                .into_iter()
                .filter_map(|(s, t)| c.v.value(&s).map(|v| Op::quiet(t, v)))
                .collect()
        }),
    ]
}

/// The pages of both wizards.
pub(crate) enum Page {
    ImageParameter(image::Parameter),
    ImageResult(image::ResultPage),
    Algorithm(three_d::Algorithm),
    Channel(three_d::Channel),
    Trigger(three_d::Trigger),
    Summary(three_d::Summary),
}

impl Page {
    fn titles(&self) -> (&'static str, &'static str) {
        match self {
            Self::ImageParameter(_) => ("Image Configuration", "Image Parameters"),
            Self::ImageResult(_) => (
                "Result",
                "These are the usual settings for the image-mode. The AOI can also be set in the \
                 image-view.",
            ),
            Self::Algorithm(_) => ("3D Mode", "Algorithm"),
            Self::Channel(_) => ("3D Mode", "Output Channels"),
            Self::Trigger(_) => ("3D Mode", "Trigger Modes"),
            Self::Summary(_) => ("Resultpage", "Result"),
        }
    }

    /// Script run when the page is entered (forward).
    fn init(&self, meta: &GenicamMeta, before: &[Page]) -> Vec<Op> {
        match self {
            Self::ImageParameter(_) => image::Parameter::init(meta),
            Self::ImageResult(_) => image::ResultPage::init(meta),
            Self::Algorithm(_) => three_d::Algorithm::init(meta),
            Self::Channel(_) => three_d::Channel::init(meta, before),
            Self::Trigger(_) => three_d::Trigger::init(meta),
            Self::Summary(_) => three_d::Summary::init(meta),
        }
    }

    /// Script run on Next / Finish; `Err` = validation message, nothing written.
    fn validate(&self, meta: &GenicamMeta, all: &[Page]) -> Result<Vec<Op>, String> {
        match self {
            Self::ImageParameter(p) => p.validate(meta),
            Self::ImageResult(p) => p.validate(meta),
            Self::Algorithm(p) => p.validate(meta),
            Self::Channel(p) => p.validate(meta, all),
            Self::Trigger(p) => p.validate(meta),
            Self::Summary(_) => Ok(Vec::new()),
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, meta: &GenicamMeta, diagrams: &mut diagrams::Cache) {
        match self {
            Self::ImageParameter(p) => p.ui(ui),
            Self::ImageResult(p) => p.ui(ui),
            Self::Algorithm(p) => p.ui(ui),
            Self::Channel(p) => p.ui(ui),
            Self::Trigger(p) => p.ui(ui, diagrams),
            Self::Summary(p) => p.ui(ui, meta),
        }
    }
}

/// Why a script runs, i.e. what happens when it completes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Purpose {
    Init(usize),
    /// Validate the current page, then go to page `.0`.
    Next(usize),
    Finish,
    Restore,
}

struct Run {
    purpose: Purpose,
    ops: VecDeque<Op>,
    wait: Option<Wait>,
    errors: Vec<String>,
    quiet: HashSet<String>,
    written: Vec<String>,
    barrier_queued: bool,
    /// `last_write_error` when the run started (fallback error detection).
    error_baseline: Option<(String, String)>,
}

struct Wait {
    names: Vec<String>,
    since: Instant,
}

/// Fallback (no `note_states`): use the shared states map this long after a read request.
const FALLBACK_DELAY: Duration = Duration::from_millis(400);
/// A read that is not answered within this time fails the script.
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);

pub struct Wizard {
    kind: WizardKind,
    meta: Arc<GenicamMeta>,
    pages: Vec<Page>,
    current: usize,
    /// Page has finished its init script.
    loaded: Vec<bool>,
    /// Init succeeded.
    complete: Vec<bool>,
    snapshot: Snapshot,
    fresh: HashMap<String, FeatureState>,
    run: Option<Run>,
    started: bool,
    reply: Option<Vec<(String, FeatureState)>>,
    states_noted: bool,
    writes_noted: bool,
    message: Option<String>,
    diagrams: diagrams::Cache,
    outcome: WizardOutcome,
}

impl Wizard {
    pub fn new(kind: WizardKind, meta: Arc<GenicamMeta>) -> Self {
        let pages = match kind {
            WizardKind::Image => vec![
                Page::ImageParameter(Default::default()),
                Page::ImageResult(Default::default()),
            ],
            WizardKind::ThreeD => vec![
                Page::Algorithm(Default::default()),
                Page::Channel(Default::default()),
                Page::Trigger(Default::default()),
                Page::Summary(Default::default()),
            ],
        };
        let n = pages.len();
        Self {
            kind,
            meta,
            pages,
            current: 0,
            loaded: vec![false; n],
            complete: vec![false; n],
            snapshot: Snapshot::default(),
            fresh: HashMap::new(),
            run: None,
            started: false,
            reply: None,
            states_noted: false,
            writes_noted: false,
            message: None,
            diagrams: diagrams::Cache::default(),
            outcome: WizardOutcome::Running,
        }
    }

    pub fn kind(&self) -> WizardKind {
        self.kind
    }

    /// Feed every `Event::States` reply while the wizard is open (before or after applying it to
    /// the feature panel).
    pub fn note_states(&mut self, states: &[(String, FeatureState)]) {
        self.states_noted = true;
        let Some(wait) = self.run.as_ref().and_then(|r| r.wait.as_ref()) else {
            return;
        };
        if states.len() == wait.names.len()
            && states.iter().zip(&wait.names).all(|((n, _), w)| n == w)
        {
            self.reply = Some(states.to_vec());
        }
    }

    /// Feed every `Event::Written` while the wizard is open.
    pub fn note_written(&mut self, name: &str, result: &Result<(), String>) {
        self.writes_noted = true;
        if let (Some(run), Err(e)) = (self.run.as_mut(), result) {
            if !run.quiet.contains(name) {
                run.errors.push(format!("{name}: {e}"));
            }
        }
    }

    /// Modal window. Reads values from `states` (kept fresh by the app from Event::States);
    /// pushes reads/writes into `requests`, which the app sends to the worker in order.
    /// `last_write_error` is the most recent failed write (name, message) so a page can stay on
    /// validation failure.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        states: &HashMap<String, FeatureState>,
        requests: &mut Vec<FeatureRequest>,
        last_write_error: Option<&(String, String)>,
    ) -> WizardOutcome {
        if self.outcome != WizardOutcome::Running {
            return self.outcome;
        }
        if !self.started {
            self.started = true;
            self.start_init(0, last_write_error);
        }
        self.pump(states, requests, last_write_error);
        if self.run.is_some() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        if self.outcome != WizardOutcome::Running {
            return self.outcome;
        }

        let mut action = None;
        let modal = egui::Modal::new(egui::Id::unique(("wizard", self.kind.category())));
        modal.show(ctx, |ui| {
            ui.set_width(560.0);
            action = self.window_ui(ui);
        });
        if let Some(a) = action {
            self.act(a, last_write_error);
            self.pump(states, requests, last_write_error);
        }
        self.outcome
    }

    fn window_ui(&mut self, ui: &mut egui::Ui) -> Option<Action> {
        let (title, subtitle) = self.pages[self.current].titles();
        ui.label(egui::RichText::new(self.kind.title()).weak());
        ui.heading(title);
        ui.label(subtitle);
        ui.separator();

        let busy = self.run.is_some();
        let loaded = self.loaded[self.current];
        egui::ScrollArea::vertical()
            .max_height(ui.ctx().content_rect().height() * 0.7)
            .show(ui, |ui| {
                if loaded {
                    ui.add_enabled_ui(!busy, |ui| {
                        self.pages[self.current].ui(ui, &self.meta, &mut self.diagrams);
                    });
                } else {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Reading camera values…");
                    });
                }
            });

        if let Some(m) = &self.message {
            ui.separator();
            ui.colored_label(ui.visuals().error_fg_color, m);
        }
        ui.separator();

        let mut action = None;
        ui.horizontal(|ui| {
            if busy {
                ui.spinner();
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Cancel").clicked() {
                    action = Some(Action::Cancel);
                }
                let last = self.current + 1 == self.pages.len();
                let ready = !busy && loaded && self.complete[self.current];
                if last {
                    if ui.add_enabled(ready, egui::Button::new("Finish")).clicked() {
                        action = Some(Action::Finish);
                    }
                } else if ui.add_enabled(ready, egui::Button::new("Next >")).clicked() {
                    action = Some(Action::Next);
                }
                if ui
                    .add_enabled(!busy && self.current > 0, egui::Button::new("< Back"))
                    .clicked()
                {
                    action = Some(Action::Back);
                }
            });
        });
        action
    }

    fn act(&mut self, a: Action, last_write_error: Option<&(String, String)>) {
        match a {
            Action::Back => {
                // QWizard: Back neither validates nor undoes; the form keeps its state.
                self.message = None;
                self.current -= 1;
            }
            Action::Next | Action::Finish => {
                self.message = None;
                let purpose = if a == Action::Next {
                    Purpose::Next(self.current + 1)
                } else {
                    Purpose::Finish
                };
                match self.pages[self.current].validate(&self.meta, &self.pages) {
                    Ok(ops) => self.start(purpose, ops, last_write_error),
                    Err(m) => self.message = Some(m),
                }
            }
            Action::Cancel => {
                // Abort whatever runs and write the snapshot back.
                let ops = self
                    .snapshot
                    .restore_plan()
                    .into_iter()
                    .map(|(n, v)| Op::quiet(n, v))
                    .collect();
                self.start(Purpose::Restore, ops, last_write_error);
            }
        }
    }

    fn start_init(&mut self, page: usize, last_write_error: Option<&(String, String)>) {
        self.loaded[page] = false;
        self.complete[page] = false;
        let ops = self.pages[page].init(&self.meta, &self.pages[..page]);
        self.start(Purpose::Init(page), ops, last_write_error);
    }

    fn start(
        &mut self,
        purpose: Purpose,
        ops: Vec<Op>,
        last_write_error: Option<&(String, String)>,
    ) {
        self.reply = None;
        self.run = Some(Run {
            purpose,
            ops: ops.into(),
            wait: None,
            errors: Vec::new(),
            quiet: HashSet::new(),
            written: Vec::new(),
            barrier_queued: false,
            error_baseline: last_write_error.cloned(),
        });
    }

    /// Advance the running script as far as possible without waiting.
    fn pump(
        &mut self,
        states: &HashMap<String, FeatureState>,
        requests: &mut Vec<FeatureRequest>,
        last_write_error: Option<&(String, String)>,
    ) {
        loop {
            let Some(run) = self.run.as_mut() else {
                return;
            };
            if !self.writes_noted {
                if let Some(e) = last_write_error {
                    if run.error_baseline.as_ref() != Some(e) {
                        run.error_baseline = Some(e.clone());
                        if !run.quiet.contains(&e.0) {
                            run.errors.push(format!("{}: {}", e.0, e.1));
                        }
                    }
                }
            }
            if let Some(wait) = &run.wait {
                let reply = self.reply.take().or_else(|| {
                    (!self.states_noted
                        && wait.since.elapsed() >= FALLBACK_DELAY
                        && wait.names.iter().all(|n| states.contains_key(n)))
                    .then(|| {
                        wait.names
                            .iter()
                            .map(|n| (n.clone(), states[n].clone()))
                            .collect()
                    })
                });
                match reply {
                    Some(r) => {
                        self.fresh.extend(r);
                        run.wait = None;
                    }
                    None if wait.since.elapsed() > REPLY_TIMEOUT => {
                        run.errors
                            .push("The camera did not answer in time.".to_string());
                        run.ops.clear();
                        run.wait = None;
                        run.barrier_queued = true;
                    }
                    None => return,
                }
            }
            match run.ops.pop_front() {
                Some(Op::Write { name, value, quiet }) => {
                    if quiet {
                        run.quiet.insert(name.clone());
                    }
                    run.written.push(name.clone());
                    requests.push(FeatureRequest::Write(name, value));
                }
                Some(Op::Sync(names)) => {
                    let names = dedup(names);
                    if !names.is_empty() {
                        requests.push(FeatureRequest::Read(names.clone(), true));
                        run.wait = Some(Wait {
                            names,
                            since: Instant::now(),
                        });
                    }
                }
                Some(Op::Then(f)) => {
                    let page = match run.purpose {
                        Purpose::Init(p) => p,
                        _ => self.current,
                    };
                    let mut ctx = Ctx {
                        v: Values {
                            meta: &self.meta,
                            fresh: &self.fresh,
                        },
                        snapshot: &mut self.snapshot,
                        page: &mut self.pages[page],
                        errors: &mut run.errors,
                    };
                    let more = f(&mut ctx);
                    for op in more.into_iter().rev() {
                        run.ops.push_front(op);
                    }
                }
                None => {
                    // Barrier: read back what was written so every write is acknowledged (and
                    // its error seen) before the script counts as done.
                    if !run.barrier_queued && !run.written.is_empty() {
                        run.barrier_queued = true;
                        let names = std::mem::take(&mut run.written);
                        run.ops.push_back(Op::Sync(names));
                        continue;
                    }
                    let run = self.run.take().expect("checked above");
                    self.complete_run(run, last_write_error);
                }
            }
        }
    }

    fn complete_run(&mut self, run: Run, last_write_error: Option<&(String, String)>) {
        let ok = run.errors.is_empty();
        if !ok && run.purpose != Purpose::Restore {
            self.message = Some(run.errors.join("\n"));
        }
        match run.purpose {
            Purpose::Init(p) => {
                self.loaded[p] = true;
                self.complete[p] = ok;
            }
            Purpose::Next(p) if ok => {
                self.current = p;
                self.start_init(p, last_write_error);
            }
            Purpose::Finish if ok => self.outcome = WizardOutcome::Finished,
            Purpose::Restore => self.outcome = WizardOutcome::Cancelled,
            Purpose::Next(_) | Purpose::Finish => {}
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    Back,
    Next,
    Finish,
    Cancel,
}

/// Parse a number typed into a wizard field.
pub(crate) fn parse_num(label: &str, text: &str) -> Result<f64, String> {
    text.trim()
        .parse::<f64>()
        .map_err(|_| format!("{label}: \"{}\" is not a number", text.trim()))
}

pub(crate) fn parse_int(label: &str, text: &str) -> Result<i64, String> {
    text.trim()
        .parse::<i64>()
        .map_err(|_| format!("{label}: \"{}\" is not an integer", text.trim()))
}

/// Combo box over (symbolic, display) entries; returns true when changed.
pub(crate) fn combo(
    ui: &mut egui::Ui,
    id: &str,
    entries: &[(String, String)],
    sel: &mut usize,
) -> bool {
    let before = *sel;
    let text = entries.get(*sel).map(|e| e.1.as_str()).unwrap_or("-");
    egui::ComboBox::from_id_salt(id)
        .selected_text(text)
        .width(220.0)
        .show_ui(ui, |ui| {
            for (i, (_, d)) in entries.iter().enumerate() {
                ui.selectable_value(sel, i, d);
            }
        });
    before != *sel
}

/// Index of `sym` in `entries` (0 when absent).
pub(crate) fn index_of(entries: &[(String, String)], sym: Option<&str>) -> usize {
    sym.and_then(|s| entries.iter().position(|e| e.0 == s))
        .unwrap_or(0)
}

/// Text field with a hint showing the valid range.
pub(crate) fn num_field(ui: &mut egui::Ui, text: &mut String, range: Option<(f64, f64)>) {
    let r = ui.add(egui::TextEdit::singleline(text).desired_width(120.0));
    if let Some((lo, hi)) = range {
        r.on_hover_text(format!("{lo} … {hi}"));
    }
}

#[cfg(test)]
mod tests;
