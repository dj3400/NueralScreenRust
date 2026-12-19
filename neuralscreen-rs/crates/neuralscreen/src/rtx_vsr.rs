//! NVIDIA RTX Video Super Resolution driver-setting bridge.
//!
//! RTX Video Super Resolution (VSR) is an NVIDIA driver feature that only
//! touches video played through supported applications (browsers, VLC, etc.);
//! it cannot be injected into an arbitrary captured window. This module talks
//! to the same `nvcpl.dll` setting API used by NVIDIA's own Control Panel /
//! NVIDIA App plugin so the top "RTX VSR" tile in NeuralScreen shows and
//! toggles the real driver setting (Off <-> Auto / last enabled quality).
//!
//! nvcpl.dll is loaded dynamically so NeuralScreen still runs normally on
//! machines without NVIDIA App / nvcpl.dll.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
    LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR,
};

// NvCpl setting IDs (NVCPLAPI_SETTING_VIDEO_SUPER_RESOLUTION_*).
const SETTING_VSR_STATUS: u32 = 0x316;
const SETTING_VSR_VALUE: u32 = 0x317;
const SETTING_VSR_INFO: u32 = 0x318;

// SuperResolutionValue enum: 0 = Off, 1..=4 = quality levels, 5 = Auto.
const VSR_OFF: u32 = 0;
const VSR_AUTO: u32 = 5;

// Exact ABI used by NVIDIA App's NvCplDisplayPlugin: NvCplApiInit(0, 0),
// and a 64-bit size_t as the 5th argument of Get/SetSetting.
type InitFn = unsafe extern "system" fn(u32, u32) -> i32;
type GetSettingFn =
    unsafe extern "system" fn(u32, *mut c_void, u32, *mut c_void, usize) -> i32;
type SetSettingFn =
    unsafe extern "system" fn(u32, *mut c_void, u32, *mut c_void, usize) -> i32;

struct Backend {
    get: GetSettingFn,
    set: SetSettingFn,
}

struct BackendSlot {
    backend: Option<Backend>,
    last_attempt: Option<Instant>,
    last_poll: Option<Instant>,
    last_accel_check: Option<Instant>,
}

static SLOT: OnceLock<Mutex<BackendSlot>> = OnceLock::new();
static AVAILABLE: AtomicBool = AtomicBool::new(false);
static VALUE: AtomicU32 = AtomicU32::new(0);
static STATUS: AtomicU32 = AtomicU32::new(0);
static LAST_ON: AtomicU32 = AtomicU32::new(VSR_AUTO);

#[derive(Clone, Copy, Debug)]
pub struct Snapshot {
    pub available: bool,
    pub value: u32,
    pub status: u32,
}

impl Snapshot {
    pub fn on(self) -> bool {
        self.available && self.value != VSR_OFF
    }

    pub fn value_text(self) -> &'static str {
        if !self.available {
            "N/A"
        } else {
            match self.value {
                VSR_OFF => "Off",
                VSR_AUTO => "Auto",
                1 => "Q1",
                2 => "Q2",
                3 => "Q3",
                4 => "Q4",
                _ => "On",
            }
        }
    }
}

fn slot() -> MutexGuard<'static, BackendSlot> {
    SLOT.get_or_init(|| {
        Mutex::new(BackendSlot {
            backend: None,
            last_attempt: None,
            last_poll: None,
            last_accel_check: None,
        })
    })
    .lock()
    .unwrap_or_else(|e| e.into_inner())
}

pub fn snapshot() -> Snapshot {
    Snapshot {
        available: AVAILABLE.load(Ordering::Relaxed),
        value: VALUE.load(Ordering::Relaxed),
        status: STATUS.load(Ordering::Relaxed),
    }
}

fn load_backend() -> Option<Backend> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(pf) = std::env::var_os("ProgramFiles") {
        let base = PathBuf::from(pf).join("NVIDIA Corporation");
        candidates.push(
            base.join("NVIDIA App")
                .join("NvCpl")
                .join("nvcpl.dll"),
        );
        candidates.push(base.join("Control Panel Client").join("nvcpl.dll"));
    }
    candidates.push(PathBuf::from(
        r"C:\Program Files\NVIDIA Corporation\NVIDIA App\NvCpl\nvcpl.dll",
    ));
    candidates.push(PathBuf::from(
        r"C:\Program Files\NVIDIA Corporation\Control Panel Client\nvcpl.dll",
    ));

    for path in candidates {
        if !path.is_file() {
            continue;
        }
        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let h = unsafe {
            LoadLibraryExW(
                wide.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            )
        };
        if h.is_null() {
            continue;
        }
        // NvCpl expects COM to be initialized on the calling thread. The
        // overlay's UI thread is normally already STA; ignore S_FALSE /
        // RPC_E_CHANGED_MODE.
        unsafe {
            let _ = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        }
        let get_proc = |name: &[u8]| -> Option<*const ()> {
            unsafe { GetProcAddress(h, name.as_ptr()) }
                .map(|f| f as *const ())
        };
        let Some(init_p) = get_proc(b"NvCplApiInit\0") else {
            continue;
        };
        let Some(get_p) = get_proc(b"NvCplApiGetSetting\0") else {
            continue;
        };
        let Some(set_p) = get_proc(b"NvCplApiSetSetting\0") else {
            continue;
        };
        let init: InitFn = unsafe { std::mem::transmute(init_p) };
        let get: GetSettingFn = unsafe { std::mem::transmute(get_p) };
        let set: SetSettingFn = unsafe { std::mem::transmute(set_p) };
        let r = unsafe { init(0, 0) };
        if r != 0 {
            continue;
        }
        return Some(Backend { get, set });
    }
    None
}

fn refresh_backend(b: &Backend) -> Snapshot {
    let mut zero = [0u8; 0x60];
    let mut info = [0u32; 12];
    let mut value: u32 = 0;
    let mut status: u32 = 0;

    let info_ret = unsafe {
        (b.get)(
            1,
            zero.as_mut_ptr() as *mut c_void,
            SETTING_VSR_INFO,
            info.as_mut_ptr() as *mut c_void,
            0x30,
        )
    };
    let value_ret = unsafe {
        (b.get)(
            1,
            zero.as_mut_ptr() as *mut c_void,
            SETTING_VSR_VALUE,
            &mut value as *mut u32 as *mut c_void,
            4,
        )
    };
    let status_ret = unsafe {
        (b.get)(
            1,
            zero.as_mut_ptr() as *mut c_void,
            SETTING_VSR_STATUS,
            &mut status as *mut u32 as *mut c_void,
            4,
        )
    };

    // SuperResolutionInfo starts with isSupported. If the info query is not
    // available on a driver build, fall back to the value query result.
    let supported = value_ret == 0 && (info_ret != 0 || info[0] != 0);
    let snap = Snapshot {
        available: supported,
        value: if supported { value } else { 0 },
        status: if supported && status_ret == 0 {
            status
        } else {
            0
        },
    };
    AVAILABLE.store(snap.available, Ordering::Relaxed);
    VALUE.store(snap.value, Ordering::Relaxed);
    STATUS.store(snap.status, Ordering::Relaxed);
    if snap.available && (1..=VSR_AUTO).contains(&snap.value) {
        LAST_ON.store(snap.value, Ordering::Relaxed);
    }
    snap
}

/// Enable Chromium hardware acceleration (Chrome/Edge/Brave/Chromium) when
/// the user has it turned off. NVIDIA RTX Video Super Resolution only runs
/// on GPU-decoded/GPU-composited video, so software-rendered browsers never
/// trigger it even with the driver setting enabled. Returns the names of the
/// browsers whose preference was changed. The new preference takes effect
/// after the browser is restarted; the next toggle / poll repairs it again
/// if a running browser overwrites the file on exit.
pub fn fix_browser_acceleration() -> Vec<&'static str> {
    use std::fs;
    use std::path::{Path, PathBuf};

    fn patch_json(path: &Path) -> bool {
        let Ok(raw) = fs::read(path) else {
            return false;
        };
        // Cheap pre-check: skip parsing big files that do not mention the pref.
        if !raw
            .windows(b"\"hardware_acceleration_mode\"".len())
            .any(|w| w == b"\"hardware_acceleration_mode\"")
        {
            return false;
        }
        let Ok(mut root) = serde_json::from_slice::<serde_json::Value>(&raw) else {
            return false;
        };
        let Some(obj) = root.as_object_mut() else {
            return false;
        };
        let mut changed = false;
        if let Some(mode) = obj.get_mut("hardware_acceleration_mode") {
            if let Some(m) = mode.as_object_mut() {
                if m.get("enabled").and_then(|v| v.as_bool()) == Some(false) {
                    m.insert("enabled".into(), serde_json::Value::Bool(true));
                    changed = true;
                }
            } else if mode.as_bool() == Some(false) {
                *mode = serde_json::Value::Bool(true);
                changed = true;
            }
        }
        if obj
            .get("hardware_acceleration_mode_previous")
            .and_then(|v| v.as_bool())
            == Some(false)
        {
            obj.insert(
                "hardware_acceleration_mode_previous".into(),
                serde_json::Value::Bool(true),
            );
            changed = true;
        }
        if !changed {
            return false;
        }
        let Ok(out) = serde_json::to_vec(&root) else {
            return false;
        };
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "prefs.json".into());
        let tmp: PathBuf = path.with_file_name(format!("{file_name}.nsfix.tmp"));
        if fs::write(&tmp, &out).is_ok() {
            if fs::rename(&tmp, path).is_ok() {
                return true;
            }
            let _ = fs::remove_file(&tmp);
        }
        fs::write(path, &out).is_ok()
    }

    let Some(local) = std::env::var_os("LOCALAPPDATA") else {
        return Vec::new();
    };
    let base = PathBuf::from(local);
    let browsers: [(&'static str, PathBuf); 4] = [
        (
            "Chrome",
            base.join("Google").join("Chrome").join("User Data"),
        ),
        (
            "Edge",
            base.join("Microsoft").join("Edge").join("User Data"),
        ),
        (
            "Brave",
            base.join("BraveSoftware")
                .join("Brave-Browser")
                .join("User Data"),
        ),
        ("Chromium", base.join("Chromium").join("User Data")),
    ];
    let mut fixed = Vec::new();
    for (name, dir) in browsers {
        if !dir.is_dir() {
            continue;
        }
        let mut did = false;
        let local_state = dir.join("Local State");
        if local_state.is_file() && patch_json(&local_state) {
            did = true;
        }
        if let Ok(entries) = fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let n = entry.file_name();
                let n = n.to_string_lossy();
                if n == "Default" || n.starts_with("Profile ") {
                    let p = entry.path().join("Preferences");
                    if p.is_file() && patch_json(&p) {
                        did = true;
                    }
                }
            }
        }
        if did {
            fixed.push(name);
        }
    }
    fixed
}

fn poll_locked(s: &mut BackendSlot, now: Instant) {
    if s.backend.is_none() {
        if let Some(t) = s.last_attempt {
            if now.duration_since(t) < Duration::from_secs(5) {
                return;
            }
        }
        s.last_attempt = Some(now);
        s.backend = load_backend();
    }
    let snap = if let Some(b) = s.backend.as_ref() {
        Some(refresh_backend(b))
    } else {
        None
    };
    if let Some(snap) = snap {
        if snap.on() {
            let due = s
                .last_accel_check
                .map_or(true, |t| now.duration_since(t) >= Duration::from_secs(3));
            if due {
                s.last_accel_check = Some(now);
                let _ = fix_browser_acceleration();
            }
        }
    }
}

/// Force a fresh read of the NVIDIA driver setting.
pub fn refresh() {
    let mut s = slot();
    let now = Instant::now();
    s.last_poll = Some(now);
    poll_locked(&mut s, now);
}

/// Periodic update called from the overlay UI loop (about once a second).
pub fn poll_if_due() {
    let mut s = slot();
    let now = Instant::now();
    if let Some(t) = s.last_poll {
        if now.duration_since(t) < Duration::from_millis(750) {
            return;
        }
    }
    s.last_poll = Some(now);
    poll_locked(&mut s, now);
}

pub struct ToggleOutcome {
    pub snapshot: Snapshot,
    /// Chromium browsers whose hardware-acceleration pref was just enabled.
    pub browser_accel_fixed: Vec<&'static str>,
}

/// Toggle the real NVIDIA RTX Video Super Resolution setting:
/// Off -> Auto/last enabled quality, On -> Off.
pub fn toggle() -> Result<ToggleOutcome, String> {
    let mut s = slot();
    let now = Instant::now();
    s.last_poll = Some(now);
    poll_locked(&mut s, now);
    let Some(b) = s.backend.as_ref() else {
        AVAILABLE.store(false, Ordering::Relaxed);
        return Err("RTX Video Super Resolution unavailable (NVIDIA App / nvcpl not found)".into());
    };
    let before = refresh_backend(b);
    if !before.available {
        return Err("RTX Video Super Resolution is not supported on this GPU".into());
    }
    let target = if before.value == VSR_OFF {
        let last = LAST_ON.load(Ordering::Relaxed);
        if (1..=VSR_AUTO).contains(&last) {
            last
        } else {
            VSR_AUTO
        }
    } else {
        LAST_ON.store(before.value, Ordering::Relaxed);
        VSR_OFF
    };
    let mut zero = [0u8; 0x60];
    let mut val = target;
    let r = unsafe {
        (b.set)(
            1,
            zero.as_mut_ptr() as *mut c_void,
            SETTING_VSR_VALUE,
            &mut val as *mut u32 as *mut c_void,
            4,
        )
    };
    let after = refresh_backend(b);
    if r != 0 {
        return Err(format!(
            "RTX Video Super Resolution change failed (code {})",
            r
        ));
    }
    let mut browser_accel_fixed = Vec::new();
    if after.on() {
        browser_accel_fixed = fix_browser_acceleration();
        s.last_accel_check = Some(Instant::now());
    }
    Ok(ToggleOutcome {
        snapshot: after,
        browser_accel_fixed,
    })
}
