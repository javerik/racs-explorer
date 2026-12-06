//! Against a real camera, opt-in: `RX_CAMERA_IP=<ip> cargo test -p rx-camera --test worker_real
//! -- --ignored --nocapture`. Leaves the camera configuration unchanged: features are written
//! back with the value they already have.

use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::{Duration, Instant};

use rx_camera::feature_model::Value;
use rx_camera::worker::{Cmd, Event, OpenTarget, WorkerHandle};

fn wait(w: &WorkerHandle, secs: u64, pred: impl Fn(&Event) -> bool) -> Event {
    let deadline = Instant::now() + Duration::from_secs(secs);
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

fn read(w: &WorkerHandle, name: &str) -> Value {
    w.send(Cmd::Read {
        names: vec![name.into()],
        invalidate: true,
    });
    let Event::States(s) = wait(w, 10, |e| matches!(e, Event::States(_))) else {
        unreachable!()
    };
    s[0].1.value.clone()
}

#[test]
#[ignore = "needs a real camera: RX_CAMERA_IP"]
fn live_rewrite_restarts_stream_only_for_locked_features() {
    let ip: Ipv4Addr = std::env::var("RX_CAMERA_IP")
        .expect("RX_CAMERA_IP")
        .parse()
        .unwrap();
    let w = WorkerHandle::spawn(|| {});
    w.send(Cmd::Open(OpenTarget::Addr(SocketAddrV4::new(ip, 3956))));
    let Event::Opened(session) = wait(&w, 20, |e| {
        matches!(e, Event::Opened(_) | Event::OpenFailed(_))
    }) else {
        panic!("open failed")
    };
    println!(
        "{} features lock while streaming",
        session.stream_locked.len()
    );
    w.send(Cmd::StartLive {
        packet_size: None,
        timeout: Duration::from_secs(5),
    });
    wait(&w, 10, |e| matches!(e, Event::AcqStarted));

    // (feature, expect a restart)
    let mut checks = vec![("PixelFormat", true), ("ExposureTime", true)];
    // A selector is not locked: switching it is a plain live write.
    if session.meta.get("RegionSelector").is_some() {
        checks.push(("RegionSelector", false));
    }
    for (name, restart) in checks {
        let v = read(&w, name);
        let seq = w.frames().seq();
        let t = Instant::now();
        w.send(Cmd::Write {
            name: name.into(),
            value: v.clone(),
        });
        let mut restarted = None;
        let result = loop {
            match wait(&w, 20, |e| {
                matches!(
                    e,
                    Event::Written { .. } | Event::StreamRestarted { .. } | Event::AcqError(_)
                )
            }) {
                Event::StreamRestarted { reason, .. } => restarted = Some(reason),
                Event::Written { result, .. } => break result,
                Event::AcqError(e) => panic!("{name}: acquisition error {e}"),
                _ => unreachable!(),
            }
        };
        result.unwrap_or_else(|e| panic!("{name}: {e}"));
        println!("{name} = {v:?}: restart {restarted:?} in {:?}", t.elapsed());
        assert_eq!(restarted.is_some(), restart, "{name}");
        let deadline = Instant::now() + Duration::from_secs(5);
        while w.frames().seq() < seq + 3 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(w.frames().seq() >= seq + 3, "{name}: frames keep coming");
        assert!(w.stats().running);
    }
    w.send(Cmd::StopLive);
    wait(&w, 10, |e| matches!(e, Event::AcqStopped));
    w.send(Cmd::Close);
    wait(&w, 10, |e| matches!(e, Event::Closed));
}
