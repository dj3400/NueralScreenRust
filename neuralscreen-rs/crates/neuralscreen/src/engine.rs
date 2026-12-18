//! Worker engine: owns the neural worker process (`native\nvngx.dll --live`),
//! injects `ns_fg_patch.dll`, negotiates the live DDA + NVOFA + WNDO + FG
//! pipeline and streams FRM1 frames at the worker's pace.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingA, MapViewOfFile, UnmapViewOfFile, FILE_MAP_ALL_ACCESS, PAGE_READWRITE,
};

use crate::config::{ConfigFile, Settings};
use crate::fg_auto;
use crate::protocol::*;
use crate::ui_protect::UiDetector;
use crate::winutil;

static WORKER_PID: AtomicU32 = AtomicU32::new(0);

/// Shared luminance mapping the worker writes its 320x180 gray frame into.
struct GrayMap {
    handle: HANDLE,
    view: *mut u8,
    len: usize,
    name: String,
}

unsafe impl Send for GrayMap {}

impl GrayMap {
    fn create(w: u32, h: u32) -> Result<Self, String> {
        let len = (w as usize) * (h as usize);
        if len == 0 || len > 64 * 1024 * 1024 {
            return Err(format!("invalid gray size {}x{}", w, h));
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let name = format!(
            "NeuralScreenGrayRust_{}_{:x}",
            std::process::id(),
            stamp & 0xFFFF_FFFF
        );
        let cname = std::ffi::CString::new(name.clone()).map_err(|e| e.to_string())?;
        unsafe {
            let handle = CreateFileMappingA(
                INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                len as u32,
                cname.as_ptr() as *const u8,
            );
            if handle.is_null() {
                return Err("CreateFileMappingA failed".into());
            }
            let map = MapViewOfFile(handle, FILE_MAP_ALL_ACCESS, 0, 0, len);
            if map.Value.is_null() {
                CloseHandle(handle);
                return Err("MapViewOfFile failed".into());
            }
            Ok(GrayMap {
                handle,
                view: map.Value as *mut u8,
                len,
                name,
            })
        }
    }
    fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.view, self.len) }
    }
}

impl Drop for GrayMap {
    fn drop(&mut self) {
        unsafe {
            UnmapViewOfFile(windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.view as *mut _,
            });
            CloseHandle(self.handle);
        }
    }
}

#[derive(Clone, Default)]
pub struct Status {
    pub phase: String,
    pub worker_running: bool,
    pub nr_ready: bool,
    pub nr_runtime: String,
    pub nr_result: u32,
    pub fg_active: bool,
    pub fg_display_fps: Option<f32>,
    pub fg_error: Option<String>,
    pub fg_error_seq: u64,
    pub fg_multiplier_active: u32,
    pub fg_source_rate: f32,
    pub source_fps: f32,
    pub frames: u64,
    pub gpu_name: String,
    pub arch_line: String,
    pub bundled_runtime: bool,
    pub patch_injected: bool,
    pub patch_hooked: bool,
    pub active_params_sig: u64,
    pub log_tail: VecDeque<String>,
    pub error: Option<String>,
    pub last_event: String,
    // Single-window mode (WGCW).
    pub window_active: bool,
    pub window_hwnd: u64,
    pub window_title: String,
    pub window_work: String,
    pub borderless: bool,
}

pub struct AppState {
    pub settings: Settings,
    pub status: Status,
    pub menu_open: bool,
    pub menu_toggle_seq: u64,
    pub settings_rev: u64,
    pub quit: bool,
    // Single-window capture target (runtime only, not saved to config).
    pub window_hwnd: u64,
    pub window_title: String,
    pub window_w: u32,
    pub window_h: u32,
}

#[derive(Clone, Debug)]
pub enum EngineCommand {
    ToggleMenu,
    ToggleNr,
    ToggleFg,
    ToggleLens,
    Screenshot,
    Record,
    WindowMode,
    SelectWindow(u64),
    WindowFullscreen,
    ToggleBorderless,
    NrPassesUp,
    NrPassesDown,
    ScaleUp,
    ScaleDown,
    Update { settings: Settings, restart: bool },
    RestartWorker,
    Quit,
}

fn lens_signature(s: &Settings) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for v in [
        s.lens as u64,
        s.lens_bend as u64,
    ] {
        h ^= v;
        h = h.wrapping_mul(0x100000001b3);
    }
    for v in [
        s.lens_fov,
        s.lens_noise,
        s.lens_vignette,
        s.lens_aberration,
        s.lens_sensor,
        s.lens_soft,
        s.lens_saturation,
        s.lens_exposure,
        s.lens_contrast,
        s.lens_warmth,
        s.lens_tint,
    ] {
        h ^= v.to_bits() as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn pass_params_signature(s: &Settings) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    match &s.nr_pass_params {
        None => {
            h ^= 0;
            h = h.wrapping_mul(0x100000001b3);
        }
        Some(p) => {
            for v in [
                1u64,
                p.style as u64,
                p.auto_mask as u64,
                p.intensity.to_bits() as u64,
                p.local_tone.to_bits() as u64,
                p.local_structure.to_bits() as u64,
                p.skin_structure.to_bits() as u64,
            ] {
                h ^= v;
                h = h.wrapping_mul(0x100000001b3);
            }
        }
    }
    h
}

fn pass_params_packet(s: &Settings, pts: i64) -> Vec<u8> {
    match &s.nr_pass_params {
        Some(p) => pack_per_pass(
            true,
            p.style,
            p.auto_mask,
            p.intensity,
            p.local_tone,
            p.local_structure,
            p.skin_structure,
            pts,
        ),
        None => pack_per_pass(false, 0, 1, 1.0, 0.0, 1.0, -1.0, pts),
    }
}

fn lens_packet(s: &Settings, pts: i64) -> Vec<u8> {
    pack_lens(
        s.lens,
        s.lens_bend,
        s.lens_fov,
        s.lens_noise,
        s.lens_vignette,
        s.lens_aberration,
        s.lens_sensor,
        s.lens_soft,
        s.lens_saturation,
        s.lens_exposure,
        s.lens_contrast,
        s.lens_warmth,
        s.lens_tint,
        pts,
    )
}

pub fn params_signature(s: &Settings) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for v in [
        s.style as u64,
        s.auto_mask as u64,
        s.intensity.to_bits() as u64,
        s.local_tone.to_bits() as u64,
        s.local_structure.to_bits() as u64,
        s.skin_structure.to_bits() as u64,
        s.nr_passes as u64,
        s.nr_small as u64,
        s.nr_direct as u64,
        s.nr_residual as u64,
    ] {
        h ^= v;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn log_to_file(log: &Arc<Mutex<File>>, line: &str) {
    if let Ok(mut f) = log.lock() {
        let _ = writeln!(f, "{}", line);
        let _ = f.flush();
    }
}

fn parse_worker_line(st: &mut Status, line: &str) {
    st.log_tail.push_back(line.to_string());
    if st.log_tail.len() > 140 {
        st.log_tail.pop_front();
    }
    if let Some(p) = line.find("[host] adapter 0: ") {
        let rest = &line[p + "[host] adapter 0: ".len()..];
        let name = rest.split(" vendor=").next().unwrap_or(rest).trim();
        st.gpu_name = name.to_string();
    }
    if line.contains("NR runtime ") && line.contains("[pure]") {
        let rest = line.split("NR runtime ").nth(1).unwrap_or("");
        let ver = rest.split(',').next().unwrap_or("").trim();
        if !ver.is_empty() {
            st.nr_runtime = ver.to_string();
        }
    }
    if line.contains("nvngx_dlssnr.dll skipped") {
        st.bundled_runtime = true;
    }
    if line.contains("[arch] patch installed") {
        st.arch_line = line
            .split("[arch]")
            .nth(1)
            .unwrap_or(line)
            .trim()
            .to_string();
    }
    if line.contains("direct feature 18 ready") || line.contains("direct feature 18 confirmed") {
        st.nr_ready = true;
    }
    if line.contains("direct feature 18 create failed") {
        st.nr_ready = false;
    }
    if line.contains("[failure]") {
        st.error = Some(line.to_string());
    }
    if line.contains("[fg]") {
        if let Some(p) = line.find("displayed ") {
            let tail = &line[p + "displayed ".len()..];
            let num: String = tail
                .chars()
                .take_while(|c| c.is_ascii_digit() || *c == '.')
                .collect();
            if let Ok(v) = num.parse::<f32>() {
                st.fg_display_fps = Some(v);
                st.fg_active = true;
            }
        }
        if line.contains("enabled at") {
            st.fg_active = true;
            st.fg_error = None;
        }
        let lower = line.to_ascii_lowercase();
        if lower.contains("failed")
            || lower.contains("could not")
            || lower.contains("cannot")
            || lower.contains("unavailable")
            || lower.contains("error")
        {
            st.fg_active = false;
            st.fg_error = Some(line.trim().to_string());
            st.fg_error_seq = st.fg_error_seq.wrapping_add(1);
        }
        if line.contains("UI: off") {
            st.fg_active = false;
        }
    }
    if line.contains("[video] DDA1 OK") {
        st.last_event = line.trim().to_string();
    }
}

struct Worker {
    child: Child,
    job: Option<*mut std::ffi::c_void>,
    stderr_thread: Option<JoinHandle<()>>,
    pid: u32,
}

/// Ensures every exit path (quit, restart, error) shuts the worker down
/// gracefully: closing stdin makes the worker release NGX and exit.
struct WorkerGuard {
    worker: Option<Worker>,
    log: Arc<Mutex<File>>,
}

impl WorkerGuard {
    fn new(worker: Worker, log: Arc<Mutex<File>>) -> Self {
        WorkerGuard {
            worker: Some(worker),
            log,
        }
    }
    fn w(&mut self) -> &mut Worker {
        self.worker.as_mut().expect("worker present")
    }
    fn shutdown(&mut self) {
        if let Some(w) = self.worker.take() {
            shutdown_worker(w, &self.log);
        }
    }
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn spawn_worker(
    app_dir: &Path,
    s: &Settings,
    force_bundled: bool,
    state: &Arc<Mutex<AppState>>,
    log: &Arc<Mutex<File>>,
) -> Result<Worker, String> {
    let native_dir = app_dir.join("native");
    let worker_exe = native_dir.join("nvngx.dll");
    if !worker_exe.is_file() {
        return Err(format!(
            "worker not found: {} (copy the original native\\ folder next to the Rust app)",
            worker_exe.display()
        ));
    }
    let patch_dll = {
        let a = app_dir.join("ns_fg_patch.dll");
        let chosen = if a.is_file() {
            a
        } else {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("ns_fg_patch.dll")))
                .unwrap_or(a)
        };
        // The remote LoadLibraryW call happens with the worker's working
        // directory, so the path must be absolute.
        fs::canonicalize(&chosen).unwrap_or(chosen)
    };
    let patch_log = app_dir.join("ns_fg_patch.log");
    let _ = fs::write(&patch_log, b"");

    let prefer_byo = std::env::var("NS_NR_PREFER_BYO").map(|v| v == "1").unwrap_or(false);
    let libraries_nr = native_dir.join("libraries").join("nvngx_dlssnr.dll");
    let bundled = force_bundled || !(prefer_byo && libraries_nr.is_file());

    let preset_hint = match s.nr_preset.as_str() {
        "a" | "1" => "1",
        "b" | "2" => "2",
        _ => "0",
    };

    let mut cmd = Command::new(&worker_exe);
    cmd.arg("--live")
        .current_dir(&native_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    cmd.env("NS_NR_SMALL", if s.nr_small { "1" } else { "0" });
    cmd.env("NS_NR_RESIDUAL", if s.nr_direct { "0" } else { "1" });
    cmd.env("NS_NR_PRESET", preset_hint);
    // Reflex 2 low-latency mode: ask the worker for a high-priority GPU queue
    // and GPU scheduling class (the worker actually logs what Windows grants).
    if s.reflex2 {
        cmd.env("NS_GPU_QUEUE_PRIORITY", "high");
        cmd.env("NS_GPU_PRIORITY", "high");
    } else {
        cmd.env_remove("NS_GPU_QUEUE_PRIORITY");
        cmd.env_remove("NS_GPU_PRIORITY");
    }
    if bundled {
        cmd.env("NS_NR_NO_BYO", "1");
    } else {
        cmd.env_remove("NS_NR_NO_BYO");
    }
    // Logging for our injected patch DLL.
    cmd.env("NS_FG_PATCH_DEBUG", "1");
    cmd.env("NS_FG_PATCH_LOG", &patch_log);
    // Publish our HUD window to the worker exactly like the original
    // display.py does. With NS_HUD_HWND the worker reveals its picture
    // directly BELOW the panel and its own z-guard treats the panel as the
    // client instead of raising the picture over it (which caused the
    // panel to blink / the screen to go black while the pair fought).
    let hud = winutil::find_window_by_title(crate::ui::WINDOW_TITLE);
    if !hud.is_null() {
        cmd.env("NS_HUD_HWND", (hud as usize).to_string());
    } else {
        cmd.env_remove("NS_HUD_HWND");
    }
    // Do not set __NGX_LOG_LEVEL: NGX writes text into stdout and corrupts the binary protocol.
    cmd.env_remove("__NGX_LOG_LEVEL");

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to start worker: {}", e))?;
    let pid = child.id();
    WORKER_PID.store(pid, Ordering::Relaxed);
    winutil::set_worker_pid(pid);
    winutil::set_pid_priority(
        pid,
        if s.reflex2 { "high" } else { s.process_priority.as_str() },
    );
    log_to_file(
        log,
        &format!(
            "[rs] worker pid {} spawned; NS_HUD_HWND={}",
            pid,
            if hud.is_null() {
                "none".to_string()
            } else {
                (hud as usize).to_string()
            }
        ),
    );
    let job = winutil::bind_to_kill_on_close_job(child.as_raw_handle());
    if job.is_none() {
        log_to_file(log, "[rs] note: worker could not be bound to a kill-on-close job");
    }

    let mut injected = false;
    let mut hooked = false;
    if patch_dll.is_file() {
        match winutil::inject_dll(pid, &patch_dll) {
            Ok(()) => {
                injected = true;
                // Wait briefly for the injected DLL's install thread to hook nvapi64.
                for _ in 0..40 {
                    if let Ok(text) = fs::read_to_string(&patch_log) {
                        if text.contains("hooked") {
                            hooked = true;
                            break;
                        }
                    }
                    thread::sleep(Duration::from_millis(25));
                }
                log_to_file(
                    log,
                    &format!(
                        "[rs] injected {} into worker pid {} (nvapi hook {})",
                        patch_dll.display(),
                        pid,
                        if hooked { "active" } else { "not confirmed" }
                    ),
                );
            }
            Err(e) => {
                log_to_file(log, &format!("[rs] patch DLL injection failed: {}", e));
            }
        }
    } else {
        log_to_file(
            log,
            &format!("[rs] patch DLL missing at {} - FG on Ampere will fail", patch_dll.display()),
        );
    }
    if let Ok(mut st) = state.lock() {
        st.status.patch_injected = injected;
        st.status.patch_hooked = hooked;
        st.status.bundled_runtime = bundled;
    }

    // stderr drain + parser
    let stderr = child.stderr.take();
    let st_clone = Arc::clone(state);
    let log_clone = Arc::clone(log);
    let stderr_thread = stderr.map(|err| {
        thread::spawn(move || {
            let reader = BufReader::new(err);
            for line in reader.lines().map_while(Result::ok) {
                let l = line.trim_end_matches(['\r', '\n']).to_string();
                if l.is_empty() {
                    continue;
                }
                if let Ok(mut f) = log_clone.lock() {
                    let _ = writeln!(f, "{}", l);
                    let _ = f.flush();
                }
                if let Ok(mut st) = st_clone.lock() {
                    parse_worker_line(&mut st.status, &l);
                }
            }
        })
    });

    Ok(Worker {
        child,
        job,
        stderr_thread,
        pid,
    })
}

fn shutdown_worker(mut w: Worker, log: &Arc<Mutex<File>>) {
    if let Some(mut stdin) = w.child.stdin.take() {
        let _ = stdin.flush();
        drop(stdin); // EOF -> graceful worker exit
    }
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        match w.child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = w.child.kill();
                    let _ = w.child.wait();
                    log_to_file(log, "[rs] worker did not exit gracefully - killed");
                    break;
                }
                thread::sleep(Duration::from_millis(40));
            }
            Err(_) => break,
        }
    }
    if let Some(t) = w.stderr_thread.take() {
        let _ = t.join();
    }
    if let Some(j) = w.job.take() {
        unsafe { CloseHandle(j) };
    }
    log_to_file(log, &format!("[rs] worker pid {} stopped", w.pid));
}

fn write_child(child: &mut Child, data: &[u8]) -> Result<(), String> {
    let stdin = child.stdin.as_mut().ok_or("worker stdin closed")?;
    stdin
        .write_all(data)
        .and_then(|_| stdin.flush())
        .map_err(|e| format!("worker write failed: {}", e))
}

fn read_child_reply(child: &mut Child) -> Result<Reply, String> {
    let stdout = child.stdout.as_mut().ok_or("worker stdout closed")?;
    read_reply(stdout).map_err(|e| format!("worker read failed: {}", e))
}

/// Reads replies until an Ack with the expected magic arrives.
fn wait_ack(child: &mut Child, expected: u32, label: &str, log: &Arc<Mutex<File>>) -> Result<Ack, String> {
    for _ in 0..6 {
        match read_child_reply(child)? {
            Reply::Ack(a) if a.magic == expected => return Ok(a),
            Reply::Ack(a) => {
                log_to_file(
                    log,
                    &format!(
                        "[rs] while waiting for {} got unexpected ack {} ok={}",
                        label,
                        msg_name(a.magic),
                        a.ok
                    ),
                );
            }
            Reply::Out(o) => {
                log_to_file(
                    log,
                    &format!("[rs] while waiting for {} got unexpected OUT1 idx={}", label, o.index),
                );
            }
        }
    }
    Err(format!("no {} reply from worker", label))
}

fn send_ack_cmd(child: &mut Child, magic: u32, a: u32, b: u32) -> Result<(), String> {
    write_child(child, &pack_ack_cmd(magic, a, b, 0))
}

fn save_config(cfg: &mut ConfigFile, state: &Arc<Mutex<AppState>>, log: &Arc<Mutex<File>>) {
    let s = match state.lock() {
        Ok(st) => st.settings.clone(),
        Err(_) => return,
    };
    cfg.store_settings(&s);
    if let Err(e) = cfg.save() {
        log_to_file(log, &format!("[rs] config save failed: {}", e));
    }
}

enum Flow {
    Continue,
    Quit,
    Restart,
}

fn clear_window_target(st: &mut AppState) {
    if st.window_hwnd != 0 {
        let hwnd = st.window_hwnd as usize as windows_sys::Win32::Foundation::HWND;
        winutil::set_borderless(hwnd, false);
    }
    st.window_hwnd = 0;
    st.window_title.clear();
    st.window_w = 0;
    st.window_h = 0;
    st.status.window_active = false;
    st.status.window_hwnd = 0;
    st.status.window_title.clear();
    st.status.window_work.clear();
    st.status.borderless = false;
}

/// Validate and remember a window target, restoring it if minimised.
/// Returns Restart when the worker pipeline must be rebuilt for it.
fn select_window_target(
    state: &Arc<Mutex<AppState>>,
    hwnd: windows_sys::Win32::Foundation::HWND,
    log: &Arc<Mutex<File>>,
) -> Flow {
    if hwnd.is_null() || !winutil::is_capturable_hwnd(hwnd) {
        log_to_file(log, "[rs] window mode: this window cannot be captured");
        if let Ok(mut st) = state.lock() {
            st.status.last_event = "This window cannot be captured".into();
        }
        return Flow::Continue;
    }
    let hwnd_u = hwnd as usize as u64;
    {
        if let Ok(st) = state.lock() {
            if st.window_hwnd == hwnd_u && st.status.window_active {
                return Flow::Continue;
            }
        }
    }
    if winutil::is_iconic(hwnd) {
        winutil::restore_window(hwnd);
        thread::sleep(Duration::from_millis(250));
    }
    let rect = winutil::window_frame_rect(hwnd);
    let (w, h) = match rect {
        Some((_, _, w, h)) if w >= 64 && h >= 64 => (w, h),
        _ => {
            log_to_file(log, "[rs] window mode: window too small to process");
            if let Ok(mut st) = state.lock() {
                st.status.last_event = "This window is too small to process".into();
            }
            return Flow::Continue;
        }
    };
    let title = {
        let t = winutil::window_title(hwnd);
        if t.trim().is_empty() {
            "Window mode".to_string()
        } else {
            t
        }
    };
    let mut st = match state.lock() {
        Ok(st) => st,
        Err(_) => return Flow::Continue,
    };
    if st.window_hwnd != 0 && st.window_hwnd != hwnd_u {
        let old = st.window_hwnd as usize as windows_sys::Win32::Foundation::HWND;
        winutil::set_borderless(old, false);
        st.status.borderless = false;
    }
    st.window_hwnd = hwnd_u;
    st.window_title = title.clone();
    st.window_w = 0;
    st.window_h = 0;
    st.status.window_active = true;
    st.status.window_hwnd = hwnd_u;
    st.status.window_title = title.clone();
    st.status.window_work = format!("{}x{}", w, h);
    st.status.borderless = false;
    log_to_file(
        log,
        &format!(
            "[rs] window mode on: '{}' (0x{:X}) {}x{}",
            title, hwnd_u, w, h
        ),
    );
    Flow::Restart
}


fn handle_command(
    cmd: EngineCommand,
    state: &Arc<Mutex<AppState>>,
    cfg: &mut ConfigFile,
    log: &Arc<Mutex<File>>,
) -> Flow {
    match cmd {
        EngineCommand::ToggleMenu => {
            if let Ok(mut st) = state.lock() {
                st.menu_toggle_seq = st.menu_toggle_seq.wrapping_add(1);
            }
            Flow::Continue
        }
        EngineCommand::ToggleNr => {
            if let Ok(mut st) = state.lock() {
                st.settings.nr_on = !st.settings.nr_on;
                st.settings_rev = st.settings_rev.wrapping_add(1);
                let on = st.settings.nr_on;
                log_to_file(log, &format!("[rs] NR toggled {}", if on { "ON" } else { "OFF" }));
            }
            save_config(cfg, state, log);
            Flow::Continue
        }
        EngineCommand::ToggleFg => {
            if let Ok(mut st) = state.lock() {
                st.settings.frame_generation = !st.settings.frame_generation;
                st.settings_rev = st.settings_rev.wrapping_add(1);
                let on = st.settings.frame_generation;
                if on {
                    st.status.fg_error = None;
                    st.status.fg_display_fps = None;
                } else {
                    st.status.fg_active = false;
                }
                log_to_file(
                    log,
                    &format!(
                        "[rs] Frame Generation toggled {}",
                        if on { "ON" } else { "OFF" }
                    ),
                );
            }
            save_config(cfg, state, log);
            Flow::Continue
        }
        EngineCommand::ScaleUp | EngineCommand::ScaleDown => {
            if let Ok(mut st) = state.lock() {
                let delta = if matches!(cmd, EngineCommand::ScaleUp) { 0.05 } else { -0.05 };
                st.settings.work_scale = ((st.settings.work_scale + delta).clamp(0.1, 1.0) * 100.0).round() / 100.0;
                st.settings.recompute_work();
                st.settings_rev = st.settings_rev.wrapping_add(1);
                log_to_file(
                    log,
                    &format!(
                        "[rs] work scale {:.2} -> {}x{}",
                        st.settings.work_scale, st.settings.work_w, st.settings.work_h
                    ),
                );
            }
            save_config(cfg, state, log);
            Flow::Restart
        }
        EngineCommand::ToggleLens => {
            if let Ok(mut st) = state.lock() {
                st.settings.lens = !st.settings.lens;
                st.settings_rev = st.settings_rev.wrapping_add(1);
                let on = st.settings.lens;
                log_to_file(log, &format!("[rs] Camera toggled {}", if on { "ON" } else { "OFF" }));
            }
            save_config(cfg, state, log);
            Flow::Continue
        }
        EngineCommand::NrPassesUp | EngineCommand::NrPassesDown => {
            if let Ok(mut st) = state.lock() {
                let up = matches!(cmd, EngineCommand::NrPassesUp);
                let cur = st.settings.nr_passes.clamp(1, 4);
                let next = if up { (cur + 1).min(4) } else { cur.saturating_sub(1).max(1) };
                if next != cur {
                    st.settings.nr_passes = next;
                    st.settings_rev = st.settings_rev.wrapping_add(1);
                    log_to_file(log, &format!("[rs] NR passes -> {}", next));
                }
            }
            save_config(cfg, state, log);
            Flow::Continue
        }
        EngineCommand::Screenshot | EngineCommand::Record => {
            log_to_file(log, "[rs] hotkey action is not available in the Rust build yet");
            Flow::Continue
        }
        EngineCommand::WindowMode => {
            let active = state.lock().map(|st| st.window_hwnd != 0).unwrap_or(false);
            if active {
                if let Ok(mut st) = state.lock() {
                    clear_window_target(&mut st);
                }
                log_to_file(log, "[rs] window mode off: back to fullscreen");
                return Flow::Restart;
            }
            // Window under the cursor first, then the focused window.
            let target = winutil::capture_target_window();
            if target.is_null() {
                log_to_file(log, "[rs] window mode: no window to capture");
                if let Ok(mut st) = state.lock() {
                    st.status.last_event = "No window to capture - focus one first".into();
                }
                return Flow::Continue;
            }
            select_window_target(state, target, log)
        }
        EngineCommand::SelectWindow(hwnd) => {
            if hwnd == 0 {
                if let Ok(mut st) = state.lock() {
                    if st.window_hwnd != 0 {
                        clear_window_target(&mut st);
                        log_to_file(log, "[rs] window mode off: back to fullscreen");
                        return Flow::Restart;
                    }
                }
                return Flow::Continue;
            }
            let h = hwnd as usize as windows_sys::Win32::Foundation::HWND;
            select_window_target(state, h, log)
        }
        EngineCommand::WindowFullscreen => {
            let active = state.lock().map(|st| st.window_hwnd != 0).unwrap_or(false);
            if !active {
                return Flow::Continue;
            }
            if let Ok(mut st) = state.lock() {
                clear_window_target(&mut st);
            }
            log_to_file(log, "[rs] window mode off: back to fullscreen");
            Flow::Restart
        }
        EngineCommand::ToggleBorderless => {
            if let Ok(mut st) = state.lock() {
                if st.window_hwnd != 0 {
                    let hwnd = st.window_hwnd as usize as windows_sys::Win32::Foundation::HWND;
                    let on = !st.status.borderless;
                    if winutil::set_borderless(hwnd, on) || !on {
                        st.status.borderless = on;
                        log_to_file(
                            log,
                            &format!(
                                "[rs] borderless {}",
                                if on { "on: full monitor" } else { "off: frame restored" }
                            ),
                        );
                    }
                }
            }
            Flow::Continue
        }
        EngineCommand::Update { settings, restart } => {
            let (work_w, work_h, nr_on, fg_on) = {
                let mut st = match state.lock() {
                    Ok(st) => st,
                    Err(_) => return Flow::Continue,
                };
                let old_fg = st.settings.frame_generation;
                let old_nr = st.settings.nr_on;
                let old_reflex = st.settings.reflex2;
                let mut s = settings;
                if !restart {
                    // Live changes never move the active feature resolution.
                    s.work_w = st.settings.work_w;
                    s.work_h = st.settings.work_h;
                    s.flow_w = st.settings.flow_w;
                    s.flow_h = st.settings.flow_h;
                } else {
                    s.recompute_work();
                }
                st.settings = s;
                st.settings_rev = st.settings_rev.wrapping_add(1);
                if !old_fg && st.settings.frame_generation {
                    st.status.fg_error = None;
                    st.status.fg_display_fps = None;
                }
                if old_fg && !st.settings.frame_generation {
                    st.status.fg_active = false;
                }
                if old_nr != st.settings.nr_on {
                    log_to_file(
                        log,
                        &format!(
                            "[rs] NR toggled {}",
                            if st.settings.nr_on { "ON" } else { "OFF" }
                        ),
                    );
                }
                if old_fg != st.settings.frame_generation {
                    log_to_file(
                        log,
                        &format!(
                            "[rs] Frame Generation toggled {}",
                            if st.settings.frame_generation { "ON" } else { "OFF" }
                        ),
                    );
                }
                if old_reflex != st.settings.reflex2 {
                    log_to_file(
                        log,
                        &format!(
                            "[rs] Reflex 2 low-latency mode toggled {} (worker priority applied live; GPU queue priority on next worker start; no restart)",
                            if st.settings.reflex2 { "ON" } else { "OFF" }
                        ),
                    );
                }
                (
                    st.settings.work_w,
                    st.settings.work_h,
                    st.settings.nr_on,
                    st.settings.frame_generation,
                )
            };
            log_to_file(
                log,
                &format!(
                    "[rs] settings update: work {}x{}, NR={}, FG={}",
                    work_w, work_h, nr_on, fg_on
                ),
            );
            let (prio, pid, reflex2) = state
                .lock()
                .map(|st| {
                    (
                        st.settings.process_priority.clone(),
                        WORKER_PID.load(Ordering::Relaxed),
                        st.settings.reflex2,
                    )
                })
                .unwrap_or_else(|_| ("normal".into(), 0, false));
            winutil::set_own_priority(&prio);
            winutil::set_pid_priority(pid, if reflex2 { "high" } else { prio.as_str() });
            save_config(cfg, state, log);
            if restart {
                Flow::Restart
            } else {
                Flow::Continue
            }
        }
        EngineCommand::RestartWorker => {
            save_config(cfg, state, log);
            Flow::Restart
        }
        EngineCommand::Quit => {
            winutil::restore_all_borderless();
            if let Ok(mut st) = state.lock() {
                st.quit = true;
                st.menu_open = false;
            }
            save_config(cfg, state, log);
            Flow::Quit
        }
    }
}

fn drain_commands(
    rx: &Receiver<EngineCommand>,
    state: &Arc<Mutex<AppState>>,
    cfg: &mut ConfigFile,
    log: &Arc<Mutex<File>>,
) -> Flow {
    loop {
        match rx.try_recv() {
            Ok(cmd) => match handle_command(cmd, state, cfg, log) {
                Flow::Continue => continue,
                other => return other,
            },
            Err(_) => return Flow::Continue,
        }
    }
}

fn sleep_with_commands(
    duration: Duration,
    rx: &Receiver<EngineCommand>,
    state: &Arc<Mutex<AppState>>,
    cfg: &mut ConfigFile,
    log: &Arc<Mutex<File>>,
) -> Flow {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        match drain_commands(rx, state, cfg, log) {
            Flow::Continue => {}
            other => return other,
        }
        if let Ok(st) = state.lock() {
            if st.quit {
                return Flow::Quit;
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
    Flow::Continue
}

fn run_session(
    app_dir: &Path,
    rx: &Receiver<EngineCommand>,
    state: &Arc<Mutex<AppState>>,
    cfg: &mut ConfigFile,
    log: &Arc<Mutex<File>>,
    force_bundled: bool,
) -> Result<Flow, String> {
    let (mut s, mut window_hwnd, win_w, win_h) = {
        let st = state.lock().map_err(|_| "state lock poisoned")?;
        (
            st.settings.clone(),
            st.window_hwnd,
            st.window_w,
            st.window_h,
        )
    };
    if !s.capture_in_worker {
        return Err(
            "capture_in_worker=false is not supported by this Rust build: enable worker DDA capture"
                .into(),
        );
    }
    if !s.worker_present {
        return Err(
            "worker_present=false is not supported by this Rust build: the worker presents its own overlay"
                .into(),
        );
    }
    let mut window_invalid = false;
    if window_hwnd != 0 {
        let hw = window_hwnd as usize as windows_sys::Win32::Foundation::HWND;
        if !winutil::is_window(hw) || !winutil::is_capturable_hwnd(hw) {
            window_invalid = true;
        } else {
            if winutil::is_iconic(hw) {
                winutil::restore_window(hw);
                thread::sleep(Duration::from_millis(250));
            }
            let rect = if win_w >= 64 && win_h >= 64 {
                Some((0, 0, win_w as i32, win_h as i32))
            } else {
                winutil::window_frame_rect(hw)
            };
            match rect {
                Some((_, _, w, h)) if w >= 64 && h >= 64 => {
                    // Single-window mode builds the pipeline for the window's
                    // real frame size; work/flow sizes follow work_scale.
                    s.full_w = w as u32;
                    s.full_h = h as u32;
                    s.recompute_work();
                }
                _ => window_invalid = true,
            }
        }
    }
    if window_invalid {
        log_to_file(
            log,
            "[rs] window target is gone or too small - back to fullscreen",
        );
        if let Ok(mut st) = state.lock() {
            clear_window_target(&mut st);
            s = st.settings.clone();
        }
        window_hwnd = 0;
    }
    {
        let mut st = state.lock().map_err(|_| "state lock poisoned")?;
        st.status.phase = "Starting GPU worker…".into();
        st.status.worker_running = false;
        st.status.nr_ready = false;
        st.status.nr_result = 0;
        st.status.fg_active = false;
        st.status.fg_display_fps = None;
        st.status.fg_error = None;
        st.status.fg_multiplier_active = 0;
        st.status.fg_source_rate = 0.0;
        st.status.frames = 0;
        st.status.source_fps = 0.0;
        st.status.error = None;
        st.status.active_params_sig = 0;
        st.status.window_active = window_hwnd != 0;
        st.status.window_hwnd = window_hwnd;
        if window_hwnd != 0 {
            st.status.window_title = st.window_title.clone();
            st.status.window_work = format!("{}x{}", s.work_w, s.work_h);
            let hw = window_hwnd as usize as windows_sys::Win32::Foundation::HWND;
            st.status.borderless = winutil::is_borderless(hw);
        } else {
            st.status.window_title.clear();
            st.status.window_work.clear();
            st.status.borderless = false;
        }
    }
    log_to_file(
        log,
        &format!(
            "[rs] starting worker: work {}x{} full {}x{}, scale {:.2}, FG={} x{}, bundled_nr={}{}",
            s.work_w, s.work_h, s.full_w, s.full_h, s.work_scale,
            s.frame_generation, s.frame_multiplier, force_bundled,
            if window_hwnd != 0 {
                format!(", window=0x{:X}", window_hwnd)
            } else {
                String::new()
            }
        ),
    );

    let worker = spawn_worker(app_dir, &s, force_bundled, state, log)?;
    let mut guard = WorkerGuard::new(worker, Arc::clone(log));
    let bundled = force_bundled
        || std::env::var("NS_NR_PREFER_BYO").map(|v| v == "1").unwrap_or(false) == false;

    // ---- HEADER / CACK ----------------------------------------------------
    let header = pack_header(
        s.work_w,
        s.work_h,
        s.warmup,
        s.full_w,
        s.full_h,
        &s.video_params(),
    );
    write_child(&mut guard.w().child, &header)?;
    let cack = wait_ack(&mut guard.w().child, CACK_MAGIC, "CACK", log)?;
    let nr_ok = cack.ok == 1 && cack.arg1 == 1;
    if !nr_ok && !bundled {
        log_to_file(
            log,
            &format!(
                "[rs] libraries NR runtime failed create (result 0x{:08X}); retrying with bundled 310.8",
                cack.arg1
            ),
        );
        guard.shutdown();
        if let Ok(mut st) = state.lock() {
            st.status.phase = "Restarting with bundled NR runtime…".into();
        }
        let _ = sleep_with_commands(Duration::from_secs(2), rx, state, cfg, log);
        return run_session(app_dir, rx, state, cfg, log, true);
    }
    {
        let mut st = state.lock().map_err(|_| "state lock poisoned")?;
        st.status.nr_ready = nr_ok;
        st.status.nr_result = cack.arg1;
        st.status.bundled_runtime = bundled;
        if nr_ok {
            st.status.nr_runtime = if bundled {
                "310.8.0 (bundled universal)".into()
            } else {
                "310.9.16 (libraries)".into()
            };
            st.status.last_event = "NR feature 18 ready".into();
        } else {
            st.status.nr_runtime = if bundled {
                "310.8.0 (bundled)".into()
            } else {
                "310.9.16 (libraries)".into()
            };
            st.status
                .error
                .get_or_insert_with(|| format!("NR create failed 0x{:08X}", cack.arg1));
            log_to_file(
                log,
                &format!(
                    "[rs] NR unavailable (CACK ok={} result=0x{:08X} category={}) - safe passthrough",
                    cack.ok, cack.arg1, cack.arg2
                ),
            );
        }
        let sig1 = {
            let mut s1 = st.settings.clone();
            s1.nr_passes = 1;
            params_signature(&s1)
        };
        let sig_now = params_signature(&st.settings);
        st.status.active_params_sig = if st.settings.nr_passes <= 1 { sig_now } else { sig1 };
    }

    // ---- MOTS -------------------------------------------------------------
    let mut motion_small = false;
    if s.motion_on_gpu {
        send_ack_cmd(&mut guard.w().child, MOTION_MAGIC, s.flow_w, s.flow_h)?;
        let mack = wait_ack(&mut guard.w().child, MACK_MAGIC, "MACK", log)?;
        if mack.ok == 1 {
            motion_small = true;
            log_to_file(
                log,
                &format!("[rs] MOTS ok: motion {}x{} upscaled on GPU", s.flow_w, s.flow_h),
            );
        } else {
            log_to_file(log, "[rs] MOTS refused; sending work-res motion");
        }
    }

    // ---- WNDO -------------------------------------------------------------
    send_ack_cmd(&mut guard.w().child, WINDOW_MAGIC, s.full_w, s.full_h)?;
    let wack = wait_ack(&mut guard.w().child, WACK_MAGIC, "WACK", log)?;
    if wack.ok != 1 {
        return Err(format!("worker refused its output window (WACK ok={})", wack.ok));
    }
    log_to_file(
        log,
        &format!("[rs] WNDO ok: worker presents {}x{}", s.full_w, s.full_h),
    );

    // ---- DDA1 (fullscreen) or WGCW (single window) ------------------------
    if window_hwnd != 0 {
        write_child(&mut guard.w().child, &pack_wgc(window_hwnd, 0))?;
        let wgak = wait_ack(&mut guard.w().child, WGC_ACK_MAGIC, "WGAK", log)?;
        if wgak.ok != 1 {
            log_to_file(
                log,
                &format!(
                    "[rs] WGCW refused (ok={}) - worker could not capture that window; back to fullscreen",
                    wgak.ok
                ),
            );
            if let Ok(mut st) = state.lock() {
                clear_window_target(&mut st);
                st.status.last_event = "This window cannot be captured".into();
            }
            return Ok(Flow::Restart);
        }
        let (aw, ah) = (wgak.arg1, wgak.arg2);
        if aw < 64 || ah < 64 {
            log_to_file(
                log,
                &format!("[rs] WGCW size {}x{} too small - back to fullscreen", aw, ah),
            );
            if let Ok(mut st) = state.lock() {
                clear_window_target(&mut st);
                st.status.last_event = "This window is too small to process".into();
            }
            return Ok(Flow::Restart);
        }
        if aw != s.full_w || ah != s.full_h {
            // The real capture size is authoritative: remember it and rebuild
            // this session for the size WGC actually produces.
            log_to_file(
                log,
                &format!(
                    "[rs] WGCW real capture {}x{} (planned {}x{}) - resizing session",
                    aw, ah, s.full_w, s.full_h
                ),
            );
            if let Ok(mut st) = state.lock() {
                st.window_w = aw;
                st.window_h = ah;
            }
            return Ok(Flow::Restart);
        }
        if let Ok(mut st) = state.lock() {
            st.window_w = aw;
            st.window_h = ah;
            st.status.window_active = true;
            st.status.window_work = format!("{}x{}", s.work_w, s.work_h);
        }
        log_to_file(
            log,
            &format!(
                "[rs] WGCW ok: {}x{} (single window '{}')",
                aw, ah, state.lock().map(|st| st.window_title.clone()).unwrap_or_default()
            ),
        );
    } else {
        send_ack_cmd(&mut guard.w().child, DDA_MAGIC, s.full_w, s.full_h)?;
        let dack = wait_ack(&mut guard.w().child, DACK_MAGIC, "DACK", log)?;
        if dack.ok != 1 {
            return Err(format!(
                "worker refused Desktop Duplication capture (DACK ok={}) - is the desktop interactive?",
                dack.ok
            ));
        }
        log_to_file(
            log,
            &format!("[rs] DDA1 ok: worker captures {}x{}", s.full_w, s.full_h),
        );
    }

    // ---- GRAY (reverse luminance channel for FG interface protection) -----
    let gray_w = s.flow_w.max(2);
    let gray_h = s.flow_h.max(2);
    let gray_map = match GrayMap::create(gray_w, gray_h) {
        Ok(m) => {
            write_child(
                &mut guard.w().child,
                &pack_gray(gray_w, gray_h, 0, &m.name),
            )?;
            match wait_ack(&mut guard.w().child, GRAY_ACK_MAGIC, "GACK", log) {
                Ok(a) if a.ok == 1 => {
                    log_to_file(
                        log,
                        &format!("[rs] GRAY ok: worker writes luminance {}x{} into {}", gray_w, gray_h, m.name),
                    );
                    Some(m)
                }
                Ok(a) => {
                    log_to_file(
                        log,
                        &format!("[rs] GRAY refused ok={} result=0x{:08X}", a.ok, a.arg1),
                    );
                    None
                }
                Err(e) => {
                    log_to_file(log, &format!("[rs] GRAY no ack: {}", e));
                    None
                }
            }
        }
        Err(e) => {
            log_to_file(log, &format!("[rs] GRAY mapping unavailable: {}", e));
            None
        }
    };

    {
        let mut st = state.lock().map_err(|_| "state lock poisoned")?;
        st.status.phase = "Running".into();
        st.status.worker_running = true;
        st.status.error = None;
    }

    // Initial LENS (camera + colour grading); no ack is waited for, the worker
    // answers LNAK and the reader drops it like any other unwaited ack.
    let mut lens_sig = lens_signature(&s);
    write_child(&mut guard.w().child, &lens_packet(&s, 0))?;
    // Initial per-pass parameters (PPRM); an explicit flag-off clear matches a
    // fresh worker's default, and changes are re-sent below between frames.
    let mut pprm_sig = pass_params_signature(&s);
    write_child(&mut guard.w().child, &pass_params_packet(&s, 0))?;

    // ---- live FRM1 loop ---------------------------------------------------
    let motion_len = if motion_small {
        (s.flow_w * s.flow_h * 4) as usize
    } else {
        (s.work_w * s.work_h * 4) as usize
    };
    let mut index: u32 = 0;
    let mut reset = true;
    let loop_start = Instant::now();
    let mut fps_t0 = Instant::now();
    let mut fps_count: u32 = 0;
    let mut last_fg_err_seq = state
        .lock()
        .map(|st| st.status.fg_error_seq)
        .unwrap_or(0);
    let mut last_pace = Instant::now();
    let mut out_error_logged = false;
    let mut resize_fail_logged = false;
    let mut fg_chooser = fg_auto::Chooser::new();
    let mut fresh_times: VecDeque<Instant> = VecDeque::new();
    let mut fg_refresh_hz = 0.0f32;
    let mut fg_refresh_at: Option<Instant> = None;
    let mut last_fg_logged = 0u32;
    let mut ui_detector = UiDetector::new();
    let mut last_ui_rects: Option<Vec<[u16; 4]>> = Some(Vec::new());
    let mut last_window_check = Instant::now();
    // Compare future size changes against the window's frame size we started
    // with (DWM extended bounds). WGC can report a slightly different size on
    // Windows 10 (it includes the invisible resize border); comparing against
    // s.full_w there would rebuild the pipeline forever.
    let mut last_window_frame: (u32, u32) = if window_hwnd != 0 {
        let hw = window_hwnd as usize as windows_sys::Win32::Foundation::HWND;
        winutil::window_frame_rect(hw)
            .map(|(_, _, w, h)| (w.max(0) as u32, h.max(0) as u32))
            .unwrap_or((s.full_w, s.full_h))
    } else {
        (s.full_w, s.full_h)
    };
    let mut resize_pending: Option<(Instant, u32, u32)> = None;
    let mut follow_check_at = Instant::now();
    let mut follow_candidate: isize = 0;
    let mut follow_since: Option<Instant> = None;
    let mut follow_last_switch = Instant::now()
        .checked_sub(Duration::from_secs(20))
        .unwrap_or_else(Instant::now);

    loop {
        match drain_commands(rx, state, cfg, log) {
            Flow::Continue => {}
            Flow::Quit => return Ok(Flow::Quit),
            Flow::Restart => return Ok(Flow::Restart),
        }
        let cur = {
            let st = state.lock().map_err(|_| "state lock poisoned")?;
            if st.quit {
                return Ok(Flow::Quit);
            }
            (st.settings.clone(), st.status.fg_error_seq)
        };
        let (cur_settings, fg_err_seq) = cur;

        // ---- Single-window monitoring: closed window, resize, focus follow --
        if window_hwnd != 0 {
            let win_hw = window_hwnd as usize as windows_sys::Win32::Foundation::HWND;
            if last_window_check.elapsed() >= Duration::from_millis(500) {
                last_window_check = Instant::now();
                if !winutil::is_window(win_hw) || !winutil::is_capturable_hwnd(win_hw) {
                    log_to_file(
                        log,
                        "[rs] captured window closed - back to fullscreen",
                    );
                    if let Ok(mut st) = state.lock() {
                        clear_window_target(&mut st);
                    }
                    return Ok(Flow::Restart);
                }
                if !winutil::is_iconic(win_hw) {
                    if let Some((_, _, w, h)) = winutil::window_frame_rect(win_hw) {
                        let sized = w >= 64 && h >= 64;
                        let differs = (w - last_window_frame.0 as i32).abs() > 2
                            || (h - last_window_frame.1 as i32).abs() > 2;
                        if sized && differs {
                            let wu = w as u32;
                            let hu = h as u32;
                            match resize_pending {
                                Some((t0, pw, ph))
                                    if pw.abs_diff(wu) <= 2
                                        && ph.abs_diff(hu) <= 2
                                        && t0.elapsed() >= Duration::from_millis(500) =>
                                {
                                    log_to_file(
                                        log,
                                        &format!(
                                            "[rs] window resized to {}x{} - rebuilding session",
                                            w, h
                                        ),
                                    );
                                    last_window_frame = (wu, hu);
                                    if let Ok(mut st) = state.lock() {
                                        st.window_w = wu;
                                        st.window_h = hu;
                                    }
                                    return Ok(Flow::Restart);
                                }
                                Some((t0, pw, ph))
                                    if pw.abs_diff(wu) <= 2
                                        && ph.abs_diff(hu) <= 2 =>
                                {
                                    // keep waiting for the resize to settle past 0.5s
                                    if t0.elapsed() > Duration::from_secs(3) {
                                        resize_pending = Some((Instant::now(), wu, hu));
                                    }
                                }
                                _ => {
                                    resize_pending = Some((Instant::now(), wu, hu));
                                }
                            }
                        } else {
                            resize_pending = None;
                        }
                    }
                } else {
                    resize_pending = None;
                }
            }
            if cur_settings.window_follow && follow_check_at.elapsed() >= Duration::from_millis(250) {
                follow_check_at = Instant::now();
                let menu_open = state.lock().map(|st| st.menu_open).unwrap_or(false);
                if menu_open {
                    follow_candidate = 0;
                    follow_since = None;
                } else {
                    let fg = winutil::foreign_foreground();
                    let valid = !fg.is_null() && winutil::follow_target_valid(fg, win_hw);
                    let fg_i = fg as isize;
                    if !valid {
                        follow_candidate = 0;
                        follow_since = None;
                    } else if fg_i != follow_candidate {
                        follow_candidate = fg_i;
                        follow_since = Some(Instant::now());
                    } else if let Some(t0) = follow_since {
                        if t0.elapsed() >= Duration::from_millis(2500) {
                            if follow_last_switch.elapsed() >= Duration::from_secs(8) {
                                let title = winutil::window_title(fg);
                                log_to_file(
                                    log,
                                    &format!(
                                        "[main] follow: 0x{:x} kept the focus 2.5 s - capturing it ({})",
                                        fg as usize, title
                                    ),
                                );
                                if let Ok(mut st) = state.lock() {
                                    winutil::set_borderless(win_hw, false);
                                    st.status.borderless = false;
                                    st.window_hwnd = fg as usize as u64;
                                    st.window_title = if title.trim().is_empty() {
                                        "Window mode".into()
                                    } else {
                                        title
                                    };
                                    st.window_w = 0;
                                    st.window_h = 0;
                                    st.status.window_active = true;
                                    st.status.window_hwnd = st.window_hwnd;
                                    st.status.window_title = st.window_title.clone();
                                }
                                follow_last_switch = Instant::now();
                                return Ok(Flow::Restart);
                            } else {
                                follow_candidate = 0;
                                follow_since = None;
                            }
                        }
                    }
                }
            }
        }

        // Lens / colour changes go to the worker between frames.
        let lsig = lens_signature(&cur_settings);
        if lsig != lens_sig {
            lens_sig = lsig;
            let pts = (loop_start.elapsed().as_nanos() / 100) as i64;
            write_child(&mut guard.w().child, &lens_packet(&cur_settings, pts))?;
        }
        // Per-pass parameter set (passes 2..N) is read at EVALUATE time; no
        // feature rebuild is needed, so send PPRM between frames.
        let psig = pass_params_signature(&cur_settings);
        if psig != pprm_sig {
            pprm_sig = psig;
            let pts = (loop_start.elapsed().as_nanos() / 100) as i64;
            write_child(
                &mut guard.w().child,
                &pass_params_packet(&cur_settings, pts),
            )?;
            log_to_file(
                log,
                if cur_settings.nr_pass_params.is_some() {
                    "[rs] PPRM sent: passes 2+ use their own parameter set"
                } else {
                    "[rs] PPRM sent: per-pass parameters cleared"
                },
            );
        }

        // FG failed in the worker: switch the request off so it is not retried every frame.
        if fg_err_seq != last_fg_err_seq {
            last_fg_err_seq = fg_err_seq;
            if cur_settings.frame_generation {
                if let Ok(mut st) = state.lock() {
                    st.settings.frame_generation = false;
                    st.status.fg_active = false;
                }
                save_config(cfg, state, log);
                log_to_file(log, "[rs] worker reported FG failure - frame_generation switched off");
            }
        }

        // Live NR parameter / pass changes via RNSZ.
        let sig_now = params_signature(&cur_settings);
        let active_sig = state
            .lock()
            .map(|st| st.status.active_params_sig)
            .unwrap_or(sig_now);
        if sig_now != active_sig {
            let resize = pack_resize(
                s.work_w,
                s.work_h,
                8,
                s.full_w,
                s.full_h,
                cur_settings.nr_small,
                cur_settings.nr_direct,
                cur_settings.nr_passes,
                &cur_settings.video_params(),
            );
            write_child(&mut guard.w().child, &resize)?;
            let rack = wait_ack(&mut guard.w().child, RACK_MAGIC, "RACK", log)?;
            let ok = rack.ok == 1 && rack.arg1 == 1;
            if let Ok(mut st) = state.lock() {
                st.status.active_params_sig = sig_now;
                if ok {
                    st.status.last_event = "NR settings applied".into();
                } else {
                    st.status.error = Some(format!(
                        "NR resize/params refused (ok={} result=0x{:08X})",
                        rack.ok, rack.arg1
                    ));
                }
            }
            if ok {
                resize_fail_logged = false;
                log_to_file(log, "[rs] RNSZ ok: NR parameters updated in-process");
                reset = true;
            } else {
                if !resize_fail_logged {
                    log_to_file(
                        log,
                        &format!(
                            "[rs] RNSZ failed ok={} result=0x{:08X}",
                            rack.ok, rack.arg1
                        ),
                    );
                    resize_fail_logged = true;
                }
            }
        }

        // FG matched to the display: pick the step from the fresh source
        // rate and the monitor refresh rate, like app/fg_auto.py.
        let now_inst = Instant::now();
        let src_rate = fg_auto::source_rate(&fresh_times, now_inst, 4.0);
        let effective_mult = if cur_settings.frame_generation && cur_settings.fg_match_display {
            if fg_refresh_at.map(|t| t.elapsed() >= Duration::from_secs(5)).unwrap_or(true) {
                let hud = winutil::find_window_by_title(crate::ui::WINDOW_TITLE);
                let h = if hud.is_null() { None } else { Some(hud) };
                fg_refresh_hz = fg_auto::refresh_hz(h);
                fg_refresh_at = Some(Instant::now());
            }
            let now_s = loop_start.elapsed().as_secs_f32();
            let mult = fg_chooser.update(
                now_s,
                src_rate,
                fg_refresh_hz,
                cur_settings.frame_multiplier,
            );
            if fg_chooser.current().is_some() && mult != last_fg_logged {
                last_fg_logged = mult;
                log_to_file(
                    log,
                    &format!(
                        "[rs] FG matched to the display: x{} (source {:.1} fps, {:.0} Hz, up to x{})",
                        mult, src_rate, fg_refresh_hz, cur_settings.frame_multiplier
                    ),
                );
            }
            mult
        } else {
            fg_chooser.reset();
            last_fg_logged = 0;
            cur_settings.frame_multiplier.clamp(2, FG_MULTIPLIER_MAX)
        };
        if let Ok(mut st) = state.lock() {
            st.status.fg_multiplier_active = if cur_settings.frame_generation {
                effective_mult
            } else {
                0
            };
            st.status.fg_source_rate = src_rate;
        }

        // A work-scale change requires a worker restart; it arrives as a command.
        let mut flags = FRAME_FLAG_NO_COLOR
            | FRAME_FLAG_WORKER_SCENE
            | FRAME_FLAG_EARLY_REPLY
            | fg_flags(
                cur_settings.frame_generation,
                effective_mult,
                cur_settings.fg_lite,
            );
        if motion_small {
            flags |= FRAME_FLAG_MOTION_SMALL;
        }
        if !cur_settings.nr_on {
            flags |= FRAME_FLAG_BYPASS;
        }
        if cur_settings.split > 0.0 {
            let frac = ((cur_settings.split.clamp(0.0, 1.0) as f64) * 65535.0).round() as u32;
            let frac = frac.min(0xFFFF);
            if frac > 0 {
                flags |= FRAME_FLAG_SPLIT | (frac << 16);
            }
        }
        let pts = (loop_start.elapsed().as_nanos() / 100) as i64;
        let mut packet = Vec::with_capacity(24 + motion_len);
        packet.extend_from_slice(&pack_frame(index, reset, flags, pts));
        packet.resize(24 + motion_len, 0u8);
        reset = false;
        write_child(&mut guard.w().child, &packet)?;

        // Expect the per-frame OUT1 reply.
        let out = loop {
            match read_child_reply(&mut guard.w().child)? {
                Reply::Out(o) => break o,
                Reply::Ack(a) => {
                    if a.magic == RACK_MAGIC {
                        continue;
                    }
                    // ignore unsolicited acks (e.g. LNAK)
                    continue;
                }
            }
        };
        index = index.wrapping_add(1);
        fps_count += 1;
        let now_done = {
            let mut st = state.lock().map_err(|_| "state lock poisoned")?;
            st.status.frames = st.status.frames.wrapping_add(1);
            if !cur_settings.frame_generation {
                st.status.fg_active = false;
            }
            let out_failed = (out.ok & 0x1) == 0
                || (out.ngx_result & 0xFFF0_0000) == 0xBAD0_0000;
            if out_failed && cur_settings.nr_on && st.status.nr_ready {
                if !out_error_logged {
                    out_error_logged = true;
                    st.status.error.get_or_insert_with(|| {
                        format!(
                            "OUT1 failed (status=0x{:X} ngx_result=0x{:08X})",
                            out.ok, out.ngx_result
                        )
                    });
                }
            } else {
                out_error_logged = false;
                if st
                    .status
                    .error
                    .as_deref()
                    .map(|e| e.starts_with("OUT1 failed"))
                    .unwrap_or(false)
                {
                    st.status.error = None;
                }
            }
            Instant::now()
        };
        if (out.ok & OUT_STATUS_FRESH) != 0 {
            fresh_times.push_back(now_done);
            while fresh_times
                .front()
                .map(|t| now_done.saturating_duration_since(*t) > Duration::from_secs(8))
                .unwrap_or(false)
            {
                fresh_times.pop_front();
            }
        }
        if fresh_times.len() > 2048 {
            let extra = fresh_times.len() - 2048;
            for _ in 0..extra {
                fresh_times.pop_front();
            }
        }

        // FG interface protection: detect still textured regions on the
        // worker's gray frame and tell the worker (UIRC) where to show the
        // real frame's pixels. Only sent when the rectangle list changes.
        if let Some(gm) = gray_map.as_ref() {
            let want_protect = cur_settings.fg_ui_protect && cur_settings.frame_generation;
            let rects = if want_protect {
                ui_detector.update(gm.bytes(), gray_w as usize, gray_h as usize)
            } else {
                ui_detector.reset();
                Vec::new()
            };
            if last_ui_rects.as_ref() != Some(&rects) {
                let had_rects = last_ui_rects
                    .as_ref()
                    .map(|v| !v.is_empty())
                    .unwrap_or(false);
                if want_protect || had_rects {
                    let pts = (loop_start.elapsed().as_nanos() / 100) as i64;
                    write_child(&mut guard.w().child, &pack_ui_rects(&rects, pts))?;
                    log_to_file(
                        log,
                        &format!("[rs] UI protection: {} rectangle(s)", rects.len()),
                    );
                }
                last_ui_rects = Some(rects);
            }
        }

        let elapsed = now_done.duration_since(fps_t0);
        if elapsed >= Duration::from_secs(1) {
            let fps = fps_count as f32 / elapsed.as_secs_f32();
            if let Ok(mut st) = state.lock() {
                st.status.source_fps = fps;
            }
            fps_count = 0;
            fps_t0 = now_done;
        }

        // Frame limiter (the worker presents independently; this caps source frames).
        let interval_ms = cur_settings.interval_ms();
        if interval_ms > 0.0 {
            let target = last_pace + Duration::from_secs_f32(interval_ms / 1000.0);
            let now = Instant::now();
            if target > now {
                let wait = target - now;
                let end = now + wait.min(Duration::from_millis(20));
                while Instant::now() < end {
                    match drain_commands(rx, state, cfg, log) {
                        Flow::Continue => {}
                        Flow::Quit => return Ok(Flow::Quit),
                        Flow::Restart => return Ok(Flow::Restart),
                    }
                    thread::sleep(Duration::from_millis(1));
                }
                if target > Instant::now() {
                    thread::sleep(target - Instant::now());
                }
            }
        }
        last_pace = Instant::now();
    }
}

pub fn spawn_engine(
    app_dir: PathBuf,
    cfg_path: PathBuf,
    state: Arc<Mutex<AppState>>,
    rx: Receiver<EngineCommand>,
    wait_for_hud: bool,
) -> JoinHandle<()> {
    thread::spawn(move || {
        // In GUI mode wait briefly for eframe to create the overlay window so
        // its HWND can be published to the worker as NS_HUD_HWND before the
        // worker starts. Headless runs skip this (there is no HUD window).
        if wait_for_hud {
            for _ in 0..100 {
                if !winutil::find_window_by_title(crate::ui::WINDOW_TITLE).is_null() {
                    break;
                }
                thread::sleep(Duration::from_millis(50));
            }
        }
        let log_path = app_dir.join("NeuralScreen-rs.log");
        let log_file = fs::File::create(&log_path).unwrap_or_else(|_| {
            fs::File::create(std::env::temp_dir().join("NeuralScreen-rs.log")).unwrap()
        });
        let log = Arc::new(Mutex::new(log_file));
        let mut cfg = ConfigFile::load(&cfg_path);
        let mut force_bundled = true; // bundled 310.8 is universal (sm_75/86/89/120)
        if std::env::var("NS_NR_PREFER_BYO").map(|v| v == "1").unwrap_or(false) {
            force_bundled = false;
        }
        log_to_file(
            &log,
            &format!(
                "[rs] NeuralScreen Rust engine starting; app_dir={} config={}",
                app_dir.display(),
                cfg_path.display()
            ),
        );
        loop {
            {
                let quit = state.lock().map(|st| st.quit).unwrap_or(true);
                if quit {
                    break;
                }
            }
            let res = run_session(&app_dir, &rx, &state, &mut cfg, &log, force_bundled);
            match res {
                Ok(Flow::Quit) => break,
                Ok(Flow::Restart) => {
                    log_to_file(&log, "[rs] restarting worker for new work resolution");
                    // Give the old worker's NGX resources time to be released.
                    let _ = sleep_with_commands(
                        Duration::from_secs(2),
                        &rx,
                        &state,
                        &mut cfg,
                        &log,
                    );
                    continue;
                }
                Ok(Flow::Continue) => continue,
                Err(e) => {
                    log_to_file(&log, &format!("[rs] worker session error: {}", e));
                    if let Ok(mut st) = state.lock() {
                        st.status.error = Some(e.clone());
                        st.status.phase = "Worker error - restarting…".into();
                        st.status.worker_running = false;
                        st.status.nr_ready = false;
                        st.status.fg_active = false;
                    }
                    // If the libraries runtime was attempted and failed to start, bundle next time.
                    let _ = sleep_with_commands(
                        Duration::from_millis(1500),
                        &rx,
                        &state,
                        &mut cfg,
                        &log,
                    );
                }
            }
        }
        // Final cleanup: restore any borderless captured window and log.
        winutil::restore_all_borderless();
        log_to_file(&log, "[rs] engine exiting");
    })
}
