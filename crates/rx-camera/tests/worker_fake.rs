//! Worker against aravis-port's in-process fake camera: open, feature tree, read, write, close.

use std::time::{Duration, Instant};

use aravis_port_fakecamera::{minimal_genicam_xml, FakeCamera, FakeCameraConfig, VendorXml};
use rx_camera::config::ConfigSource;
use rx_camera::feature_model::{build_tree, Value};
use rx_camera::genicam_meta::Visibility;
use rx_camera::worker::{Cmd, ConfigOp, Event, FileOp, OpenTarget, WorkerHandle};

fn wait(w: &WorkerHandle, pred: impl Fn(&Event) -> bool) -> Event {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Some(ev) = w.try_recv() {
            if pred(&ev) {
                return ev;
            }
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    panic!("timed out waiting for worker event");
}

#[test]
fn open_read_write_close() {
    let fake = FakeCamera::start(FakeCameraConfig::default()).unwrap();
    let w = WorkerHandle::spawn(|| {});
    w.send(Cmd::Open(OpenTarget::Addr(fake.local_addr())));
    let Event::Opened(session) = wait(&w, |e| matches!(e, Event::Opened(_) | Event::OpenFailed(_)))
    else {
        panic!("open failed")
    };
    assert_eq!(session.info.model, "FakeCamera");
    assert!(session.meta.get("Width").is_some());

    let tree = build_tree(&session.meta, Visibility::Guru, &|_| true);
    assert!(!tree.is_empty(), "feature tree from Root");

    w.send(Cmd::Write {
        name: "Width".into(),
        value: Value::Int(320),
    });
    let Event::Written { result, .. } = wait(&w, |e| matches!(e, Event::Written { .. })) else {
        unreachable!()
    };
    result.unwrap();

    w.send(Cmd::Read {
        names: vec!["Width".into(), "PixelFormat".into()],
        invalidate: true,
    });
    let Event::States(states) = wait(&w, |e| matches!(e, Event::States(_))) else {
        unreachable!()
    };
    assert_eq!(states[0].1.value, Value::Int(320));
    assert!(matches!(states[1].1.value, Value::Enum(_)));
    let info = states[0].1.info.as_ref().expect("feature info");
    assert!(info.available);

    w.send(Cmd::Close);
    wait(&w, |e| matches!(e, Event::Closed));
}

#[test]
fn connection_lost_is_reported() {
    let cfg = FakeCameraConfig {
        heartbeat_timeout: Duration::from_millis(3000),
        ..Default::default()
    };
    let fake = FakeCamera::start(cfg).unwrap();
    let w = WorkerHandle::spawn(|| {});
    w.send(Cmd::Open(OpenTarget::Addr(fake.local_addr())));
    wait(&w, |e| matches!(e, Event::Opened(_)));
    fake.set_unresponsive(true);
    wait(&w, |e| matches!(e, Event::ConnectionLost));
}

#[test]
fn live_and_snapshot() {
    let fake = FakeCamera::start(FakeCameraConfig::default()).unwrap();
    let w = WorkerHandle::spawn(|| {});
    w.send(Cmd::Open(OpenTarget::Addr(fake.local_addr())));
    wait(&w, |e| matches!(e, Event::Opened(_)));

    let seq0 = w.frames().seq();
    w.send(Cmd::StartLive {
        packet_size: None,
        timeout: Duration::from_secs(5),
    });
    wait(&w, |e| matches!(e, Event::AcqStarted | Event::AcqError(_)));
    let deadline = Instant::now() + Duration::from_secs(5);
    while w.frames().seq() < seq0 + 3 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    let f = w.frames().latest().expect("a frame");
    assert!(f.complete(), "status {:?}", f.status);
    let img = f.image.expect("image info");
    assert_eq!(f.data.len(), (img.width * img.height) as usize);
    assert_eq!(f.layout.parts.len(), 1, "single part layout");
    assert_eq!(f.layout.parts[0].width, img.width);
    assert!(f.layout.validate(f.data.len()).is_ok());
    assert!(w.stats().running && w.stats().frames >= 3);

    w.send(Cmd::StopLive);
    wait(&w, |e| matches!(e, Event::AcqStopped));
    assert!(!w.stats().running);

    w.send(Cmd::Snapshot {
        packet_size: None,
        timeout: Duration::from_secs(5),
    });
    let ev = wait(&w, |e| {
        matches!(e, Event::SnapshotDone { .. } | Event::AcqError(_))
    });
    assert!(matches!(ev, Event::SnapshotDone { ok: true }), "{ev:?}");
}

#[test]
fn file_access_unsupported_on_fake() {
    let fake = FakeCamera::start(FakeCameraConfig::default()).unwrap();
    let w = WorkerHandle::spawn(|| {});
    w.send(Cmd::Open(OpenTarget::Addr(fake.local_addr())));
    let ev = wait(&w, |e| matches!(e, Event::FileAccessInfo { .. }));
    assert!(
        matches!(&ev, Event::FileAccessInfo { supported: false, entries } if entries.is_empty()),
        "{ev:?}"
    );

    let path = std::env::temp_dir().join(format!("rx-fa-{}.bin", std::process::id()));
    w.send(Cmd::FileDownload {
        name: "UserSetCurrent".into(),
        path: path.clone(),
    });
    let Event::FileDone { op, result, .. } = wait(&w, |e| matches!(e, Event::FileDone { .. }))
    else {
        unreachable!()
    };
    assert_eq!(op, FileOp::Download);
    assert!(result.is_err());
    assert!(!path.exists());
}

/// The fake's XML with `Streamable` on a few features (the built-in XML has none).
fn streamable_fake() -> FakeCamera {
    let xml = String::from_utf8(minimal_genicam_xml(640, 480)).unwrap();
    let mut xml = xml;
    for open in [
        r#"<Integer Name="Gain">"#,
        r#"<Boolean Name="ReverseX">"#,
        r#"<Float Name="ExposureTime">"#,
    ] {
        xml = xml.replace(open, &format!("{open}<Streamable>Yes</Streamable>"));
    }
    FakeCamera::start(FakeCameraConfig {
        genicam_xml: Some(VendorXml::new(xml.into_bytes())),
        ..Default::default()
    })
    .unwrap()
}

#[test]
fn config_save_load_roundtrip() {
    let fake = streamable_fake();
    let w = WorkerHandle::spawn(|| {});
    w.send(Cmd::Open(OpenTarget::Addr(fake.local_addr())));
    wait(&w, |e| matches!(e, Event::Opened(_)));
    let write = |name: &str, value: Value| {
        w.send(Cmd::Write {
            name: name.into(),
            value,
        });
        let Event::Written { result, .. } = wait(&w, |e| matches!(e, Event::Written { .. })) else {
            unreachable!()
        };
        result.unwrap();
    };
    write("Gain", Value::Int(42));
    write("ReverseX", Value::Bool(true));
    write("ExposureTime", Value::Float(1234.0));

    let path = std::env::temp_dir().join(format!("rx-cfg-{}.cfg", std::process::id()));
    w.send(Cmd::SaveConfig { path: path.clone() });
    let Event::ConfigDone {
        op, result, source, ..
    } = wait(&w, |e| matches!(e, Event::ConfigDone { .. }))
    else {
        unreachable!()
    };
    assert_eq!(op, ConfigOp::Save);
    result.unwrap();
    assert_eq!(source, Some(ConfigSource::FeatureBag));
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("# {05D8C294-F295-4dfb-9D01-096BD04049F4}"));
    for line in ["Gain\t42", "ReverseX\t1", "ExposureTime\t1234"] {
        assert!(text.lines().any(|l| l == line), "{line} missing in\n{text}");
    }
    assert!(!text.contains("Width\t"), "not streamable");

    write("Gain", Value::Int(7));
    write("ReverseX", Value::Bool(false));
    w.send(Cmd::LoadConfig { path: path.clone() });
    let Event::ConfigDone {
        op, result, log, ..
    } = wait(&w, |e| matches!(e, Event::ConfigDone { .. }))
    else {
        unreachable!()
    };
    assert_eq!(op, ConfigOp::Load);
    result.unwrap();
    assert!(log.is_empty(), "{log:?}");
    wait(&w, |e| matches!(e, Event::FeaturesChanged));

    w.send(Cmd::Read {
        names: vec!["Gain".into(), "ReverseX".into()],
        invalidate: true,
    });
    let Event::States(states) = wait(&w, |e| matches!(e, Event::States(_))) else {
        unreachable!()
    };
    assert_eq!(states[0].1.value, Value::Int(42));
    assert_eq!(states[1].1.value, Value::Bool(true));
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn config_refused_while_live() {
    let fake = FakeCamera::start(FakeCameraConfig::default()).unwrap();
    let w = WorkerHandle::spawn(|| {});
    w.send(Cmd::Open(OpenTarget::Addr(fake.local_addr())));
    wait(&w, |e| matches!(e, Event::Opened(_)));
    w.send(Cmd::StartLive {
        packet_size: None,
        timeout: Duration::from_secs(5),
    });
    wait(&w, |e| matches!(e, Event::AcqStarted));
    let path = std::env::temp_dir().join(format!("rx-cfg-live-{}.cfg", std::process::id()));
    w.send(Cmd::SaveConfig { path: path.clone() });
    let Event::ConfigDone { result, .. } = wait(&w, |e| matches!(e, Event::ConfigDone { .. }))
    else {
        unreachable!()
    };
    assert!(result.unwrap_err().contains("live"));
    assert!(!path.exists());
}

#[test]
fn set_and_reset_aoi() {
    let fake = FakeCamera::start(FakeCameraConfig::default()).unwrap();
    let w = WorkerHandle::spawn(|| {});
    w.send(Cmd::Open(OpenTarget::Addr(fake.local_addr())));
    wait(&w, |e| matches!(e, Event::Opened(_)));
    let read = |names: &[&str]| {
        w.send(Cmd::Read {
            names: names.iter().map(|s| s.to_string()).collect(),
            invalidate: true,
        });
        let Event::States(states) = wait(&w, |e| matches!(e, Event::States(_))) else {
            unreachable!()
        };
        states
            .into_iter()
            .map(|(_, s)| match s.value {
                Value::Int(v) => v,
                other => panic!("not an int: {other:?}"),
            })
            .collect::<Vec<_>>()
    };
    let max = read(&["WidthMax", "HeightMax"]);

    w.send(Cmd::SetAoi(Some(rx_camera::aoi::AoiRequest {
        x: 16,
        y: 8,
        width: 32,
        height: 24,
    })));
    let Event::Written { result, .. } = wait(&w, |e| matches!(e, Event::Written { .. })) else {
        unreachable!()
    };
    result.unwrap();
    let v = read(&["Width", "Height", "OffsetX", "OffsetY"]);
    assert_eq!(v[0], 32);
    assert_eq!(v[1], 24);
    assert!(
        v[2] <= 16 && v[3] <= 8,
        "offsets rounded down to increments: {v:?}"
    );

    w.send(Cmd::SetAoi(None));
    wait(&w, |e| matches!(e, Event::Written { .. }));
    assert_eq!(
        read(&["Width", "Height", "OffsetX", "OffsetY"]),
        vec![max[0], max[1], 0, 0]
    );
}

/// Writes while streaming: a feature locked by `TLParamsLocked` (ExposureTime) and one that
/// changes the payload (Width) restart the stream; an unlocked one (Gain) does not.
#[test]
fn live_writes_restart_only_when_needed() {
    let fake = FakeCamera::start(FakeCameraConfig::default()).unwrap();
    let w = WorkerHandle::spawn(|| {});
    w.send(Cmd::Open(OpenTarget::Addr(fake.local_addr())));
    let Event::Opened(session) = wait(&w, |e| matches!(e, Event::Opened(_))) else {
        unreachable!()
    };
    assert!(session.stream_locked.contains("ExposureTime"));
    assert!(!session.stream_locked.contains("Gain"));
    w.send(Cmd::StartLive {
        packet_size: None,
        timeout: Duration::from_secs(5),
    });
    wait(&w, |e| matches!(e, Event::AcqStarted));

    // Collects events up to the Written for `name`.
    let write = |name: &str, value: Value| -> (Result<(), String>, Option<String>) {
        w.send(Cmd::Write {
            name: name.into(),
            value,
        });
        let mut restarted = None;
        loop {
            match wait(&w, |e| {
                matches!(
                    e,
                    Event::Written { .. } | Event::StreamRestarted { .. } | Event::AcqError(_)
                )
            }) {
                Event::StreamRestarted { feature, reason } => {
                    assert_eq!(feature, name);
                    restarted = Some(reason);
                }
                Event::Written { result, .. } => return (result, restarted),
                Event::AcqError(e) => panic!("acquisition error: {e}"),
                _ => unreachable!(),
            }
        }
    };
    let frame_after = |seq: u64| {
        let deadline = Instant::now() + Duration::from_secs(5);
        while w.frames().seq() <= seq + 1 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        w.frames().latest().expect("frames keep coming")
    };

    let (r, restarted) = write("Gain", Value::Int(2));
    r.unwrap();
    assert_eq!(restarted, None, "Gain is not locked while streaming");

    let (r, restarted) = write("ExposureTime", Value::Float(1234.0));
    r.unwrap();
    assert_eq!(restarted.as_deref(), Some("locked while streaming"));
    assert!(w.stats().running);

    let (r, restarted) = write("Width", Value::Int(320));
    r.unwrap();
    assert!(restarted.is_some(), "Width changes the payload / layout");
    let f = frame_after(w.frames().seq());
    assert_eq!(f.layout.parts[0].width, 320);
    assert!(f.complete());

    w.send(Cmd::Read {
        names: vec!["ExposureTime".into()],
        invalidate: true,
    });
    let Event::States(states) = wait(&w, |e| matches!(e, Event::States(_))) else {
        unreachable!()
    };
    assert_eq!(states[0].1.value, Value::Float(1234.0));

    w.send(Cmd::StopLive);
    wait(&w, |e| matches!(e, Event::AcqStopped));
}
