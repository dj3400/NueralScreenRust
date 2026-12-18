//! Global hotkeys via RegisterHotKey (same defaults as NeuralScreen v2.7.3)
//! plus a GetAsyncKeyState polling fallback for games that grab the keyboard
//! exclusively. Bindings are remappable from the Settings -> Keys page and
//! the master switch releases the keys for other programs.

use std::collections::{BTreeMap, HashSet};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    PeekMessageW, MSG, PM_NOREMOVE, PM_REMOVE, WM_HOTKEY,
};

use crate::engine::EngineCommand;

const VK_SHIFT: i32 = 0x10;
const VK_CONTROL: i32 = 0x11;
const VK_MENU: i32 = 0x12;

const POLL_COOLDOWN_MS: u64 = 250;

/// Commands shown on Settings -> Keys, in display order, with English labels
/// and the original default bindings.
pub const HOTKEY_ROWS: [(&str, &str, &str); 12] = [
    ("toggle", "Neural Rendering on/off", "Num1"),
    ("framegen", "Frame Generation on/off", "Num7"),
    ("lens", "Camera on/off", "Num8"),
    ("settings", "Menu", "Num2"),
    ("screenshot_menu", "Screenshot", "Num3"),
    ("record", "Recording", "Num0"),
    ("window_mode", "One-window mode", "Num5"),
    ("scale_up", "Processing resolution up", "Num6"),
    ("scale_down", "Processing resolution down", "Num4"),
    ("nr_passes_up", "NR passes up", "Numplus"),
    ("nr_passes_down", "NR passes down", "Numminus"),
    ("quit", "Quit", "Ctrl+Alt+Q"),
];

pub fn default_binding(cmd: &str) -> &'static str {
    HOTKEY_ROWS
        .iter()
        .find(|(c, _, _)| *c == cmd)
        .map(|(_, _, d)| *d)
        .unwrap_or("—")
}

fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn pressed(vk: i32) -> bool {
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

fn mods_match(mods: u32) -> bool {
    let ctrl = (mods & MOD_CONTROL) != 0;
    let alt = (mods & MOD_ALT) != 0;
    let shift = (mods & MOD_SHIFT) != 0;
    if ctrl != pressed(VK_CONTROL) || alt != pressed(VK_MENU) || shift != pressed(VK_SHIFT) {
        return false;
    }
    true
}

fn key_name_to_vk(name: &str) -> Option<u32> {
    let n = name.trim().to_uppercase();
    if n.len() == 1 {
        let c = n.as_bytes()[0];
        if c.is_ascii_uppercase() {
            return Some(0x41 + (c - b'A') as u32);
        }
        if c.is_ascii_digit() {
            return Some(0x30 + (c - b'0') as u32);
        }
    }
    if let Some(rest) = n.strip_prefix("NUM") {
        return Some(match rest {
            "0" => 0x60,
            "1" => 0x61,
            "2" => 0x62,
            "3" => 0x63,
            "4" => 0x64,
            "5" => 0x65,
            "6" => 0x66,
            "7" => 0x67,
            "8" => 0x68,
            "9" => 0x69,
            "PLUS" => 0x6B,
            "MINUS" => 0x6D,
            "MUL" => 0x6A,
            "DIV" => 0x6F,
            "DOT" | "DECIMAL" => 0x6E,
            _ => return None,
        });
    }
    if let Some(rest) = n.strip_prefix('F') {
        if let Ok(num) = rest.parse::<u32>() {
            if (1..=24).contains(&num) {
                return Some(0x6F + num);
            }
        }
    }
    Some(match n.as_str() {
        "LEFT" => 0x25,
        "UP" => 0x26,
        "RIGHT" => 0x27,
        "DOWN" => 0x28,
        "HOME" => 0x24,
        "END" => 0x23,
        "PGUP" | "PAGEUP" => 0x21,
        "PGDN" | "PAGEDOWN" => 0x22,
        "INSERT" | "INS" => 0x2D,
        "DELETE" | "DEL" => 0x2E,
        "SPACE" => 0x20,
        "ENTER" | "RETURN" => 0x0D,
        "TAB" => 0x09,
        ";" => 0xBA,
        "=" => 0xBB,
        "," => 0xBC,
        "-" => 0xBD,
        "." => 0xBE,
        "/" => 0xBF,
        "`" => 0xC0,
        "[" => 0xDB,
        "\\" => 0xDC,
        "]" => 0xDD,
        "'" => 0xDE,
        _ => return None,
    })
}

/// Parse a binding like "F10", "Ctrl+Alt+Q", "Num1" -> (mods, vk).
/// Mirrors app/hotkeys.parse_binding: typing keys need Ctrl or Alt, and
/// Shift with a numpad digit/dot is rejected.
pub fn parse_binding(text: &str) -> Option<(u32, u32)> {
    let stripped = text.trim();
    if stripped.is_empty() || stripped.starts_with('+') || stripped.ends_with('+') {
        return None;
    }
    let parts: Vec<String> = stripped
        .split('+')
        .map(|p| p.trim().to_uppercase())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return None;
    }
    let mut mods = 0u32;
    for p in &parts[..parts.len() - 1] {
        match p.as_str() {
            "CTRL" | "CONTROL" => mods |= MOD_CONTROL,
            "ALT" => mods |= MOD_ALT,
            "SHIFT" => mods |= MOD_SHIFT,
            _ => return None,
        }
    }
    let vk = key_name_to_vk(parts.last().unwrap())?;
    let is_fkey = (0x70..=0x87).contains(&vk);
    let is_numpad = (0x60..=0x6F).contains(&vk);
    if mods & (MOD_CONTROL | MOD_ALT) == 0 && !is_fkey && !is_numpad {
        return None;
    }
    if mods & MOD_SHIFT != 0 && (0x60..=0x69).contains(&vk) || (mods & MOD_SHIFT != 0 && vk == 0x6E) {
        return None;
    }
    Some((mods | MOD_NOREPEAT, vk))
}

fn is_unbind_word(s: &str) -> bool {
    matches!(
        s.trim().to_lowercase().as_str(),
        "none" | "off" | "no" | "disabled" | "unbound"
    )
}

#[derive(Clone)]
struct Binding {
    id: i32,
    mods: u32,
    vk: u32,
    cmd: EngineCommand,
}

fn make_cmd(cmd: &str) -> EngineCommand {
    match cmd {
        "toggle" => EngineCommand::ToggleNr,
        "framegen" => EngineCommand::ToggleFg,
        "lens" => EngineCommand::ToggleLens,
        "settings" => EngineCommand::ToggleMenu,
        "screenshot_menu" => EngineCommand::Screenshot,
        "record" => EngineCommand::Record,
        "window_mode" => EngineCommand::WindowMode,
        "scale_up" => EngineCommand::ScaleUp,
        "scale_down" => EngineCommand::ScaleDown,
        "nr_passes_up" => EngineCommand::NrPassesUp,
        "nr_passes_down" => EngineCommand::NrPassesDown,
        "quit" => EngineCommand::Quit,
        _ => EngineCommand::Quit,
    }
}

fn build_bindings(overrides: &BTreeMap<String, String>) -> Vec<Binding> {
    let mut out = Vec::new();
    let mut skipped: HashSet<&str> = HashSet::new();
    for (idx, (cmd, _label, default)) in HOTKEY_ROWS.iter().enumerate() {
        let mut text: Option<String> = Some((*default).to_string());
        if let Some(over) = overrides.get(*cmd) {
            if is_unbind_word(over) {
                text = None;
            } else if !over.trim().is_empty() {
                if parse_binding(over).is_some() {
                    text = Some(over.clone());
                } else {
                    skipped.insert(cmd);
                }
            }
        }
        let Some(text) = text else { continue };
        let Some((mods, vk)) = parse_binding(&text) else {
            continue;
        };
        out.push(Binding {
            id: idx as i32 + 1,
            mods,
            vk,
            cmd: make_cmd(cmd),
        });
    }
    out
}

struct Shared {
    bindings: Vec<Binding>,
    enabled: bool,
    rev: u64,
}

fn shared() -> &'static Mutex<Shared> {
    static SHARED: OnceLock<Mutex<Shared>> = OnceLock::new();
    SHARED.get_or_init(|| {
        Mutex::new(Shared {
            bindings: build_bindings(&BTreeMap::new()),
            enabled: true,
            rev: 0,
        })
    })
}

/// Apply the user's hotkey remapping and master switch.
pub fn update_bindings(overrides: &BTreeMap<String, String>, enabled: bool) {
    if let Ok(mut s) = shared().lock() {
        s.bindings = build_bindings(overrides);
        s.enabled = enabled;
        s.rev = s.rev.wrapping_add(1);
    }
}

fn try_fire(idx: usize, last: &Arc<Mutex<[u64; 16]>>, tx: &Sender<EngineCommand>, cmd: &EngineCommand) {
    let now = now_ms();
    if let Ok(mut table) = last.lock() {
        let prev = table[idx];
        if prev != u64::MAX && now.saturating_sub(prev) < POLL_COOLDOWN_MS {
            return;
        }
        table[idx] = now;
    }
    let _ = tx.send(cmd.clone());
}

pub fn spawn_hotkeys(tx: Sender<EngineCommand>) {
    let (_ctl_tx, _ctl_rx): (Sender<u8>, Receiver<u8>) = mpsc::channel();
    let last: Arc<Mutex<[u64; 16]>> = Arc::new(Mutex::new([u64::MAX; 16]));
    thread::spawn(move || {
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        unsafe {
            PeekMessageW(&mut msg, std::ptr::null_mut(), WM_HOTKEY, WM_HOTKEY, PM_NOREMOVE);
        }
        let mut seen_rev = u64::MAX;
        let mut registered: HashSet<i32> = HashSet::new();
        let mut ids: Vec<i32> = Vec::new();
        let mut was_down = [false; 16];
        loop {
            thread::sleep(Duration::from_millis(10));
            let (enabled, rev, bindings) = {
                let s = match shared().lock() {
                    Ok(s) => s,
                    Err(_) => continue,
                };
                (s.enabled, s.rev, s.bindings.clone())
            };
            if rev != seen_rev {
                seen_rev = rev;
                for id in registered.drain() {
                    unsafe {
                        let _ = UnregisterHotKey(std::ptr::null_mut(), id);
                    }
                }
                ids.clear();
                if enabled {
                    for b in &bindings {
                        let ok = unsafe {
                            RegisterHotKey(std::ptr::null_mut(), b.id, b.mods, b.vk)
                        };
                        if ok != 0 {
                            registered.insert(b.id);
                        }
                        ids.push(b.id);
                    }
                }
            }
            if !enabled {
                // Drain queued WM_HOTKEY messages and keep polling state clear.
                unsafe {
                    while PeekMessageW(&mut msg, std::ptr::null_mut(), WM_HOTKEY, WM_HOTKEY, PM_REMOVE)
                        != 0
                    {}
                }
                for c in was_down.iter_mut() {
                    *c = false;
                }
                continue;
            }
            // Registered WM_HOTKEY messages.
            loop {
                let got = unsafe {
                    PeekMessageW(&mut msg, std::ptr::null_mut(), WM_HOTKEY, WM_HOTKEY, PM_REMOVE)
                };
                if got == 0 {
                    break;
                }
                let id = msg.wParam as i32;
                if let Some((idx, b)) = bindings
                    .iter()
                    .enumerate()
                    .find(|(_, b)| b.id == id)
                {
                    try_fire(idx, &last, &tx, &b.cmd);
                }
            }
            // Polling fallback: works even when RegisterHotKey failed because
            // a game grabbed the keyboard.
            for (idx, b) in bindings.iter().enumerate() {
                if idx >= 16 {
                    break;
                }
                let down = pressed(b.vk as i32);
                let edge = down && !was_down[idx];
                was_down[idx] = down;
                if edge && mods_match(b.mods) {
                    try_fire(idx, &last, &tx, &b.cmd);
                }
            }
        }
    });
}
