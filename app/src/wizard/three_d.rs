//! 3D Wizard pages: algorithm, channels, trigger and result.

use rx_camera::feature_model::Value;
use rx_camera::genicam_meta::GenicamMeta;

use super::diagrams;
use super::logic::{self, first_existing, ChannelLabels};
use super::{
    combo, copy_selected, index_of, num_field, parse_int, parse_num, save_names, write_alias, Op,
    Page,
};

const CAMERA_MODE: &str = "ThreeDWizard_CameraMode";
const PROFILES: &str = "ThreeDWizard_ProfilesPerFrame";
const DC: [&str; 3] = [
    "ThreeDWizard_EnableDC0",
    "ThreeDWizard_EnableDC1",
    "ThreeDWizard_EnableDC2",
];
const DC1_TRSH_WIDTH: &str = "ThreeDWizard_EnableDC1TrshWidth";
const DC1_WIDTH: &str = "ThreeDWizard_EnableDC1Width";
const DC2_TRSH_SP: &str = "ThreeDWizard_EnableDC2TrshSP";
const SEQUENCER: &str = "ThreeDWizard_SequencerMode";
const PROFILE_TRIGGER: &str = "ThreeDWizard_ProfileTriggerMode";

type Entries = Vec<(String, String)>;

fn subpixel_node(meta: &GenicamMeta) -> Option<&'static str> {
    first_existing(meta, &["ThreeDWizard_NumSubPixel", "ThreeDWizard_NumCOGSP"])
}

fn frame_period(meta: &GenicamMeta) -> Option<&'static str> {
    first_existing(meta, &["FramePeriod", "FramePeriode"])
}

/// Page 1: algorithm, profiles per frame, integration time, subpixel.
#[derive(Default)]
pub struct Algorithm {
    modes: Entries,
    mode: usize,
    profiles: String,
    profiles_range: Option<(f64, f64)>,
    exp_node: String,
    exp_float: bool,
    exposure: String,
    exposure_range: Option<(f64, f64)>,
    sub_node: String,
    subpixel: String,
    sub_range: Option<(f64, f64)>,
}

impl Algorithm {
    pub fn init(meta: &GenicamMeta) -> Vec<Op> {
        let exp = logic::exposure_node(meta, "ThreeDWizard");
        let sub = subpixel_node(meta);
        let mut nodes = vec![CAMERA_MODE.to_string(), PROFILES.to_string()];
        nodes.extend(exp.as_ref().map(|e| e.0.clone()));
        nodes.extend(sub.map(String::from));
        let refs: Vec<&str> = nodes.iter().map(String::as_str).collect();
        let mut names = save_names(meta, &refs);
        // Features this page forces or writes directly (snapshot so Cancel restores them too).
        names.extend(
            ["CameraMode", "FIRMode"]
                .into_iter()
                .chain(frame_period(meta))
                .filter(|n| meta.get(n).is_some())
                .map(String::from),
        );
        vec![
            Op::Sync(names),
            Op::then(move |c| {
                let v = c.v;
                let meta = v.meta;
                let Page::Algorithm(p) = &mut *c.page else {
                    return Vec::new();
                };
                for n in [CAMERA_MODE, PROFILES] {
                    if meta.get(n).is_none() {
                        c.errors.push(format!("{n} is missing"));
                    }
                }
                p.modes = v.entries(CAMERA_MODE);
                p.mode = index_of(&p.modes, v.sym(CAMERA_MODE).as_deref());
                p.profiles = v.num_text(PROFILES);
                p.profiles_range = v.range(PROFILES);
                match &exp {
                    Some((node, float)) => {
                        p.exp_node = node.clone();
                        p.exp_float = *float;
                        p.exposure = v.num_text(node);
                        p.exposure_range = v.range(node);
                    }
                    None => c.errors.push("ThreeDWizard_ExposureTime is missing".into()),
                }
                match sub {
                    Some(s) => {
                        p.sub_node = s.to_string();
                        p.subpixel = v.num_text(s);
                        p.sub_range = v.range(s);
                    }
                    None => c.errors.push("ThreeDWizard_NumSubPixel is missing".into()),
                }
                let refs: Vec<&str> = nodes.iter().map(String::as_str).collect();
                c.save(&refs);
                let fp = frame_period(meta);
                c.save_plain(&["CameraMode"]);
                if let Some(fp) = fp {
                    c.save_plain(&[fp]);
                }

                // Init forces CameraMode: FIRPeak when the FIR filter derives, else COG.
                if meta.get("CameraMode").is_none() {
                    return Vec::new();
                }
                let fir = v
                    .state("FIRMode")
                    .filter(|s| s.available())
                    .and(v.sym("FIRMode"));
                let forced = logic::forced_camera_mode(fir.as_deref());
                vec![Op::quiet("CameraMode", Value::Enum(forced.into()))]
            }),
        ]
    }

    fn mode_sym(&self) -> &str {
        self.modes
            .get(self.mode)
            .map(|e| e.0.as_str())
            .unwrap_or("")
    }

    /// Profiles per frame as typed (the channel page rewrites it).
    pub fn profiles(&self) -> Option<i64> {
        self.profiles.trim().parse().ok()
    }

    pub fn num_subpixel(&self) -> i64 {
        self.subpixel.trim().parse().unwrap_or(0)
    }

    pub fn validate(&self, meta: &GenicamMeta) -> Result<Vec<Op>, String> {
        let mode = self
            .modes
            .get(self.mode)
            .ok_or("No 3D algorithm selected")?;
        let time = parse_num("Sensor integration time", &self.exposure)?;
        let profiles = parse_int("Profiles per Frame", &self.profiles)?;
        let subpixel = parse_int("SubPixel", &self.subpixel)?;

        let mut ops = Vec::new();
        // SensorReadoutTime -> FramePeriod (legacy FramePeriode); errors ignored.
        if let (Some(fp), true) = (frame_period(meta), meta.get("SensorReadoutTime").is_some()) {
            ops.push(Op::Sync(vec!["SensorReadoutTime".into()]));
            ops.push(Op::then(move |c| {
                c.v.int("SensorReadoutTime")
                    .map(|t| Op::quiet(fp, Value::Int(t)))
                    .into_iter()
                    .collect()
            }));
        }
        ops.push(write_alias(meta, CAMERA_MODE, Value::Enum(mode.0.clone())));
        ops.extend(copy_selected(meta, CAMERA_MODE));
        let exp = if self.exp_float {
            Value::Float(time)
        } else {
            Value::Int(time.round() as i64)
        };
        ops.push(write_alias(meta, &self.exp_node, exp));
        // Also needed for the legacy integer node.
        ops.extend(copy_selected(meta, &self.exp_node));
        ops.push(write_alias(meta, PROFILES, Value::Int(profiles)));
        ops.extend(copy_selected(meta, PROFILES));
        ops.push(write_alias(meta, &self.sub_node, Value::Int(subpixel)));
        ops.extend(copy_selected(meta, &self.sub_node));
        Ok(ops)
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        egui::Grid::new("3d_algo")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label("3D Algorithm:");
                combo(ui, "3d_mode", &self.modes, &mut self.mode);
                ui.end_row();
                ui.label("Profiles per Frame:");
                num_field(ui, &mut self.profiles, self.profiles_range);
                ui.end_row();
                ui.label("Sensor integration time in µs:");
                num_field(ui, &mut self.exposure, self.exposure_range);
                ui.end_row();
                ui.label("SubPixel for 3D Algorithm:");
                let on = logic::subpixel_enabled(self.mode_sym());
                ui.add_enabled_ui(on, |ui| num_field(ui, &mut self.subpixel, self.sub_range));
                ui.end_row();
            });
    }
}

/// Page 2: data channels DC0..DC2 and their options.
pub struct Channel {
    algorithm: String,
    labels: ChannelLabels,
    dc: [bool; 3],
    /// DC1 outputs the laser line width (else the left edge).
    dc1_width: bool,
    /// DC2 outputs the ½-pixel line position (else the right edge).
    dc2_sp: bool,
}

impl Default for Channel {
    fn default() -> Self {
        Self {
            algorithm: String::new(),
            labels: logic::channel_labels("", 0),
            dc: [false; 3],
            dc1_width: false,
            dc2_sp: false,
        }
    }
}

impl Channel {
    fn nodes(meta: &GenicamMeta) -> Vec<&'static str> {
        DC.into_iter()
            .chain([DC1_TRSH_WIDTH, DC1_WIDTH, DC2_TRSH_SP])
            .filter(|n| meta.get(n).is_some())
            .collect()
    }

    pub fn init(meta: &GenicamMeta, before: &[Page]) -> Vec<Op> {
        let num_subpixel = before
            .iter()
            .find_map(|p| match p {
                Page::Algorithm(a) => Some(a.num_subpixel()),
                _ => None,
            })
            .unwrap_or(0);
        let nodes = Self::nodes(meta);
        let mut names = vec!["CameraMode".to_string()];
        names.extend(save_names(meta, &nodes));
        vec![
            Op::Sync(names),
            Op::then(move |c| {
                let v = c.v;
                let Page::Channel(p) = &mut *c.page else {
                    return Vec::new();
                };
                let Some(alg) = v.sym("CameraMode") else {
                    c.errors.push("CameraMode not readable".into());
                    return Vec::new();
                };
                p.labels = logic::channel_labels(&alg, num_subpixel);
                for (i, n) in DC.iter().enumerate() {
                    match v.bool(n) {
                        Some(b) => p.dc[i] = b,
                        None => c.errors.push(format!("{n} not readable")),
                    }
                }
                match alg.as_str() {
                    "Threshold" => {
                        p.dc1_width = v.bool(DC1_TRSH_WIDTH).unwrap_or(false);
                        p.dc2_sp = v.bool(DC2_TRSH_SP).unwrap_or(false);
                    }
                    "CenterOfGravity" => p.dc1_width = v.bool(DC1_WIDTH).unwrap_or(false),
                    _ => {}
                }
                p.algorithm = alg;
                c.save(&nodes);
                Vec::new()
            }),
        ]
    }

    pub fn validate(&self, meta: &GenicamMeta, all: &[Page]) -> Result<Vec<Op>, String> {
        if !self.dc.iter().any(|&b| b) {
            return Err(logic::NO_CHANNEL_MESSAGE.into());
        }
        // All on first (the camera needs one channel at any time), then switch off and copy
        // the selected features per channel.
        let mut ops: Vec<Op> = DC
            .iter()
            .map(|n| write_alias(meta, n, Value::Bool(true)))
            .collect();
        for (i, n) in DC.iter().enumerate() {
            if !self.dc[i] {
                ops.push(write_alias(meta, n, Value::Bool(false)));
            }
            ops.extend(copy_selected(meta, n));
        }
        match self.algorithm.as_str() {
            "Threshold" => {
                ops.push(write_alias(
                    meta,
                    DC1_TRSH_WIDTH,
                    Value::Bool(self.dc1_width),
                ));
                ops.extend(copy_selected(meta, DC1_TRSH_WIDTH));
                ops.push(write_alias(meta, DC2_TRSH_SP, Value::Bool(self.dc2_sp)));
                ops.extend(copy_selected(meta, DC2_TRSH_SP));
            }
            "CenterOfGravity" => {
                ops.push(write_alias(meta, DC1_WIDTH, Value::Bool(self.dc1_width)));
                ops.extend(copy_selected(meta, DC1_WIDTH));
            }
            _ => {}
        }
        // Rewrite ProfilesPerFrame (channel changes alter its range).
        let profiles = all.iter().find_map(|p| match p {
            Page::Algorithm(a) => a.profiles(),
            _ => None,
        });
        if let Some(n) = profiles {
            ops.push(write_alias(meta, PROFILES, Value::Int(n)));
        }
        Ok(ops)
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let l = &self.labels;
        ui.add_enabled(l.dc0_enabled, egui::Checkbox::new(&mut self.dc[0], &l.dc0));
        ui.add_space(6.0);
        ui.add_enabled(l.dc1_enabled, egui::Checkbox::new(&mut self.dc[1], &l.dc1));
        ui.indent("dc1_opt", |ui| {
            ui.add_enabled_ui(l.dc1_option_enabled, |ui| {
                ui.radio_value(&mut self.dc1_width, false, logic::DC1_OPTION_LEFT);
                ui.radio_value(&mut self.dc1_width, true, logic::DC1_OPTION_WIDTH);
            });
        });
        ui.add_space(6.0);
        ui.checkbox(&mut self.dc[2], &l.dc2);
        ui.indent("dc2_opt", |ui| {
            ui.add_enabled_ui(l.dc2_option_enabled, |ui| {
                ui.radio_value(&mut self.dc2_sp, false, logic::DC2_OPTION_RIGHT);
                ui.radio_value(&mut self.dc2_sp, true, logic::DC2_OPTION_SP);
            });
        });
    }
}

/// Page 3: frame trigger (sequencer) and profile trigger, with diagrams.
#[derive(Default)]
pub struct Trigger {
    sequencers: Entries,
    sequencer: usize,
    triggers: Entries,
    trigger: usize,
}

impl Trigger {
    pub fn init(meta: &GenicamMeta) -> Vec<Op> {
        let mut names = save_names(meta, &[SEQUENCER, PROFILE_TRIGGER]);
        if meta.get("TriggerDivider").is_some() {
            names.push("TriggerDivider".into());
        }
        vec![
            Op::Sync(names),
            Op::then(|c| {
                let v = c.v;
                let Page::Trigger(p) = &mut *c.page else {
                    return Vec::new();
                };
                for n in [SEQUENCER, PROFILE_TRIGGER] {
                    if v.meta.get(n).is_none() {
                        c.errors.push(format!("{n} is missing"));
                    }
                }
                p.sequencers = v.entries(SEQUENCER);
                p.sequencer = index_of(&p.sequencers, v.sym(SEQUENCER).as_deref());
                p.triggers = v.entries(PROFILE_TRIGGER);
                p.trigger = index_of(&p.triggers, v.sym(PROFILE_TRIGGER).as_deref());
                c.save(&[SEQUENCER, PROFILE_TRIGGER]);
                c.save_plain(&["TriggerDivider"]);
                Vec::new()
            }),
        ]
    }

    fn syms(&self) -> (&str, &str) {
        let s = self.sequencers.get(self.sequencer).map(|e| e.0.as_str());
        let t = self.triggers.get(self.trigger).map(|e| e.0.as_str());
        (s.unwrap_or(""), t.unwrap_or(""))
    }

    pub fn validate(&self, meta: &GenicamMeta) -> Result<Vec<Op>, String> {
        let (seq, trig) = self.syms();
        if seq.is_empty() || trig.is_empty() {
            return Err("No trigger mode selected".into());
        }
        // Reject before anything is written.
        if logic::in1_in1(seq, trig) {
            return Err(logic::IN1_IN1_MESSAGE.into());
        }
        let mut ops = Vec::new();
        if meta.get("TriggerDivider").is_some() {
            ops.push(Op::quiet("TriggerDivider", Value::Int(20)));
        }
        ops.push(write_alias(meta, SEQUENCER, Value::Enum(seq.into())));
        ops.extend(copy_selected(meta, SEQUENCER));
        ops.push(write_alias(meta, PROFILE_TRIGGER, Value::Enum(trig.into())));
        ops.extend(copy_selected(meta, PROFILE_TRIGGER));
        Ok(ops)
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, diagrams: &mut diagrams::Cache) {
        ui.horizontal(|ui| {
            ui.label("Frame Trigger:");
            combo(ui, "3d_seq", &self.sequencers, &mut self.sequencer);
        });
        let (seq, _) = self.syms();
        diagrams.show(ui, logic::sequencer_diagram(seq), 150.0);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label("Profile Trigger:");
            combo(ui, "3d_trig", &self.triggers, &mut self.trigger);
        });
        let (_, trig) = self.syms();
        diagrams.show(ui, logic::trigger_diagram(trig), 150.0);
    }
}

#[cfg(test)]
impl Channel {
    pub fn labels_for_test(&self) -> &ChannelLabels {
        &self.labels
    }

    pub fn set_dc_for_test(&mut self, dc: [bool; 3]) {
        self.dc = dc;
    }
}

#[cfg(test)]
impl Trigger {
    pub fn set_for_test(&mut self, sequencer: usize, trigger: usize) {
        self.sequencer = sequencer;
        self.trigger = trigger;
    }
}

/// Page 4: read-only summary.
#[derive(Default)]
pub struct Summary {
    rows: Vec<(String, String)>,
}

impl Summary {
    /// Features shown, each with its legacy fallbacks.
    const FEATURES: &'static [&'static [&'static str]] = &[
        &["ProfilesPerFrame"],
        &["CameraMode"],
        &["ExposureTime", "ExposureTimeAbs"],
        &["NumSubPixel", "NumCOGSP"],
        &["EnableDC0"],
        &["EnableDC1"],
        &["EnableDC2"],
        &["EnableDC1TrshWidth"],
        &["EnableDC1Option", "EnableDC1Width"],
        &["EnableDC2TrshSP"],
        &["SequencerMode"],
        &["ProfileTriggerMode"],
        &["ShortIntegrationMode"],
        &["ShortIntegrationRows"],
    ];

    fn names(meta: &GenicamMeta) -> Vec<String> {
        Self::FEATURES
            .iter()
            .filter_map(|alts| first_existing(meta, alts))
            .map(String::from)
            .collect()
    }

    pub fn init(meta: &GenicamMeta) -> Vec<Op> {
        let names = Self::names(meta);
        vec![
            Op::Sync(names.clone()),
            Op::then(move |c| {
                let v = c.v;
                if let Page::Summary(p) = &mut *c.page {
                    p.rows = names
                        .iter()
                        .map(|n| {
                            let label = v.meta.get(n).map(|m| m.display()).unwrap_or(n);
                            (format!("{label}:"), v.text(n))
                        })
                        .collect();
                }
                Vec::new()
            }),
        ]
    }

    pub fn ui(&mut self, ui: &mut egui::Ui, _meta: &GenicamMeta) {
        egui::Grid::new("3d_summary")
            .num_columns(2)
            .spacing([16.0, 4.0])
            .striped(true)
            .show(ui, |ui| {
                for (l, v) in &self.rows {
                    ui.label(l);
                    ui.label(v);
                    ui.end_row();
                }
            });
    }
}
