//! `rx.frame` against frames built here, with a mock host that answers the frame requests.

use std::sync::Arc;
use std::time::Duration;

use rx_camera::acquisition::Frame;
use rx_data::layout::{Layout, PartDesc};
use rx_data::norming::PixelNorming;
use rx_data::pixel::PixelFormat;
use rx_data::region_id::{Purpose, RegionId};
use rx_script::api::frame::FrameApi;
use rx_script::{
    AllowAll, HostSide, Origin, ScriptConfig, ScriptHandle, ScriptRuntime, ScriptState,
};

fn frame(id: u64, width: u32, height: u32, data: Vec<u8>, bits16: bool) -> Arc<Frame> {
    let pixel_format = if bits16 {
        PixelFormat::Mono16
    } else {
        PixelFormat::Mono8
    };
    let part = PartDesc {
        offset: 0,
        size: data.len(),
        width,
        height,
        pixel_format,
        purpose: Purpose::Range,
        region_id: RegionId(0),
        source_id: 0,
        stride: pixel_format.row_bytes(width as usize),
        padding: 0,
        offset_x: 0,
        offset_y: 0,
    };
    Arc::new(Frame::from_parts(
        id,
        id * 1000,
        Layout { parts: vec![part] },
        data,
        vec![PixelNorming::default()],
    ))
}

fn spawn(source: &str) -> (ScriptHandle, HostSide) {
    let (runtime, host) = ScriptRuntime::new(ScriptConfig {
        modules: vec![Arc::new(FrameApi)],
        ..Default::default()
    });
    let script = runtime.spawn(source, Origin::Console, Arc::new(AllowAll));
    (script, host)
}

fn answer(host: &HostSide, frame: &Arc<Frame>) {
    while let Ok(request) = host.requests.try_recv() {
        match request.op.as_str() {
            "current" | "wait" => request.reply.send(Ok((
                Vec::new(),
                Some(Box::new(frame.clone()) as Box<dyn std::any::Any + Send>),
            ))),
            _ => request.unsupported(),
        }
    }
}

fn run(source: &str, frame: Arc<Frame>) -> (ScriptState, Vec<String>) {
    let (script, host) = spawn(source);
    loop {
        answer(&host, &frame);
        if script.state() != ScriptState::Running {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let state = script.join();
    answer(&host, &frame);
    let output = host.output.try_iter().map(|line| line.text).collect();
    (state, output)
}

fn small_frame() -> Arc<Frame> {
    // 4x2 Mono8: row 0 = 0 2 4 7, row 1 = 1 1 1 1
    frame(7, 4, 2, vec![0, 2, 4, 7, 1, 1, 1, 1], false)
}

#[test]
fn current_frame_and_parts() {
    let (state, output) = run(
        "local f = assert(rx.frame.current())
         print(f:id(), f:timestamp(), #f:parts())
         local p = f:parts()[1]
         print(p.index, p.purpose, p.region_id, p.width, p.height, p.pixel_format)",
        small_frame(),
    );
    assert_eq!(state, ScriptState::Finished, "{output:?}");
    assert_eq!(output, ["7\t7000\t1", "1\tRange\t0\t4\t2\tMono8"]);
}

#[test]
fn pixels_rows_columns_and_tables() {
    let (state, output) = run(
        "local f = assert(rx.frame.current())
         assert(f:get(1, 0, 0) == 0 and f:get(1, 3, 0) == 7)
         assert(f:get(1, 9, 9) == nil)
         assert(f:get_normed(1, 3, 0) == 7)
         local row = f:row(1, 0)
         assert(#row == 4 and row[1] == 0 and row[4] == 7)
         local column = f:column(1, 0)
         assert(#column == 2 and column[1] == 0 and column[2] == 1)
         local all = f:to_table(1)
         assert(#all == 2 and #all[1] == 4 and all[1][4] == 7 and all[2][1] == 1)
         print('ok')",
        small_frame(),
    );
    assert_eq!(state, ScriptState::Finished, "{output:?}");
    assert_eq!(output, ["ok"]);
}

#[test]
fn statistics_with_rectangles() {
    let (state, output) = run(
        "local f = assert(rx.frame.current())
         local s = f:stats(1)
         assert(s.count == 8 and s.min == 0 and s.max == 7)
         assert(math.abs(s.mean - 17/8) < 1e-9)
         assert(math.abs(s.std - math.sqrt(36.875/8)) < 1e-9)
         assert(s.range == 7)
         local row = f:stats(1, {x0 = 0, y0 = 0, x1 = 3, y1 = 0})
         assert(row.count == 4 and row.min == 0 and row.max == 7)
         local column = f:stats(1, {0, 0, 0, 1})
         assert(column.count == 2 and column.mean == 0.5)
         print('ok')",
        small_frame(),
    );
    assert_eq!(state, ScriptState::Finished, "{output:?}");
    assert_eq!(output, ["ok"]);
}

#[test]
fn profile_linefit_detrend_and_thresholds() {
    let (state, output) = run(
        "local f = assert(rx.frame.current())
         local profile = f:profile(1, 0, 0, 3, 0)
         assert(#profile == 4 and profile[1].raw == 0 and profile[4].raw == 7)
         assert(profile[1].px == 0 and profile[4].px == 3 and profile[1].py == 0)
         local fit = f:linefit({1, 2, 3, 4})
         assert(math.abs(fit.slope - 1) < 1e-9)
         assert(math.abs(fit.intercept - 1) < 1e-9)
         assert(fit.inliers == 4)
         local detrended = f:detrend({1, 2, 3})
         for i = 1, 3 do assert(math.abs(detrended[i] - 2) < 1e-9) end
         assert(f:threshold_count(1, 2, 4) == 2)
         assert(f:threshold_count(1, 0, 1, {x0 = 0, y0 = 0, x1 = 0, y1 = 1}) == 2)
         local histogram = f:histogram(1, 8)
         assert(histogram.total == 8 and histogram.lo == 0 and histogram.hi == 255)
         assert(#histogram.counts == 8)
         local sum = 0
         for _, count in ipairs(histogram.counts) do sum = sum + count end
         assert(sum == 8)
         local part = f:histogram(1, 4, {x0 = 0, y0 = 0, x1 = 3, y1 = 0})
         assert(part.total == 4)
         print('ok')",
        small_frame(),
    );
    assert_eq!(state, ScriptState::Finished, "{output:?}");
    assert_eq!(output, ["ok"]);
}

#[test]
fn wait_returns_a_frame() {
    let (state, output) = run(
        "local f = assert(rx.frame.wait{timeout_ms = 1000})
         print(f:id())",
        small_frame(),
    );
    assert_eq!(state, ScriptState::Finished, "{output:?}");
    assert_eq!(output, ["7"]);
}

#[test]
fn to_table_refuses_oversized_parts() {
    let width = 1_000_001u32;
    let big = frame(1, width, 1, vec![0u8; width as usize], false);
    let (state, output) = run(
        "local f = assert(rx.frame.current())
         local ok, err = pcall(f.to_table, f, 1)
         assert(not ok and tostring(err):find('too large'))
         print('ok')",
        big,
    );
    assert_eq!(state, ScriptState::Finished, "{output:?}");
    assert_eq!(output, ["ok"]);
}
