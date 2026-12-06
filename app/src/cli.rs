//! Command line (F-105).

use clap::Parser;
use rx_script::Capability;

#[derive(Debug, Clone, Parser)]
#[command(group = clap::ArgGroup::new("code").args(["script", "plugins", "mcp"]).multiple(true))]
#[command(
    name = "racs-explorer",
    version,
    about = "Configuration and visualisation GUI for GigE Vision 3D sensors"
)]
pub struct Cli {
    /// Developer mode: extra info text and diagnostics.
    #[arg(long = "dev", visible_alias = "developer")]
    pub developer: bool,

    /// Print the network interfaces used for discovery and the cameras found, then exit
    /// (exit code 1 when no interface is usable).
    #[arg(long)]
    pub list_interfaces: bool,

    /// Open an in-process fake camera instead of a real device (development / demos).
    #[arg(long)]
    pub fake: bool,

    /// Run a Lua script after start-up, once the device (if given) is open; `-` reads it from stdin.
    #[arg(long, value_name = "FILE")]
    pub script: Option<std::path::PathBuf>,

    /// Run the script (or the `--plugin`s) without a window and exit: 0 = success, 1 = script
    /// error, 2 = usage error, or the code the script passes to os.exit. With only `--mcp`, run
    /// until the process is ended.
    #[arg(long, requires = "code")]
    pub headless: bool,

    /// Allow running code without a trusted signature, which every .lua file is.
    #[arg(long, requires = "code")]
    pub allow_unsigned: bool,

    /// Permissions of a headless script, which cannot ask for them: net-http=HOST, fs-read=PATH,
    /// fs-write=PATH, camera-write, camera-files, app-control, process.
    #[arg(
        long,
        value_name = "PERMISSION",
        value_delimiter = ',',
        value_parser = crate::scripting::start::parse_grant,
        requires = "headless"
    )]
    pub grant: Vec<Capability>,

    /// Let AI agents on this computer use the application (MCP server), by default on port 8790.
    #[arg(
        long,
        value_name = "PORT",
        num_args = 0..=1,
        default_missing_value = "8790",
        value_parser = clap::value_parser!(u16).range(1..)
    )]
    pub mcp: Option<u16>,

    /// Without a window: agents may look at everything, but not run code.
    #[arg(long, requires_all = ["mcp", "headless"])]
    pub mcp_auto_approve_readonly: bool,

    /// Without a window: agents may also run code, with these permissions (see --grant).
    #[arg(
        long,
        value_name = "PERMISSION",
        value_delimiter = ',',
        value_parser = crate::scripting::start::parse_grant,
        requires_all = ["mcp", "headless"]
    )]
    pub mcp_grant: Vec<Capability>,

    /// Dev/agent aid: save a PNG of the window after `--screenshot-delay` seconds, then exit.
    #[arg(long, hide = true)]
    pub screenshot: Option<std::path::PathBuf>,

    #[arg(long, hide = true, default_value_t = 4.0)]
    pub screenshot_delay: f64,

    /// Dev/agent aid: start with a theme instead of the saved one.
    #[arg(long, hide = true)]
    pub theme: Option<crate::actions::Theme>,

    /// Dev/agent aid: start the live image as soon as a device is open.
    #[arg(long, hide = true)]
    pub start_live: bool,

    /// Dev/agent aid: open a LinePlot, a 3D view and a Statistics view on the first image.
    #[arg(long, hide = true)]
    pub demo_views: bool,

    /// Dev/agent aid: preset the feature panel's search box.
    #[arg(long, hide = true)]
    pub feature_search: Option<String>,

    /// Dev/agent aid: open the feature panel at a feature or category.
    #[arg(long, hide = true)]
    pub feature_open: Option<String>,

    /// Dev/agent aid: open the settings at startup, at a page (camera, appearance, data, ai,
    /// plugins, keys).
    #[arg(long, hide = true, num_args = 0..=1, require_equals = true, default_missing_value = "camera")]
    pub open_preferences: Option<crate::settings::Page>,

    /// Dev/agent aid: open the plugins in the settings at startup, at a plugin.
    #[arg(long, hide = true, num_args = 0..=1, require_equals = true, default_missing_value = "")]
    pub open_plugin_manager: Option<String>,

    /// Dev/agent aid: open the settings of an analysis view (its number) once it exists.
    #[arg(long, hide = true)]
    pub open_view_settings: Option<u32>,

    /// Dev/agent aid: open the Lua console and run a line (if unsigned scripts are allowed).
    #[arg(long, hide = true, num_args = 0..=1, require_equals = true, default_missing_value = "")]
    pub console: Option<String>,

    /// Dev/agent aid: open the AI chat and send a message (if a provider is configured).
    #[arg(long, hide = true, num_args = 0..=1, require_equals = true, default_missing_value = "")]
    pub chat: Option<String>,

    /// Dev/agent aid: open the AI chat with a saved chat (JSON, as "Save the chat" writes it).
    #[arg(long, hide = true, value_name = "FILE")]
    pub chat_file: Option<std::path::PathBuf>,

    /// Start with the standard GUI: stock parts hidden by the saved layout, or by layouts applied
    /// in this session, are shown (Ctrl+Shift+F12 restores it while the app runs).
    #[arg(long)]
    pub reset_gui: bool,

    /// Start an installed plugin. Can be given more than once.
    #[arg(long = "plugin", value_name = "ID")]
    pub plugins: Vec<String>,

    /// Device to open at startup: IP address, MAC, serial number or discovery id.
    pub device: Option<String>,

    /// Arguments for the script (rx.args).
    #[arg(last = true, value_name = "SCRIPT ARGS", requires = "script")]
    pub script_args: Vec<String>,
}
