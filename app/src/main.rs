#![forbid(unsafe_code)]
//! racs-explorer: configuration and visualisation GUI for GigE Vision 3D sensors. See CLAUDE.md and docs/.

mod actions;
mod ai;
mod app;
mod camera_files;
mod cameras;
mod cli;
mod features;
mod file_ops;
mod fullscreen;
mod gendc_ops;
mod help;
mod icons;
mod image_view;
mod lineplot;
mod prefs;
mod render;
mod scripting;
mod settings;
mod shapes;
mod shell;
mod stats_view;
mod theme;
mod token;
mod view3d;
mod views;
mod wizard;
mod workspace;

use clap::{CommandFactory, Parser};

fn main() -> eframe::Result<()> {
    let cli = cli::Cli::parse();
    // Headless, stderr belongs to the script.
    let filter = match cli.headless {
        true => "warn",
        false => "info,zbus=warn,tracing=warn",
    };
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(filter)).init();
    if cli.list_interfaces {
        std::process::exit(list_interfaces());
    }

    let script = ai::mcp::check(&cli).and_then(|()| scripting::start::load(&cli));
    let script = script.unwrap_or_else(|e| {
        let kind = clap::error::ErrorKind::ValueValidation;
        cli::Cli::command().error(kind, e).exit()
    });
    if cli.headless {
        std::process::exit(scripting::headless::run(cli, script));
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("racs-explorer")
            .with_icon(window_icon())
            .with_inner_size([1400.0, 900.0])
            .with_min_inner_size([800.0, 500.0]),
        persist_window: true,
        wgpu_options: egui_wgpu::WgpuConfiguration {
            // One queued frame: every repaint is paced by the screen, so each one finds the
            // image the render thread finished since the last one (#52). With wgpu's default of 2,
            // about one refresh in six showed no new image (C7 at 98 FPS, 60 Hz screen).
            surface: egui_wgpu::SurfaceConfig {
                present_mode: egui_wgpu::wgpu::PresentMode::AutoVsync,
                desired_maximum_frame_latency: Some(1),
            },
            ..Default::default()
        },
        ..Default::default()
    };
    eframe::run_native(
        "racs-explorer",
        options,
        Box::new(move |cc| {
            let mut app = app::ExplorerApp::new(cc, cli);
            app.scripting.start = script.into();
            Ok(Box::new(app))
        }),
    )
}

/// Window icon decoded from the committed 256 px PNG render of the logo.
fn window_icon() -> egui::IconData {
    let image = wizard::diagrams::decode_png(include_bytes!(
        "../../assets/logo/racs-explorer-icon-256.png"
    ))
    .expect("embedded window icon is a valid PNG");
    let [width, height] = image.resolution();
    egui::IconData {
        rgba: image.pixels().iter().flat_map(|p| p.to_array()).collect(),
        width: width as u32,
        height: height as u32,
    }
}

/// `--list-interfaces`: print NICs and discovered cameras.
fn list_interfaces() -> i32 {
    let nics = match rx_camera::nic::list_nics(false) {
        Ok(n) => n,
        Err(e) => {
            eprintln!("interface enumeration failed: {e}");
            return 1;
        }
    };
    for r in rx_camera::discovery::discover_all(&nics, std::time::Duration::from_secs(1)) {
        println!("{}  {}  mask {}", r.nic.name, r.nic.ip, r.nic.netmask);
        match r.result {
            Ok(devs) if devs.is_empty() => println!("    - no devices found -"),
            Ok(devs) => devs
                .iter()
                .for_each(|d| println!("    {}", rx_camera::discovery::label(d))),
            Err(e) => println!("    - device search failed - ({e})"),
        }
    }
    println!("{} interface(s)", nics.len());
    i32::from(nics.is_empty())
}
