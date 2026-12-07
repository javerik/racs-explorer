# Features

Status: `todo` · `wip` · `done` · `oos` (out of scope, with reason) · `deferred`.
`M` is the milestone in docs/roadmap.md. How the camera-specific features behave: docs/camera-behaviour.md.

| ID | Feature | Area | M | Status | Notes |
|---|---|---|---|---|---|
| F-101 | Device discovery on all NICs | Cameras | M1 | done | if-addrs + net::discover per NIC |
| F-102 | Device selection (NIC→device, model / MAC / IP / SN, tooltips) | Cameras | M1 | done | Cameras sidebar (`app/src/cameras.rs`) with device cards + one-click Connect |
| F-103 | Refresh, connect / disconnect, start without a camera, network details | Cameras | M1 | done | sidebar: refresh, Connect, connected card + Disconnect, network interfaces, loopback, fake camera; app is usable without a device (empty-state hero) |
| F-104 | Remember the last device, connect to it at startup | Cameras | M1 | done | |
| F-105 | CLI: --dev, -h, -v, positional device (id/IP/MAC/serial), --list-interfaces | Cameras | M1 | done | |
| F-106 | Connect / Close device, menu enable state machine | Cameras | M1 | done | File/Device menu items follow open/live state |
| F-107 | Connection-lost dialog with "Ignore" | Cameras | M1 | done | via has_control() |
| F-108 | Packet size override / maximize at startup | Cameras | M2 | done | negotiated automatically after every connect (pref `auto_packet_size`, default on), fixed size override; result shown in the stream bar + camera card |
| F-109 | Force IP / Persistent IP dialog | Cameras | M4 | wip | Force IP in the device dialog (`rx_camera::force_ip`, unit-tested; real-device check open); persistent IP via the feature tree |
| F-201 | Feature tree with Beginner/Expert/Guru | Features, settings | M1 | done | shown as category pages (rail, or a drop-down in a narrow dock) instead of one tree |
| F-202 | Per-type display & editors (int/hex/ip/mac, float, enum, bool, string, command, register) | Features, settings | M1 | done | text boxes with unit (Enter or leaving the box writes numbers, Escape discards), slider and options in the details, switches for booleans and Off/On enums |
| F-203 | Selector nesting, availability/NI filtering, read-only styling | Features, settings | M1 | done | unavailable features are listed at the end of the page (aravis "available" merges NI/NA); chained selectors nest recursively (C6: RegionSelector > ComponentSelector > PixelFormat) |
| F-204 | Info pane (description, type, access, visibility, caching, polling…) | Features, settings | M1 | done | XML metadata parser; unfolds below the clicked feature |
| F-205 | Polling of non-cachable nodes (⏲) | Features, settings | M1 | done | |
| F-206 | Write-error dialogs; UserSetLoad invalidates all | Features, settings | M1 | done | error modal; all values re-read after each write |
| F-207 | Feature search/filter | Features, settings | M1 | done | all categories, offers hits of higher levels |
| F-212 | Favourites page; reason for locked/unavailable features | Features, settings | M1 | done | `GenicamMeta::locked_by` / `available_by` follow `pIsLocked` / `pIsAvailable` / `pIsImplemented` to the deciding feature, shown as a link |
| F-211 | Write stream-locked features while live (stop → write → restart) | Features, settings | M1 | done | features whose `pIsLocked` depends on `TLParamsLocked` (122 on the C6) restart the stream (~0.6 s), others are written live; PayloadSize / layout changes also restart. ↻ marker on the feature row. Verified on the C6 (`tests/worker_real.rs`) |
| F-208 | Node map of the data stream | Features, settings | — | oos | exists only with GenTL; stream statistics shown instead |
| F-209 | Preferences | Features, settings | M1 | done | full-window settings (`app/src/settings/`) instead of a dialog; calibration pattern paths deferred to M7 |
| F-210 | Settings persistence (window, docks, folders, view state) | Features, settings | M1–M3 | done | view layout (key `plot_area`), prefs, feature visibility, last folders, per-view shapes + settings (key `analysis_views`) |
| F-301 | Start/Stop live, Snapshot (SingleFrame + WARP exception) | Acquisition | M2 | done | GrabOneImage pref not honoured: aravis-port open_stream always executes AcquisitionStart |
| F-302 | TLParamsLocked, ResetSequencerSensor, GrabOneImage pref | Acquisition | M2 | done | |
| F-303 | Layout: legacy DC0/1/2 × AOI interleave | Acquisition | M2 | wip | builder from node map done; needs real C5 check |
| F-304 | Layout: SFNC multipart regions/components/multipeak + multipart enable | Acquisition | M2 | wip | node-map layout; aravis-port hides part infos (gap A.2-6) |
| F-305 | Layout: single part fallback, pixel-format whitelist | Acquisition | M2 | done | rx-data logic done (`layout::single_part_layout`, whitelist, PayloadSize check) |
| F-306 | Pixel unpacking 10p/12p/12Packed | Acquisition | M2 | wip | rx-data logic done (`pixel::unpack`: PFNC p LSB-first, GigE Packed MSB order) |
| F-307 | Chunk/metadata trailer parsing | Acquisition | M2 | wip | rx-data logic done (`layout::parse_chunks` / `metadata_span`); wiring into acquisition todo |
| F-308 | Frame rate, bandwidth, display rate, corrupt frames | Acquisition | M2 | done | + StreamStatistics; display tile and Info show the screen refresh rate when it limits the display rate (`rx_data::display`, #52) |
| F-401 | Image view: GPU LUT rendering, data-view combo | Image | M2 | done | CPU LUT on the image render thread (`app/src/render.rs`, #52); GUI thread only uploads the texture |
| F-402 | Scale modes S/F/O, zoom spin, wheel zoom at cursor | Image | M2 | done | |
| F-403 | Pixel readout (raw, [pixel] norming) | Image | M2 | done | per-part PixelNorming from NumSubPixel / Scan3dExtraction (`layout_params::build_norming`); mm in M7 |
| F-404 | Palettes: load .pal, bundled palettes | Image | M2 | done | 23 own palettes made in code (`rx_data::palette::bundled_palettes`, #45); former palette names resolve to the closest one; user `.pal` files load as before |
| F-405 | Colour slider (Zeros/Zoom/Connect, per-part range) + colour table legend | Image | M2 | done | replaced by the racs-webapp range control: Full / Manual / Auto (= Zoom) + Lock, log histogram over `0..2^depth` with draggable edges / window (= Connect), Zeros; logic in `rx_data::range`; manual window per part |
| F-406 | Info dock (HTML-table fields) + Log dock | Image | M2 | done | + camera mode, AOI, sensor readout time, payload size every InfoRefresh ms; per-AOI list (AoiSelector loop) todo |
| F-407 | TIFF open / save (multi-part _N) | Image | M2 | done | File menu + Ctrl+O; opened image shown until the camera delivers a newer frame |
| F-501 | Select/Area/Line tools with modifiers, directed lines | Analysis | M3 | done | Ctrl/Shift while drawing, Alt/Ctrl/Shift while moving; Esc clears the selection |
| F-502 | Overlays, hover pick, context menu, attach/remove line | Analysis | M3 | done | shapes have the number and colour of their view; a bar next to a drawn line / area opens or extends a view; no Difference blend in egui; quantised cells at ≥2 px/pixel |
| F-503 | LinePlot view (all toggles, legend, zoom, crosshair) | Analysis | M3 | done | `app/src/lineplot.rs`; Metric disabled until M7; Abs / px / 1:1 / Show Line / Stats / Legend on the settings page of the view (a narrow plot: all display options), CSV/JSON in Export; names and colours per line, name per view |
| F-504 | LinePlot CSV / JSON export | Analysis | M3 | done | `rx_io::profile_export` (local-time default name) |
| F-505 | Statistics view (standalone + embedded) | Analysis | M3 | done | `app/src/stats_view.rs` |
| F-506 | 3D view (points/mesh/filled, grid, scales, mouse) | Analysis | M3 | done | `app/src/view3d.rs`, offscreen wgpu pass with depth + MSAA; rotation directions not yet checked on a real camera |
| F-507 | Set / Reset AOI from drawn rect | Analysis | M3 | done | worker `Cmd::SetAoi` (`rx_camera::aoi`); also plain SFNC cameras; needs real-camera check |
| F-508 | Demo mode | Analysis | M4 | done | auto live after open, all views Auto Update after 5 s; Info/Log hiding not done |
| F-601 | Export .bin (latest frame) | Export | M3 | done | shown frame payload |
| F-602 | Export .xyz | Export | M3 | done | uncalibrated `x y raw`; mm in M7 |
| F-603 | Export .stl | Export | M3 | done | pixel units |
| F-604 | Export .cop | Export | — | oos | not planned |
| F-701 | Save/Load camera configuration .cfg | Camera operations | M4 | wip | rx-camera `config.rs` + File menu (`app/src/camera_files.rs`), log lines + error dialog, feature tree rebuilt after load; real-camera check open (UserSetCurrent, GenApi float/hex formatting) |
| F-702 | GenICam File Download / Upload dialog | Camera operations | M4 | wip | `rx_camera::file_access` + Device menu dialog (FileSelector combo, enabled when FileAccess is supported); real-camera check open |
| F-703 | Device events via message channel (0x9300 log, raw hex) | Camera operations | M4 | wip | `rx_camera::events` (EVENT/EVENTDATA parse incl. extended id, ack, listener thread), worker sets MCDA/MCTT/MCP on open and MCP=0 on close, GUI logs with the raw-hex pref; real-device check open |
| F-704 | Help: Network details+copy, About, Help link | Camera operations | M4 | done | `help.rs` |
| F-801 | Wizard framework (snapshot / restore on cancel) | Wizards | M5 | wip | `app/src/wizard/` (async op scripts over FeatureRequests, pAlias writes, deduplicated Cancel snapshot), wired in the Wizards menu; real-camera check open |
| F-802 | Image Wizard | Wizards | M5 | wip | wired in the Wizards menu; real-camera check open; per-AOI snapshot via AoiSelector; ShortIntegration hidden |
| F-803 | 3D Wizard (4 pages, trigger diagrams) | Wizards | M5 | wip | wired in the Wizards menu; real-camera check open; 7 trigger/sequencer diagrams painted with egui (#39) |
| F-804 | Calibration Wizard | Wizards | — | oos | not planned |
| F-901 | GenDC container open/save | GenDC, token | M6 | done | `rx_io::gendc` (byte-identical sample round trip) + `app/src/gendc_ops.rs`: open → frame (image + token parts), offers UserSetCurrent upload; save → one component per part + optional embedded UserSetCurrent (asks); embedded Calib3D only reported until M7 |
| F-902 | Token/WARP decoder | GenDC, token | M6 | wip | rx-token FFI + `app/src/token.rs`: decode of purpose-42 parts with the options pref, ARGB overlay blended over the image (pref "Show token decoder overlay"), `token_decoder_last_statistic` lines + decode-error count in the Info panel; WARP-camera check open (node-map layout sizes token parts as w×h, needs check) |
| F-1001 | Calibration (runtime-loaded library), per region | Metric | M7 | deferred | |
| F-1002 | mm units in readout/plot/stats/xyz/stl | Metric | M7 | deferred | |
| F-1003 | Calibration view (calibrations from camera and files) | Metric | M7 | deferred | |

## Scripting, plugins and AI

Scripting, plugins and AI connectivity are tracked by issue in `docs/roadmap.md`
(M8, GitLab milestone %1; M9, milestone %2) rather than as F-xxx rows: Lua scripts and console/editor, `rx.*` API,
hooks, signed plugins with capabilities and a permission gate, `--script` / `--headless` / `--plugin`, MCP server
(`--mcp`) and the in-app AI chat, which can save its Lua code as a locally signed plugin. Scripts can also hide stock
parts of the main window by id (`rx.ui.stock`, #31; Ctrl+Shift+F12 restores the standard GUI), put widgets into stock
bars (#32), draw live overlays over the image (#33) and replace the central area or go full screen (#34), shown
together in `docs/scripting/examples/kiosk.lua` (#30). Status after 2026-12-04: implemented and merged into `dev`,
awaiting human testing.

## Release v1.0

The release milestone (roadmap M10, GitLab milestone %3, parent #36) is tracked by issue rather than as F-xxx rows:
clean-room naming in code, UI and docs (#37, #38, enforced by `scripts/check-clean-room.sh` in CI, #44), own wizard
diagrams (#39), own palettes (#45), wordmark and app icon (#40), license files and third-party notices (#41), the
README with a feature tour (#42) and GitLab releases from `v*` tags (#43, `docs/releasing.md`).
