# Architecture

Source of truth for crate layout and threading. Decisions: see docs/decisions/.
Camera formats, processing rules and pitfalls: docs/camera-behaviour.md.

### Decisions (confirmed with the user)

| # | Decision |
|---|---|
| D1 | GUI is **eframe/egui + wgpu**: own plot area for the analysis views (ADR 0005), `egui_plot` for profile plots, custom wgpu paint callbacks for the 2D image (GPU LUT colouring) and the 3D surface view. |
| D2 | aravis-port is **pinned at v0.3.0, unchanged** (git dep `tag = "v0.3.0"`). Every gap is worked around in the app (docs/aravis-port-v0.3.0.md A.3). |
| D3 | Targets are **Linux x86_64 and Windows x86_64**. |
| D4 | **Metric (mm) features are deferred.** Calibration through a runtime-loaded library, mm units and the calibration view come last, behind a `Calibration` trait. Pixel and PixelNorming units ship first. |
| D5 | **GenDC containers are pure Rust** (EMVA GenDC spec plus vendor part types), verified against sample `.gendc` files from a C6. **TokenDecoderLib is loaded at runtime** with `libloading` and stays optional. |
| D6 | **Documentation is a deliverable.** Everything needed to continue is in `docs/` plus `CLAUDE.md`, and `docs/roadmap.md` is updated at the end of every work session. |

Features that are out of scope stay in `docs/features.md` as `oos` with a reason; they are never silently dropped.

Cargo workspace (edition 2021, MSRV ≥ 1.82 as aravis-port requires). `#![forbid(unsafe_code)]` everywhere except `rx-token` (FFI).

| Crate | Responsibility | Depends on |
|---|---|---|
| `crates/rx-data` | **Pure logic, no I/O, heavily unit-tested.** Pixel formats (PFNC codes, Mono12p/Mono10p unpacking); RegionID bit layout; buffer-layout model (`Layout { parts: Vec<PartDesc{offset,size,w,h,pixfmt,purpose,region_id,source_id,stride}> }`); legacy interleaved layout (DC0/1/2 × AOIs); SFNC multipart layout; data views (8/16-bit typed slices); profile sampling (`pointAt` line raster); area/line statistics; robust line fit and detrend; PixelNorming; whole-image statistics; palette `.pal` parser and the bundled palettes (formulas, control points and open colour maps, computed once; former names resolve through an alias table). | – |
| `crates/rx-camera` | Device layer on `aravis-port` v0.3.0: NIC enumeration (`if-addrs`) and per-NIC discovery; connect; **app-side `GenApiTree`** built from `camera.genicam_xml()` with a `RegisterAccess` impl over `Device::read_memory/write_memory` (plus `read_register/write_register` for 4-byte legacy access on C6-type devices); GenICam XML **metadata parser** (`quick-xml`: DisplayName, ToolTip, Description, Visibility, pIsAvailable, ImposedAccessMode/AccessMode, PollingTime, Streamable, Representation, Unit, pSelected / selector tree); feature model with typed get/set; FileAccess protocol (FileSelector / FileOperationSelector / FileOpenMode / FileAccessOffset / FileAccessLength / FileAccessBuffer via `register_range` + memory r/w); raw GVCP ForceIP (cmd 0x0004) and persistent IP; GVCP **message channel** (UDP socket, `GevMCPHostPort` 0x0B00, `GevMCDA` 0x0B10, `GevMCTT` 0x0B14, `GevMCRC` 0x0B18) for events (camera log event 0x9300); multipart enable (SCC 0x0D20 / SCCFG 0x0D24, bit 0x40); config save/load (UserSetCurrent file, else GenApi feature-bag text format); preliminary layout builder from the node map; **acquisition worker** (`start_stream_channel_with_config`, latest-frame-wins). | aravis-port, rx-data |
| `crates/rx-io` | TIFF 8/16 read/write (`tiff` crate: uncompressed, MinIsBlack, Software="racs-explorer"); `.bin` raw; `.xyz` ASCII; binary `.stl`; profile CSV/JSON export; **GenDC container read/write** (descriptor, components, parts: Image2D, Token, Chunk/Metadata, File (UserSet JSON), Calib3D); `.cfg` (feature-bag text). | rx-data |
| `crates/rx-token` | `libloading` wrapper for TokenDecoderLib (C ABI in the crate docs); searches `RX_TOKEN_DECODER_LIB`, the app dir, an installed SDK and the library path. Optional: the feature is greyed out when the library is absent. | rx-data |
| `crates/rx-llm` | Blocking OpenAI-compatible chat client (`ureq` 3 + rustls): provider presets (OpenRouter, Ollama, LM Studio, llama.cpp, custom), `GET /models`, streaming SSE chat with tool calls and cancellation, typed HTTP errors. Provider settings hold only a keyring reference; secrets live in the OS credential store (`keyring`: Secret Service on Linux, Credential Manager on Windows). Run on a worker thread, never the GUI thread. | – |
| `crates/rx-metric` (M7) | `trait Calibration { fn sensor_to_world(&self,u,v,g)->Option<[f64;3]>; metadata… }`. The `PixelNorming` impl ships first. An implementation on a runtime-loaded calibration library comes later (ADR 0003). | rx-data |
| `crates/rx-script` | Lua scripting contract (ADR 0006): runtime with one thread per script, host protocol, binding registry, capabilities and permission gate. No egui, no camera I/O (`rx.frame` adds the frame type and `rx-data` algorithms). | – |
| `crates/rx-agent` | What AI agents can do, for MCP server and chat alike: tool definitions with JSON schemas, argument checks, approval policy, result formatting and the agent's instructions (`instructions.md`). Also the MCP server (ADR 0007). No GUI. | rx-script |
| `app` (bin `racs-explorer`) | eframe app: `workspace.rs` (fixed image + shared area for N × LinePlot / 3D / Statistics, ADR 0005), side panels (Cameras, Features, Details); menus, toolbars, shortcuts; device dialog; preferences; wizards; settings persistence (`serde` + `directories` for config, eframe storage for the layout); CLI (`clap`). | all |

### Threading and data flow

The GUI must never block on GVCP.

- **CameraWorker thread** owns the `Camera`. The GUI sends `Cmd` messages (read/write feature, execute, file up/download, start/stop/snapshot, save/load config) over a crossbeam channel. Replies and `Event`s (feature changed, log line, error, connection lost via `has_control()==false`, stream statistics) come back over another channel. Every reply calls `ctx.request_repaint()`.
- **Acquisition thread** pops buffers from the `BufferPoolHandle`:
  1. Checks `BufferStatus` and counts corrupt frames.
  2. Validates the layout and rebuilds it if `PayloadSize` or `PixelFormat` changed.
  3. Decodes into an `Arc<Frame { layout, data: Arc<[u8]>, views, stats, ts }>`.
  4. Publishes through an `ArcSwap` slot: the GUI takes the latest frame each repaint, so the latest frame wins.
  5. Recycles the buffer.

  It also computes FrameRate, Bandwidth and stream statistics. The GUI counts DisplayRate.
- **Image render thread** (`app/src/render.rs`, #52): the image view sends the newest frame and its look (part, range
  mode / manual window, Zeros, palette, token decoder preferences) through a newest-wins mailbox
  (`rx_data::latest::Latest`). The thread decodes the part, computes min / max and the range histogram, colours it into
  an `egui::ColorImage` and wakes the GUI, which only swaps the result in and uploads the texture (GUI thread ≈ 0.4 ms
  per frame instead of ≈ 8 ms for a C7 Mono8 image). Only colouring changes (range drag, palette) reuse the decoded
  part. The token decoder's thread-local state lives on this thread. `state.shown` and `image.current` are the frame
  and part of the image on screen; actions that change the image (open image / GenDC, select part, `rx.io.show`,
  queued actions) wait for the render (`settle`, at most 5 s) so the next action sees it.
- **Presentation:** wgpu with `AutoVsync` and `desired_maximum_frame_latency = 1`, so every repaint is paced by the
  screen and finds the newest render. The display rate cannot exceed the screen's refresh rate; the stream bar says so
  when that is the limit (`rx_data::display`: refresh estimated from the repaint intervals).
- **Event thread** receives message-channel packets.
- **Polling:** a GUI-side scheduler sends feature reads for nodes with PollingTime, at ≥500 ms.
- **Views** (line, 3D, statistics) recompute only when a new frame id arrives and "Auto Update" is on, or on a one-shot request.

### Scripting

`rx-script` runs each Lua script on its own thread (ADR 0006). The host (GUI or headless) creates a `ScriptRuntime` and
keeps the `HostSide`:

```text
script thread                                        host
rx.camera.set(…) ── HostRequest {ns, op, args} ──▶   drained each frame (also headless)
   waits         ◀── HostReply ───────────────────   answered now or later, from any thread
print, errors    ── ScriptOutput ────────────────▶   console
rx.sleep, idle   ◀── HookEvent ───────────────────   ScriptHandle::deliver (never blocks)
```

- **New namespace:** implement `ApiModule` next to the feature and add it to `ScriptConfig::modules` (and to
  `rx_script::docs::modules` for the reference). `Registry::function` installs a function together with its signature,
  documentation, permission and example; the registry exports them as JSON and Markdown.
- **Reference:** `cargo run -p rx-script --example gen-api-docs` writes `docs/scripting/api.{md,json}`; the app crate
  writes `docs/scripting/hooks.md` from `AppHook::REFERENCE`. Normal `cargo test` fails when a committed file is stale
  (`RX_UPDATE_DOCS=1` rewrites them). The guide and runnable examples live in `docs/scripting/`.
- **Events:** a module receives them with `ScriptCtx::on_event` and holds a `KeepAlive` while it has subscriptions or windows.
- **Hooks:** scripts subscribe with `rx.on`. `app/src/scripting/hooks.rs` forwards every `AppHook` at the end of a frame;
  `frame_shown` is thinned out to the latest one. `ExplorerApp::dispatch` parks an action while scripts with a matching
  `before_*` hook decide, and returns `{"parked": true}`; the action runs in a later frame (at the latest after
  `script_veto_ms`) unless one of them cancels it. Parked actions keep their order, but others may overtake them.
- **Permissions:** the `PermissionGate` given at spawn runs on the script thread and may wait for the user.
- **Command line:** `--script` starts a script once the camera is open (`app/src/scripting/start.rs`). `--headless` runs
  the same `ExplorerApp` frames without a window or wgpu (`headless.rs`); namespaces that need a window fail there.
- **Repaint:** `ScriptConfig::wake` is called after every request, output line and state change.

### AI agents

`app/src/ai/bridge.rs` runs the tools of `rx-agent`. MCP server and chat call them from their own threads with an
`AgentBridge` and wait on the returned receiver; the GUI thread runs the calls once per frame and answers slow ones later.

- Read-only tools run directly. The user approves the code of every `run_lua` call; no Lua code counts as read-only.
- The scripts have the origin `Origin::Agent`: they are asked about every permission, whatever the user always allows
  their own scripts.
- `run_lua` answers when the script ends, or when its main chunk has returned and only windows or hooks keep it alive
  (`ScriptHandle::waits_for_events`): then it runs on in the background without a timeout, the agent sees it in
  `get_app_state.background_scripts` and ends it with `stop_script` (own client only, no approval). A main chunk that
  does not return within `timeout_ms` is stopped.
- `create_plugin` needs no approval at the policy level because the host's form is the approval:
  `app/src/scripting/plugin_create.rs` shows the draft (permissions it does not declare but the code seems to use are
  shown unticked), signs the package with the local key (`scripting/local_key.rs`, private key in the OS keyring,
  public key trusted as "Local plugins") on a worker thread, installs it through `PluginRegistry::install_made` and
  only then answers the agent. The chat and the editor open the same form for their code.
- `app/src/ai/mcp.rs` starts and stops the MCP server (`rx_agent::mcp`, `docs/scripting/mcp.md`), whose threads use the bridge
  like everybody else. `--headless` has nobody to ask: `run_lua` only runs with `--mcp-grant`.

`app/src/ai/chat.rs` is the chat panel. Every question starts a thread that streams the answer with `rx-llm`, calls the
tools and sends text and messages to the GUI thread, which keeps the history. Stop drops that channel, sets the cancel
flag and stops the chat's scripts that have not answered yet (background windows stay). Nothing is sent unless AI is on and a provider and a model are chosen.
The chat's ⚡ toggle (auto-approve, off at every start, not saved) runs its `run_lua` calls without the code dialog and
allows them `camera-write`, `camera-files` and `app-control`; file, network and process permissions are still asked.
Only the chat's bridge (`AgentBridge::for_chat`) carries the flag, so MCP clients cannot claim it by name, and the
gate reads the flag on every check, so turning it off takes effect in running code at once.

## Reuse

- aravis-port v0.3.0 API (docs/aravis-port-v0.3.0.md A.1). Local copy for reading: `/mnt/git/Git/javerik/rustcamserve/aravis-port` (`git -C … show v0.3.0:<path>`).
- `aravis-port-fakecamera` v0.3.0 as a dev-dependency for all integration tests. It provides vendor XML mode, Linescan3D Coord3D_C16, Scan3d scale/offset, frame-rate pacing, `set_unresponsive` for connection-lost tests, and a `FrameSource` trait for deterministic frames.
- rustcamserve patterns: NIC discovery with `if-addrs` (`/mnt/git/Git/javerik/rustcamserve/src/controller/discovery_net.rs`, `transport.rs`) and pixel-format handling (`src/models/pixel.rs`).
- Bundled assets: wizard trigger diagrams (`app/assets/wizard/`), Phosphor icon font and IBM Plex (`app/assets/fonts/`).

## Verification

- `cargo test --workspace`: `rx-data` unit tests (layouts, unpacking, raster, stats, line fit, palettes, RegionID), `rx-io` golden files (TIFF/STL/XYZ/CSV/JSON/GenDC/.cfg round-trip), `rx-camera` integration against `aravis-port-fakecamera` (discover over loopback, feature r/w, FileAccess, stream, connection lost via `set_unresponsive`).
- `cargo clippy --workspace --all-targets -- -D warnings`, `cargo fmt --check`; `cargo build --target x86_64-pc-windows-gnu` (or msvc in CI) for the Windows check.
- Manual GUI run against the fake camera (`racs-explorer --fake` dev flag spins up an in-process fake camera) and a real C5/C6. Use the `run` skill to launch and screenshot.
- Feature review per milestone: walk `docs/features.md` and check each row in the running app.
