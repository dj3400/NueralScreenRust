//! Small Win32 helpers: remote DLL injection into the worker and overlay
//! window styles (click-through HUD, hidden from screen capture).

use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WAIT_OBJECT_0, WPARAM,
};
use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
use windows_sys::Win32::Graphics::Gdi::{
    CreateRectRgn, DeleteObject, GetWindowRgnBox, ScreenToClient, SetWindowRgn, SIMPLEREGION,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows_sys::Win32::System::Memory::{
    VirtualAllocEx, MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE,
};
use windows_sys::Win32::System::Threading::{
    CreateRemoteThread, GetCurrentProcessId, GetExitCodeThread, OpenProcess, WaitForSingleObject,
    PROCESS_CREATE_THREAD, PROCESS_QUERY_INFORMATION, PROCESS_VM_OPERATION, PROCESS_VM_READ,
    PROCESS_VM_WRITE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, FindWindowW, GetShellWindow, GetSystemMetrics, GetTopWindow, GetWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, IsWindowVisible,
    SetLayeredWindowAttributes, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, GWLP_WNDPROC, GWL_EXSTYLE, GW_HWNDNEXT, HTTRANSPARENT, HWND_TOPMOST,
    LWA_ALPHA, LWA_COLORKEY, MA_NOACTIVATE, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE,
    SW_SHOWNOACTIVATE, WM_MOUSEACTIVATE, WM_NCHITTEST, WNDPROC, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};

static PASSTHROUGH: AtomicBool = AtomicBool::new(true);
static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static MENU_LEFT: AtomicI32 = AtomicI32::new(i32::MIN);
static MENU_TOP: AtomicI32 = AtomicI32::new(0);
static MENU_RIGHT: AtomicI32 = AtomicI32::new(0);
static MENU_BOTTOM: AtomicI32 = AtomicI32::new(0);
static DECORATED_ONCE: AtomicBool = AtomicBool::new(false);
static LAYERED_ATTRS_SET: AtomicBool = AtomicBool::new(false);
static CAPTURE_ALLOWED: OnceLock<bool> = OnceLock::new();

/// Chroma key painted behind the UI. Pixels exactly this colour are cut out
/// of the layered window, just like the original Python HUD (magenta key).
pub const CHROMA_KEYREF: u32 = 0x00FF00FF;

fn capture_allowed() -> bool {
    *CAPTURE_ALLOWED.get_or_init(|| {
        std::env::var("NS_RS_ALLOW_CAPTURE")
            .map(|v| v == "1")
            .unwrap_or(false)
    })
}

unsafe extern "system" fn overlay_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        // Never let a click activate this full-screen topmost window: making
        // it foreground lets DWM put it into full-screen optimisations and
        // DXGI Desktop Duplication loses the desktop (0x887A0026 storm ->
        // black screen / flicker in the worker's picture). The overlay is a
        // no-activate HUD, exactly like the original's click-through layer.
        return MA_NOACTIVATE as LRESULT;
    }
    if msg == WM_NCHITTEST {
        if PASSTHROUGH.load(Ordering::Relaxed) {
            return HTTRANSPARENT as LRESULT;
        }
        let left = MENU_LEFT.load(Ordering::Relaxed);
        if left != i32::MIN {
            let mut pt = POINT {
                x: (lparam & 0xffff) as i16 as i32,
                y: ((lparam >> 16) & 0xffff) as i16 as i32,
            };
            ScreenToClient(hwnd, &mut pt);
            if pt.x < left
                || pt.x > MENU_RIGHT.load(Ordering::Relaxed)
                || pt.y < MENU_TOP.load(Ordering::Relaxed)
                || pt.y > MENU_BOTTOM.load(Ordering::Relaxed)
            {
                return HTTRANSPARENT as LRESULT;
            }
        }
    }
    let orig = ORIG_WNDPROC.load(Ordering::Relaxed);
    if orig != 0 {
        let f: WNDPROC = std::mem::transmute(orig);
        if let Some(f) = f {
            return f(hwnd, msg, wparam, lparam);
        }
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Sets the click-through state for the overlay and keeps the Win32 window
/// styles in place (winit re-applies its own style during startup, so this is
/// cheap and called every frame). Crucially it does NOT touch z-order: the
/// worker knows this window through NS_HUD_HWND and keeps its own picture
/// below us; re-asserting HWND_TOPMOST every frame would fight the worker
/// and make the whole overlay flicker.
pub fn configure_overlay_window(hwnd: HWND, passthrough: bool) {
    if hwnd.is_null() {
        return;
    }
    PASSTHROUGH.store(passthrough, Ordering::Relaxed);
    unsafe {
        if ORIG_WNDPROC.load(Ordering::Relaxed) == 0 {
            let cur = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
            let ours = overlay_wndproc as *const () as usize as isize;
            if cur != 0 && cur != ours {
                ORIG_WNDPROC.store(cur, Ordering::Relaxed);
                SetWindowLongPtrW(hwnd, GWLP_WNDPROC, ours);
            }
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let base = (WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) as isize;
        let pass = WS_EX_TRANSPARENT as isize;
        let want = if passthrough {
            (ex & !pass) | base | pass
        } else {
            (ex & !pass) | base
        };
        let first = !DECORATED_ONCE.swap(true, Ordering::Relaxed);
        let style_changed = want != ex;
        if style_changed {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, want);
            LAYERED_ATTRS_SET.store(false, Ordering::Relaxed);
        }
        if !LAYERED_ATTRS_SET.swap(true, Ordering::Relaxed) {
            // Magenta colour key cuts the empty background out of the layer;
            // the window is a true WS_EX_LAYERED window so DWM composition
            // (and the worker's Desktop Duplication) sees the transparent
            // cutout instead of an opaque black full-screen window.
            let _ = SetLayeredWindowAttributes(
                hwnd,
                CHROMA_KEYREF,
                255,
                LWA_COLORKEY | LWA_ALPHA,
            );
        }
        if first || style_changed {
            // Never let screen capture (including the worker's Desktop
            // Duplication) see the overlay: WDA_EXCLUDEFROMCAPTURE = 0x11.
            // The env override exists only for UI screenshots while debugging.
            let affinity = if capture_allowed() { 0 } else { 0x11 };
            let _ = SetWindowDisplayAffinity(hwnd, affinity);
        }
    }
}

/// Hides the overlay until its first real painted frame (avoids a blank
/// window flash during GPU/NGX warm-up, like the original HUD).
pub fn hide_overlay_window(hwnd: HWND) {
    if !hwnd.is_null() {
        unsafe {
            ShowWindow(hwnd, SW_HIDE);
        }
    }
}

pub fn show_overlay_window(hwnd: HWND) {
    if !hwnd.is_null() {
        unsafe {
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
    }
}

/// Clips the full-screen overlay window to the active egui panel. Points
/// outside the window region are not part of the window at all, so mouse
/// input reaches the desktop / game underneath (cross-process click-through)
/// while the panel itself stays interactive. An empty rectangle hides the
/// window content entirely while keeping the HWND alive for the worker.
pub fn set_overlay_region(hwnd: HWND, left: i32, top: i32, right: i32, bottom: i32) {
    if hwnd.is_null() {
        return;
    }
    let (left, top, right, bottom) = if right <= left || bottom <= top {
        (0, 0, 0, 0)
    } else {
        let left = left.max(0);
        let top = top.max(0);
        (left, top, right.max(left + 1), bottom.max(top + 1))
    };
    unsafe {
        let mut cur: RECT = std::mem::zeroed();
        let kind = GetWindowRgnBox(hwnd, &mut cur);
        let same = if right <= left || bottom <= top {
            kind == 1 // NULLREGION
        } else {
            kind == SIMPLEREGION
                && cur.left == left
                && cur.top == top
                && cur.right == right
                && cur.bottom == bottom
        };
        if same {
            return;
        }
        let rgn = CreateRectRgn(left, top, right, bottom);
        if rgn.is_null() {
            return;
        }
        if SetWindowRgn(hwnd, rgn, 1) == 0 {
            let _ = DeleteObject(rgn);
        }
    }
}

/// Menu panel hit rectangle in physical client pixels. Points outside it pass
/// through to the desktop / game while the menu is open.
pub fn set_menu_rect(left: i32, top: i32, right: i32, bottom: i32) {
    MENU_LEFT.store(left, Ordering::Relaxed);
    MENU_TOP.store(top, Ordering::Relaxed);
    MENU_RIGHT.store(right, Ordering::Relaxed);
    MENU_BOTTOM.store(bottom, Ordering::Relaxed);
}

pub fn clear_menu_rect() {
    MENU_LEFT.store(i32::MIN, Ordering::Relaxed);
}

pub fn inject_dll(pid: u32, dll: &Path) -> Result<(), String> {
    let access = PROCESS_CREATE_THREAD
        | PROCESS_QUERY_INFORMATION
        | PROCESS_VM_OPERATION
        | PROCESS_VM_WRITE
        | PROCESS_VM_READ;
    let h = unsafe { OpenProcess(access, 0, pid) };
    if h.is_null() {
        return Err(format!("OpenProcess failed: {}", unsafe { GetLastError() }));
    }
    let wide: Vec<u16> = dll
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let bytes = wide.len() * std::mem::size_of::<u16>();
    let mem = unsafe {
        VirtualAllocEx(
            h,
            std::ptr::null(),
            bytes,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    };
    if mem.is_null() {
        unsafe { CloseHandle(h) };
        return Err(format!("VirtualAllocEx failed: {}", unsafe { GetLastError() }));
    }
    let mut written = 0usize;
    let wrote = unsafe {
        WriteProcessMemory(h, mem, wide.as_ptr() as *const c_void, bytes, &mut written)
    };
    if wrote == 0 {
        unsafe {
            CloseHandle(h);
        }
        return Err(format!("WriteProcessMemory failed: {}", unsafe { GetLastError() }));
    }
    let k32_name: Vec<u16> = "kernel32.dll\0".encode_utf16().collect();
    let k32 = unsafe { GetModuleHandleW(k32_name.as_ptr()) };
    let load_lib = unsafe { GetProcAddress(k32, b"LoadLibraryW\0".as_ptr()) };
    let Some(load_lib) = load_lib else {
        unsafe { CloseHandle(h) };
        return Err("LoadLibraryW not found".into());
    };
    let start: unsafe extern "system" fn(*mut c_void) -> u32 =
        unsafe { std::mem::transmute(load_lib) };
    let mut tid = 0u32;
    let th = unsafe {
        CreateRemoteThread(h, std::ptr::null(), 0, Some(start), mem, 0, &mut tid)
    };
    if th.is_null() {
        unsafe { CloseHandle(h) };
        return Err(format!("CreateRemoteThread failed: {}", unsafe { GetLastError() }));
    }
    let wait = unsafe { WaitForSingleObject(th, 8000) };
    if wait != WAIT_OBJECT_0 {
        unsafe {
            CloseHandle(th);
            CloseHandle(h);
        }
        return Err("timed out waiting for LoadLibraryW in worker".into());
    }
    let mut exit_code = 0u32;
    let ok = unsafe { GetExitCodeThread(th, &mut exit_code) };
    unsafe {
        CloseHandle(th);
        CloseHandle(h);
    }
    if ok == 0 || exit_code == 0 {
        return Err(format!(
            "LoadLibraryW in worker returned null (exit code {})",
            exit_code
        ));
    }
    Ok(())
}

/// Creates a job object with KILL_ON_JOB_CLOSE and assigns the process.
/// Returns the job handle (keep it alive as long as the worker should live).
pub fn bind_to_kill_on_close_job(process: std::os::windows::io::RawHandle) -> Option<*mut c_void> {
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return None;
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let set = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if set == 0 {
            CloseHandle(job);
            return None;
        }
        let assign = AssignProcessToJobObject(job, process);
        if assign == 0 {
            CloseHandle(job);
            return None;
        }
        Some(job)
    }
}

pub fn find_window_by_title(title: &str) -> HWND {
    let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { FindWindowW(std::ptr::null(), wide.as_ptr()) }
}

/// The worker's own topmost presentation window (the frame generator's
/// output). Keeping this directly below our HUD is what prevents the picture
/// from blinking over the menu.
pub fn find_present_window() -> HWND {
    let class: Vec<u16> = "NeuralScreenPresent\0".encode_utf16().collect();
    let title: Vec<u16> = "NeuralScreen\0".encode_utf16().collect();
    unsafe { FindWindowW(class.as_ptr(), title.as_ptr()) }
}

unsafe fn is_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    let hr = DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED as u32,
        &mut cloaked as *mut u32 as *mut c_void,
        std::mem::size_of::<u32>() as u32,
    );
    hr == 0 && cloaked != 0
}

fn window_can_cover(rect: &RECT, bounds: (i32, i32, i32, i32), min_px: i32) -> bool {
    if rect.right - rect.left < min_px || rect.bottom - rect.top < min_px {
        return false;
    }
    let (bx, by, bw, bh) = bounds;
    rect.right > bx && rect.left < bx + bw && rect.bottom > by && rect.top < by + bh
}

fn virtual_screen() -> (i32, i32, i32, i32) {
    unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

unsafe fn own_or_shell_window(hwnd: HWND) -> bool {
    let mut pid: u32 = 0;
    if GetWindowThreadProcessId(hwnd, &mut pid) == 0 || pid == 0 {
        return false;
    }
    if pid == GetCurrentProcessId() {
        return true;
    }
    let shell = GetShellWindow();
    if shell.is_null() {
        return false;
    }
    let mut spid: u32 = 0;
    if GetWindowThreadProcessId(shell, &mut spid) != 0 && spid != 0 && pid == spid {
        return true;
    }
    false
}

/// Faithful port of the original `Display.raise_topmost` guard: walks the
/// z-order for the first real window that can cover our full-screen layer.
/// Only re-asserts when the worker's picture or a foreign window actually
/// took the top slot, so the common case ("hud-on-top") does no SetWindowPos
/// at all and cannot churn DWM into a flicker.
pub fn raise_topmost_guard(hud: HWND) -> &'static str {
    if hud.is_null() {
        return "hud=none";
    }
    let present = find_present_window();
    let mut area = (0i32, 0i32, 0i32, 0i32);
    unsafe {
        let mut hr: RECT = std::mem::zeroed();
        if GetWindowRect(hud, &mut hr) != 0 {
            area = (hr.left, hr.top, hr.right - hr.left, hr.bottom - hr.top);
        }
    }
    let virt = virtual_screen();
    let mut top: HWND = std::ptr::null_mut();
    unsafe {
        let mut h = GetTopWindow(std::ptr::null_mut());
        for _ in 0..512 {
            if h.is_null() {
                break;
            }
            let visible = IsWindowVisible(h) != 0;
            if visible && (h == hud || (!present.is_null() && h == present)) {
                top = h;
                break;
            }
            let mut ok = false;
            if visible && !is_cloaked(h) {
                let mut r: RECT = std::mem::zeroed();
                if GetWindowRect(h, &mut r) != 0 {
                    ok = window_can_cover(&r, virt, 16);
                    if ok && area.2 > 0 && area.3 > 0 {
                        ok = window_can_cover(&r, area, 16);
                    }
                    if ok && own_or_shell_window(h) {
                        ok = false;
                    }
                }
            }
            if ok {
                top = h;
                break;
            }
            h = GetWindow(h, GW_HWNDNEXT);
        }
        let top_is_foreign = !top.is_null() && top != hud && (present.is_null() || top != present);
        if top == hud {
            return "hud-on-top";
        }
        if !present.is_null() && top == present {
            // Picture took the band (e.g. worker restart re-asserted it):
            // bring the HUD back above it.
            SetWindowPos(
                hud,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            return "picture-above-hud";
        }
        if top_is_foreign {
            // A stranger took the top; put HUD up first, then insert the
            // picture directly below it (never the other way around).
            SetWindowPos(
                hud,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
            if !present.is_null() {
                SetWindowPos(
                    present,
                    hud,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
            return "foreign-above-hud";
        }
        "nothing-covers"
    }
}


