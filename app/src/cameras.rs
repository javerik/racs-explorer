//! Camera sidebar (F-102, F-103):
//! discovery results as cards with one-click Connect, the connected camera with Disconnect,
//! inline Force IP for cameras on a foreign subnet, the network interfaces and the loopback /
//! fake-camera switches. Discovery runs at startup and on the refresh button.

use rx_camera::aravis_port::net::DiscoveredDevice;
use rx_camera::discovery::{label, NicDiscovery};
use rx_camera::nic::Nic;
use rx_camera::worker::Session;

use crate::{icons, theme};

#[derive(Default)]
pub struct CameraPanel {
    pub searching: bool,
    pub nics: Vec<Nic>,
    pub results: Vec<NicDiscovery>,
    pub include_loopback: bool,
    /// Discovery key of the camera being connected (spinner on its card).
    pub connecting: Option<String>,
    show_network: bool,
    force: Option<ForceIp>,
}

/// What the user asked for in the sidebar.
pub enum CameraAction {
    Discover,
    Connect(DiscoveredDevice),
    ConnectFake,
    Disconnect,
}

/// Facts about the open camera the sidebar shows besides the session.
pub struct Connected<'a> {
    pub session: &'a Session,
    pub live: bool,
    /// Negotiated / configured GevSCPSPacketSize.
    pub packet_size: Option<String>,
}

/// Force IP form: IP / subnet / gateway.
struct ForceIp {
    /// Discovery key of the camera whose card shows the form.
    key: String,
    nic: Nic,
    mac: [u8; 6],
    ip: String,
    mask: String,
    gateway: String,
    running: Option<std::sync::mpsc::Receiver<Result<(), String>>>,
    message: Option<(bool, String)>,
}

fn device_key(d: &DiscoveredDevice) -> String {
    d.id.clone()
}

impl CameraPanel {
    pub fn set_results(&mut self, results: Vec<NicDiscovery>) {
        self.searching = false;
        self.results = results;
    }

    pub fn device_count(&self) -> usize {
        self.results
            .iter()
            .filter_map(|r| r.result.as_ref().ok())
            .map(Vec::len)
            .sum()
    }

    /// The sidebar contents.
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        connected: Option<Connected<'_>>,
        allow_fake: bool,
    ) -> Option<CameraAction> {
        let mut action = None;
        let p = theme::of(ui);
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.heading("Cameras");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.searching {
                    ui.spinner();
                } else if ui
                    .button(icons::ARROWS_CLOCKWISE)
                    .on_hover_text("Search the network again")
                    .clicked()
                {
                    action = Some(CameraAction::Discover);
                }
            });
        });
        ui.label(
            egui::RichText::new(if self.searching {
                "Searching for GigE Vision cameras…".to_string()
            } else {
                format!(
                    "{} found on {} interface(s)",
                    self.device_count(),
                    self.results.len()
                )
            })
            .color(p.muted)
            .small(),
        );
        ui.add_space(6.0);

        let connected_key = connected.as_ref().map(|c| c.session.info.key.clone());
        if let Some(c) = &connected {
            if let Some(a) = connected_card(ui, c) {
                action = Some(a);
            }
            ui.add_space(10.0);
        }

        egui::ScrollArea::vertical()
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let mut any = false;
                let results = std::mem::take(&mut self.results);
                for r in &results {
                    let Ok(devs) = &r.result else { continue };
                    for d in devs {
                        let key = device_key(d);
                        if connected_key.as_deref() == Some(key.as_str()) {
                            continue;
                        }
                        any = true;
                        if let Some(a) = self.device_card(ui, r, d, connected.is_some()) {
                            action = Some(a);
                        }
                        ui.add_space(6.0);
                    }
                }
                self.results = results;
                if !any && !self.searching {
                    theme::card(ui).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(egui::RichText::new("No other cameras found").strong());
                        ui.label(
                            egui::RichText::new(
                                "Check the cable and power, then search again. Cameras on \
                                 another subnet are listed with a Force IP option.",
                            )
                            .color(p.muted)
                            .small(),
                        );
                    });
                }
                for r in &self.results {
                    if let Err(e) = &r.result {
                        ui.label(
                            egui::RichText::new(format!("{}: search failed ({e})", r.nic.name))
                                .color(theme::of(ui).danger)
                                .small(),
                        );
                    }
                }

                ui.add_space(12.0);
                egui::CollapsingHeader::new(
                    egui::RichText::new("Network interfaces").color(p.muted),
                )
                .open(Some(self.show_network))
                .show(ui, |ui| {
                    for n in &self.nics {
                        ui.label(egui::RichText::new(&n.name).strong());
                        ui.label(
                            egui::RichText::new(format!(
                                "{}/{}  bcast {}",
                                n.ip,
                                u32::from(n.netmask).count_ones(),
                                n.broadcast
                                    .map(|b| b.to_string())
                                    .unwrap_or_else(|| "-".into())
                            ))
                            .monospace()
                            .color(p.muted),
                        );
                    }
                    if ui
                        .checkbox(&mut self.include_loopback, "Include loopback")
                        .changed()
                    {
                        action = Some(CameraAction::Discover);
                    }
                })
                .header_response
                .clicked()
                .then(|| self.show_network = !self.show_network);
                if allow_fake
                    && connected.is_none()
                    && ui
                        .link("Try the built-in fake camera")
                        .on_hover_text("An in-process GigE Vision simulator (no hardware needed)")
                        .clicked()
                {
                    action = Some(CameraAction::ConnectFake);
                }
            });
        action
    }

    fn device_card(
        &mut self,
        ui: &mut egui::Ui,
        r: &NicDiscovery,
        d: &DiscoveredDevice,
        other_connected: bool,
    ) -> Option<CameraAction> {
        let mut action = None;
        let p = theme::of(ui);
        let key = device_key(d);
        let foreign = r.foreign_subnet(d);
        theme::card(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                theme::dot(ui, if foreign { theme::of(ui).warn } else { p.muted });
                ui.label(egui::RichText::new(&d.model).strong());
            });
            ui.label(
                egui::RichText::new(format!("{}  ·  SN {}", d.manufacturer, d.serial))
                    .color(p.muted)
                    .small(),
            );
            ui.label(
                egui::RichText::new(format!("{}  via {}", d.current_ip, r.nic.name))
                    .monospace()
                    .color(p.muted),
            )
            .on_hover_text(format!(
                "{}\nMAC {}\nVersion {}",
                label(d),
                d.mac,
                d.version
            ));
            if foreign {
                ui.label(
                    egui::RichText::new("Outside this interface's subnet — use Force IP")
                        .color(theme::of(ui).warn)
                        .small(),
                );
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                if self.connecting.as_deref() == Some(key.as_str()) {
                    ui.spinner();
                    ui.label("Connecting…");
                } else {
                    let btn = theme::cta(
                        format!("{}  Connect", icons::PLUGS_CONNECTED),
                        theme::of(ui).accent,
                    );
                    let tip = if other_connected {
                        "Disconnects the current camera first"
                    } else {
                        "Open this camera"
                    };
                    if ui.add(btn).on_hover_text(tip).clicked() {
                        action = Some(CameraAction::Connect(d.clone()));
                    }
                }
                let showing = self.force.as_ref().is_some_and(|f| f.key == key);
                if !showing
                    && ui
                        .button("Force IP…")
                        .on_hover_text("Assign a temporary IP address (GVCP FORCEIP)")
                        .clicked()
                {
                    if let Some(mac) = rx_camera::force_ip::parse_mac(&d.mac.to_string()) {
                        self.force = Some(ForceIp {
                            key: key.clone(),
                            mask: r.nic.netmask.to_string(),
                            nic: r.nic.clone(),
                            mac,
                            ip: d.current_ip.to_string(),
                            gateway: "0.0.0.0".into(),
                            running: None,
                            message: None,
                        });
                    }
                }
            });
            if let Some(f) = self.force.as_mut().filter(|f| f.key == key) {
                match force_ip_ui(ui, f) {
                    ForceOutcome::Open => {}
                    ForceOutcome::Done => action = Some(CameraAction::Discover),
                    ForceOutcome::Close => self.force = None,
                }
            }
        });
        action
    }
}

fn connected_card(ui: &mut egui::Ui, c: &Connected<'_>) -> Option<CameraAction> {
    let mut action = None;
    let p = theme::of(ui);
    let info = &c.session.info;
    theme::card(ui)
        .stroke(egui::Stroke::new(
            1.5,
            theme::of(ui).success.linear_multiply(0.8),
        ))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                theme::dot(ui, theme::of(ui).success);
                ui.label(
                    egui::RichText::new(if c.live { "Streaming" } else { "Connected" })
                        .color(theme::of(ui).success)
                        .small()
                        .strong(),
                );
            });
            let model = if info.model.is_empty() {
                "Camera"
            } else {
                &info.model
            };
            ui.label(egui::RichText::new(model).strong().size(16.0));
            if !info.vendor.is_empty() || !info.serial.is_empty() {
                ui.label(
                    egui::RichText::new(format!("{}  ·  SN {}", info.vendor, info.serial))
                        .color(p.muted)
                        .small(),
                );
            }
            egui::Grid::new("connected_facts")
                .num_columns(2)
                .spacing([10.0, 2.0])
                .show(ui, |ui| {
                    let mut row = |k: &str, v: String| {
                        ui.label(p.caption(k, 11.5));
                        ui.label(egui::RichText::new(v).monospace());
                        ui.end_row();
                    };
                    row("IP", info.ip.clone());
                    if !info.mac.is_empty() {
                        row("MAC", info.mac.clone());
                    }
                    if !info.version.is_empty() {
                        row("Firmware", info.version.clone());
                    }
                    if let Some(ps) = &c.packet_size {
                        row("Packet", ps.clone());
                    }
                });
            ui.add_space(4.0);
            let btn = egui::Button::new(format!("{}  Disconnect", icons::PLUGS));
            if ui
                .add_enabled(!c.live, btn)
                .on_disabled_hover_text("Stop the stream first")
                .clicked()
            {
                action = Some(CameraAction::Disconnect);
            }
        });
    action
}

enum ForceOutcome {
    Open,
    Done,
    Close,
}

/// The inline Force IP form.
fn force_ip_ui(ui: &mut egui::Ui, f: &mut ForceIp) -> ForceOutcome {
    let mut out = ForceOutcome::Open;
    if let Some(rx) = &f.running {
        if let Ok(r) = rx.try_recv() {
            f.running = None;
            f.message = Some(match r {
                Ok(()) => {
                    out = ForceOutcome::Done;
                    (true, "IP address assigned; searching again.".into())
                }
                Err(e) => (false, format!("Force IP failed: {e}")),
            });
        } else {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
    ui.separator();
    ui.label(egui::RichText::new(format!("Force IP via {}", f.nic.name)).strong());
    egui::Grid::new(("force_ip", &f.key))
        .num_columns(2)
        .show(ui, |ui| {
            for (k, v) in [
                ("IP address", &mut f.ip),
                ("Subnet mask", &mut f.mask),
                ("Gateway", &mut f.gateway),
            ] {
                ui.label(k);
                ui.add(egui::TextEdit::singleline(v).desired_width(130.0));
                ui.end_row();
            }
        });
    let parsed = (
        f.ip.trim().parse::<std::net::Ipv4Addr>(),
        f.mask.trim().parse::<std::net::Ipv4Addr>(),
        f.gateway.trim().parse::<std::net::Ipv4Addr>(),
    );
    let ok = matches!(parsed, (Ok(_), Ok(_), Ok(_)));
    ui.horizontal(|ui| {
        if f.running.is_some() {
            ui.spinner();
            ui.label("Waiting for the camera…");
        } else if ui
            .add_enabled(ok, theme::cta("Apply", theme::of(ui).accent))
            .clicked()
        {
            if let (Ok(ip), Ok(mask), Ok(gw)) = parsed {
                let (tx, rx) = std::sync::mpsc::channel();
                let (nic, mac) = (f.nic.clone(), f.mac);
                std::thread::spawn(move || {
                    let r = rx_camera::force_ip::force_ip(
                        &nic,
                        mac,
                        ip,
                        mask,
                        gw,
                        std::time::Duration::from_secs(5),
                    );
                    let _ = tx.send(r);
                });
                f.running = Some(rx);
                f.message = None;
            }
        }
        if f.running.is_none() && ui.button("Close").clicked() {
            out = ForceOutcome::Close;
        }
    });
    if !ok {
        ui.colored_label(theme::of(ui).warn, "Enter IPv4 addresses");
    }
    if let Some((good, m)) = &f.message {
        ui.colored_label(
            if *good {
                theme::of(ui).success
            } else {
                theme::of(ui).danger
            },
            m,
        );
    }
    ui.label(
        egui::RichText::new(
            "Temporary until power-off; set GevPersistentIPAddress in the features to keep it.",
        )
        .small()
        .color(theme::of(ui).muted),
    );
    out
}
