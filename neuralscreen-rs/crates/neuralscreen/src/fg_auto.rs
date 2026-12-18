//! Frame Generation "matched to the display": chooses the FG multiplier from
//! the live source rate and the monitor refresh rate, ported from
//! app/fg_auto.py of NeuralScreen v2.7.3.
#![allow(dead_code)]

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Gdi::{
    EnumDisplaySettingsW, GetMonitorInfoW, MonitorFromWindow, DEVMODEW, MONITORINFOEXW,
    MONITOR_DEFAULTTONEAREST, ENUM_CURRENT_SETTINGS,
};

pub const FIT_MARGIN: f32 = 1.03;
pub const HOLD_S: f32 = 2.0;
pub const FIRST_HOLD_S: f32 = 4.0;
pub const KEEP_MARGIN: f32 = 1.10;
pub const MIN_SOURCE_FPS: f32 = 5.0;
pub const MIN_MULT: u32 = 2;
pub const MAX_MULT: u32 = 6;

/// Largest multiplier in [2, ceiling] whose generated rate fits the refresh.
pub fn best_multiplier(source_fps: f32, refresh_hz: f32, ceiling: u32) -> u32 {
    let ceiling = ceiling.clamp(MIN_MULT, MAX_MULT);
    if !(source_fps > 0.0) || !(refresh_hz > 0.0) {
        return ceiling;
    }
    let mut best = MIN_MULT;
    for step in MIN_MULT..=ceiling {
        if source_fps * step as f32 <= refresh_hz * FIT_MARGIN {
            best = step;
        }
    }
    best
}

/// The chooser from app/fg_auto.py: a candidate has to hold for a while
/// before it is adopted, and the current multiplier is kept if it is still
/// close enough to the refresh rate (so a 40 fps source on 60 Hz does not
/// flap between x2 and x3).
#[derive(Default)]
pub struct Chooser {
    current: Option<u32>,
    pending: Option<u32>,
    since: f32,
}

impl Chooser {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn reset(&mut self) {
        self.current = None;
        self.pending = None;
        self.since = 0.0;
    }
    pub fn current(&self) -> Option<u32> {
        self.current
    }
    pub fn update(&mut self, now_secs: f32, source_fps: f32, refresh_hz: f32, ceiling: u32) -> u32 {
        let ceiling = ceiling.max(MIN_MULT).min(MAX_MULT);
        if let Some(cur) = self.current {
            if cur > ceiling {
                // Lowering the ceiling is an instruction, not a reading.
                self.current = Some(ceiling);
                self.pending = None;
                return ceiling;
            }
        }
        if !(source_fps >= MIN_SOURCE_FPS) {
            self.pending = None;
            return self.current.unwrap_or(MIN_MULT);
        }
        let mut want = best_multiplier(source_fps, refresh_hz, ceiling);
        if let Some(cur) = self.current {
            if want < cur && source_fps * cur as f32 <= refresh_hz * KEEP_MARGIN {
                want = cur;
            }
        }
        if Some(want) == self.current {
            self.pending = None;
        } else if self.pending != Some(want) {
            self.pending = Some(want);
            self.since = now_secs;
        } else {
            let hold = if self.current.is_some() { HOLD_S } else { FIRST_HOLD_S };
            if now_secs - self.since >= hold {
                self.current = Some(want);
                self.pending = None;
            }
        }
        self.current.unwrap_or(MIN_MULT)
    }
}

/// Port of app/fg_auto.py refresh_hz: the refresh rate of the monitor the
/// window (the HUD) is on, 0 when Windows does not report one.
pub fn refresh_hz(hwnd: Option<HWND>) -> f32 {
    unsafe {
        let mut info: MONITORINFOEXW = std::mem::zeroed();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        let hmon = match hwnd {
            Some(h) if !h.is_null() => MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST),
            _ => MonitorFromWindow(std::ptr::null_mut(), MONITOR_DEFAULTTONEAREST),
        };
        let device = if !hmon.is_null()
            && GetMonitorInfoW(hmon, &mut info as *mut MONITORINFOEXW as *mut _) != 0
        {
            info.szDevice.as_ptr()
        } else {
            std::ptr::null()
        };
        let mut dm: DEVMODEW = std::mem::zeroed();
        dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        if EnumDisplaySettingsW(device, ENUM_CURRENT_SETTINGS, &mut dm) != 0
            && dm.dmDisplayFrequency > 1
        {
            dm.dmDisplayFrequency as f32
        } else {
            0.0
        }
    }
}

/// Source rate from timestamps of frames that carried OUT_STATUS_FRESH,
/// mirroring WorkerReader.source_rate(window=4.0).
pub fn source_rate(fresh_times: &std::collections::VecDeque<std::time::Instant>, now: std::time::Instant, window_s: f32) -> f32 {
    let window = std::time::Duration::from_secs_f32(window_s);
    let mut recent: Vec<std::time::Instant> = fresh_times
        .iter()
        .copied()
        .filter(|t| now.saturating_duration_since(*t) <= window)
        .collect();
    recent.sort();
    if recent.len() < 3 {
        return 0.0;
    }
    let span = recent[recent.len() - 1].saturating_duration_since(recent[0]).as_secs_f32();
    if span < 0.75 * window_s || span <= 0.0 {
        return 0.0;
    }
    (recent.len() - 1) as f32 / span
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_step_that_fits() {
        assert_eq!(best_multiplier(30.0, 60.0, 6), 2);
        assert_eq!(best_multiplier(20.0, 60.0, 6), 3);
        assert_eq!(best_multiplier(15.0, 60.0, 6), 4);
        assert_eq!(best_multiplier(10.0, 60.0, 6), 6);
        assert_eq!(best_multiplier(60.0, 60.0, 6), 2);
        assert_eq!(best_multiplier(30.0, 144.0, 6), 4);
        assert_eq!(best_multiplier(30.0, 60.0, 2), 2);
    }

    #[test]
    fn holds_before_changing() {
        let mut c = Chooser::new();
        assert_eq!(c.update(0.0, 20.0, 60.0, 6), 2);
        assert_eq!(c.update(3.9, 20.0, 60.0, 6), 2);
        assert_eq!(c.update(4.0, 20.0, 60.0, 6), 3);
        // 20 fps x3 = 60 > 66? no, fits keep margin -> keep x3 for 30 fps.
        assert_eq!(c.update(5.0, 30.0, 60.0, 6), 3);
        // Lowering the ceiling is immediate.
        assert_eq!(c.update(5.1, 20.0, 60.0, 2), 2);
    }

    #[test]
    fn still_source_keeps_current() {
        let mut c = Chooser::new();
        assert_eq!(c.update(0.0, 20.0, 60.0, 6), 2);
        assert_eq!(c.update(4.0, 20.0, 60.0, 6), 3);
        assert_eq!(c.update(5.0, 1.0, 60.0, 6), 3);
        assert_eq!(c.update(6.0, 0.0, 60.0, 6), 3);
    }
}
