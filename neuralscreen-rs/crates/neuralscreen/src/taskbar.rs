//! Taskbar button + system tray icon ("the arrow") for NeuralScreenRust.
//!
//! The overlay itself must stay a tool window (WS_EX_TOOLWINDOW, no-activate)
//! so clicking it never makes it the foreground full-screen window - that
//! would put DWM into full-screen optimisations and break the worker's DXGI
//! Desktop Duplication. To still give the app a normal taskbar presence and
//! a notification-area icon, a tiny off-screen helper window is created with
//! a proper title/icon and a tray icon is registered with Shell_NotifyIconW.

use std::ffi::c_void;
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, LoadCursorW, LoadImageW, PostMessageW,
    PostQuitMessage, RegisterClassExW, SendMessageW, SetForegroundWindow, ShowWindow,
    TrackPopupMenu, TranslateMessage, WNDCLASSEXW, WS_EX_APPWINDOW, WS_OVERLAPPEDWINDOW,
    WS_VISIBLE, HMENU, MENU_ITEM_FLAGS, MSG, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_ACTIVATE, WM_APP, WM_COMMAND, WM_CLOSE, WM_DESTROY, WM_LBUTTONUP, WM_NULL,
    WM_RBUTTONUP, WM_SETICON, WM_SYSCOMMAND,
};

use crate::engine::{AppState, EngineCommand};

const TASKBAR_CLASS: &str = "NeuralScreenRustTaskbar";
const TASKBAR_TITLE: &str = "NeuralScreenRust";
const WM_TRAYICON: u32 = WM_APP + 1;

const CMD_OPEN_MENU: usize = 1001;
const CMD_TOGGLE_NR: usize = 1002;
const CMD_TOGGLE_FG: usize = 1003;
const CMD_QUIT: usize = 1004;

struct Control {
    tx: Sender<EngineCommand>,
    state: Arc<Mutex<AppState>>,
}

static CONTROL: Mutex<Option<Control>> = Mutex::new(None);
static TASKBAR_HWND: AtomicIsize = AtomicIsize::new(0);
static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();

fn log_line(line: &str) {
    if let Some(p) = LOG_PATH.get() {
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
        {
            use std::io::Write;
            let _ = writeln!(f, "{}", line);
        }
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn with_ctrl(f: impl FnOnce(&Control)) {
    if let Ok(g) = CONTROL.lock() {
        if let Some(c) = g.as_ref() {
            f(c);
        }
    }
}

fn menu_open() -> bool {
    let mut open = false;
    with_ctrl(|c| {
        if let Ok(st) = c.state.lock() {
            open = st.menu_open;
        }
    });
    open
}

fn open_menu_if_closed() {
    with_ctrl(|c| {
        let open = c.state.lock().map(|st| st.menu_open).unwrap_or(false);
        if !open {
            let _ = c.tx.send(EngineCommand::ToggleMenu);
        }
    });
}

fn toggle_menu() {
    with_ctrl(|c| {
        let _ = c.tx.send(EngineCommand::ToggleMenu);
    });
}

unsafe fn append(menu: HMENU, label: &str, id: usize) {
    let w = to_wide(label);
    AppendMenuW(menu, 0 as MENU_ITEM_FLAGS, id, w.as_ptr());
}

unsafe fn append_separator(menu: HMENU) {
    AppendMenuW(menu, 0x800 as MENU_ITEM_FLAGS, 0, std::ptr::null());
}

unsafe fn show_tray_menu(hwnd: HWND) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let (open, nr_on, fg_on) = {
        let mut v = (false, true, false);
        with_ctrl(|c| {
            if let Ok(st) = c.state.lock() {
                v = (st.menu_open, st.settings.nr_on, st.settings.frame_generation);
            }
        });
        v
    };
    append(
        menu,
        if open { "Close menu" } else { "Open menu" },
        CMD_OPEN_MENU,
    );
    append_separator(menu);
    append(
        menu,
        if nr_on {
            "Turn Neuro Rendering off"
        } else {
            "Turn Neuro Rendering on"
        },
        CMD_TOGGLE_NR,
    );
    append(
        menu,
        if fg_on {
            "Turn Frame Generation off"
        } else {
            "Turn Frame Generation on"
        },
        CMD_TOGGLE_FG,
    );
    append_separator(menu);
    append(menu, "Quit NeuralScreenRust", CMD_QUIT);
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    TrackPopupMenu(
        menu,
        TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hwnd,
        std::ptr::null(),
    );
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);
}

unsafe extern "system" fn taskbar_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAYICON => {
            let ev = (lparam & 0xffff) as u32;
            if ev == WM_LBUTTONUP {
                let open = menu_open();
                if open {
                    toggle_menu();
                } else {
                    open_menu_if_closed();
                }
            } else if ev == WM_RBUTTONUP {
                show_tray_menu(hwnd);
            }
            0
        }
        WM_COMMAND => {
            match (wparam & 0xffff) as usize {
                CMD_OPEN_MENU => toggle_menu(),
                CMD_TOGGLE_NR => with_ctrl(|c| {
                    let _ = c.tx.send(EngineCommand::ToggleNr);
                }),
                CMD_TOGGLE_FG => with_ctrl(|c| {
                    let _ = c.tx.send(EngineCommand::ToggleFg);
                }),
                CMD_QUIT => with_ctrl(|c| {
                    let _ = c.tx.send(EngineCommand::Quit);
                }),
                _ => {}
            }
            0
        }
        WM_ACTIVATE => {
            // Clicking the taskbar button activates this tiny off-screen
            // helper window (WA_CLICKACTIVE = 2): open the menu instead of
            // showing the helper. Programmatic activation (WA_ACTIVE = 1,
            // e.g. while opening the tray context menu) does not.
            if (wparam & 0xffff) as u32 == 2 {
                open_menu_if_closed();
            }
            0
        }
        WM_SYSCOMMAND => {
            let cmd = (wparam & 0xfff0) as u32;
            // SC_MINIMIZE = 0xF020, SC_RESTORE = 0xF120, SC_CLOSE = 0xF060
            if cmd == 0xF020 || cmd == 0xF120 {
                open_menu_if_closed();
                return 0;
            }
            if cmd == 0xF060 {
                with_ctrl(|c| {
                    let _ = c.tx.send(EngineCommand::Quit);
                });
                return 0;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            log_line("taskbar window closing");
            DestroyWindow(hwnd);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn load_icon(app_dir: &Path) -> *mut c_void {
    let ico = app_dir.join("NeuralScreenRust.ico");
    if ico.is_file() {
        let w = to_wide(&ico.to_string_lossy());
        let h = LoadImageW(
            std::ptr::null_mut(),
            w.as_ptr(),
            1, // IMAGE_ICON
            0,
            0,
            0x0010 | 0x0040, // LR_LOADFROMFILE | LR_DEFAULTSIZE
        );
        if !h.is_null() {
            log_line(&format!("loaded icon from {}", ico.display()));
            return h as *mut c_void;
        }
    }
    // Fallback: built-in application icon.
    let w = to_wide("IDI_APPLICATION");
    let _ = w;
    LoadImageW(
        std::ptr::null_mut(),
        32512 as *const u16, // IDI_APPLICATION
        1,
        0,
        0,
        0,
    ) as *mut c_void
}

/// Spawns the taskbar + tray helper thread.
pub fn spawn(app_dir: PathBuf, state: Arc<Mutex<AppState>>, tx: Sender<EngineCommand>) {
    let _ = LOG_PATH.set(app_dir.join("NeuralScreenRust-taskbar.log"));
    let _ = std::fs::write(
        app_dir.join("NeuralScreenRust-taskbar.log"),
        b"NeuralScreenRust taskbar/tray helper starting\n",
    );
    if let Ok(mut g) = CONTROL.lock() {
        *g = Some(Control { tx, state });
    }
    let log_path = app_dir.clone();
    thread::spawn(move || unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let class_w = to_wide(TASKBAR_CLASS);
        let icon = load_icon(&log_path);

        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(taskbar_wndproc);
        wc.hInstance = hinst;
        wc.hIcon = icon;
        wc.hIconSm = icon;
        wc.hCursor = LoadCursorW(std::ptr::null_mut(), 32512 as *const u16);
        wc.lpszClassName = class_w.as_ptr();
        RegisterClassExW(&wc);

        let title_w = to_wide(TASKBAR_TITLE);
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW as u32,
            class_w.as_ptr(),
            title_w.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            -32000,
            -32000,
            160,
            60,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            log_line("ERROR: CreateWindowExW failed for taskbar helper");
            return;
        }
        TASKBAR_HWND.store(hwnd as isize, Ordering::Relaxed);
        log_line(&format!("taskbar window created hwnd=0x{:X}", hwnd as usize));
        SendMessageW(hwnd, WM_SETICON, 1, icon as LPARAM);
        SendMessageW(hwnd, WM_SETICON, 0, icon as LPARAM);
        ShowWindow(hwnd, 4); // SW_SHOWNOACTIVATE

        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        nid.uCallbackMessage = WM_TRAYICON;
        nid.hIcon = icon;
        let tip: Vec<u16> = TASKBAR_TITLE.encode_utf16().collect();
        let n = tip.len().min(nid.szTip.len() - 1);
        nid.szTip[..n].copy_from_slice(&tip[..n]);
        let added = Shell_NotifyIconW(NIM_ADD, &nid);
        log_line(&format!(
            "tray icon NIM_ADD -> {} (hwnd=0x{:X})",
            added, hwnd as usize
        ));

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Shell_NotifyIconW(NIM_DELETE, &nid);
        TASKBAR_HWND.store(0, Ordering::Relaxed);
        log_line("taskbar/tray helper exiting");
    });
}

/// Ask the helper window (and tray icon) to go away when the app exits.
pub fn shutdown() {
    let h = TASKBAR_HWND.load(Ordering::Relaxed);
    if h != 0 {
        unsafe {
            PostMessageW(h as HWND, WM_CLOSE, 0, 0);
        }
        // Give the helper thread a moment to delete its tray icon.
        thread::sleep(std::time::Duration::from_millis(120));
    }
}
