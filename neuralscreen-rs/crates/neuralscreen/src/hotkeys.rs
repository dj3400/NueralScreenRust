//! Global hotkeys via RegisterHotKey (same defaults as NeuralScreen v2.7.3):
//! Num1 NR on/off, Num2 menu, Num4/Num6 work scale down/up, Num7 Frame
//! Generation on/off, Ctrl+Alt+Q quit.
//!
//! Like the original, a GetAsyncKeyState polling fallback runs alongside
//! RegisterHotKey so the keys still work when a game grabs the keyboard
//! exclusively. Numpad keys require Num Lock to be ON, exactly as in the
//! original application (with Num Lock off they send arrows/Insert/End).

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, RegisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetMessageW, PeekMessageW, MSG, PM_NOREMOVE, WM_HOTKEY,
};

use crate::engine::EngineCommand;

const VK_NUMPAD1: u32 = 0x61;
const VK_NUMPAD2: u32 = 0x62;
const VK_NUMPAD4: u32 = 0x64;
const VK_NUMPAD6: u32 = 0x66;
const VK_NUMPAD7: u32 = 0x67;
const VK_Q: u32 = 0x51;

const VK_SHIFT: i32 = 0x10;
const VK_CONTROL: i32 = 0x11;
const VK_MENU: i32 = 0x12;

const POLL_COOLDOWN_MS: u64 = 250;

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
    if ctrl != pressed(VK_CONTROL) {
        return false;
    }
    if alt != pressed(VK_MENU) {
        return false;
    }
    if shift != pressed(VK_SHIFT) {
        return false;
    }
    true
}

fn try_fire(
    idx: usize,
    bindings: &[Binding],
    last: &Arc<Mutex<[u64; 6]>>,
    tx: &Sender<EngineCommand>,
) {
    let now = now_ms();
    if let Ok(mut table) = last.lock() {
        let prev = table[idx];
        if prev != u64::MAX && now.saturating_sub(prev) < POLL_COOLDOWN_MS {
            return;
        }
        table[idx] = now;
    }
    let _ = tx.send(bindings[idx].cmd.clone());
}

#[derive(Clone)]
struct Binding {
    id: i32,
    mods: u32,
    vk: u32,
    cmd: EngineCommand,
}

pub fn spawn_hotkeys(tx: Sender<EngineCommand>) {
    let bindings: Arc<Vec<Binding>> = Arc::new(vec![
        Binding { id: 1, mods: MOD_NOREPEAT, vk: VK_NUMPAD1, cmd: EngineCommand::ToggleNr },
        Binding { id: 2, mods: MOD_NOREPEAT, vk: VK_NUMPAD2, cmd: EngineCommand::ToggleMenu },
        Binding { id: 3, mods: MOD_NOREPEAT, vk: VK_NUMPAD6, cmd: EngineCommand::ScaleUp },
        Binding { id: 4, mods: MOD_NOREPEAT, vk: VK_NUMPAD4, cmd: EngineCommand::ScaleDown },
        Binding { id: 5, mods: MOD_NOREPEAT, vk: VK_NUMPAD7, cmd: EngineCommand::ToggleFg },
        Binding {
            id: 6,
            mods: MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
            vk: VK_Q,
            cmd: EngineCommand::Quit,
        },
    ]);
    let live_mask = Arc::new(AtomicU32::new(0));
    let last: Arc<Mutex<[u64; 6]>> = Arc::new(Mutex::new([u64::MAX; 6]));

    // RegisterHotKey + WM_HOTKEY message loop.
    {
        let bindings = Arc::clone(&bindings);
        let live_mask = Arc::clone(&live_mask);
        let last = Arc::clone(&last);
        let tx = tx.clone();
        thread::spawn(move || {
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            // Create the thread message queue before RegisterHotKey.
            unsafe {
                PeekMessageW(&mut msg, std::ptr::null_mut(), WM_HOTKEY, WM_HOTKEY, PM_NOREMOVE);
            }
            for (i, b) in bindings.iter().enumerate() {
                let ok = unsafe { RegisterHotKey(std::ptr::null_mut(), b.id, b.mods, b.vk) };
                if ok != 0 {
                    live_mask.fetch_or(1u32 << i, Ordering::Relaxed);
                }
            }
            loop {
                let r = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
                if r == 0 || r == -1 {
                    break;
                }
                if msg.message == WM_HOTKEY {
                    let id = msg.wParam as i32;
                    if let Some(idx) = bindings.iter().position(|b| b.id == id) {
                        try_fire(idx, &bindings, &last, &tx);
                    }
                }
            }
        });
    }

    // Polling fallback for games that swallow RegisterHotKey messages.
    {
        let bindings = Arc::clone(&bindings);
        let live_mask = Arc::clone(&live_mask);
        let last = Arc::clone(&last);
        let tx = tx.clone();
        thread::spawn(move || {
            let mut was_down = [false; 6];
            loop {
                thread::sleep(Duration::from_millis(15));
                let mask = live_mask.load(Ordering::Relaxed);
                for (i, b) in bindings.iter().enumerate() {
                    let live = (mask & (1u32 << i)) != 0;
                    let down = live && pressed(b.vk as i32);
                    let edge = down && !was_down[i];
                    was_down[i] = down;
                    if edge && mods_match(b.mods) {
                        try_fire(i, &bindings, &last, &tx);
                    }
                }
            }
        });
    }
}
