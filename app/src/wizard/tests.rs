//! Wizard framework tests against a simulated camera worker: requests are answered in order,
//! replies are fed back through `note_states` / `note_written` like the app does.

use super::*;

const XML: &str = r#"<RegisterDescription>
  <Category Name="Root"><pFeature>ImageWizard</pFeature><pFeature>ThreeDWizard</pFeature></Category>
  <Category Name="ImageWizard"><pFeature>ImageWizard_PixelFormat</pFeature></Category>
  <Category Name="ThreeDWizard"><pFeature>ThreeDWizard_CameraMode</pFeature></Category>

  <Enumeration Name="ImageWizard_PixelFormat">
    <EnumEntry Name="Mono8"><Value>1</Value></EnumEntry>
    <EnumEntry Name="Mono16"><DisplayName>Mono 16</DisplayName><Value>2</Value></EnumEntry>
    <pAlias>PixelFormat</pAlias><Value>1</Value>
  </Enumeration>
  <Float Name="ImageWizard_ExposureTime">
    <pSelected>ImageWizard_ExposureTime_FP</pSelected>
    <pAlias>ExposureTime</pAlias><Value>1</Value>
  </Float>
  <Integer Name="ImageWizard_ExposureTime_FP"><pAlias>FramePeriod</pAlias><Value>1</Value></Integer>
  <Enumeration Name="PixelFormat">
    <EnumEntry Name="Mono8"><Value>1</Value></EnumEntry>
    <EnumEntry Name="Mono16"><Value>2</Value></EnumEntry><Value>1</Value>
  </Enumeration>
  <Float Name="ExposureTime"><Value>1</Value></Float>
  <Integer Name="FramePeriod"><Value>1</Value></Integer>
  <Integer Name="FramePeriode"><Value>1</Value></Integer>
  <Enumeration Name="ProfileTriggerMode">
    <EnumEntry Name="FreeRun"><Value>0</Value></EnumEntry>
    <EnumEntry Name="CameraInput1"><Value>1</Value></EnumEntry>
    <EnumEntry Name="CameraInput2"><Value>2</Value></EnumEntry><Value>0</Value>
  </Enumeration>
  <Enumeration Name="SequencerMode">
    <EnumEntry Name="FreeRun"><Value>0</Value></EnumEntry>
    <EnumEntry Name="StartCameraInput1"><Value>1</Value></EnumEntry><Value>0</Value>
  </Enumeration>
  <Enumeration Name="ExposureMode">
    <EnumEntry Name="SensorSequential"><Value>0</Value></EnumEntry>
    <EnumEntry Name="SensorInterleaved"><Value>1</Value></EnumEntry><Value>0</Value>
  </Enumeration>
  <Integer Name="PauseTime"><Value>1</Value></Integer>
  <Integer Name="IntegrationReductionTime"><Value>1</Value></Integer>
  <Integer Name="MaxNumAois"><ImposedAccessMode>RO</ImposedAccessMode><Value>1</Value></Integer>
  <Integer Name="SensorHeight"><ImposedAccessMode>RO</ImposedAccessMode><Value>1</Value></Integer>
  <Integer Name="NumAois"><Value>1</Value></Integer>
  <Integer Name="AoiSelector">
    <pSelected>AoiOffsetY</pSelected><pSelected>AoiHeight</pSelected><pSelected>AoiThreshold</pSelected>
    <Value>1</Value>
  </Integer>
  <Integer Name="AoiOffsetY"><Value>1</Value></Integer>
  <Integer Name="AoiHeight"><Value>1</Value></Integer>
  <Integer Name="AoiThreshold"><Value>1</Value></Integer>
  <Integer Name="Width"><Value>1</Value></Integer>
  <Integer Name="OffsetX"><Value>1</Value></Integer>

  <Enumeration Name="ThreeDWizard_CameraMode">
    <EnumEntry Name="Threshold"><Value>0</Value></EnumEntry>
    <EnumEntry Name="CenterOfGravity"><Value>1</Value></EnumEntry>
    <EnumEntry Name="FIRPeak"><Value>2</Value></EnumEntry>
    <pAlias>CameraMode</pAlias><Value>0</Value>
  </Enumeration>
  <Enumeration Name="CameraMode">
    <EnumEntry Name="Threshold"><Value>0</Value></EnumEntry>
    <EnumEntry Name="CenterOfGravity"><Value>1</Value></EnumEntry>
    <EnumEntry Name="FIRPeak"><Value>2</Value></EnumEntry><Value>0</Value>
  </Enumeration>
  <Enumeration Name="FIRMode">
    <EnumEntry Name="Smoothing"><Value>0</Value></EnumEntry>
    <EnumEntry Name="Derivative"><Value>1</Value></EnumEntry><Value>0</Value>
  </Enumeration>
  <Integer Name="ThreeDWizard_ProfilesPerFrame"><pAlias>ProfilesPerFrame</pAlias><Value>1</Value></Integer>
  <Integer Name="ProfilesPerFrame"><Value>1</Value></Integer>
  <Float Name="ThreeDWizard_ExposureTime"><pAlias>ExposureTime</pAlias><Value>1</Value></Float>
  <Integer Name="ThreeDWizard_NumCOGSP"><pAlias>NumCOGSP</pAlias><Value>1</Value></Integer>
  <Integer Name="NumCOGSP"><Value>1</Value></Integer>
  <Integer Name="SensorReadoutTime"><ImposedAccessMode>RO</ImposedAccessMode><Value>1</Value></Integer>
  <Enumeration Name="ThreeDWizard_SequencerMode">
    <EnumEntry Name="FreeRun"><Value>0</Value></EnumEntry>
    <EnumEntry Name="StartCameraInput1"><Value>1</Value></EnumEntry>
    <pAlias>SequencerMode</pAlias><Value>0</Value>
  </Enumeration>
  <Enumeration Name="ThreeDWizard_ProfileTriggerMode">
    <EnumEntry Name="FreeRun"><Value>0</Value></EnumEntry>
    <EnumEntry Name="CameraInput1"><Value>1</Value></EnumEntry>
    <EnumEntry Name="CameraInput2"><Value>2</Value></EnumEntry>
    <pAlias>ProfileTriggerMode</pAlias><Value>0</Value>
  </Enumeration>
  <Integer Name="TriggerDivider"><Value>1</Value></Integer>
  <Boolean Name="ThreeDWizard_EnableDC0"><pAlias>EnableDC0</pAlias><Value>1</Value></Boolean>
  <Boolean Name="ThreeDWizard_EnableDC1"><pAlias>EnableDC1</pAlias><Value>1</Value></Boolean>
  <Boolean Name="ThreeDWizard_EnableDC2"><pAlias>EnableDC2</pAlias><Value>1</Value></Boolean>
  <Boolean Name="ThreeDWizard_EnableDC1TrshWidth"><pAlias>EnableDC1TrshWidth</pAlias><Value>1</Value></Boolean>
  <Boolean Name="ThreeDWizard_EnableDC2TrshSP"><pAlias>EnableDC2TrshSP</pAlias><Value>1</Value></Boolean>
  <Boolean Name="EnableDC0"><Value>1</Value></Boolean>
  <Boolean Name="EnableDC1"><Value>1</Value></Boolean>
  <Boolean Name="EnableDC2"><Value>1</Value></Boolean>
  <Boolean Name="EnableDC1TrshWidth"><Value>1</Value></Boolean>
  <Boolean Name="EnableDC2TrshSP"><Value>1</Value></Boolean>
</RegisterDescription>"#;

const AOI_FEATURES: [&str; 3] = ["AoiOffsetY", "AoiHeight", "AoiThreshold"];

/// In-order camera worker: plain values plus per-AOI values behind AoiSelector.
struct Sim {
    values: HashMap<String, Value>,
    aoi: HashMap<(i64, &'static str), Value>,
    fail: HashSet<String>,
    writes: Vec<String>,
}

impl Sim {
    fn new() -> Self {
        let mut values = HashMap::new();
        for (n, v) in [
            ("ImageWizard_PixelFormat", Value::Enum("Mono8".into())),
            ("PixelFormat", Value::Enum("Mono8".into())),
            ("ImageWizard_ExposureTime", Value::Float(100.0)),
            ("ExposureTime", Value::Float(100.0)),
            ("ImageWizard_ExposureTime_FP", Value::Int(5000)),
            ("FramePeriod", Value::Int(1234)),
            ("FramePeriode", Value::Int(777)),
            ("ProfileTriggerMode", Value::Enum("CameraInput2".into())),
            ("SequencerMode", Value::Enum("StartCameraInput1".into())),
            ("ExposureMode", Value::Enum("SensorSequential".into())),
            ("PauseTime", Value::Int(10)),
            ("IntegrationReductionTime", Value::Int(0)),
            ("MaxNumAois", Value::Int(4)),
            ("SensorHeight", Value::Int(1088)),
            ("NumAois", Value::Int(2)),
            ("AoiSelector", Value::Int(2)),
            ("Width", Value::Int(2048)),
            ("OffsetX", Value::Int(0)),
            ("ThreeDWizard_CameraMode", Value::Enum("Threshold".into())),
            ("CameraMode", Value::Enum("Threshold".into())),
            ("FIRMode", Value::Enum("Derivative".into())),
            ("ThreeDWizard_ProfilesPerFrame", Value::Int(500)),
            ("ProfilesPerFrame", Value::Int(500)),
            ("ThreeDWizard_ExposureTime", Value::Float(100.0)),
            ("ThreeDWizard_NumCOGSP", Value::Int(4)),
            ("NumCOGSP", Value::Int(4)),
            ("SensorReadoutTime", Value::Int(3333)),
            ("ThreeDWizard_SequencerMode", Value::Enum("FreeRun".into())),
            (
                "ThreeDWizard_ProfileTriggerMode",
                Value::Enum("FreeRun".into()),
            ),
            ("TriggerDivider", Value::Int(1)),
        ] {
            values.insert(n.to_string(), v);
        }
        for n in ["DC0", "DC1", "DC2", "DC1TrshWidth", "DC2TrshSP"] {
            let on = Value::Bool(n != "DC1TrshWidth");
            values.insert(format!("ThreeDWizard_Enable{n}"), on.clone());
            values.insert(format!("Enable{n}"), on);
        }
        let mut aoi = HashMap::new();
        for i in 1..=4 {
            aoi.insert((i, "AoiOffsetY"), Value::Int(100 * i));
            aoi.insert((i, "AoiHeight"), Value::Int(10 * i));
            aoi.insert((i, "AoiThreshold"), Value::Int(i));
        }
        Self {
            values,
            aoi,
            fail: HashSet::new(),
            writes: Vec::new(),
        }
    }

    fn selector(&self) -> i64 {
        match self.values["AoiSelector"] {
            Value::Int(i) => i,
            _ => unreachable!(),
        }
    }

    fn get(&self, n: &str) -> Value {
        if let Some(f) = AOI_FEATURES.iter().find(|f| **f == n) {
            return self.aoi[&(self.selector(), *f)].clone();
        }
        self.values.get(n).cloned().unwrap_or(Value::None)
    }

    fn serve(&mut self, w: &mut Wizard, requests: Vec<FeatureRequest>) {
        for r in requests {
            match r {
                FeatureRequest::Write(n, v) => {
                    self.writes.push(format!("{n}={v:?}"));
                    let result = if self.fail.contains(&n) {
                        Err("out of range".to_string())
                    } else {
                        if let Some(f) = AOI_FEATURES.iter().find(|f| **f == n) {
                            let sel = self.selector();
                            self.aoi.insert((sel, *f), v);
                        } else {
                            self.values.insert(n.clone(), v);
                        }
                        Ok(())
                    };
                    w.note_written(&n, &result);
                }
                FeatureRequest::Read(names, _) => {
                    let states: Vec<_> = names
                        .into_iter()
                        .map(|n| {
                            let value = self.get(&n);
                            (
                                n,
                                FeatureState {
                                    value,
                                    info: None,
                                    error: None,
                                },
                            )
                        })
                        .collect();
                    w.note_states(&states);
                }
            }
        }
    }

    /// Run the wizard's current script to completion.
    fn settle(&mut self, w: &mut Wizard) {
        let empty = HashMap::new();
        for _ in 0..1000 {
            let mut req = Vec::new();
            w.pump(&empty, &mut req, None);
            if req.is_empty() && w.run.is_none() {
                return;
            }
            self.serve(w, req);
        }
        panic!("wizard script did not finish");
    }
}

fn open(kind: WizardKind, sim: &mut Sim) -> Wizard {
    let meta = Arc::new(GenicamMeta::parse(XML).unwrap());
    assert!(available(&meta, kind));
    let mut w = Wizard::new(kind, meta);
    w.started = true;
    w.start_init(0, None);
    sim.settle(&mut w);
    w
}

fn act(w: &mut Wizard, sim: &mut Sim, a: Action) {
    w.act(a, None);
    sim.settle(w);
}

#[test]
fn image_wizard_next_then_cancel_restores_everything() {
    let mut sim = Sim::new();
    let before = sim.values.clone();
    let aoi_before = sim.aoi.clone();
    let mut w = open(WizardKind::Image, &mut sim);
    assert!(w.loaded[0] && w.complete[0], "{:?}", w.message);
    let Page::ImageParameter(p) = &mut w.pages[0] else {
        panic!()
    };
    assert_eq!(p.exposure_for_test(), "100");
    p.set_for_test("250", 1);

    act(&mut w, &mut sim, Action::Next);
    assert_eq!(w.current, 1, "{:?}", w.message);
    assert_eq!(sim.values["PixelFormat"], Value::Enum("Mono16".into()));
    assert_eq!(sim.values["ExposureTime"], Value::Float(250.0));
    assert_eq!(
        sim.values["FramePeriod"],
        Value::Int(5000),
        "selected copied"
    );
    assert_eq!(sim.values["FramePeriode"], Value::Int(40000));
    assert_eq!(
        sim.values["ProfileTriggerMode"],
        Value::Enum("FreeRun".into())
    );
    // FreeRun etc. come first, the selected copy after the alias write.
    let pos = |s: &str| sim.writes.iter().position(|w| w.starts_with(s)).unwrap();
    assert!(pos("ProfileTriggerMode") < pos("PixelFormat"));
    assert!(pos("ExposureTime") < pos("FramePeriod="));

    // Result page read both AOIs through AoiSelector and put the selector back.
    let Page::ImageResult(r) = &mut w.pages[1] else {
        panic!()
    };
    assert_eq!(r.aoi_for_test(1), ["200", "20", "2"]);
    assert_eq!(sim.values["AoiSelector"], Value::Int(2));
    r.set_aoi_for_test(0, ["5", "50", "9"]);

    act(&mut w, &mut sim, Action::Back);
    assert_eq!(w.current, 0);
    act(&mut w, &mut sim, Action::Next);
    let Page::ImageResult(r) = &mut w.pages[1] else {
        panic!()
    };
    r.set_aoi_for_test(0, ["5", "50", "9"]);
    act(&mut w, &mut sim, Action::Finish);
    assert_eq!(w.outcome, WizardOutcome::Finished, "{:?}", w.message);
    assert_eq!(sim.aoi[&(1, "AoiHeight")], Value::Int(50));

    // Cancel (here after Finish, to exercise the restore of all pages).
    w.outcome = WizardOutcome::Running;
    act(&mut w, &mut sim, Action::Cancel);
    assert_eq!(w.outcome, WizardOutcome::Cancelled);
    for (n, v) in &before {
        assert_eq!(&sim.values[n], v, "{n} restored");
    }
    assert_eq!(sim.aoi, aoi_before, "per-AOI values restored");
}

#[test]
fn write_error_keeps_the_page() {
    let mut sim = Sim::new();
    sim.fail.insert("ExposureTime".into());
    let mut w = open(WizardKind::Image, &mut sim);
    act(&mut w, &mut sim, Action::Next);
    assert_eq!(w.current, 0);
    assert!(w.message.as_deref().unwrap().contains("ExposureTime"));
    assert!(
        !sim.writes.iter().any(|w| w.starts_with("FramePeriod=")),
        "writeSelectedProperties skipped after a failure"
    );
}

#[test]
fn aoi_validation_blocks_finish_without_writing() {
    let mut sim = Sim::new();
    let mut w = open(WizardKind::Image, &mut sim);
    act(&mut w, &mut sim, Action::Next);
    let Page::ImageResult(r) = &mut w.pages[1] else {
        panic!()
    };
    r.set_aoi_for_test(1, ["1000", "100", "0"]);
    let n = sim.writes.len();
    act(&mut w, &mut sim, Action::Finish);
    assert_eq!(w.outcome, WizardOutcome::Running);
    assert_eq!(
        w.message.as_deref(),
        Some("Error: Y + DY > Sensorheight 1088 in AOI 1")
    );
    assert_eq!(sim.writes.len(), n);
}

#[test]
fn three_d_wizard_flow() {
    let mut sim = Sim::new();
    let mut w = open(WizardKind::ThreeD, &mut sim);
    assert!(w.complete[0], "{:?}", w.message);
    // FIRMode=Derivative forces FIRPeak; the combo still shows the value read before.
    assert_eq!(sim.values["CameraMode"], Value::Enum("FIRPeak".into()));

    act(&mut w, &mut sim, Action::Next);
    assert_eq!(w.current, 1, "{:?}", w.message);
    assert_eq!(
        sim.values["FramePeriod"],
        Value::Int(3333),
        "readout copied"
    );
    assert_eq!(
        sim.values["NumCOGSP"],
        Value::Int(4),
        "legacy subpixel node"
    );
    let Page::Channel(c) = &mut w.pages[1] else {
        panic!()
    };
    assert!(c.labels_for_test().dc1_option_enabled, "Threshold labels");
    c.set_dc_for_test([false, false, false]);

    act(&mut w, &mut sim, Action::Next);
    assert_eq!(w.current, 1, "no channel selected");
    assert_eq!(w.message.as_deref(), Some(logic::NO_CHANNEL_MESSAGE));
    let Page::Channel(c) = &mut w.pages[1] else {
        panic!()
    };
    c.set_dc_for_test([false, false, true]);
    act(&mut w, &mut sim, Action::Next);
    assert_eq!(w.current, 2, "{:?}", w.message);
    assert_eq!(sim.values["EnableDC0"], Value::Bool(false));
    assert_eq!(sim.values["EnableDC2"], Value::Bool(true));
    assert_eq!(sim.values["ProfilesPerFrame"], Value::Int(500));

    let Page::Trigger(t) = &mut w.pages[2] else {
        panic!()
    };
    t.set_for_test(1, 1); // StartCameraInput1 + CameraInput1
    act(&mut w, &mut sim, Action::Next);
    assert_eq!(w.message.as_deref(), Some(logic::IN1_IN1_MESSAGE));
    assert_eq!(
        sim.values["TriggerDivider"],
        Value::Int(1),
        "nothing written"
    );
    let Page::Trigger(t) = &mut w.pages[2] else {
        panic!()
    };
    t.set_for_test(1, 0);
    act(&mut w, &mut sim, Action::Next);
    assert_eq!(w.current, 3, "{:?}", w.message);
    assert_eq!(sim.values["TriggerDivider"], Value::Int(20));
    assert_eq!(
        sim.values["ProfileTriggerMode"],
        Value::Enum("FreeRun".into())
    );
    assert!(w.loaded[3] && w.complete[3]);

    act(&mut w, &mut sim, Action::Cancel);
    assert_eq!(w.outcome, WizardOutcome::Cancelled);
    assert_eq!(sim.values["CameraMode"], Value::Enum("Threshold".into()));
    assert_eq!(sim.values["TriggerDivider"], Value::Int(1));
    assert_eq!(sim.values["FramePeriod"], Value::Int(1234));
    assert_eq!(sim.values["EnableDC0"], Value::Bool(true));
    assert_eq!(
        sim.values["ProfileTriggerMode"],
        Value::Enum("CameraInput2".into())
    );
}

#[test]
fn availability_needs_the_category() {
    let meta = GenicamMeta::parse(
        r#"<RegisterDescription><Integer Name="ImageWizard"><Value>1</Value></Integer></RegisterDescription>"#,
    )
    .unwrap();
    assert!(!available(&meta, WizardKind::Image));
    assert!(!available(&meta, WizardKind::ThreeD));
}

#[test]
fn renders_headless() {
    let mut sim = Sim::new();
    let mut w = open(WizardKind::ThreeD, &mut sim);
    let ctx = egui::Context::default();
    let states = HashMap::new();
    for page in 0..4 {
        w.current = page;
        w.loaded[page] = true;
        let mut req = Vec::new();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            assert_eq!(
                w.show(ui.ctx(), &states, &mut req, None),
                WizardOutcome::Running
            );
        });
        out.textures_delta.clear();
    }
}
