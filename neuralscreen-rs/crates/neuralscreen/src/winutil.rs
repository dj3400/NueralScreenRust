//! Small Win32 helpers: remote DLL injection into the worker and overlay
//! window styles (click-through HUD, hidden from screen capture).

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WAIT_OBJECT_0, WPARAM,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetCursorPos, SetWindowsHookExW, MSLLHOOKSTRUCT, WH_MOUSE_LL, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEWHEEL,
};
use windows_sys::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
};
use windows_sys::Win32::Graphics::Gdi::{
    CreateRectRgn, DeleteObject, EnumDisplayMonitors, GetMonitorInfoW, GetWindowRgnBox,
    MonitorFromWindow, ScreenToClient, SetWindowRgn, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
    SIMPLEREGION,
};
use windows_sys::Win32::System::Com::{
    CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED,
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
use windows_sys::Win32::System::Registry::{
    RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    CreateRemoteThread, GetCurrentProcess, GetCurrentProcessId, GetExitCodeThread, OpenProcess,
    SetPriorityClass, WaitForSingleObject, ABOVE_NORMAL_PRIORITY_CLASS, HIGH_PRIORITY_CLASS,
    NORMAL_PRIORITY_CLASS, PROCESS_CREATE_THREAD, PROCESS_QUERY_INFORMATION,
    PROCESS_SET_INFORMATION, PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::Shell::{
    SHBrowseForFolderW, SHGetPathFromIDListW, BIF_NEWDIALOGSTYLE, BIF_RETURNONLYFSDIRS,
    BROWSEINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DefWindowProcW, EnumWindows, FindWindowW, GetAncestor, GetClassNameW, GetForegroundWindow,
    GetLayeredWindowAttributes, GetShellWindow, GetSystemMetrics, GetTopWindow, GetWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, IsZoomed,
    SetLayeredWindowAttributes, SetWindowDisplayAffinity,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, WindowFromPoint, GA_ROOT, GWLP_WNDPROC,
    GWL_EXSTYLE, GWL_STYLE, GW_HWNDNEXT, GW_OWNER, HTTRANSPARENT, HWND_TOPMOST, LWA_ALPHA,
    LWA_COLORKEY, MA_NOACTIVATE, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER,
    SWP_NOSIZE, SWP_NOZORDER, SW_HIDE, SW_MAXIMIZE, SW_RESTORE, SW_SHOWNOACTIVATE,
    WM_MOUSEACTIVATE, WM_NCHITTEST, WNDPROC, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};

static PASSTHROUGH: AtomicBool = AtomicBool::new(true);
static ORIG_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static MENU_LEFT: AtomicI32 = AtomicI32::new(i32::MIN);
static MENU_TOP: AtomicI32 = AtomicI32::new(0);
static MENU_RIGHT: AtomicI32 = AtomicI32::new(0);
static MENU_BOTTOM: AtomicI32 = AtomicI32::new(0);
static DECORATED_ONCE: AtomicBool = AtomicBool::new(false);
static CAPTURE_ALLOWED: OnceLock<bool> = OnceLock::new();
static OVERLAY_HWND: AtomicIsize = AtomicIsize::new(0);
static WHEEL_ACCUM: AtomicI32 = AtomicI32::new(0);
static WHEEL_HOOK: AtomicIsize = AtomicIsize::new(0);
static HOOK_DOWN: AtomicBool = AtomicBool::new(false);
static HOOK_PRESS: AtomicBool = AtomicBool::new(false);
static HOTKEY_DOWN: AtomicU32 = AtomicU32::new(0);
static WORKER_PID: AtomicU32 = AtomicU32::new(0);
static HIDE_OVERLAY_FROM_CAPTURE: AtomicBool = AtomicBool::new(true);
static APPLIED_AFFINITY: AtomicU32 = AtomicU32::new(0xFFFF_FFFF);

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

/// Low-level mouse-wheel hook. Windows routes WM_MOUSEWHEEL to the foreground
/// window, and this overlay is deliberately never activated (WS_EX_NOACTIVATE),
/// so winit/egui never see wheel input for it. Catch the wheel globally while
/// the menu is open and the cursor is over the panel, queue it for egui, and
/// swallow it so the desktop/game underneath does not also scroll.
unsafe extern "system" fn wheel_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let msg = wparam as u32;
        // Always finish a left-click that we swallowed on button-down, even
        // if the cursor moved outside the panel or the menu closed meanwhile;
        // otherwise the foreground game/desktop would get a stray mouse-up.
        if msg == WM_LBUTTONUP && HOOK_DOWN.load(Ordering::Relaxed) {
            HOOK_DOWN.store(false, Ordering::Relaxed);
            return 1;
        }
        if !PASSTHROUGH.load(Ordering::Relaxed) && (msg == WM_MOUSEWHEEL || msg == WM_LBUTTONDOWN) {
            let left = MENU_LEFT.load(Ordering::Relaxed);
            if left != i32::MIN {
                let mut pt: POINT = std::mem::zeroed();
                if GetCursorPos(&mut pt) != 0 {
                    let hwnd = OVERLAY_HWND.load(Ordering::Relaxed) as HWND;
                    if !hwnd.is_null() {
                        ScreenToClient(hwnd, &mut pt);
                    }
                    if pt.x >= left
                        && pt.x <= MENU_RIGHT.load(Ordering::Relaxed)
                        && pt.y >= MENU_TOP.load(Ordering::Relaxed)
                        && pt.y <= MENU_BOTTOM.load(Ordering::Relaxed)
                    {
                        if msg == WM_LBUTTONDOWN {
                            // The overlay is never activated and a fullscreen
                            // game in the foreground can hold mouse capture, so
                            // Windows may route clicks to the game instead of
                            // the panel. Swallow the physical click and feed it
                            // to the overlay UI from the hook instead.
                            HOOK_DOWN.store(true, Ordering::Relaxed);
                            HOOK_PRESS.store(true, Ordering::Relaxed);
                            return 1;
                        }
                        let info = &*(lparam as *const MSLLHOOKSTRUCT);
                        let delta = ((info.mouseData >> 16) & 0xffff) as i16 as i32;
                        let _ = WHEEL_ACCUM.fetch_update(
                            Ordering::Relaxed,
                            Ordering::Relaxed,
                            |v| Some(v.saturating_add(delta)),
                        );
                        return 1;
                    }
                }
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

/// Current cursor position in the overlay's client coordinates (the overlay
/// covers the primary screen, so this is always available even while a game
/// holds mouse capture and winit stops receiving move/click messages).
pub fn cursor_client_pos() -> Option<(f32, f32)> {
    let hwnd = OVERLAY_HWND.load(Ordering::Relaxed) as HWND;
    if hwnd.is_null() {
        return None;
    }
    let mut pt: POINT = unsafe { std::mem::zeroed() };
    if unsafe { GetCursorPos(&mut pt) } == 0 {
        return None;
    }
    unsafe {
        ScreenToClient(hwnd, &mut pt);
    }
    Some((pt.x as f32, pt.y as f32))
}

pub struct PointerInput {
    pub down: bool,
    pub pressed: bool,
}

/// Synthetic left-button state captured by the low-level hook while the menu
/// is open (works over mouse-capturing games too). Returns None if the hook
/// is not installed, in which case the UI falls back to egui's own input.
pub fn take_pointer_input() -> Option<PointerInput> {
    if WHEEL_HOOK.load(Ordering::Relaxed) == 0 {
        return None;
    }
    Some(PointerInput {
        down: HOOK_DOWN.load(Ordering::Relaxed),
        pressed: HOOK_PRESS.swap(false, Ordering::Relaxed),
    })
}

fn ensure_wheel_hook() {
    if WHEEL_HOOK.load(Ordering::Relaxed) != 0 {
        return;
    }
    unsafe {
        let hmod = GetModuleHandleW(std::ptr::null());
        let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(wheel_hook_proc), hmod, 0);
        if !hook.is_null() {
            WHEEL_HOOK.store(hook as isize, Ordering::Relaxed);
        }
    }
}

/// Raw WM_MOUSEWHEEL deltas accumulated since the last call (120 per notch,
/// positive = wheel up).
pub fn take_wheel_delta() -> i32 {
    WHEEL_ACCUM.swap(0, Ordering::Relaxed)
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
    OVERLAY_HWND.store(hwnd as isize, Ordering::Relaxed);
    ensure_wheel_hook();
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
        let _first = !DECORATED_ONCE.swap(true, Ordering::Relaxed);
        let style_changed = want != ex;
        if style_changed {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, want);
            // Drop the window style cache, as the Win32 docs require after
            // SetWindowLongPtr(GWL_EXSTYLE), so the new no-activate /
            // click-through state is effective immediately.
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED
                    | SWP_NOACTIVATE
                    | SWP_NOMOVE
                    | SWP_NOSIZE
                    | SWP_NOZORDER,
            );
        }
        // Magenta colour key cuts the empty background out of the layer; the
        // window is a true WS_EX_LAYERED window so DWM composition sees the
        // transparent cutout instead of an opaque black full-screen window.
        // Verify the attributes every frame and re-apply if anything (winit,
        // DWM, a style transition) cleared or replaced them: a lost key turns
        // the whole HUD into an opaque slab and is the black-screen failure.
        let mut key: u32 = 0;
        let mut alpha: u8 = 0;
        let mut flags: u32 = 0;
        let ok = GetLayeredWindowAttributes(hwnd, &mut key, &mut alpha, &mut flags);
        if ok == 0
            || key != CHROMA_KEYREF
            || alpha != 255
            || (flags & (LWA_COLORKEY | LWA_ALPHA)) != (LWA_COLORKEY | LWA_ALPHA)
        {
            let _ = SetLayeredWindowAttributes(
                hwnd,
                CHROMA_KEYREF,
                255,
                LWA_COLORKEY | LWA_ALPHA,
            );
        }
        apply_overlay_affinity(hwnd);
    }
}

fn apply_overlay_affinity(hwnd: HWND) {
    // In fullscreen mode the HUD is hidden from screen capture so tools (and
    // the worker's Desktop Duplication) do not see it. In single-window mode
    // the HUD is allowed to be captured, just like the original app.
    let desired = if capture_allowed() || !HIDE_OVERLAY_FROM_CAPTURE.load(Ordering::Relaxed) {
        0u32
    } else {
        0x11u32 // WDA_EXCLUDEFROMCAPTURE
    };
    if APPLIED_AFFINITY.load(Ordering::Relaxed) != desired {
        unsafe {
            // Only cache success: SetWindowDisplayAffinity can fail while the
            // window is still being created/shown, and a stale cache entry
            // would leave the HUD visible to the worker's Desktop Duplication
            // (recursive capture -> flicker / black picture).
            if SetWindowDisplayAffinity(hwnd, desired) != 0 {
                APPLIED_AFFINITY.store(desired, Ordering::Relaxed);
            }
        }
    }
}

/// Toggle whether the overlay is excluded from screen capture (fullscreen
/// mode hides it; single-window mode lets it be seen).
pub fn set_overlay_hidden_from_capture(hide: bool) {
    HIDE_OVERLAY_FROM_CAPTURE.store(hide, Ordering::Relaxed);
    let hwnd = OVERLAY_HWND.load(Ordering::Relaxed) as HWND;
    if !hwnd.is_null() {
        apply_overlay_affinity(hwnd);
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



// ---------------------------------------------------------------------------
// Settings-page helpers: autostart, priority, monitors, folder picker,
// keyboard capture for hotkey rebinding.
// ---------------------------------------------------------------------------

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const AUTOSTART_VALUE: &str = "NeuralScreenRust";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn is_autostart() -> bool {
    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        let sub = wide(RUN_KEY);
        if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_QUERY_VALUE, &mut key) != 0 {
            return false;
        }
        let name = wide(AUTOSTART_VALUE);
        let r = RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        windows_sys::Win32::System::Registry::RegCloseKey(key);
        r == 0
    }
}

pub fn set_autostart(enable: bool) -> Result<(), String> {
    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        let sub = wide(RUN_KEY);
        if enable {
            let mut disp: u32 = 0;
            if RegCreateKeyExW(
                HKEY_CURRENT_USER,
                sub.as_ptr(),
                0,
                std::ptr::null(),
                0,
                KEY_SET_VALUE,
                std::ptr::null(),
                &mut key,
                &mut disp,
            ) != 0
            {
                return Err("RegCreateKeyExW failed".into());
            }
            let exe = std::env::current_exe()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_else(|_| "NeuralScreenRust.exe".into());
            let val = wide(&format!("\"{}\"", exe));
            let name = wide(AUTOSTART_VALUE);
            let bytes = (val.len() - 1) * 2;
            let r = RegSetValueExW(
                key,
                name.as_ptr(),
                0,
                REG_SZ,
                val.as_ptr() as *const u8,
                bytes as u32,
            );
            windows_sys::Win32::System::Registry::RegCloseKey(key);
            if r != 0 {
                return Err(format!("RegSetValueExW failed ({})", r));
            }
        } else {
            if RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_SET_VALUE, &mut key) == 0 {
                let name = wide(AUTOSTART_VALUE);
                let _ = RegDeleteValueW(key, name.as_ptr());
                windows_sys::Win32::System::Registry::RegCloseKey(key);
            }
        }
        Ok(())
    }
}

fn priority_class(priority: &str) -> u32 {
    match priority {
        "high" => HIGH_PRIORITY_CLASS,
        "above_normal" => ABOVE_NORMAL_PRIORITY_CLASS,
        _ => NORMAL_PRIORITY_CLASS,
    }
}

pub fn set_own_priority(priority: &str) {
    unsafe {
        let _ = SetPriorityClass(GetCurrentProcess(), priority_class(priority));
    }
}

pub fn set_pid_priority(pid: u32, priority: &str) {
    if pid == 0 {
        return;
    }
    unsafe {
        let h = OpenProcess(PROCESS_SET_INFORMATION, 0, pid);
        if !h.is_null() {
            let _ = SetPriorityClass(h, priority_class(priority));
            CloseHandle(h);
        }
    }
}

unsafe extern "system" fn enum_monitor_proc(
    hmon: HMONITOR,
    _hdc: HDC,
    _clip: *mut RECT,
    lparam: LPARAM,
) -> i32 {
    let out = &mut *(lparam as *mut Vec<String>);
    let mut mi: MONITORINFOEXW = std::mem::zeroed();
    mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if GetMonitorInfoW(hmon, &mut mi.monitorInfo as *mut _) != 0 {
        let end = mi.szDevice.iter().position(|c| *c == 0).unwrap_or(mi.szDevice.len());
        let name = String::from_utf16_lossy(&mi.szDevice[..end]);
        let w = mi.monitorInfo.rcMonitor.right - mi.monitorInfo.rcMonitor.left;
        let h = mi.monitorInfo.rcMonitor.bottom - mi.monitorInfo.rcMonitor.top;
        out.push(format!("{} ({}x{})", name, w, h));
    }
    1
}

pub fn list_monitors() -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null(),
            Some(enum_monitor_proc),
            &mut out as *mut _ as LPARAM,
        );
    }
    out
}

/// Native "browse for folder" dialog. Blocks the UI thread while open.
pub fn pick_folder(owner: HWND, title: &str) -> Option<String> {
    unsafe {
        let _ = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let title_w = wide(title);
        let mut display = [0u16; 260];
        let bi = BROWSEINFOW {
            hwndOwner: owner,
            pidlRoot: std::ptr::null_mut(),
            pszDisplayName: display.as_mut_ptr(),
            lpszTitle: title_w.as_ptr(),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE,
            lpfn: None,
            lParam: 0,
            iImage: 0,
        };
        let pidl = SHBrowseForFolderW(&bi);
        if pidl.is_null() {
            return None;
        }
        let mut buf = [0u16; 1024];
        let ok = SHGetPathFromIDListW(pidl, buf.as_mut_ptr());
        CoTaskMemFree(pidl as *const c_void);
        if ok == 0 {
            return None;
        }
        let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }
}

pub enum CapturedKey {
    Clear,
    Binding(String),
}

fn vk_name(vk: u32) -> Option<&'static str> {
    Some(match vk {
        0x08 => return Some("__CLEAR__"),
        0x1B => return Some("__CLEAR__"),
        0x30..=0x39 => ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9"]
            [(vk - 0x30) as usize],
        0x41..=0x5A => [
            "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O",
            "P", "Q", "R", "S", "T", "U", "V", "W", "X", "Y", "Z",
        ][(vk - 0x41) as usize],
        0x70..=0x87 => {
            return Some(match vk {
                0x70 => "F1", 0x71 => "F2", 0x72 => "F3", 0x73 => "F4", 0x74 => "F5",
                0x75 => "F6", 0x76 => "F7", 0x77 => "F8", 0x78 => "F9", 0x79 => "F10",
                0x7A => "F11", 0x7B => "F12", 0x7C => "F13", 0x7D => "F14", 0x7E => "F15",
                0x7F => "F16", 0x80 => "F17", 0x81 => "F18", 0x82 => "F19", 0x83 => "F20",
                0x84 => "F21", 0x85 => "F22", 0x86 => "F23", _ => "F24",
            })
        }
        0x60..=0x69 => [
            "Num0", "Num1", "Num2", "Num3", "Num4", "Num5", "Num6", "Num7", "Num8",
            "Num9",
        ][(vk - 0x60) as usize],
        0x6A => "Nummul",
        0x6B => "Numplus",
        0x6D => "Numminus",
        0x6E => "Numdot",
        0x6F => "Numdiv",
        0x25 => "Left",
        0x26 => "Up",
        0x27 => "Right",
        0x28 => "Down",
        0x24 => "Home",
        0x23 => "End",
        0x21 => "PgUp",
        0x22 => "PgDn",
        0x2D => "Insert",
        0x2E => "Delete",
        0x20 => "Space",
        0x0D => "Enter",
        0x09 => "Tab",
        0xBA => ";",
        0xBB => "=",
        0xBC => ",",
        0xBD => "-",
        0xBE => ".",
        0xBF => "/",
        0xC0 => "`",
        0xDB => "[",
        0xDC => "\\",
        0xDD => "]",
        0xDE => "'",
        _ => return None,
    })
}

/// Poll the keyboard for hotkey rebinding while the overlay is not focused.
/// Returns Some only on a fresh non-modifier key press (edge), or Clear for
/// Backspace / Escape.
pub fn poll_hotkey_key() -> Option<CapturedKey> {
    let pressed = |vk: i32| -> bool {
        unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
    };
    let mut down: Option<u32> = None;
    for vk in (0x08u32..=0xFE).chain([0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x2D, 0x2E]) {
        if matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5) {
            continue;
        }
        if !pressed(vk as i32) {
            continue;
        }
        if vk_name(vk).is_some() {
            down = Some(vk);
            break;
        }
    }
    let prev = HOTKEY_DOWN.load(Ordering::Relaxed);
    match down {
        None => {
            HOTKEY_DOWN.store(0, Ordering::Relaxed);
            None
        }
        Some(vk) => {
            if prev == vk {
                return None;
            }
            HOTKEY_DOWN.store(vk, Ordering::Relaxed);
            let Some(name) = vk_name(vk) else {
                return None;
            };
            if name == "__CLEAR__" {
                return Some(CapturedKey::Clear);
            }
            let mut parts: Vec<&str> = Vec::new();
            if pressed(0x11) || pressed(0xA2) || pressed(0xA3) {
                parts.push("Ctrl");
            }
            if pressed(0x12) || pressed(0xA4) || pressed(0xA5) {
                parts.push("Alt");
            }
            if pressed(0x10) || pressed(0xA0) || pressed(0xA1) {
                parts.push("Shift");
            }
            parts.push(name);
            Some(CapturedKey::Binding(parts.join("+")))
        }
    }
}

// ---------------------------------------------------------------------------
// Single-window mode helpers: window enumeration, frame bounds, focus follow
// and borderless toggling (ports of app/winapi.py, borderless.py,
// window_follow.py).
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct WindowInfo {
    pub hwnd: u64,
    pub title: String,
    pub w: i32,
    pub h: i32,
    pub rect: (i32, i32, i32, i32),
}

pub fn set_worker_pid(pid: u32) {
    WORKER_PID.store(pid, Ordering::Relaxed);
}

fn hwnd_pid(hwnd: HWND) -> u32 {
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    pid
}

pub fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

pub fn window_title(hwnd: HWND) -> String {
    if hwnd.is_null() {
        return String::new();
    }
    let n = unsafe { GetWindowTextLengthW(hwnd) };
    if n <= 0 {
        return String::new();
    }
    let mut buf = vec![0u16; (n + 2) as usize];
    let got = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if got <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..got as usize])
}

fn is_desktop_class(hwnd: HWND) -> bool {
    let c = class_name(hwnd);
    matches!(c.as_str(), "Progman" | "WorkerW")
}

fn own_or_worker_window(hwnd: HWND) -> bool {
    if hwnd.is_null() {
        return true;
    }
    let pid = hwnd_pid(hwnd);
    if pid == 0 || pid == unsafe { GetCurrentProcessId() } {
        return true;
    }
    let wp = WORKER_PID.load(Ordering::Relaxed);
    if wp != 0 && pid == wp {
        return true;
    }
    let present = find_present_window();
    if !present.is_null() && present == hwnd {
        return true;
    }
    let c = class_name(hwnd);
    c == "NeuralScreenPresent"
}

pub fn is_iconic(hwnd: HWND) -> bool {
    !hwnd.is_null() && unsafe { IsIconic(hwnd) != 0 }
}

pub fn is_window(hwnd: HWND) -> bool {
    !hwnd.is_null() && unsafe { IsWindow(hwnd) != 0 }
}

pub fn restore_window(hwnd: HWND) {
    if is_iconic(hwnd) {
        unsafe {
            ShowWindow(hwnd, SW_RESTORE);
        }
    }
}

/// DWM extended frame bounds (falls back to GetWindowRect): (x, y, w, h).
pub fn window_frame_rect(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    if hwnd.is_null() {
        return None;
    }
    unsafe {
        let mut r: RECT = std::mem::zeroed();
        let hr = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS as u32,
            &mut r as *mut RECT as *mut c_void,
            std::mem::size_of::<RECT>() as u32,
        );
        let ok = hr == 0 && r.right > r.left && r.bottom > r.top;
        if !ok {
            if GetWindowRect(hwnd, &mut r) == 0 {
                return None;
            }
        }
        let w = r.right - r.left;
        let h = r.bottom - r.top;
        if w <= 0 || h <= 0 {
            return None;
        }
        Some((r.left, r.top, w, h))
    }
}

pub fn window_monitor_rect(hwnd: HWND) -> (i32, i32, i32, i32) {
    unsafe {
        let hmon = MonitorFromWindow(hwnd, 2); // MONITOR_DEFAULTTONEAREST
        if hmon.is_null() {
            let virt = virtual_screen();
            return virt;
        }
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut mi) != 0 {
            let r = mi.rcMonitor;
            (r.left, r.top, r.right - r.left, r.bottom - r.top)
        } else {
            virtual_screen()
        }
    }
}

pub fn process_base_name(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    unsafe {
        let h = OpenProcess(0x1000, 0, pid); // PROCESS_QUERY_LIMITED_INFORMATION
        if h.is_null() {
            return String::new();
        }
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = windows_sys::Win32::System::Threading::QueryFullProcessImageNameW(
            h,
            0,
            buf.as_mut_ptr(),
            &mut len,
        );
        CloseHandle(h);
        if ok == 0 || len == 0 {
            return String::new();
        }
        let full = String::from_utf16_lossy(&buf[..len as usize]);
        full.rsplit(['\\', '/'])
            .next()
            .unwrap_or(&full)
            .to_lowercase()
    }
}

fn is_owned_tool_or_cloaked(hwnd: HWND) -> bool {
    unsafe {
        if !GetWindow(hwnd, GW_OWNER).is_null() {
            return true;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        if ex & (WS_EX_TOOLWINDOW as u32) != 0 {
            return true;
        }
        is_cloaked(hwnd)
    }
}

fn is_capture_target(hwnd: HWND, allow_iconic: bool) -> bool {
    if hwnd.is_null() || !is_window(hwnd) {
        return false;
    }
    unsafe {
        if IsWindowVisible(hwnd) == 0 {
            return false;
        }
    }
    if !allow_iconic && is_iconic(hwnd) {
        return false;
    }
    if own_or_worker_window(hwnd) || is_desktop_class(hwnd) {
        return false;
    }
    true
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
    let out = &mut *(lparam as *mut Vec<WindowInfo>);
    if IsWindowVisible(hwnd) == 0 {
        return 1;
    }
    if own_or_worker_window(hwnd) || is_desktop_class(hwnd) {
        return 1;
    }
    if is_owned_tool_or_cloaked(hwnd) {
        return 1;
    }
    let title = window_title(hwnd);
    if title.trim().is_empty() {
        return 1;
    }
    let (x, y, w, h) = window_frame_rect(hwnd).unwrap_or((0, 0, 0, 0));
    out.push(WindowInfo {
        hwnd: hwnd as usize as u64,
        title,
        w,
        h,
        rect: (x, y, w, h),
    });
    1
}

/// All capturable top-level app windows sorted by title (minimised ones included).
pub fn list_capturable_windows() -> Vec<WindowInfo> {
    let mut out: Vec<WindowInfo> = Vec::new();
    unsafe {
        EnumWindows(Some(enum_windows_proc), &mut out as *mut _ as LPARAM);
    }
    out.sort_by(|a, b| {
        a.title
            .to_lowercase()
            .cmp(&b.title.to_lowercase())
            .then(a.hwnd.cmp(&b.hwnd))
    });
    out
}

/// Window under the cursor (root ancestor), if it is a normal foreign window.
pub fn window_under_cursor() -> HWND {
    unsafe {
        let mut pt: POINT = std::mem::zeroed();
        if GetCursorPos(&mut pt) == 0 {
            return std::ptr::null_mut();
        }
        let h = WindowFromPoint(pt);
        if h.is_null() {
            return std::ptr::null_mut();
        }
        let root = GetAncestor(h, GA_ROOT);
        let cand = if root.is_null() { h } else { root };
        if is_capture_target(cand, false) {
            cand
        } else {
            std::ptr::null_mut()
        }
    }
}

/// Current foreground window, if it is a normal foreign window.
pub fn foreign_foreground() -> HWND {
    unsafe {
        let h = GetForegroundWindow();
        if is_capture_target(h, false) {
            h
        } else {
            std::ptr::null_mut()
        }
    }
}

pub fn capture_target_window() -> HWND {
    let cur = window_under_cursor();
    if !cur.is_null() {
        return cur;
    }
    foreign_foreground()
}

/// Whether a focused window is eligible for "follow the focused window".
pub fn follow_target_valid(hwnd: HWND, current_hwnd: HWND) -> bool {
    if hwnd.is_null() || hwnd == current_hwnd {
        return false;
    }
    if !is_capture_target(hwnd, false) {
        return false;
    }
    if is_owned_tool_or_cloaked(hwnd) {
        return false;
    }
    let cls = class_name(hwnd);
    const BLOCK_CLASSES: &[&str] = &[
        "Ghost",
        "Progman",
        "WorkerW",
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
        "Windows.UI.Core.CoreWindow",
        "ForegroundStaging",
        "LockScreenBackstopFrame",
    ];
    if BLOCK_CLASSES.iter().any(|c| cls.eq_ignore_ascii_case(c)) {
        return false;
    }
    let pid = hwnd_pid(hwnd);
    let exe = process_base_name(pid);
    const BLOCK_EXES: &[&str] = &[
        "lockapp.exe",
        "explorer.exe",
        "dwm.exe",
        "snippingtool.exe",
        "screenclippinghost.exe",
        "sharex.exe",
        "lightshot.exe",
        "greenshot.exe",
        "searchhost.exe",
        "startmenuexperiencehost.exe",
        "shellexperiencehost.exe",
    ];
    if BLOCK_EXES.iter().any(|b| exe == *b) {
        return false;
    }
    let Some((_, _, w, h)) = window_frame_rect(hwnd) else {
        return false;
    };
    if w < 64 || h < 64 {
        return false;
    }
    let (_, _, mw, _) = window_monitor_rect(hwnd);
    if w > mw + 128 {
        return false;
    }
    let cur_mon = window_monitor_rect(current_hwnd);
    let new_mon = window_monitor_rect(hwnd);
    cur_mon == new_mon
}

// ---- Borderless frame toggle ---------------------------------------------

const FRAME_STYLE: isize = 0x00C0_0000 | 0x0004_0000 | 0x0008_0000 | 0x0002_0000 | 0x0001_0000;
const FRAME_EXSTYLE: isize = 0x1 | 0x200 | 0x20000 | 0x100;

#[derive(Clone, Copy)]
struct SavedFrame {
    style: isize,
    exstyle: isize,
    rect: RECT,
    maximized: bool,
}

fn borderless_map() -> &'static Mutex<HashMap<isize, SavedFrame>> {
    static MAP: OnceLock<Mutex<HashMap<isize, SavedFrame>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Enable/disable the borderless full-monitor frame for a captured window.
/// Returns the resulting state. The original style/exstyle/rect is restored
/// when disabled or via restore_all_borderless() on exit.
pub fn set_borderless(hwnd: HWND, on: bool) -> bool {
    if hwnd.is_null() || !is_window(hwnd) {
        return false;
    }
    let key = hwnd as usize as isize;
    if on {
        let mut map = match borderless_map().lock() {
            Ok(m) => m,
            Err(_) => return false,
        };
        if map.contains_key(&key) {
            return true;
        }
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
            let exstyle = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let mut rect: RECT = std::mem::zeroed();
            let _ = GetWindowRect(hwnd, &mut rect);
            let maximized = IsZoomed(hwnd) != 0;
            if maximized {
                ShowWindow(hwnd, SW_RESTORE);
            }
            map.insert(
                key,
                SavedFrame {
                    style,
                    exstyle,
                    rect,
                    maximized,
                },
            );
            let (mx, my, mw, mh) = window_monitor_rect(hwnd);
            SetWindowLongPtrW(hwnd, GWL_STYLE, style & !FRAME_STYLE);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, exstyle & !FRAME_EXSTYLE);
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                mx,
                my,
                mw,
                mh,
                SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE,
            );
        }
        true
    } else {
        let saved = match borderless_map().lock() {
            Ok(mut m) => m.remove(&key),
            Err(_) => None,
        };
        if let Some(s) = saved {
            unsafe {
                SetWindowLongPtrW(hwnd, GWL_STYLE, s.style);
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, s.exstyle);
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    s.rect.left,
                    s.rect.top,
                    s.rect.right - s.rect.left,
                    s.rect.bottom - s.rect.top,
                    SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE,
                );
                if s.maximized {
                    ShowWindow(hwnd, SW_MAXIMIZE);
                }
            }
        }
        false
    }
}

pub fn is_borderless(hwnd: HWND) -> bool {
    let key = hwnd as usize as isize;
    borderless_map()
        .lock()
        .map(|m| m.contains_key(&key))
        .unwrap_or(false)
}

/// Restore every window whose frame we made borderless (app exit / leaving
/// window mode).
pub fn restore_all_borderless() {
    let items: Vec<(isize, SavedFrame)> = match borderless_map().lock() {
        Ok(mut m) => m.drain().collect(),
        Err(_) => return,
    };
    for (key, s) in items {
        let hwnd = key as HWND;
        if !is_window(hwnd) {
            continue;
        }
        unsafe {
            SetWindowLongPtrW(hwnd, GWL_STYLE, s.style);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, s.exstyle);
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                s.rect.left,
                s.rect.top,
                s.rect.right - s.rect.left,
                s.rect.bottom - s.rect.top,
                SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE,
            );
            if s.maximized {
                ShowWindow(hwnd, SW_MAXIMIZE);
            }
        }
    }
}

/// True when a window can be selected for single-window capture (normal,
/// foreign, non-desktop; minimised windows are allowed and restored on select).
pub fn is_capturable_hwnd(hwnd: HWND) -> bool {
    is_capture_target(hwnd, true)
}
