//! Pure wizard rules: alias / selected-feature resolution, snapshot + restore ordering,
//! page validation checks and algorithm-dependent labels. No egui, no camera I/O.

use rx_camera::feature_model::{Value, ValueKind};
use rx_camera::genicam_meta::GenicamMeta;

/// First of `names` the device describes (legacy-name fallback, e.g. `…ExposureTime` | `…Abs`).
pub fn first_existing<'a>(meta: &GenicamMeta, names: &[&'a str]) -> Option<&'a str> {
    names.iter().copied().find(|n| meta.get(n).is_some())
}

/// The exposure node of a wizard (`prefix` = `ImageWizard` / `ThreeDWizard`) and whether it is a
/// float: the float `…_ExposureTime`, else the legacy integer `…_ExposureTimeAbs`.
pub fn exposure_node(meta: &GenicamMeta, prefix: &str) -> Option<(String, bool)> {
    let new = format!("{prefix}_ExposureTime");
    let abs = format!("{prefix}_ExposureTimeAbs");
    let kind = |n: &str| meta.get(n).map(|m| ValueKind::of(&m.kind));
    match (kind(&new), kind(&abs)) {
        (Some(ValueKind::Float), _) => Some((new, true)),
        (_, Some(_)) => Some((abs, false)),
        (Some(_), None) => Some((new, false)),
        (None, None) => None,
    }
}

/// The feature a wizard node writes through (`pAlias`), or the node itself.
pub fn alias_target(meta: &GenicamMeta, node: &str) -> String {
    meta.get(node)
        .and_then(|n| n.alias.clone())
        .unwrap_or_else(|| node.to_string())
}

fn writable(meta: &GenicamMeta, name: &str) -> bool {
    meta.get(name).is_some() && meta.access_mode(name) == "RW"
}

/// `GenAPIWizard::saveProperties`: what to snapshot for a wizard node, in order: the aliases of
/// its selected features, then its own alias ("the main property at last"). Only RW features
/// (write-only ones cannot be read back, so they cannot be restored either).
pub fn save_targets(meta: &GenicamMeta, node: &str) -> Vec<String> {
    let Some(n) = meta.get(node) else {
        return Vec::new();
    };
    let mut out: Vec<String> = n
        .selected
        .iter()
        .map(|s| alias_target(meta, s))
        .filter(|t| writable(meta, t))
        .collect();
    let main = alias_target(meta, node);
    if writable(meta, &main) {
        out.push(main);
    }
    out.dedup();
    out
}

/// (source, target) pairs: each selected feature's value is written to its alias. Selected
/// features without an alias are skipped; the rest is still copied.
pub fn selected_copies(meta: &GenicamMeta, node: &str) -> Vec<(String, String)> {
    let Some(n) = meta.get(node) else {
        return Vec::new();
    };
    n.selected
        .iter()
        .filter_map(|s| {
            let alias = meta.get(s)?.alias.clone()?;
            Some((s.clone(), alias))
        })
        .collect()
}

/// Feature values captured when a page is initialised; Cancel writes them back.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Snapshot {
    items: Vec<SnapItem>,
}

#[derive(Debug, Clone, PartialEq)]
enum SnapItem {
    Value(String, Value),
    /// Values of features selected by `selector` = `index` (e.g. per-AOI values via AoiSelector).
    Selected {
        selector: String,
        index: Value,
        values: Vec<(String, Value)>,
    },
}

impl Snapshot {
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Record `name = value`. The first record wins: re-initialising a page after Back / Next
    /// must not overwrite the original value with one the wizard wrote itself,
    /// or Cancel would restore the modified value.
    pub fn push_value(&mut self, name: &str, value: Value) {
        if matches!(value, Value::None | Value::Command) {
            return;
        }
        let known = self
            .items
            .iter()
            .any(|i| matches!(i, SnapItem::Value(n, _) if n == name));
        if !known {
            self.items.push(SnapItem::Value(name.to_string(), value));
        }
    }

    /// Record the values of features selected by `selector = index`; first record wins.
    pub fn push_selected(&mut self, selector: &str, index: Value, values: Vec<(String, Value)>) {
        let values: Vec<_> = values
            .into_iter()
            .filter(|(_, v)| !matches!(v, Value::None | Value::Command))
            .collect();
        if values.is_empty() {
            return;
        }
        let known = self.items.iter().any(|i| {
            matches!(i, SnapItem::Selected { selector: s, index: x, .. } if s == selector && *x == index)
        });
        if !known {
            self.items.push(SnapItem::Selected {
                selector: selector.to_string(),
                index,
                values,
            });
        }
    }

    /// Writes that restore the snapshot, in order: plain values in capture order, then for each
    /// selector group the selector followed by its dependent values, and finally the selectors'
    /// own original values (so the selector ends where it was).
    pub fn restore_plan(&self) -> Vec<(String, Value)> {
        let group_selectors: Vec<&str> = self
            .items
            .iter()
            .filter_map(|i| match i {
                SnapItem::Selected { selector, .. } => Some(selector.as_str()),
                SnapItem::Value(..) => None,
            })
            .collect();
        let mut out = Vec::new();
        let mut selector_values = Vec::new();
        for i in &self.items {
            if let SnapItem::Value(n, v) = i {
                if group_selectors.contains(&n.as_str()) {
                    selector_values.push((n.clone(), v.clone()));
                } else {
                    out.push((n.clone(), v.clone()));
                }
            }
        }
        for i in &self.items {
            if let SnapItem::Selected {
                selector,
                index,
                values,
            } = i
            {
                out.push((selector.clone(), index.clone()));
                out.extend(values.iter().cloned());
            }
        }
        out.extend(selector_values);
        out
    }
}

/// Image Wizard P2 check against `SensorHeight` (`aois` = (YS, DY) of the active AOIs).
pub fn check_aois(sensor_height: i64, aois: &[(i64, i64)]) -> Result<(), String> {
    let mut rows = 0;
    for (i, (y, dy)) in aois.iter().enumerate() {
        rows += dy;
        if y + dy > sensor_height {
            return Err(format!(
                "Error: Y + DY > Sensorheight {sensor_height} in AOI {i}"
            ));
        }
    }
    if rows > sensor_height {
        return Err(format!("Sum of Rows > Sensorheight {sensor_height}"));
    }
    Ok(())
}

pub const IN1_IN1_MESSAGE: &str = "The combination IN1-IN1 isn't allowed.";

/// 3D Wizard trigger page: frame trigger and profile trigger must not both use camera input 1.
pub fn in1_in1(sequencer_mode: &str, profile_trigger_mode: &str) -> bool {
    matches!(
        sequencer_mode,
        "StartStopCameraInput12" | "StartCameraInput1" | "GateCameraInput1"
    ) && profile_trigger_mode == "CameraInput1"
}

pub const NO_CHANNEL_MESSAGE: &str = "Please choose any channel (DC0,DC1,DC2)!";

/// CameraMode forced when the 3D Wizard's first page opens.
pub fn forced_camera_mode(fir_mode: Option<&str>) -> &'static str {
    if fir_mode == Some("Derivative") {
        "FIRPeak"
    } else {
        "CenterOfGravity"
    }
}

/// SubPixel is only meaningful for CenterOfGravity / FIRPeak.
pub fn subpixel_enabled(camera_mode: &str) -> bool {
    matches!(camera_mode, "CenterOfGravity" | "FIRPeak")
}

/// Texts and enable states of the 3D Wizard channel page for an algorithm.
#[derive(Debug, Clone, PartialEq)]
pub struct ChannelLabels {
    pub dc0: String,
    pub dc1: String,
    pub dc2: String,
    pub dc0_enabled: bool,
    pub dc1_enabled: bool,
    /// DC1: left edge vs. line width choice.
    pub dc1_option_enabled: bool,
    /// DC2: right edge vs. ½-pixel position choice.
    pub dc2_option_enabled: bool,
}

pub const DC1_OPTION_LEFT: &str = "DC1 outputs the left edge position";
pub const DC1_OPTION_WIDTH: &str = "DC1 outputs the laser line width";
pub const DC2_OPTION_RIGHT: &str = "DC2 outputs the right edge position";
pub const DC2_OPTION_SP: &str = "DC2 outputs the line position value with one subpixel";

pub fn channel_labels(camera_mode: &str, num_subpixel: i64) -> ChannelLabels {
    let divider = 1i64 << num_subpixel.clamp(0, 62);
    let l = |dc0: &str, dc1: &str, dc2: String, dc01: bool, o1: bool, o2: bool| ChannelLabels {
        dc0: dc0.to_string(),
        dc1: dc1.to_string(),
        dc2,
        dc0_enabled: dc01,
        dc1_enabled: dc01,
        dc1_option_enabled: o1,
        dc2_option_enabled: o2,
    };
    let sub = || format!("Data Channel 2:  Line position with 1/{divider} pixel resolution");
    match camera_mode {
        "Threshold" => l(
            "Data Channel 0:  Maximum intensity",
            "Data Channel 1:  Left edge of laser line or line width",
            "Data Channel 2:  Right edge of laser line or line position with 1/2 pixel accuracy"
                .into(),
            true,
            true,
            true,
        ),
        "MaximumIntensity" => l(
            "Data Channel 0:  Maximum intensity",
            "Data Channel 1:  Left edge of laser line",
            "Data Channel 2:  Position of maximum intensity".into(),
            true,
            false,
            false,
        ),
        "CenterOfGravity" => l(
            "Data Channel 0:  Sum of intensity values",
            "Data Channel 1:  Left edge of laser line or laser line width",
            sub(),
            true,
            true,
            false,
        ),
        "FIRPeak" => l(
            "Data Channel 0:  ",
            "Data Channel 1:  ",
            sub(),
            false,
            false,
            false,
        ),
        _ => l(
            "Data Channel 0",
            "Data Channel 1",
            "Data Channel 2".into(),
            true,
            false,
            false,
        ),
    }
}

/// Image Wizard P2: which timing field the shutter mode (`ExposureMode`) enables:
/// (IntegrationReductionTime, PauseTime).
pub fn shutter_fields(exposure_mode: &str) -> (bool, bool) {
    match exposure_mode {
        "SensorInterleaved" => (true, false),
        "SensorSequential" => (false, true),
        _ => (false, false),
    }
}

/// Image Wizard P1: FIR coefficient choices for a FIR mode. Derivative offers only the first
/// three entries (SG5 / SG7 / SG9) and defaults to the third. Returns (entry count, selection).
pub fn fir_coef_choice(
    fir_mode: &str,
    entries: &[String],
    current: Option<&str>,
) -> (usize, usize) {
    let count = if fir_mode == "Derivative" {
        entries.len().min(3)
    } else {
        entries.len()
    };
    let pos = current.and_then(|c| entries[..count].iter().position(|e| e == c));
    let sel = match pos {
        Some(p) => p,
        None if fir_mode == "Derivative" => count.saturating_sub(1).min(2),
        None => 0,
    };
    (count, sel)
}

/// Diagram images of the 3D Wizard trigger page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Diagram {
    SequencerStartStopInput,
    SequencerStartInput,
    SequencerGateInput,
    TriggerCameraInput1,
    TriggerCameraInput2,
    TriggerCameraLink1,
    TriggerRs422,
}

pub fn sequencer_diagram(mode: &str) -> Option<Diagram> {
    match mode {
        "StartStopCameraInput12" | "StartStopCameraLink23" => {
            Some(Diagram::SequencerStartStopInput)
        }
        "StartCameraInput1" | "StartCameraLink2" => Some(Diagram::SequencerStartInput),
        "GateCameraInput1" => Some(Diagram::SequencerGateInput),
        _ => None,
    }
}

pub fn trigger_diagram(mode: &str) -> Option<Diagram> {
    match mode {
        "CameraInput1" => Some(Diagram::TriggerCameraInput1),
        "CameraInput2" => Some(Diagram::TriggerCameraInput2),
        "CameraLinkControlSignal1" => Some(Diagram::TriggerCameraLink1),
        "EncoderResolverInterfaceRS422" => Some(Diagram::TriggerRs422),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<RegisterDescription>
  <Category Name="Root"><pFeature>ImageWizard</pFeature></Category>
  <Category Name="ImageWizard"><pFeature>ImageWizard_ExposureTime</pFeature></Category>
  <Float Name="ImageWizard_ExposureTime">
    <pSelected>ImageWizard_ExposureTime_FP</pSelected>
    <pSelected>ImageWizard_ExposureTime_RO</pSelected>
    <pSelected>ImageWizard_ExposureTime_NoAlias</pSelected>
    <pAlias>ExposureTime</pAlias><Value>1</Value>
  </Float>
  <Integer Name="ImageWizard_ExposureTime_FP"><pAlias>FramePeriod</pAlias><Value>1</Value></Integer>
  <Integer Name="ImageWizard_ExposureTime_RO"><pAlias>SensorReadoutTime</pAlias><Value>1</Value></Integer>
  <Integer Name="ImageWizard_ExposureTime_NoAlias"><Value>1</Value></Integer>
  <Float Name="ExposureTime"><Value>1</Value></Float>
  <Integer Name="FramePeriod"><Value>1</Value></Integer>
  <Integer Name="SensorReadoutTime"><ImposedAccessMode>RO</ImposedAccessMode><Value>1</Value></Integer>
  <Integer Name="FramePeriode"><Value>1</Value></Integer>
</RegisterDescription>"#;

    fn meta() -> GenicamMeta {
        GenicamMeta::parse(XML).unwrap()
    }

    #[test]
    fn alias_and_legacy_names() {
        let m = meta();
        assert_eq!(alias_target(&m, "ImageWizard_ExposureTime"), "ExposureTime");
        assert_eq!(alias_target(&m, "FramePeriod"), "FramePeriod");
        assert_eq!(
            first_existing(
                &m,
                &["ImageWizard_ExposureTimeAbs", "ImageWizard_ExposureTime"]
            ),
            Some("ImageWizard_ExposureTime")
        );
        assert_eq!(
            first_existing(&m, &["FramePeriode", "FramePeriod"]),
            Some("FramePeriode")
        );
        assert_eq!(first_existing(&m, &["Nope"]), None);
        assert_eq!(
            exposure_node(&m, "ImageWizard"),
            Some(("ImageWizard_ExposureTime".to_string(), true))
        );
        assert_eq!(exposure_node(&m, "ThreeDWizard"), None);
        let legacy = GenicamMeta::parse(
            r#"<RegisterDescription><Integer Name="ThreeDWizard_ExposureTimeAbs"><Value>1</Value></Integer></RegisterDescription>"#,
        )
        .unwrap();
        assert_eq!(
            exposure_node(&legacy, "ThreeDWizard"),
            Some(("ThreeDWizard_ExposureTimeAbs".to_string(), false))
        );
    }

    #[test]
    fn save_targets_selected_first_main_last_rw_only() {
        let m = meta();
        assert_eq!(
            save_targets(&m, "ImageWizard_ExposureTime"),
            [
                "FramePeriod",
                "ImageWizard_ExposureTime_NoAlias",
                "ExposureTime"
            ]
        );
        assert!(save_targets(&m, "Missing").is_empty());
    }

    #[test]
    fn selected_copies_skip_unaliased() {
        let m = meta();
        assert_eq!(
            selected_copies(&m, "ImageWizard_ExposureTime"),
            [
                (
                    "ImageWizard_ExposureTime_FP".to_string(),
                    "FramePeriod".to_string()
                ),
                (
                    "ImageWizard_ExposureTime_RO".to_string(),
                    "SensorReadoutTime".to_string()
                ),
            ]
        );
    }

    #[test]
    fn snapshot_first_value_wins_and_skips_none() {
        let mut s = Snapshot::default();
        s.push_value("A", Value::Int(1));
        s.push_value("A", Value::Int(2));
        s.push_value("B", Value::None);
        assert_eq!(s.restore_plan(), [("A".to_string(), Value::Int(1))]);
    }

    #[test]
    fn restore_order_selector_groups_then_selector() {
        let mut s = Snapshot::default();
        s.push_value("ExposureMode", Value::Enum("SensorSequential".into()));
        s.push_value("AoiSelector", Value::Int(2));
        s.push_value("NumAois", Value::Int(2));
        for i in 1..=2 {
            s.push_selected(
                "AoiSelector",
                Value::Int(i),
                vec![
                    ("AoiOffsetY".into(), Value::Int(10 * i)),
                    ("AoiHeight".into(), Value::Int(i)),
                ],
            );
        }
        // Re-initialising the page must not replace the originals.
        s.push_selected(
            "AoiSelector",
            Value::Int(1),
            vec![("AoiOffsetY".into(), Value::Int(999))],
        );
        let plan: Vec<String> = s
            .restore_plan()
            .into_iter()
            .map(|(n, v)| format!("{n}={v:?}"))
            .collect();
        assert_eq!(
            plan,
            [
                "ExposureMode=Enum(\"SensorSequential\")",
                "NumAois=Int(2)",
                "AoiSelector=Int(1)",
                "AoiOffsetY=Int(10)",
                "AoiHeight=Int(1)",
                "AoiSelector=Int(2)",
                "AoiOffsetY=Int(20)",
                "AoiHeight=Int(2)",
                "AoiSelector=Int(2)",
            ]
        );
    }

    #[test]
    fn aoi_checks() {
        assert!(check_aois(1088, &[(0, 500), (500, 500)]).is_ok());
        assert_eq!(
            check_aois(1088, &[(0, 10), (1000, 100)]).unwrap_err(),
            "Error: Y + DY > Sensorheight 1088 in AOI 1"
        );
        assert_eq!(
            check_aois(1000, &[(0, 600), (0, 600)]).unwrap_err(),
            "Sum of Rows > Sensorheight 1000"
        );
    }

    #[test]
    fn trigger_rules() {
        assert!(in1_in1("StartCameraInput1", "CameraInput1"));
        assert!(in1_in1("GateCameraInput1", "CameraInput1"));
        assert!(in1_in1("StartStopCameraInput12", "CameraInput1"));
        assert!(!in1_in1("StartCameraInput1", "CameraInput2"));
        assert!(!in1_in1("FreeRun", "CameraInput1"));
        assert_eq!(
            sequencer_diagram("StartStopCameraLink23"),
            Some(Diagram::SequencerStartStopInput)
        );
        assert_eq!(sequencer_diagram("FreeRun"), None);
        assert_eq!(
            trigger_diagram("EncoderResolverInterfaceRS422"),
            Some(Diagram::TriggerRs422)
        );
    }

    #[test]
    fn algorithm_rules() {
        assert_eq!(forced_camera_mode(Some("Derivative")), "FIRPeak");
        assert_eq!(forced_camera_mode(Some("Smoothing")), "CenterOfGravity");
        assert_eq!(forced_camera_mode(None), "CenterOfGravity");
        assert!(subpixel_enabled("FIRPeak"));
        assert!(!subpixel_enabled("Threshold"));
    }

    #[test]
    fn channel_label_selection() {
        let cog = channel_labels("CenterOfGravity", 4);
        assert_eq!(
            cog.dc2,
            "Data Channel 2:  Line position with 1/16 pixel resolution"
        );
        assert!(cog.dc1_option_enabled && !cog.dc2_option_enabled);
        let thr = channel_labels("Threshold", 0);
        assert!(thr.dc1_option_enabled && thr.dc2_option_enabled);
        assert!(thr.dc2.contains("1/2 pixel accuracy"));
        let fir = channel_labels("FIRPeak", 2);
        assert!(!fir.dc0_enabled && !fir.dc1_enabled);
        assert!(fir.dc2.ends_with("1/4 pixel resolution"));
        let max = channel_labels("MaximumIntensity", 0);
        assert_eq!(max.dc2, "Data Channel 2:  Position of maximum intensity");
        assert!(!max.dc1_option_enabled);
    }

    #[test]
    fn shutter_and_fir() {
        assert_eq!(shutter_fields("SensorInterleaved"), (true, false));
        assert_eq!(shutter_fields("SensorSequential"), (false, true));
        assert_eq!(shutter_fields("Off"), (false, false));
        let e: Vec<String> = ["SG5", "SG7", "SG9", "Box3"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(fir_coef_choice("Smoothing", &e, Some("Box3")), (4, 3));
        assert_eq!(fir_coef_choice("Derivative", &e, Some("Box3")), (3, 2));
        assert_eq!(fir_coef_choice("Derivative", &e, Some("SG5")), (3, 0));
        assert_eq!(fir_coef_choice("Smoothing", &e, None), (4, 0));
    }
}
