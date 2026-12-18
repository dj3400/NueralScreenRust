//! config.json compatibility layer: reads and rewrites the same keys the
//! Python NeuralScreen uses, preserving unknown fields and formatting.
#![allow(dead_code)]

use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::protocol::VideoParams;

pub struct Profile {
    pub name: &'static str,
    pub style: u32,
    pub auto_mask: u32,
    pub intensity: f32,
    pub local_tone: f32,
    pub local_structure: f32,
    pub skin_structure: f32,
}

pub const PROFILES: [Profile; 4] = [
    Profile {
        name: "Faithful",
        style: 0,
        auto_mask: 1,
        intensity: 0.70,
        local_tone: 0.25,
        local_structure: 0.75,
        skin_structure: -1.0,
    },
    Profile {
        name: "Natural",
        style: 1,
        auto_mask: 1,
        intensity: 1.00,
        local_tone: 0.50,
        local_structure: 1.00,
        skin_structure: -1.0,
    },
    Profile {
        name: "Strong / Cinematic",
        style: 2,
        auto_mask: 1,
        intensity: 1.00,
        local_tone: 0.90,
        local_structure: 1.50,
        skin_structure: 1.0,
    },
    Profile {
        name: "Extreme / Overdrive",
        style: 2,
        auto_mask: 1,
        intensity: 1.00,
        local_tone: 1.50,
        local_structure: 1.50,
        skin_structure: 1.5,
    },
];

#[derive(Clone, Debug, Default)]
pub struct Preset {
    pub style: u32,
    pub auto_mask: u32,
    pub intensity: f32,
    pub local_tone: f32,
    pub local_structure: f32,
    pub skin_structure: f32,
    pub lens_saturation: f32,
    pub lens_exposure: f32,
    pub lens_contrast: f32,
    pub lens_warmth: f32,
    pub lens_tint: f32,
}

#[derive(Clone, Debug)]
pub struct PassParams {
    pub style: u32,
    pub auto_mask: u32,
    pub intensity: f32,
    pub local_tone: f32,
    pub local_structure: f32,
    pub skin_structure: f32,
}

#[derive(Clone, Debug)]
pub struct Settings {
    pub nr_on: bool,
    pub frame_generation: bool,
    pub frame_multiplier: u32,
    pub fg_lite: bool,
    pub nr_passes: u32,
    pub nr_small: bool,
    pub reflex2: bool,
    pub nr_direct: bool,
    pub nr_preset: String,

    pub profile: String,
    pub style: u32,
    pub auto_mask: u32,
    pub intensity: f32,
    pub local_tone: f32,
    pub local_structure: f32,
    pub skin_structure: f32,

    pub work_scale: f32,
    pub work_w: u32,
    pub work_h: u32,
    pub full_w: u32,
    pub full_h: u32,
    pub flow_w: u32,
    pub flow_h: u32,

    pub warmup: u32,
    pub frame_limit_mode: String,
    pub frame_limit_custom: u32,

    pub motion_on_gpu: bool,
    pub capture_in_worker: bool,
    pub worker_present: bool,
    pub open_menu_on_start: bool,
    pub fg_ui_protect: bool,
    pub fg_match_display: bool,
    pub nr_residual: bool,
    pub motion_backend: String,
    pub hotkeys_enabled: bool,

    // Interface / menu layout (original NeuralScreen config keys).
    pub theme: String,
    pub lang: String,
    pub fps_overlay: String,
    pub menu_scale: f32,
    pub menu_scale_auto: bool,
    pub menu_folds: Vec<String>,
    pub menu_mini: bool,
    pub menu_offset: [i32; 2],
    pub menu_bar_offset: [i32; 2],
    pub menu_height: Option<i32>,

    // Camera + colour grading (LENS command).
    pub lens: bool,
    pub lens_bend: bool,
    pub lens_fov: f32,
    pub lens_noise: f32,
    pub lens_vignette: f32,
    pub lens_aberration: f32,
    pub lens_sensor: f32,
    pub lens_soft: f32,
    pub lens_saturation: f32,
    pub lens_exposure: f32,
    pub lens_contrast: f32,
    pub lens_warmth: f32,
    pub lens_tint: f32,
    pub split: f32,

    pub presets: BTreeMap<String, Preset>,
    pub nr_pass_params: Option<PassParams>,

    // Settings page: Capture tab.
    pub monitor: u32,
    pub gpu: u32,
    pub fullscreen: bool,
    pub hdr: bool,
    pub window_follow: bool,
    pub pixels_in_shm: bool,
    pub screenshot_mode: String,
    pub screenshot_format: String,
    pub screenshot_dir: String,
    // Settings page: Media tab.
    pub recording_dir: String,
    pub record_audio: bool,
    pub record_codec: String,
    pub rec_indicator: bool,
    pub gpu_record: bool,
    pub spout: bool,
    pub convert_dest: String,
    pub convert_dir: String,
    pub convert_codec: String,
    pub convert_quality: String,
    pub convert_image_format: String,
    pub convert_audio: bool,
    pub dim_on_rebuild: bool,
    // Settings page: Program tab.
    pub notifications: String,
    pub process_priority: String,
    pub tray_on_minimise: bool,
    pub tray_on_close: bool,
    pub keep_speed_when_hidden: bool,
    pub autostart: bool,
    pub residual_strength: Option<f32>,
    // Settings page: Keys tab (command -> binding text).
    pub hotkeys: BTreeMap<String, String>,
}

impl Settings {
    pub fn video_params(&self) -> VideoParams {
        VideoParams {
            style: self.style,
            auto_mask: self.auto_mask,
            intensity: self.intensity,
            local_tone: self.local_tone,
            local_structure: self.local_structure,
            skin_structure: self.skin_structure,
        }
    }

    pub fn recompute_work(&mut self) {
        let scale = self.work_scale.clamp(0.1, 1.0);
        let mut w = ((self.full_w as f32 * scale).round() as u32).max(64);
        let mut h = ((self.full_h as f32 * scale).round() as u32).max(64);
        // The bundled worker caps feature 18 at 2560x1440.
        w = w.min(2560);
        h = h.min(1440);
        self.work_w = w;
        self.work_h = h;
        let (fw, fh) = flow_size(w, h);
        self.flow_w = fw;
        self.flow_h = fh;
    }

    pub fn apply_profile(&mut self, idx: usize) {
        let p = &PROFILES[idx.min(PROFILES.len() - 1)];
        self.profile = p.name.to_string();
        self.style = p.style;
        self.auto_mask = p.auto_mask;
        self.intensity = p.intensity;
        self.local_tone = p.local_tone;
        self.local_structure = p.local_structure;
        self.skin_structure = p.skin_structure;
    }

    pub fn profile_index(&self) -> usize {
        PROFILES
            .iter()
            .position(|p| p.name == self.profile)
            .unwrap_or(1)
    }

    pub fn profile_names(&self) -> Vec<String> {
        let mut v: Vec<String> = PROFILES.iter().map(|p| p.name.to_string()).collect();
        for k in self.presets.keys() {
            v.push(k.clone());
        }
        v
    }

    pub fn is_builtin_profile(&self, name: &str) -> bool {
        PROFILES.iter().any(|p| p.name == name)
    }

    pub fn profile_defaults(&self, name: &str) -> Option<Preset> {
        if let Some(p) = PROFILES.iter().find(|p| p.name == name) {
            return Some(Preset {
                style: p.style,
                auto_mask: p.auto_mask,
                intensity: p.intensity,
                local_tone: p.local_tone,
                local_structure: p.local_structure,
                skin_structure: p.skin_structure,
                ..Default::default()
            });
        }
        self.presets.get(name).cloned()
    }

    pub fn apply_profile_name(&mut self, name: &str) {
        let Some(p) = self.profile_defaults(name) else {
            return;
        };
        self.profile = name.to_string();
        self.style = p.style;
        self.auto_mask = p.auto_mask;
        self.intensity = p.intensity;
        self.local_tone = p.local_tone;
        self.local_structure = p.local_structure;
        self.skin_structure = p.skin_structure;
        if !self.is_builtin_profile(name) {
            self.lens_saturation = p.lens_saturation;
            self.lens_exposure = p.lens_exposure;
            self.lens_contrast = p.lens_contrast;
            self.lens_warmth = p.lens_warmth;
            self.lens_tint = p.lens_tint;
        }
    }

    pub fn profile_modified(&self) -> bool {
        let Some(d) = self.profile_defaults(&self.profile) else {
            return false;
        };
        (self.intensity - d.intensity).abs() > 0.005
            || (self.local_tone - d.local_tone).abs() > 0.005
            || (self.local_structure - d.local_structure).abs() > 0.005
            || (self.skin_structure - d.skin_structure).abs() > 0.005
    }

    pub fn work_scale_cap(&self) -> f32 {
        let raw = 1.0f32
            .min(2560.0 / self.full_w.max(1) as f32)
            .min(1440.0 / self.full_h.max(1) as f32);
        (raw.max(0.35) / 0.05).floor() * 0.05
    }

    pub fn work_size_text(&self) -> String {
        if self.work_w > 0 && self.work_h > 0 {
            format!("{}x{}", self.work_w, self.work_h)
        } else {
            String::new()
        }
    }

    pub fn interval_ms(&self) -> f32 {
        match self.frame_limit_mode.as_str() {
            "30" => 1000.0 / 30.0,
            "60" => 1000.0 / 60.0,
            "custom" => 1000.0 / self.frame_limit_custom.clamp(15, 240) as f32,
            _ => 0.0,
        }
    }
}

/// Mirrors app/guides.py flow_size: min(1, 320/width), even-rounded.
pub fn flow_size(width: u32, height: u32) -> (u32, u32) {
    let scale = (320.0f32 / width.max(1) as f32).min(1.0);
    let fw = (((width as f32 * scale) / 2.0).round() as u32 * 2).max(64);
    let fh = (((height as f32 * scale) / 2.0).round() as u32 * 2).max(64);
    (fw, fh)
}

pub fn primary_screen_size() -> (u32, u32) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    unsafe {
        let w = GetSystemMetrics(SM_CXSCREEN) as u32;
        let h = GetSystemMetrics(SM_CYSCREEN) as u32;
        if w > 0 && h > 0 {
            (w, h)
        } else {
            (1920, 1080)
        }
    }
}

pub struct ConfigFile {
    pub path: PathBuf,
    pub root: Value,
}

impl ConfigFile {
    pub fn load(path: &Path) -> Self {
        let root = fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .filter(|v| v.is_object())
            .unwrap_or_else(|| Value::Object(Map::new()));
        ConfigFile {
            path: path.to_path_buf(),
            root,
        }
    }

    fn get(&self, key: &str) -> Option<&Value> {
        self.root.as_object().and_then(|o| o.get(key))
    }
    fn get_bool(&self, key: &str, default: bool) -> bool {
        self.get(key).and_then(|v| v.as_bool()).unwrap_or(default)
    }
    fn get_u32(&self, key: &str, default: u32) -> u32 {
        match self.get(key) {
            Some(Value::Number(n)) => n
                .as_u64()
                .map(|x| x as u32)
                .or_else(|| n.as_f64().map(|f| f as u32))
                .unwrap_or(default),
            Some(Value::String(s)) => s.parse().unwrap_or(default),
            _ => default,
        }
    }
    fn get_u32_fallback(&self, key: &str, fallback: u32) -> u32 {
        self.get(key)
            .and_then(|v| v.as_u64().map(|x| x as u32).or_else(|| v.as_f64().map(|f| f as u32)))
            .unwrap_or(fallback)
    }
    fn get_f32(&self, key: &str, default: f32) -> f32 {
        self.get(key).and_then(|v| v.as_f64()).map(|x| x as f32).unwrap_or(default)
    }
    fn get_str(&self, key: &str, default: &str) -> String {
        self.get(key)
            .and_then(|v| v.as_str())
            .unwrap_or(default)
            .to_string()
    }

    fn get_i32(&self, key: &str, default: i32) -> i32 {
        self.get(key)
            .and_then(|v| v.as_i64().map(|x| x as i32).or_else(|| v.as_f64().map(|f| f as i32)))
            .unwrap_or(default)
    }
    fn get_pair(&self, key: &str, default: [i32; 2]) -> [i32; 2] {
        match self.get(key).and_then(|v| v.as_array()) {
            Some(a) if a.len() >= 2 => [
                a[0].as_i64().unwrap_or(default[0] as i64) as i32,
                a[1].as_i64().unwrap_or(default[1] as i64) as i32,
            ],
            _ => default,
        }
    }
    fn get_folds(&self) -> Vec<String> {
        self.get("menu_folds")
            .and_then(|v| v.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default()
    }
    fn get_presets(&self) -> BTreeMap<String, Preset> {
        let mut out = BTreeMap::new();
        if let Some(obj) = self.get("presets").and_then(|v| v.as_object()) {
            for (name, v) in obj {
                let f = |k: &str, d: f32| v.get(k).and_then(|x| x.as_f64()).map(|x| x as f32).unwrap_or(d);
                let u = |k: &str, d: u32| v.get(k).and_then(|x| x.as_u64()).map(|x| x as u32).unwrap_or(d);
                out.insert(
                    name.clone(),
                    Preset {
                        style: u("style", 1),
                        auto_mask: u("auto_mask", 1),
                        intensity: f("intensity", 1.0),
                        local_tone: f("local_tone", 0.5),
                        local_structure: f("local_structure", 1.0),
                        skin_structure: f("skin_structure", -1.0),
                        lens_saturation: f("lens_saturation", 0.0),
                        lens_exposure: f("lens_exposure", 0.0),
                        lens_contrast: f("lens_contrast", 0.0),
                        lens_warmth: f("lens_warmth", 0.0),
                        lens_tint: f("lens_tint", 0.0),
                    },
                );
            }
        }
        out
    }

    fn get_hotkeys(&self) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        if let Some(obj) = self.get("hotkeys").and_then(|v| v.as_object()) {
            for (k, v) in obj {
                if let Some(s) = v.as_str() {
                    out.insert(k.clone(), s.to_string());
                }
            }
        }
        out
    }

    pub fn settings(&self) -> Settings {
        let (sw, sh) = primary_screen_size();
        let cfg_w = self.get_u32_fallback("width", 0);
        let cfg_h = self.get_u32_fallback("height", 0);
        let full_w = if cfg_w >= 64 { cfg_w } else { sw };
        let full_h = if cfg_h >= 64 { cfg_h } else { sh };
        let profile_name = self.get_str("profile", "Natural");
        let mut s = Settings {
            nr_on: self.get_bool("nr_on", true),
            frame_generation: self.get_bool("frame_generation", false),
            frame_multiplier: self.get_u32_fallback("frame_multiplier", 2).clamp(2, 6),
            fg_lite: self.get_bool("fg_lite", false),
            nr_passes: self.get_u32_fallback("nr_passes", 1).clamp(1, 4),
            nr_small: self.get_bool("nr_small", true),
            reflex2: self.get_bool("reflex2", false),
            nr_direct: self.get_bool("nr_direct", false),
            nr_preset: self.get_str("nr_preset", "default"),
            profile: profile_name.clone(),
            style: self.get_u32_fallback("style", 1),
            auto_mask: self.get_u32_fallback("auto_mask", 1),
            intensity: self.get_f32("intensity", 1.0),
            local_tone: self.get_f32("local_tone", 0.5),
            local_structure: self.get_f32("local_structure", 1.0),
            skin_structure: self.get_f32("skin_structure", -1.0),
            work_scale: self.get_f32("work_scale", 0.65),
            work_w: 0,
            work_h: 0,
            full_w,
            full_h,
            flow_w: 320,
            flow_h: 180,
            warmup: self.get_u32_fallback("warmup", 120),
            frame_limit_mode: self.get_str("frame_limit_mode", "unlimited"),
            frame_limit_custom: self.get_u32_fallback("frame_limit_custom", 90),
            motion_on_gpu: self.get_bool("motion_on_gpu", true),
            capture_in_worker: self.get_bool("capture_in_worker", true),
            worker_present: self.get_bool("worker_present", true),
            open_menu_on_start: self.get_bool("open_menu_on_start", true),
            fg_ui_protect: self.get_bool("fg_ui_protect", false),
            fg_match_display: self.get_bool("fg_match_display", false),
            nr_residual: self.get_bool("nr_direct", false) == false,
            motion_backend: self.get_str("motion_backend", "nvofa"),
            hotkeys_enabled: self.get_bool("hotkeys_enabled", true),
            theme: self.get_str("theme", "light"),
            lang: self.get_str("lang", "en"),
            fps_overlay: self.get_str("fps_overlay", "off"),
            menu_scale: self.get_f32("menu_scale", 1.0).clamp(0.6, 2.0),
            menu_scale_auto: self.get_bool("menu_scale_auto", true),
            menu_folds: self.get_folds(),
            menu_mini: self.get_bool("menu_mini", false),
            menu_offset: self.get_pair("menu_offset", [0, 0]),
            menu_bar_offset: self.get_pair("menu_bar_offset", [0, 0]),
            menu_height: self
                .get("menu_height")
                .and_then(|v| v.as_i64())
                .filter(|v| *v > 0)
                .map(|v| v as i32),
            lens: self.get_bool("lens", false),
            lens_bend: self.get_bool("lens_bend", true),
            lens_fov: self.get_f32("lens_fov", 110.0).clamp(60.0, 170.0),
            lens_noise: self.get_f32("lens_noise", 0.3).clamp(0.0, 1.0),
            lens_vignette: self.get_f32("lens_vignette", 0.0).clamp(0.0, 1.0),
            lens_aberration: self.get_f32("lens_aberration", 0.0).clamp(0.0, 1.0),
            lens_sensor: self.get_f32("lens_sensor", 0.0).clamp(0.0, 1.0),
            lens_soft: self.get_f32("lens_soft", 0.0).clamp(0.0, 1.0),
            lens_saturation: self.get_f32("lens_saturation", 0.0).clamp(-1.0, 1.0),
            lens_exposure: self.get_f32("lens_exposure", 0.0).clamp(-1.0, 1.0),
            lens_contrast: self.get_f32("lens_contrast", 0.0).clamp(-1.0, 1.0),
            lens_warmth: self.get_f32("lens_warmth", 0.0).clamp(-1.0, 1.0),
            lens_tint: self.get_f32("lens_tint", 0.0).clamp(-1.0, 1.0),
            split: self.get_f32("split", 0.0).clamp(0.0, 1.0),
            presets: self.get_presets(),
            nr_pass_params: self
                .get("nr_pass_params")
                .and_then(|v| v.as_object())
                .map(|o| {
                    let f = |k: &str, d: f32| {
                        o.get(k)
                            .and_then(|x| x.as_f64())
                            .map(|x| x as f32)
                            .unwrap_or(d)
                    };
                    let u = |k: &str, d: u32| {
                        o.get(k)
                            .and_then(|x| x.as_u64())
                            .map(|x| x as u32)
                            .unwrap_or(d)
                    };
                    PassParams {
                        style: u("style", 1).min(2),
                        auto_mask: u("auto_mask", 1),
                        intensity: f("intensity", 1.0).clamp(0.0, 1.0),
                        local_tone: f("local_tone", 0.0).clamp(0.0, 2.0),
                        local_structure: f("local_structure", 1.0).clamp(0.0, 2.0),
                        skin_structure: f("skin_structure", -1.0).clamp(-1.0, 2.5),
                    }
                }),
            monitor: self.get_u32_fallback("monitor", 0),
            gpu: self.get_u32_fallback("gpu", 0),
            fullscreen: self.get_bool("fullscreen", true),
            hdr: self.get_bool("hdr", false),
            window_follow: self.get_bool("window_follow", false),
            pixels_in_shm: self.get_bool("pixels_in_shm", true),
            screenshot_mode: self.get_str("screenshot_mode", "ask"),
            screenshot_format: self.get_str("screenshot_format", "png"),
            screenshot_dir: self.get_str("screenshot_dir", ""),
            recording_dir: self.get_str("recording_dir", ""),
            record_audio: self.get_bool("record_audio", true),
            record_codec: self.get_str("record_codec", "auto"),
            rec_indicator: self.get_bool("rec_indicator", true),
            gpu_record: self.get_bool("gpu_record", true),
            spout: self.get_bool("spout", false),
            convert_dest: self.get_str("convert_dest", "source"),
            convert_dir: self.get_str("convert_dir", ""),
            convert_codec: self.get_str("convert_codec", "auto"),
            convert_quality: self.get_str("convert_quality", "high"),
            convert_image_format: self.get_str("convert_image_format", "keep"),
            convert_audio: self.get_bool("convert_audio", true),
            dim_on_rebuild: self.get_bool("dim_on_rebuild", true),
            notifications: self.get_str("notifications", "all"),
            process_priority: self.get_str("process_priority", "normal"),
            tray_on_minimise: self.get_bool("tray_on_minimise", false),
            tray_on_close: self.get_bool("tray_on_close", false),
            keep_speed_when_hidden: self.get_bool("keep_speed_when_hidden", true),
            autostart: crate::winutil::is_autostart(),
            residual_strength: self.get("residual_strength").and_then(|v| v.as_f64()).map(|v| v as f32),
            hotkeys: self.get_hotkeys(),
        };
        // Ensure slider values are inside the documented ranges.
        s.intensity = s.intensity.clamp(0.0, 1.0);
        s.local_tone = s.local_tone.clamp(0.0, 2.0);
        s.local_structure = s.local_structure.clamp(0.0, 2.0);
        s.skin_structure = s.skin_structure.clamp(-1.0, 2.5);
        s.work_scale = s.work_scale.clamp(0.1, 1.0);
        if !matches!(s.screenshot_mode.as_str(), "ask" | "auto") {
            s.screenshot_mode = "ask".into();
        }
        if !matches!(s.screenshot_format.as_str(), "png" | "jpg") {
            s.screenshot_format = "png".into();
        }
        if !matches!(s.record_codec.as_str(), "auto" | "av1" | "hevc" | "h264") {
            s.record_codec = "auto".into();
        }
        if !matches!(s.motion_backend.as_str(), "nvofa" | "cpu") {
            s.motion_backend = "nvofa".into();
        }
        if !matches!(s.notifications.as_str(), "all" | "errors" | "none") {
            s.notifications = "all".into();
        }
        if !matches!(s.process_priority.as_str(), "normal" | "above_normal" | "high") {
            s.process_priority = "normal".into();
        }
        if !matches!(s.theme.as_str(), "light" | "dark" | "contrast") {
            s.theme = "light".into();
        }
        if !matches!(s.convert_dest.as_str(), "source" | "folder") {
            s.convert_dest = "source".into();
        }
        if !matches!(s.convert_codec.as_str(), "auto" | "av1" | "hevc" | "h264") {
            s.convert_codec = "auto".into();
        }
        if !matches!(s.convert_quality.as_str(), "high" | "balanced" | "small") {
            s.convert_quality = "high".into();
        }
        if !matches!(s.convert_image_format.as_str(), "keep" | "png" | "jpg") {
            s.convert_image_format = "keep".into();
        }
        s.recompute_work();
        s
    }

    pub fn store_settings(&mut self, s: &Settings) {
        let obj = match self.root.as_object_mut() {
            Some(o) => o,
            None => {
                self.root = Value::Object(Map::new());
                self.root.as_object_mut().unwrap()
            }
        };
        let mut num = |k: &str, v: Value| {
            obj.insert(k.to_string(), v);
        };
        num("schema_version", Value::from(1));
        num("width", Value::from(s.full_w));
        num("height", Value::from(s.full_h));
        num("work_scale", Value::from((s.work_scale as f64 * 10000.0).round() / 10000.0));
        num("profile", Value::from(s.profile.clone()));
        num("style", Value::from(s.style));
        num("auto_mask", Value::from(s.auto_mask));
        num("intensity", Value::from(s.intensity as f64));
        num("local_tone", Value::from(s.local_tone as f64));
        num("local_structure", Value::from(s.local_structure as f64));
        num("skin_structure", Value::from(s.skin_structure as f64));
        num("nr_on", Value::from(s.nr_on));
        num("nr_small", Value::from(s.nr_small));
        num("reflex2", Value::from(s.reflex2));
        num("nr_direct", Value::from(s.nr_direct));
        num("nr_passes", Value::from(s.nr_passes));
        num("nr_preset", Value::from(s.nr_preset.clone()));
        num("frame_generation", Value::from(s.frame_generation));
        num("frame_multiplier", Value::from(s.frame_multiplier));
        num("fg_lite", Value::from(s.fg_lite));
        num("frame_limit_mode", Value::from(s.frame_limit_mode.clone()));
        num("frame_limit_custom", Value::from(s.frame_limit_custom));
        num("motion_on_gpu", Value::from(s.motion_on_gpu));
        num("capture_in_worker", Value::from(s.capture_in_worker));
        num("worker_present", Value::from(s.worker_present));
        num("open_menu_on_start", Value::from(s.open_menu_on_start));
        num("fg_ui_protect", Value::from(s.fg_ui_protect));
        num("fg_match_display", Value::from(s.fg_match_display));
        num("hotkeys_enabled", Value::from(s.hotkeys_enabled));
        num("theme", Value::from(s.theme.clone()));
        num("lang", Value::from(s.lang.clone()));
        num("fps_overlay", Value::from(s.fps_overlay.clone()));
        num(
            "menu_scale",
            Value::from(((s.menu_scale as f64) * 100.0).round() / 100.0),
        );
        num("menu_scale_auto", Value::from(s.menu_scale_auto));
        num(
            "menu_folds",
            Value::Array(s.menu_folds.iter().cloned().map(Value::from).collect()),
        );
        num("menu_mini", Value::from(s.menu_mini));
        num(
            "menu_offset",
            Value::Array(vec![Value::from(s.menu_offset[0]), Value::from(s.menu_offset[1])]),
        );
        num(
            "menu_bar_offset",
            Value::Array(vec![
                Value::from(s.menu_bar_offset[0]),
                Value::from(s.menu_bar_offset[1]),
            ]),
        );
        num(
            "menu_height",
            match s.menu_height {
                Some(v) => Value::from(v),
                None => Value::Null,
            },
        );
        num("lens", Value::from(s.lens));
        num("lens_bend", Value::from(s.lens_bend));
        num("lens_fov", Value::from(s.lens_fov as f64));
        num("lens_noise", Value::from(s.lens_noise as f64));
        num("lens_vignette", Value::from(s.lens_vignette as f64));
        num("lens_aberration", Value::from(s.lens_aberration as f64));
        num("lens_sensor", Value::from(s.lens_sensor as f64));
        num("lens_soft", Value::from(s.lens_soft as f64));
        num("lens_saturation", Value::from(s.lens_saturation as f64));
        num("lens_exposure", Value::from(s.lens_exposure as f64));
        num("lens_contrast", Value::from(s.lens_contrast as f64));
        num("lens_warmth", Value::from(s.lens_warmth as f64));
        num("lens_tint", Value::from(s.lens_tint as f64));
        num("split", Value::from(s.split as f64));
        num("monitor", Value::from(s.monitor));
        num("gpu", Value::from(s.gpu));
        num("fullscreen", Value::from(s.fullscreen));
        num("hdr", Value::from(s.hdr));
        num("window_follow", Value::from(s.window_follow));
        num("pixels_in_shm", Value::from(s.pixels_in_shm));
        num("screenshot_mode", Value::from(s.screenshot_mode.clone()));
        num("screenshot_format", Value::from(s.screenshot_format.clone()));
        num("screenshot_dir", Value::from(s.screenshot_dir.clone()));
        num("recording_dir", Value::from(s.recording_dir.clone()));
        num("record_audio", Value::from(s.record_audio));
        num("record_codec", Value::from(s.record_codec.clone()));
        num("rec_indicator", Value::from(s.rec_indicator));
        num("gpu_record", Value::from(s.gpu_record));
        num("spout", Value::from(s.spout));
        num("convert_dest", Value::from(s.convert_dest.clone()));
        num("convert_dir", Value::from(s.convert_dir.clone()));
        num("convert_codec", Value::from(s.convert_codec.clone()));
        num("convert_quality", Value::from(s.convert_quality.clone()));
        num("convert_image_format", Value::from(s.convert_image_format.clone()));
        num("convert_audio", Value::from(s.convert_audio));
        num("dim_on_rebuild", Value::from(s.dim_on_rebuild));
        num("notifications", Value::from(s.notifications.clone()));
        num("process_priority", Value::from(s.process_priority.clone()));
        num("tray_on_minimise", Value::from(s.tray_on_minimise));
        num("tray_on_close", Value::from(s.tray_on_close));
        num("keep_speed_when_hidden", Value::from(s.keep_speed_when_hidden));
        num("motion_backend", Value::from(s.motion_backend.clone()));
        num(
            "residual_strength",
            match s.residual_strength {
                Some(v) => Value::from(v as f64),
                None => Value::Null,
            },
        );
        let mut hk_obj = Map::new();
        for (k, v) in &s.hotkeys {
            hk_obj.insert(k.clone(), Value::from(v.clone()));
        }
        num("hotkeys", Value::Object(hk_obj));
        let mut presets_obj = Map::new();
        for (name, p) in &s.presets {
            let mut o = Map::new();
            o.insert("style".into(), Value::from(p.style));
            o.insert("auto_mask".into(), Value::from(p.auto_mask));
            for (k, v) in [
                ("intensity", p.intensity),
                ("local_tone", p.local_tone),
                ("local_structure", p.local_structure),
                ("skin_structure", p.skin_structure),
                ("lens_saturation", p.lens_saturation),
                ("lens_exposure", p.lens_exposure),
                ("lens_contrast", p.lens_contrast),
                ("lens_warmth", p.lens_warmth),
                ("lens_tint", p.lens_tint),
            ] {
                o.insert(k.into(), Value::from(((v as f64) * 10000.0).round() / 10000.0));
            }
            presets_obj.insert(name.clone(), Value::Object(o));
        }
        num("presets", Value::Object(presets_obj));
        match &s.nr_pass_params {
            Some(pp) => {
                let mut o = Map::new();
                o.insert("style".into(), Value::from(pp.style));
                o.insert("auto_mask".into(), Value::from(pp.auto_mask));
                for (k, v) in [
                    ("intensity", pp.intensity),
                    ("local_tone", pp.local_tone),
                    ("local_structure", pp.local_structure),
                    ("skin_structure", pp.skin_structure),
                ] {
                    o.insert(k.into(), Value::from(((v as f64) * 10000.0).round() / 10000.0));
                }
                num("nr_pass_params", Value::Object(o));
            }
            None => {
                obj.remove("nr_pass_params");
            }
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        if let Some(parent) = self.path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let text = serde_json::to_string_pretty(&self.root)
            .unwrap_or_else(|_| "{}".to_string());
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, text + "\n")?;
        fs::rename(tmp, &self.path)?;
        Ok(())
    }
}
