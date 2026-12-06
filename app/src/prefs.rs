//! Preferences (F-209). Persisted in eframe storage.

use serde::{Deserialize, Serialize};

use crate::ai::settings::AiSettings;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Acquisition timeout in ms.
    pub timeout_ms: u64,
    /// Connect to the last camera at startup. Without it the camera sidebar
    /// only lists what discovery found.
    pub auto_connect: bool,
    /// Key of the last opened device (discovery id / IP).
    pub last_device: Option<String>,
    /// Negotiate the largest working GevSCPSPacketSize right after connecting (test packets).
    /// Ignored with the override.
    pub auto_packet_size: bool,
    pub grab_one_image: bool,
    pub export_nan: bool,
    pub demo_mode: bool,
    pub info_refresh_ms: u64,
    pub gev_packet_size: u16,
    pub override_packet_size: bool,
    pub token_decoder_options: String,
    /// Token decoder library (file or folder), empty = search for it. Native code, so
    /// `AppAction::SetPreferences` does not change it.
    pub token_decoder_library: String,
    pub token_decoder_overlay: bool,
    pub log_device_event_raw: bool,
    /// Discovery listen window per interface, ms.
    pub discovery_timeout_ms: u64,
    /// Most `frame_shown` events a script gets per second.
    pub script_frame_rate: u32,
    /// How long an action waits for scripts that may cancel it, ms.
    pub script_veto_ms: u64,
    /// Local code may run: console, editor, unsigned plugins. `AppAction::SetPreferences` does not
    /// change it, because scripts can run that.
    pub scripting_allow_unsigned: bool,
    /// Lines typed into the Lua console, oldest first.
    pub console_history: Vec<String>,
    /// Last folders of the file dialogs.
    pub folders: Folders,
    /// AI providers, models and the MCP switch (issue #28).
    #[serde(default)]
    pub ai: AiSettings,
}

/// Last used folders, empty = home directory.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Folders {
    pub tiff: String,
    pub gendc: String,
    pub cfg: String,
    pub export: String,
    pub script: String,
    pub chat: String,
}

const CONSOLE_HISTORY: usize = 200;

impl Prefs {
    pub fn remember_console_line(&mut self, line: &str) {
        let history = &mut self.console_history;
        if line.trim().is_empty() || history.last().is_some_and(|last| last == line) {
            return;
        }
        history.push(line.into());
        let excess = history.len().saturating_sub(CONSOLE_HISTORY);
        history.drain(..excess);
    }
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            timeout_ms: 5000,
            auto_connect: false,
            last_device: None,
            auto_packet_size: true,
            grab_one_image: false,
            export_nan: false,
            demo_mode: false,
            info_refresh_ms: 5000,
            gev_packet_size: 1500,
            override_packet_size: false,
            token_decoder_options: String::new(),
            token_decoder_library: String::new(),
            token_decoder_overlay: false,
            log_device_event_raw: true,
            discovery_timeout_ms: 1000,
            script_frame_rate: 30,
            script_veto_ms: 200,
            scripting_allow_unsigned: false,
            console_history: Vec::new(),
            folders: Folders::default(),
            ai: AiSettings::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn console_history_is_limited() {
        let mut p = Prefs::default();
        for i in 0..250 {
            p.remember_console_line(&i.to_string());
            p.remember_console_line(&i.to_string());
        }
        assert_eq!(p.console_history.len(), CONSOLE_HISTORY);
        assert_eq!(p.console_history[0], "50");
    }
}
