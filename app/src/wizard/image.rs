//! Image Wizard pages: parameters and result.

use rx_camera::feature_model::Value;
use rx_camera::genicam_meta::GenicamMeta;

use super::logic::{self, alias_target, first_existing};
use super::{
    combo, copy_selected, index_of, num_field, parse_int, parse_num, save_names, write_alias, Op,
    Page,
};

const PIXEL_FORMAT: &str = "ImageWizard_PixelFormat";
const FRAME_PERIOD: &str = "ImageWizard_FramePeriod";
const FIR: &str = "ImageWizard_FIR";
const FIR_MODE: &str = "ImageWizard_FIRMode";
const FIR_COEF: &str = "ImageWizard_FIRCoef";
const FIR_GAIN: &str = "ImageWizard_FIRGain";
/// Features P1's validate forces (FreeRun, FramePeriode = 40000).
const FORCED: [&str; 3] = ["ProfileTriggerMode", "SequencerMode", "FramePeriode"];

type Entries = Vec<(String, String)>;

/// P1: image format, integration time, FIR filter.
#[derive(Default)]
pub struct Parameter {
    formats: Entries,
    format: usize,
    exp_node: String,
    exp_float: bool,
    exposure: String,
    exposure_range: Option<(f64, f64)>,
    fir_support: bool,
    fir: bool,
    fir_modes: Entries,
    fir_mode: usize,
    fir_coefs: Entries,
    /// Entries offered for the current FIR mode (prefix of `fir_coefs`).
    fir_coef_count: usize,
    fir_coef: usize,
    fir_gain: String,
    gain_range: Option<(f64, f64)>,
}

impl Parameter {
    fn nodes(meta: &GenicamMeta) -> Vec<String> {
        let mut nodes = vec![PIXEL_FORMAT.to_string()];
        if let Some((e, _)) = logic::exposure_node(meta, "ImageWizard") {
            nodes.push(e);
        }
        if meta.get(FRAME_PERIOD).is_some() {
            nodes.push(FRAME_PERIOD.into());
        }
        if meta.get(FIR).is_some() {
            nodes.extend([FIR, FIR_MODE, FIR_COEF, FIR_GAIN].map(String::from));
        }
        nodes
    }

    pub fn init(meta: &GenicamMeta) -> Vec<Op> {
        let nodes = Self::nodes(meta);
        let refs: Vec<&str> = nodes.iter().map(String::as_str).collect();
        let exp = logic::exposure_node(meta, "ImageWizard");
        let mut names = save_names(meta, &refs);
        names.extend(
            FORCED
                .iter()
                .filter(|n| meta.get(n).is_some())
                .map(|n| n.to_string()),
        );
        vec![
            Op::Sync(names),
            Op::then(move |c| {
                let v = c.v;
                let Page::ImageParameter(p) = &mut *c.page else {
                    return Vec::new();
                };
                if v.meta.get(PIXEL_FORMAT).is_none() {
                    c.errors.push(format!("{PIXEL_FORMAT} is missing"));
                }
                p.formats = v.entries(PIXEL_FORMAT);
                p.format = index_of(&p.formats, v.sym(PIXEL_FORMAT).as_deref());
                match &exp {
                    Some((node, float)) => {
                        let target = alias_target(v.meta, node);
                        p.exp_node = node.clone();
                        p.exp_float = *float;
                        p.exposure = if v.value(&target).is_some() {
                            v.num_text(&target)
                        } else {
                            "---".into()
                        };
                        p.exposure_range = v.range(&target).or_else(|| v.range(node));
                    }
                    None => c.errors.push("ImageWizard_ExposureTime is missing".into()),
                }
                p.fir_support = v.meta.get(FIR).is_some();
                p.fir = p.fir_support && v.bool(FIR).unwrap_or(false);
                p.fir_modes = v.entries(FIR_MODE);
                p.fir_mode = index_of(&p.fir_modes, v.sym(FIR_MODE).as_deref());
                p.fir_coefs = v.entries(FIR_COEF);
                p.fir_gain = v.num_text(FIR_GAIN);
                p.gain_range = v.range(FIR_GAIN);
                let current = v.sym(FIR_COEF);
                p.apply_fir_mode(current.as_deref());
                c.save(&nodes.iter().map(String::as_str).collect::<Vec<_>>());
                // Validate overwrites them: restore on Cancel too.
                c.save_plain(&FORCED);
                Vec::new()
            }),
        ]
    }

    /// `comboBoxFIRModeChanged`: recompute the coefficient choices.
    fn apply_fir_mode(&mut self, current: Option<&str>) {
        let mode = self
            .fir_modes
            .get(self.fir_mode)
            .map(|e| e.0.as_str())
            .unwrap_or("");
        let syms: Vec<String> = self.fir_coefs.iter().map(|e| e.0.clone()).collect();
        let (count, sel) = logic::fir_coef_choice(mode, &syms, current);
        self.fir_coef_count = count;
        self.fir_coef = sel;
    }

    pub fn validate(&self, meta: &GenicamMeta) -> Result<Vec<Op>, String> {
        let format = self
            .formats
            .get(self.format)
            .ok_or("No image format selected")?;
        let time = parse_num("Integration time", &self.exposure)?;
        let fir_on = self.fir_support && self.fir;
        let gain = if fir_on {
            Some(parse_int("FIR Gain", &self.fir_gain)?)
        } else {
            None
        };

        // Free run first; errors are ignored.
        let mut ops: Vec<Op> = [
            ("ProfileTriggerMode", Value::Enum("FreeRun".into())),
            ("SequencerMode", Value::Enum("FreeRun".into())),
            ("FramePeriode", Value::Int(40000)),
        ]
        .into_iter()
        .filter(|(n, _)| meta.get(n).is_some())
        .map(|(n, v)| Op::quiet(n, v))
        .collect();

        ops.extend(copy_selected(meta, PIXEL_FORMAT));
        ops.push(write_alias(
            meta,
            PIXEL_FORMAT,
            Value::Enum(format.0.clone()),
        ));
        let exp_value = if self.exp_float {
            Value::Float(time)
        } else {
            Value::Int(time.round() as i64)
        };
        ops.push(write_alias(meta, &self.exp_node, exp_value));
        if self.fir_support {
            ops.push(write_alias(meta, FIR, Value::Bool(self.fir)));
            if fir_on {
                if let Some(m) = self.fir_modes.get(self.fir_mode) {
                    ops.push(write_alias(meta, FIR_MODE, Value::Enum(m.0.clone())));
                }
                if let Some(c) = self.fir_coefs[..self.fir_coef_count].get(self.fir_coef) {
                    ops.push(write_alias(meta, FIR_COEF, Value::Enum(c.0.clone())));
                }
                if let Some(g) = gain {
                    ops.push(write_alias(meta, FIR_GAIN, Value::Int(g)));
                }
            }
        }
        // Also needed for the legacy integer node.
        ops.extend(copy_selected(meta, &self.exp_node));
        if self.fir_support {
            ops.extend(copy_selected(meta, FIR));
            if fir_on {
                for n in [FIR_MODE, FIR_COEF, FIR_GAIN] {
                    ops.extend(copy_selected(meta, n));
                }
            }
        }
        Ok(ops)
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        egui::Grid::new("iw_param")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label("Imageformat:");
                combo(ui, "iw_format", &self.formats, &mut self.format);
                ui.end_row();
                ui.label("Integration time in µs:");
                num_field(ui, &mut self.exposure, self.exposure_range);
                ui.end_row();
                ui.label("");
                ui.end_row();
                ui.label("FIR Off/On:");
                ui.add_enabled(
                    self.fir_support,
                    egui::Checkbox::without_text(&mut self.fir),
                );
                ui.end_row();
                let on = self.fir_support && self.fir;
                ui.label("FIR Mode:");
                let changed = ui
                    .add_enabled_ui(on, |ui| {
                        combo(ui, "iw_fir_mode", &self.fir_modes, &mut self.fir_mode)
                    })
                    .inner;
                if changed {
                    let current = self.fir_coefs.get(self.fir_coef).map(|e| e.0.clone());
                    self.apply_fir_mode(current.as_deref());
                }
                ui.end_row();
                ui.label("FIR Coefficients:");
                let count = self.fir_coef_count.min(self.fir_coefs.len());
                ui.add_enabled_ui(on, |ui| {
                    combo(
                        ui,
                        "iw_fir_coef",
                        &self.fir_coefs[..count],
                        &mut self.fir_coef,
                    )
                });
                ui.end_row();
                match self.gain_range {
                    Some((lo, hi)) => ui.label(format!("FIR Gain ({lo}-{hi}) :")),
                    None => ui.label("FIR Gain:"),
                };
                ui.add_enabled_ui(on, |ui| num_field(ui, &mut self.fir_gain, self.gain_range));
                ui.end_row();
            });
    }
}

/// P2: shutter mode, AOIs, X window.
#[derive(Default)]
pub struct ResultPage {
    format_text: String,
    exposure_text: String,
    has_shutter: bool,
    shutter_modes: Entries,
    shutter: usize,
    shutter_ro: bool,
    reduction: String,
    pause: String,
    max_aois: usize,
    /// Number of active AOIs (1-based count).
    num_aois: usize,
    num_aois_ro: bool,
    selector_rw: bool,
    /// YS, DY, TRSH per AOI (MaxNumAois rows).
    aois: Vec<[String; 3]>,
    sensor_height: i64,
    width: String,
    width_ro: bool,
    xoff_name: String,
    xoff: String,
    xoff_ro: bool,
}

const AOI_FEATURES: [&str; 3] = ["AoiOffsetY", "AoiHeight", "AoiThreshold"];

#[cfg(test)]
impl Parameter {
    pub fn exposure_for_test(&self) -> &str {
        &self.exposure
    }

    pub fn set_for_test(&mut self, exposure: &str, format: usize) {
        self.exposure = exposure.into();
        self.format = format;
    }
}

#[cfg(test)]
impl ResultPage {
    pub fn aoi_for_test(&self, i: usize) -> [String; 3] {
        self.aois[i].clone()
    }

    pub fn set_aoi_for_test(&mut self, i: usize, v: [&str; 3]) {
        self.aois[i] = v.map(String::from);
    }
}

impl ResultPage {
    pub fn init(meta: &GenicamMeta) -> Vec<Op> {
        let pf = alias_target(meta, PIXEL_FORMAT);
        let exp = logic::exposure_node(meta, "ImageWizard").map(|(n, _)| alias_target(meta, &n));
        let xoff = first_existing(meta, &["AoiOffsetX", "OffsetX"]).unwrap_or("OffsetX");
        let mut names: Vec<String> = [
            "ExposureMode",
            "IntegrationReductionTime",
            "PauseTime",
            "MaxNumAois",
            "SensorHeight",
            "NumAois",
            "AoiSelector",
            "Width",
            xoff,
        ]
        .into_iter()
        .filter(|n| meta.get(n).is_some())
        .map(String::from)
        .collect();
        names.push(pf.clone());
        names.extend(exp.clone());
        let xoff = xoff.to_string();
        vec![
            Op::Sync(names),
            Op::then(move |c| {
                let v = c.v;
                let meta = v.meta;
                let Page::ImageResult(p) = &mut *c.page else {
                    return Vec::new();
                };
                p.format_text = v.text(&pf);
                p.exposure_text = exp.as_deref().map(|e| v.num_text(e)).unwrap_or_default();
                p.has_shutter = meta.get("ExposureMode").is_some();
                p.shutter_modes = v.entries("ExposureMode");
                p.shutter = index_of(&p.shutter_modes, v.sym("ExposureMode").as_deref());
                p.shutter_ro = meta.access_mode("ExposureMode") != "RW";
                p.reduction = v.num_text("IntegrationReductionTime");
                p.pause = v.num_text("PauseTime");
                match (v.int("MaxNumAois"), v.int("SensorHeight"), v.int("NumAois")) {
                    (Some(max), Some(h), Some(n)) => {
                        p.max_aois = max.clamp(1, 64) as usize;
                        p.sensor_height = h;
                        p.num_aois = (n.max(1) as usize).min(p.max_aois);
                    }
                    _ => c
                        .errors
                        .push("MaxNumAois / SensorHeight / NumAois not readable".into()),
                }
                p.num_aois_ro = meta.access_mode("NumAois") != "RW";
                p.selector_rw = meta.access_mode("AoiSelector") == "RW";
                p.aois = vec![["0".into(), "0".into(), "0".into()]; p.max_aois];
                p.width = v.num_text("Width");
                p.width_ro = meta.access_mode("Width") != "RW";
                p.xoff_name = xoff.clone();
                p.xoff = v.num_text(&xoff);
                p.xoff_ro = meta.access_mode(&xoff) != "RW";
                if v.value("Width").is_none() {
                    c.errors.push("Width not readable".into());
                }
                let n = p.num_aois;
                c.save_plain(&[
                    "ExposureMode",
                    "IntegrationReductionTime",
                    "PauseTime",
                    "NumAois",
                    "AoiSelector",
                    "Width",
                    &xoff,
                ]);

                // Per AOI: select it (1-based), read YS / DY / TRSH, snapshot them.
                let mut ops = Vec::new();
                if meta.get("AoiSelector").is_none() {
                    return ops;
                }
                for i in 0..n {
                    let index = Value::Int(i as i64 + 1);
                    ops.push(Op::write("AoiSelector", index.clone()));
                    ops.push(Op::Sync(AOI_FEATURES.map(String::from).to_vec()));
                    ops.push(Op::then(move |c| {
                        let v = c.v;
                        let mut values = Vec::new();
                        if let Page::ImageResult(p) = &mut *c.page {
                            for (k, f) in AOI_FEATURES.iter().enumerate() {
                                p.aois[i][k] = v.num_text(f);
                                if v.meta.access_mode(f) == "RW" {
                                    values.extend(v.value(f).map(|x| (f.to_string(), x)));
                                }
                            }
                        }
                        c.snapshot.push_selected("AoiSelector", index, values);
                        Vec::new()
                    }));
                }
                if let Some(orig) = v.value("AoiSelector") {
                    ops.push(Op::quiet("AoiSelector", orig));
                }
                ops
            }),
        ]
    }

    fn shutter_sym(&self) -> &str {
        self.shutter_modes
            .get(self.shutter)
            .map(|e| e.0.as_str())
            .unwrap_or("")
    }

    pub fn validate(&self, meta: &GenicamMeta) -> Result<Vec<Op>, String> {
        let n = self.num_aois.min(self.aois.len());
        let mut aois = Vec::with_capacity(n);
        for (i, a) in self.aois[..n].iter().enumerate() {
            aois.push([
                parse_int(&format!("AOI{i} YS"), &a[0])?,
                parse_int(&format!("AOI{i} DY"), &a[1])?,
                parse_int(&format!("AOI{i} TRSH"), &a[2])?,
            ]);
        }
        let ys_dy: Vec<(i64, i64)> = aois.iter().map(|a| (a[0], a[1])).collect();
        logic::check_aois(self.sensor_height, &ys_dy)?;

        let (reduction_on, pause_on) = logic::shutter_fields(self.shutter_sym());
        let mut ops = Vec::new();
        if reduction_on {
            let t = parse_int("Reduction of integration time", &self.reduction)?;
            ops.push(Op::quiet("IntegrationReductionTime", Value::Int(t)));
        }
        if pause_on {
            let t = parse_int("Pause time", &self.pause)?;
            ops.push(Op::quiet("PauseTime", Value::Int(t)));
        }
        if self.has_shutter && !self.shutter_ro && !self.shutter_modes.is_empty() {
            ops.push(Op::quiet(
                "ExposureMode",
                Value::Enum(self.shutter_sym().to_string()),
            ));
        }
        if !self.num_aois_ro {
            ops.push(Op::write("NumAois", Value::Int(n as i64)));
        }
        for (i, [y, dy, t]) in aois.into_iter().enumerate() {
            if self.selector_rw {
                ops.push(Op::write("AoiSelector", Value::Int(i as i64 + 1)));
            }
            ops.push(Op::write("AoiHeight", Value::Int(dy)));
            ops.push(Op::write("AoiOffsetY", Value::Int(y)));
            ops.push(Op::write("AoiThreshold", Value::Int(t)));
        }
        // Width / offset errors do not stop the page.
        if !self.width_ro {
            ops.push(Op::quiet(
                "Width",
                Value::Int(parse_int("DX", &self.width)?),
            ));
        }
        if !self.xoff_ro && meta.get(&self.xoff_name).is_some() {
            ops.push(Op::quiet(
                self.xoff_name.clone(),
                Value::Int(parse_int("XS", &self.xoff)?),
            ));
        }
        Ok(ops)
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        egui::Grid::new("iw_result_top")
            .num_columns(2)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label("Imageformat:");
                ui.label(&self.format_text);
                ui.end_row();
                ui.label("Integration time in µs:");
                ui.label(&self.exposure_text);
                ui.end_row();
                if self.has_shutter {
                    ui.label("Shutter Mode:");
                    ui.add_enabled_ui(!self.shutter_ro, |ui| {
                        combo(ui, "iw_shutter", &self.shutter_modes, &mut self.shutter)
                    });
                    ui.end_row();
                    let (red, pause) = logic::shutter_fields(self.shutter_sym());
                    if red || pause {
                        ui.label("Reduction of Sensor integration time in µs:");
                        ui.add_enabled_ui(red, |ui| num_field(ui, &mut self.reduction, None));
                        ui.end_row();
                        ui.label("Pause time in us:");
                        ui.add_enabled_ui(pause, |ui| num_field(ui, &mut self.pause, None));
                        ui.end_row();
                    }
                }
                ui.label("Number of Aois:");
                let mut idx = self.num_aois.saturating_sub(1);
                let counts: Entries = (1..=self.max_aois)
                    .map(|i| (i.to_string(), i.to_string()))
                    .collect();
                ui.add_enabled_ui(!self.num_aois_ro, |ui| {
                    combo(ui, "iw_num_aois", &counts, &mut idx)
                });
                self.num_aois = idx + 1;
                ui.end_row();
            });
        ui.add_space(6.0);
        egui::Grid::new("iw_result_aois")
            .num_columns(6)
            .spacing([8.0, 6.0])
            .show(ui, |ui| {
                for (i, a) in self.aois.iter_mut().enumerate() {
                    let on = i < self.num_aois;
                    for (k, label) in [format!("AOI{i}    YS:"), "DY:".into(), "TRSH:".into()]
                        .into_iter()
                        .enumerate()
                    {
                        ui.label(label);
                        ui.add_enabled(
                            on,
                            egui::TextEdit::singleline(&mut a[k]).desired_width(70.0),
                        );
                    }
                    ui.end_row();
                }
            });
        ui.add_space(6.0);
        egui::Grid::new("iw_result_x")
            .num_columns(4)
            .spacing([8.0, 6.0])
            .show(ui, |ui| {
                ui.label("DX:");
                ui.add_enabled(
                    !self.width_ro,
                    egui::TextEdit::singleline(&mut self.width).desired_width(70.0),
                );
                ui.label("XS:");
                ui.add_enabled(
                    !self.xoff_ro,
                    egui::TextEdit::singleline(&mut self.xoff).desired_width(70.0),
                );
                ui.end_row();
            });
    }
}
