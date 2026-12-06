# Script hooks

Every hook is available to `rx.on`, `rx.once` and `rx.hooks`. The `before_*` hooks can
cancel the action by returning `false` and a reason; the other hooks only report. Events
arrive while the script sleeps and after its main chunk returned. See the
[scripting guide](guide.md#hooks-and-events).

| Hook | Event payload |
| --- | --- |
| `app_exiting` | {} The app is closing. |
| `action_executed` | {name: String} An action ran (not sent for the steps of a drag). |
| `device_opened` | {key: String, vendor: String, model: String, serial: String, ip: String} A camera was opened. `key` opens it again. |
| `device_open_failed` | {error: String} A camera could not be opened. |
| `device_closed` | {} The camera was closed. |
| `device_lost` | {} The connection to the camera was lost. |
| `stream_started` | {} The live image started. |
| `stream_stopped` | {} The live image stopped. |
| `stream_restarted` | {feature: String, reason: String} The stream was restarted to apply a feature. |
| `stream_failed` | {error: String} Live image or snapshot failed. |
| `frame_shown` | {frame_id: u64} A new image is shown. |
| `snapshot_done` | {ok: bool} A snapshot ended. `ok`: false without an image within the timeout. |
| `feature_written` | {name: String, error: Option<String>} A feature was written or executed. `error`: why it failed. |
| `feature_changed` | {name: String, value: Json} A feature has a new value. |
| `file_opened` | {path: PathBuf} A file was read (image, container, palette, camera configuration, upload). |
| `file_saved` | {path: PathBuf} A file was written (image, container, export, camera configuration, download). |
| `view_created` | {view: u32, kind: ViewKind} An analysis view was opened. |
| `view_closed` | {view: u32} An analysis view was closed. |
| `shape_changed` | {view: u32, shapes: Vec<Shape>, dragging: bool} The shapes of a view changed. `dragging`: more changes follow right away. |
| `plugin_installed` | {id: String, version: String} A plugin was installed or updated. |
| `plugin_started` | {id: String} A plugin was started. |
| `plugin_stopped` | {id: String, error: Option<String>} A plugin is no longer running. `error`: why it failed. |
| `before_feature_write` | {action: string, params: table} A feature is about to be written or executed. Return false and a reason to cancel it. |
| `before_stream_start` | {action: string, params: table} The live image or a snapshot is about to start. Return false and a reason to cancel it. |
| `before_file_save` | {action: string, params: table} A file is about to be saved. Return false and a reason to cancel it. |
| `before_action` | {action: string, params: table} Any action is about to run. Return false and a reason to cancel it. |
| `ui_event` | Something happened to a widget of this script. |
