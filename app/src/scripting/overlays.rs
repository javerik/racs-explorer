//! Host side of the image overlays of scripts (#33): `rx.image.overlay`, `overlays` and
//! `clear_overlays`.
//!
//! Each script owns its overlays: single ones by handle id and the list of its last `overlays`
//! call. They are dropped when the script ends ([`tick`]). The image view gets the combined list
//! as one `Arc` copied in every frame; it is rebuilt only when something changed.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

use rx_script::api::overlay::{ImageOverlay, OverlayPut};
use rx_script::{HostRequest, HostValue, ScriptId, ScriptState};

use crate::app::ExplorerApp;

/// What the image view draws, in drawing order.
pub type Shown = Arc<Vec<ImageOverlay>>;

#[derive(Default)]
struct Owned {
    /// From `rx.image.overlay`, by handle id (creation order).
    single: BTreeMap<i64, ImageOverlay>,
    /// The list of the last `rx.image.overlays` call.
    batch: Vec<ImageOverlay>,
}

/// Part of [`super::host_app::State`].
#[derive(Default)]
pub struct State {
    by_script: BTreeMap<ScriptId, Owned>,
    shown: Shown,
    changed: bool,
}

impl State {
    /// Every script's overlays: scripts by start order, each one's list below its single ones.
    pub fn shown(&self) -> Shown {
        self.shown.clone()
    }

    fn rebuild(&mut self) {
        if !std::mem::take(&mut self.changed) {
            return;
        }
        let all = self
            .by_script
            .values()
            .flat_map(|owned| owned.batch.iter().chain(owned.single.values()))
            .cloned()
            .collect();
        self.shown = Arc::new(all);
    }

    fn owned(&mut self, script: ScriptId) -> &mut Owned {
        self.changed = true;
        self.by_script.entry(script).or_default()
    }
}

/// Answers the `overlay*` requests of `rx.image`.
pub fn handle(app: &mut ExplorerApp, mut req: HostRequest) {
    let state = &mut app.scripting.app.overlays;
    let payload = req.payload.take();
    match (req.op.as_str(), req.args.as_slice()) {
        ("overlay_put", []) => {
            let Some(Ok(put)) = payload.map(|p| p.downcast::<OverlayPut>()) else {
                return req.reply.fail("no overlay");
            };
            let OverlayPut { id, overlay } = *put;
            state.owned(req.script).single.insert(id, overlay);
        }
        ("overlays", []) => {
            let Some(Ok(list)) = payload.map(|p| p.downcast::<Vec<ImageOverlay>>()) else {
                return req.reply.fail("no overlay list");
            };
            state.owned(req.script).batch = *list;
        }
        ("overlay_remove", [HostValue::Int(id)]) => {
            state.owned(req.script).single.remove(id);
        }
        ("overlay_clear", []) => {
            state.changed = true;
            state.by_script.remove(&req.script);
        }
        _ => return req.unsupported(),
    }
    req.reply.ok(Vec::new());
}

/// Once per frame, after the requests: drops the overlays of scripts that ended and rebuilds the
/// shown list if anything changed.
pub fn tick(app: &mut ExplorerApp) {
    let running: HashSet<ScriptId> = app
        .scripting
        .scripts
        .iter()
        .filter(|s| s.state() == ScriptState::Running)
        .map(|s| s.info().id)
        .collect();
    let state = &mut app.scripting.app.overlays;
    let before = state.by_script.len();
    state.by_script.retain(|id, _| running.contains(id));
    state.changed |= state.by_script.len() != before;
    state.rebuild();
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use rx_script::api::overlay::{OverlayShape, DEFAULT_COLOR};
    use rx_script::{AllowAll, ScriptState};

    use super::*;
    use crate::actions::AppAction;
    use crate::scripting::test_rig::ScriptRig;

    const WAIT: Duration = Duration::from_secs(20);

    fn wait(rig: &mut ScriptRig, what: &str, done: impl Fn(&ScriptRig) -> bool) {
        let start = Instant::now();
        while !done(rig) {
            assert!(start.elapsed() < WAIT, "{what}");
            std::thread::sleep(Duration::from_millis(2));
            rig.frame();
        }
    }

    /// Starts a script and waits until it printed `ready`.
    fn spawn(rig: &mut ScriptRig, source: &str) -> ScriptId {
        let id = rig.spawn_with(source, Arc::new(AllowAll));
        wait(rig, "script ready", |rig| {
            let out = rig.output_of(id);
            let running = rig.app.scripting.state(id) == Some(ScriptState::Running);
            assert!(running, "{out}");
            out.contains("ready")
        });
        rig.frame();
        id
    }

    fn shown(rig: &ScriptRig) -> Vec<OverlayShape> {
        let overlays = rig.app.scripting.app.overlays.shown();
        overlays.iter().map(|o| o.shape.clone()).collect()
    }

    #[test]
    fn overlays_are_created_changed_and_removed() {
        let mut rig = ScriptRig::new();
        let id = spawn(
            &mut rig,
            r##"local m = rx.image.overlay{kind = "marker", x = 5, y = 6}
               local t = rx.image.overlay{kind = "text", x = 1, y = 2, text = "a"}
               local r = rx.image.overlay{kind = "rect", x0 = 0, y0 = 0, x1 = 9, y1 = 9}
               t:set{text = 42, color = "#ff0000"}
               r:remove()
               r:remove()
               local ok, err = pcall(r.set, r, {x0 = 1})
               print(ok, err)
               ok, err = pcall(rx.image.overlay, {kind = "marker", x = 1})
               print(ok, err)
               print("ready")
               rx.sleep(1e6)"##,
        );
        let out = rig.output_of(id);
        assert!(out.contains("the overlay was removed"), "{out}");
        assert!(out.contains("y is required"), "{out}");
        assert_eq!(
            shown(&rig),
            [
                OverlayShape::Marker { at: [5.0, 6.0] },
                OverlayShape::Text {
                    at: [1.0, 2.0],
                    text: "42".into()
                },
            ]
        );
        let overlays = rig.app.scripting.app.overlays.shown();
        assert_eq!(overlays[0].color, DEFAULT_COLOR);
        assert_eq!(overlays[1].color, [255, 0, 0, 255]);

        // They go with the script.
        rig.app.scripting.stop(id);
        wait(&mut rig, "overlays removed on stop", |rig| {
            shown(rig).is_empty()
        });
    }

    #[test]
    fn overlays_keep_the_script_running_until_cleared() {
        let mut rig = ScriptRig::new();
        let (state, out) = rig.run(
            r#"rx.image.overlay{kind = "circle", x = 5, y = 5, r = 3}
               rx.image.overlays{{kind = "marker", x = 1, y = 1}}
               rx.image.clear_overlays()
               print("cleared")"#,
        );
        assert_eq!(state, ScriptState::Finished, "{out}");
        assert!(shown(&rig).is_empty());

        // Without clearing, the script keeps running while it has overlays.
        let id = rig.spawn_with(
            r#"rx.image.overlay{kind = "line", x0 = 0, y0 = 0, x1 = 5, y1 = 5}"#,
            Arc::new(AllowAll),
        );
        wait(&mut rig, "line shown", |rig| shown(rig).len() == 1);
        for _ in 0..20 {
            rig.frame();
        }
        assert_eq!(rig.app.scripting.state(id), Some(ScriptState::Running));
        rig.app.scripting.stop(id);
        wait(&mut rig, "line removed", |rig| shown(rig).is_empty());
    }

    #[test]
    fn a_batch_replaces_the_previous_batch() {
        let mut rig = ScriptRig::new();
        let id = spawn(
            &mut rig,
            r#"rx.image.overlay{kind = "text", x = 0, y = 0, text = "n"}
               local function markers(n)
                 local list = {}
                 for i = 1, n do list[i] = {kind = "marker", x = i, y = 2 * i} end
                 return list
               end
               for round = 1, 30 do rx.image.overlays(markers(200)) end
               rx.image.overlays(markers(3))
               print("ready")
               rx.sleep(1e6)"#,
        );
        let shapes = shown(&rig);
        // The list is drawn below the single overlays, which stay.
        assert_eq!(shapes.len(), 4, "{shapes:?}");
        assert_eq!(shapes[2], OverlayShape::Marker { at: [3.0, 6.0] });
        assert!(matches!(shapes[3], OverlayShape::Text { .. }));

        // A second script's overlays come after the first's and stay when the first stops.
        let other = spawn(
            &mut rig,
            r#"rx.image.overlays{{kind = "circle", x = 1, y = 1, r = 1}} print("ready") rx.sleep(1e6)"#,
        );
        assert_eq!(shown(&rig).len(), 5);
        rig.app.scripting.stop(id);
        wait(&mut rig, "first script's overlays removed", |rig| {
            shown(rig).len() == 1
        });
        rig.app.scripting.stop(other);
        wait(&mut rig, "all removed", |rig| shown(rig).is_empty());
    }

    #[test]
    fn many_markers_per_frame_from_frame_shown() {
        let mut rig = ScriptRig::new();
        rig.open_fake();
        let id = spawn(
            &mut rig,
            r#"local frames = 0
               rx.on("frame_shown", function()
                 frames = frames + 1
                 local list = {}
                 for i = 0, 199 do
                   list[#list + 1] = {kind = "marker", x = (i * 37 + frames) % 640, y = (i * 53) % 480}
                 end
                 rx.image.overlays(list)
                 if frames == 10 then print("ten frames") end
               end)
               print("ready")"#,
        );
        rig.dispatch(AppAction::StartLive).expect("start live");
        let start = Instant::now();
        let mut slowest = Duration::ZERO;
        while !rig.output_of(id).contains("ten frames") {
            assert!(start.elapsed() < WAIT, "{}", rig.output_of(id));
            std::thread::sleep(Duration::from_millis(2));
            let frame = Instant::now();
            rig.frame();
            slowest = slowest.max(frame.elapsed());
        }
        assert_eq!(shown(&rig).len(), 200);
        // Answering a batch is a swap: no GUI frame waits for the script.
        assert!(slowest < Duration::from_millis(500), "{slowest:?}");
        rig.dispatch(AppAction::StopLive).expect("stop live");
        rig.app.scripting.stop(id);
    }

    #[test]
    fn overlay_text_is_drawn_over_the_image() {
        let mut rig = ScriptRig::new();
        rig.open_fake();
        rig.dispatch(AppAction::Snapshot).expect("snapshot");
        wait(&mut rig, "image", |rig| rig.app.state.shown.is_some());
        let is_label = |t: &(String, egui::Rect)| t.0 == "overlay #33" && t.1.is_positive();
        assert!(!rig.drawn_texts(Vec::new()).iter().any(is_label));

        let id = spawn(
            &mut rig,
            r##"rx.image.overlay{kind = "text", x = 10, y = 10, text = "overlay #33", fill = "#000000aa"}
               print("ready") rx.sleep(1e6)"##,
        );
        let texts = rig.drawn_texts(Vec::new());
        assert!(texts.iter().any(is_label), "{texts:?}");

        rig.app.scripting.stop(id);
        wait(&mut rig, "overlay removed", |rig| shown(rig).is_empty());
        assert!(!rig.drawn_texts(Vec::new()).iter().any(is_label));
    }
}
