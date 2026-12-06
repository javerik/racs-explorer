<p align="center">
  <img alt="racs-explorer" src="assets/logo/racs-explorer-logo.svg" width="360"/>
</p>

<p align="center">
  Configure, stream and analyse GigE Vision 3D sensors, in pure Rust.
</p>

<p align="center">
  <a href="https://github.com/javerik/racs-explorer/releases"><b>Download</b></a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="docs/scripting/guide.md">Scripting</a> ·
  <a href="docs/scripting/mcp.md">AI agents</a> ·
  <a href="#building-from-source">Build</a>
</p>

racs-explorer is a configuration and visualisation tool for GigE Vision 3D sensors. It finds cameras on every network
interface, shows their full GenICam feature tree with search and editors, streams range, intensity and multi-part
images with palettes and live statistics, and analyses them in line plots, a 3D point view and statistics views. Images
and point data are saved as TIFF, GenDC containers, CSV/JSON profiles, `.xyz`, `.stl` and `.bin`, and camera
configurations and files go back and forth over GenICam file access. Lua scripts and signed plugins automate it or
change its GUI, and AI agents can work with it through an MCP server or the built-in chat. It is written entirely in
Rust on top of [aravis-port](https://github.com/javerik/aravis-port) (GigE Vision) and egui/wgpu, and runs on Linux and
Windows (x86_64).

## Feature tour

Every screenshot is rendered by the app itself with its built-in fake camera; [`scripts/screenshots.sh`](scripts/screenshots.sh)
makes them again.

| | |
|---|---|
| ![Main window with the live image and the feature panel](docs/images/main-window.png) | ![Line plot, 3D view and statistics of the live image](docs/images/analysis-views.png) |
| **Main window.** The live image with palette, colour range and legend, a line plot of the drawn line, and the GenICam feature tree with search, editors and the feature's details. | **Analysis views.** A line plot, a 3D view and statistics, side by side below the image and updated with every frame. |
| ![Kiosk example script in full screen](docs/images/kiosk.png) | ![AI chat panel next to the live image](docs/images/ai-chat.png) |
| **Scripting.** The [kiosk example](docs/scripting/examples/kiosk.lua) hides the standard GUI and shows the stream in full screen with a live overlay. | **AI chat** (example conversation). The assistant reads features and image statistics and runs Lua code after you approve it, here an overlay with the mean of the image centre. |
| ![Plugin manager in the settings](docs/images/plugin-manager.png) | |
| **Plugins.** The example plugins in the plugin manager: signature, permissions, run, autostart, update and remove. | |

## Download

Each release has a `tar.gz` for Linux x86_64 and a `zip` for Windows x86_64 on the
[releases page](https://github.com/javerik/racs-explorer/releases), with a `SHA256SUMS` file. There is no
installer: unpack the archive and run `racs-explorer` or `racs-explorer.exe`. The signed example plugins in the
`plugins/` folder next to the executable are installed on start; the licenses and third-party notices are included.

## Quick start

No camera at hand? Start with the built-in fake camera:

```sh
racs-explorer --fake
```

With a camera, pick it in the camera list (the app searches every network interface), or open it directly by IP
address, MAC, serial number or discovery id:

```sh
racs-explorer 192.168.1.10
racs-explorer --list-interfaces    # which interfaces are searched, and the cameras found there
```

Then press **Start stream** for the live image, draw a line or an area in the image and open a line plot, 3D or
statistics view on it. **Help → Network Interfaces…** lists the interfaces used for discovery and the open camera.

## Command line

```text
racs-explorer [OPTIONS] [DEVICE] [-- SCRIPT ARGS...]
```

| Option | What it does |
|---|---|
| `DEVICE` | Camera to open at start-up: IP address, MAC, serial number or discovery id. |
| `--fake` | Open an in-process fake camera instead of a real device. |
| `--list-interfaces` | Print the network interfaces used for discovery and the cameras found, then exit. |
| `--script FILE` | Run a Lua script once the camera (if given) is open; `-` reads it from stdin. Arguments after `--` are in `rx.args`. |
| `--allow-unsigned` | Allow code without a trusted signature, which every `.lua` file is. |
| `--headless` | Run the script or plugins without a window and exit with its result (0 success, 1 script error, 2 usage error, or `os.exit(n)`). |
| `--grant PERMISSION,...` | Permissions of a headless script: `net-http=HOST`, `fs-read=PATH`, `fs-write=PATH`, `camera-write`, `camera-files`, `app-control`, `process`. |
| `--plugin ID` | Start an installed plugin (repeatable). |
| `--mcp [PORT]` | Let AI agents on this computer use the app over MCP (default port 8790). |
| `--mcp-auto-approve-readonly`, `--mcp-grant PERMISSION,...` | Headless MCP: allow looking only, or also running code with these permissions. |
| `--reset-gui` | Start with the standard GUI, also if a layout or script hid parts of it. |
| `--dev` | Developer mode: extra info and diagnostics. |

`racs-explorer --help` lists everything. Examples:

```sh
racs-explorer --script focus.lua --allow-unsigned 192.168.1.10 -- arg1 arg2
racs-explorer --headless --script grab.lua --allow-unsigned --grant fs-write=/data,camera-write 192.168.1.10
```

## Scripting and plugins

Lua 5.5 scripts drive the camera, frames and analysis, files, views, the GUI and HTTP through the `rx.*` API. They run
in the console or editor, from the command line, with or without a window, and as plugins: signed `.zip` packages with
a manifest that declares the permissions they need. What a script may do beyond looking is asked for, granted and
revoked per script or plugin. Scripts can add windows, panels, menu entries and toolbar buttons, draw overlays on the
live image, hide parts of the standard GUI or replace the central area, up to a full kiosk.

- [Scripting guide](docs/scripting/guide.md): getting started, hooks, the UI tree, plugins, permissions, signing.
- [API reference](docs/scripting/api.md) of every `rx.*` function, and the hook list in [hooks.md](docs/scripting/hooks.md).
- [Examples](docs/scripting/examples/) and the [example plugins](plugins/README.md).

## AI connectivity

- **MCP server**: with `--mcp` or **Settings → AI**, Claude Code and other MCP clients on the same computer see the
  camera, the image and the log, and can run Lua scripts in the app after you approve them. It listens on 127.0.0.1
  only, with a token that is new at every start. See [docs/scripting/mcp.md](docs/scripting/mcp.md).
- **In-app chat**: a chat panel for any OpenAI-compatible provider, local (Ollama, LM Studio, llama.cpp) or remote
  (OpenRouter, custom). It uses the same tools as the MCP server; API keys are kept in the system's credential store.
  AI features are off until you turn them on.

## Building from source

You need the Rust toolchain pinned in [`rust-toolchain.toml`](rust-toolchain.toml) (rustup installs it on the first
build). There are no system libraries to install; the GUI needs a graphics driver with Vulkan, DX12 or OpenGL.

```sh
cargo build --release -p racs-explorer      # target/release/racs-explorer
cargo run --release -p racs-explorer -- --fake
cargo test --workspace
scripts/check.sh                             # fmt, clippy, tests and the Windows type check
```

Windows binaries are cross-built from Linux with MinGW, as the CI does:

```sh
rustup target add x86_64-pc-windows-gnu      # plus the gcc-mingw-w64-x86-64 package
cargo build --release -p racs-explorer --target x86_64-pc-windows-gnu
```

The `.exe` needs the MinGW runtime DLLs next to it. `cargo build --release -p rx-plugin` builds the tool that packs and
signs plugins.

## Platforms

| Platform | Status |
|---|---|
| Linux x86_64 | Supported (Wayland and X11) |
| Windows x86_64 | Supported |

Cameras are reached over GigE Vision. USB3 Vision and other transport layers are not supported.

**Network tip (Linux):** at high frame rates the default socket receive buffer drops packets. Raise it, for example:

```sh
sudo sysctl -w net.core.rmem_max=33554432
```

The packet size is negotiated with the camera; jumbo frames (MTU 9000) on the camera's network interface allow the
largest packets.

## License

Licensed under either of [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option (`MIT OR Apache-2.0`).
