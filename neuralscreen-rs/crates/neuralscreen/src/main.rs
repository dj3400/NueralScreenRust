#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod config;
mod engine;
mod fg_auto;
mod hotkeys;
mod protocol;
mod rtx_vsr;
mod taskbar;
mod ui;
mod ui_protect;
mod winutil;

use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use config::{primary_screen_size, ConfigFile};
use engine::{spawn_engine, AppState, EngineCommand, Status};
use ui::UiApp;

fn usage() -> ! {
    println!(
        "NeuralScreenRust {}\n\
         Usage: NeuralScreenRust [--app-dir DIR] [--config FILE] [--headless SECONDS] [--version]\n\
         \n\
         The app directory must contain the original native\\ folder (nvngx.dll,\n\
         nvngx_dlssnr.dll, nvngx_dlssg.dll) and our ns_fg_patch.dll.\n\
         Hotkeys: Num1 NR, Num7 Frame Generation, Num2 menu, Num4/Num6 work scale,\n\
         Ctrl+Alt+Q quit. In menu mode the overlay is interactive; in HUD mode it\n\
         is click-through and hidden from screen capture.",
        env!("CARGO_PKG_VERSION")
    );
    std::process::exit(0);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut app_dir_arg: Option<PathBuf> = None;
    let mut config_arg: Option<PathBuf> = None;
    let mut headless_secs: Option<u64> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--app-dir" if i + 1 < args.len() => {
                app_dir_arg = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--config" if i + 1 < args.len() => {
                config_arg = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--headless" if i + 1 < args.len() => {
                headless_secs = args[i + 1].parse().ok();
                i += 2;
            }
            "--version" => {
                println!("NeuralScreenRust {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--help" | "-h" => usage(),
            _ => {
                i += 1;
            }
        }
    }

    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let app_dir = app_dir_arg.unwrap_or_else(|| {
        let is_app = |d: &std::path::Path| d.join("native").join("nvngx.dll").is_file();
        if is_app(&exe_dir) {
            return exe_dir.clone();
        }
        if let Ok(cwd) = std::env::current_dir() {
            if is_app(&cwd) {
                return cwd;
            }
        }
        // A copy of the exe placed on the Desktop (or launched from anywhere
        // else) finds the installed data folder here.
        if let Some(home) = std::env::var_os("USERPROFILE") {
            let home = PathBuf::from(home);
            let candidates = [
                home.join("Downloads").join("NeuralScreen-Rust"),
                home.join("OneDrive").join("Desktop").join("NeuralScreen-Rust"),
                home.join("Desktop").join("NeuralScreen-Rust"),
                exe_dir.join("NeuralScreen-Rust"),
            ];
            for c in candidates {
                if is_app(&c) {
                    return c;
                }
            }
        }
        exe_dir.clone()
    });
    let cfg_path = config_arg.unwrap_or_else(|| app_dir.join("config.json"));
    if !cfg_path.exists() {
        let default_cfg = app_dir.join("config.default.json");
        if default_cfg.is_file() {
            let _ = std::fs::copy(&default_cfg, &cfg_path);
        }
    }

    let cfg = ConfigFile::load(&cfg_path);
    let settings = cfg.settings();
    let menu_open = settings.open_menu_on_start;
    let (sw, sh) = primary_screen_size();
    let _ = (sw, sh);
    let state = Arc::new(Mutex::new(AppState {
        settings: settings.clone(),
        status: Status {
            phase: "Starting GPU worker…".into(),
            ..Default::default()
        },
        menu_open,
        menu_toggle_seq: 0,
        settings_rev: 0,
        quit: false,
        window_hwnd: 0,
        window_title: String::new(),
        window_w: 0,
        window_h: 0,
    }));

    let (tx, rx) = mpsc::channel::<EngineCommand>();
    let engine_handle = spawn_engine(
        app_dir.clone(),
        cfg_path.clone(),
        Arc::clone(&state),
        rx,
        headless_secs.is_none(),
    );
    winutil::set_own_priority(&settings.process_priority);
    hotkeys::spawn_hotkeys(tx.clone());
    hotkeys::update_bindings(&settings.hotkeys, settings.hotkeys_enabled);
    if headless_secs.is_none() {
        taskbar::spawn(app_dir.clone(), Arc::clone(&state), tx.clone());
    }

    if let Some(secs) = headless_secs {
        let start = Instant::now();
        let mut last_report = Instant::now();
        while start.elapsed() < Duration::from_secs(secs) {
            std::thread::sleep(Duration::from_millis(100));
            if last_report.elapsed() >= Duration::from_millis(1000) {
                last_report = Instant::now();
                if let Ok(st) = state.lock() {
                    println!(
                        "[status] phase={} nr_ready={} fg_req={} fg_active={} src={:.1} fg_fps={:?} frames={} patch={}/{} err={:?}",
                        st.status.phase,
                        st.status.nr_ready,
                        st.settings.frame_generation,
                        st.status.fg_active,
                        st.status.source_fps,
                        st.status.fg_display_fps,
                        st.status.frames,
                        st.status.patch_injected,
                        st.status.patch_hooked,
                        st.status.error
                    );
                    if let Ok(mut f) = std::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(app_dir.join("headless-status.log"))
                    {
                        use std::io::Write;
                        let _ = writeln!(
                            f,
                            "phase={} nr={} fg_req={} fg_active={} src={:.1} fg_fps={:?} frames={} patch={}/{} fg_err={:?} err={:?}",
                            st.status.phase,
                            st.status.nr_ready,
                            st.settings.frame_generation,
                            st.status.fg_active,
                            st.status.source_fps,
                            st.status.fg_display_fps,
                            st.status.frames,
                            st.status.patch_injected,
                            st.status.patch_hooked,
                            st.status.fg_error,
                            st.status.error
                        );
                    }
                }
            }
        }
        let _ = tx.send(EngineCommand::Quit);
        let _ = engine_handle.join();
        return;
    }

    let (sw, sh) = primary_screen_size();
    let native_options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title(ui::WINDOW_TITLE)
            .with_inner_size([sw as f32, sh as f32])
            .with_position([0.0, 0.0])
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_taskbar(false)
            .with_resizable(false),
        renderer: eframe::Renderer::Glow,
        vsync: true,
        ..Default::default()
    };
    let state_for_ui = Arc::clone(&state);
    let tx_for_ui = tx.clone();
    let app_dir_for_ui = app_dir.clone();
    let run_res = eframe::run_native(
        ui::WINDOW_TITLE,
        native_options,
        Box::new(move |cc| {
            Ok(Box::new(UiApp::new(
                cc,
                state_for_ui,
                tx_for_ui,
                app_dir_for_ui,
            )))
        }),
    );
    if let Err(e) = run_res {
        eprintln!("GUI error: {}", e);
    }
    let _ = tx.send(EngineCommand::Quit);
    let _ = engine_handle.join();
    taskbar::shutdown();
}
