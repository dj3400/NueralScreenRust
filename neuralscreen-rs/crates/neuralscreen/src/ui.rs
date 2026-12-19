//! Faithful Rust reproduction of the original NeuralScreen v2.7.3 overlay UI
//! (`app/overlay_ui.py` + `app/display.py`): same palette, IBM Plex faces,
//! 1440p base-unit layout, status line, state tiles, FG multiplier row,
//! profile drop-down, sliders with value cells, fold-outs, footer, collapsed
//! bar, rate badge and alerts. Custom-painted on a transparent egui surface.

use std::path::Path;
use std::process::Command;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;
use egui::{
    Align2, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Shape, Stroke, StrokeKind,
    Vec2,
};

use crate::config::{PassParams, Preset, Settings, PROFILES};
use crate::engine::{AppState, EngineCommand, Status};
use crate::winutil;

pub const WINDOW_TITLE: &str = "NeuralScreenRust Overlay";
const APP_VERSION: &str = "2.7.3";
const REPO_URL: &str = "https://github.com/perseval-BLR/DLSS5-NeuralScreen";
const CHANNEL_URL: &str = "https://www.youtube.com/@perseval_BLR/videos";

// Base layout (1440p units) copied from overlay_ui.py.
const PANEL_W: f32 = 540.0;
const PAD: f32 = 26.0;
const TITLE_H: f32 = 54.0;
const LABEL_H: f32 = 24.0;
const CTRL_H: f32 = 26.0;
const ROW_GAP: f32 = 16.0;
const SECTION_GAP: f32 = 14.0;
const ACTION_H: f32 = 36.0;
const ICON_W: f32 = 34.0;
const RADIUS: f32 = 10.0;
const TILE_H: f32 = 60.0;
const FOLD_H: f32 = 42.0;
const BAR_H: f32 = 48.0;
const STAT_PAD: f32 = 14.0;
const FONT_SIZE: f32 = 17.0;
const TITLE_SIZE: f32 = 21.0;
const SMALL_SIZE: f32 = 14.0;
const SLIDER_H: f32 = 6.0;
const RULER_DROP: f32 = 5.0;
const NUM_CELL_PAD_X: f32 = 9.0;
const NUM_CELL_PAD_Y: f32 = 4.0;

// Interface strings (English, from app/i18n.py).
const S_SCREENSHOT: &str = "Screenshot";
const S_RECORD: &str = "Record";
const S_CONVERT: &str = "Convert";
const S_QUIT: &str = "Quit and unload from memory";
const S_MODIFIED: &str = "modified — revert";

// ---------------------------------------------------------------------------
// Geometry / palette / text helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct R {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

impl R {
    fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        R { x, y, w: w.max(0), h: h.max(0) }
    }
    fn right(&self) -> i32 {
        self.x + self.w
    }
    fn bottom(&self) -> i32 {
        self.y + self.h
    }
    fn cx(&self) -> i32 {
        self.x + self.w / 2
    }
    fn cy(&self) -> i32 {
        self.y + self.h / 2
    }
    fn contains(&self, px: f32, py: f32) -> bool {
        let x = px as i32;
        let y = py as i32;
        self.w > 0 && self.h > 0 && x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }
    fn inflate(&self, m: i32) -> Self {
        R::new(self.x - m, self.y - m, self.w + 2 * m, self.h + 2 * m)
    }
    fn moved(&self, dx: i32, dy: i32) -> Self {
        R::new(self.x + dx, self.y + dy, self.w, self.h)
    }
    fn union(&self, o: &R) -> Self {
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        let r = self.right().max(o.right());
        let b = self.bottom().max(o.bottom());
        R::new(x, y, r - x, b - y)
    }
    fn to_rect(&self) -> Rect {
        Rect::from_min_size(
            Pos2::new(self.x as f32, self.y as f32),
            Vec2::new(self.w.max(0) as f32, self.h.max(0) as f32),
        )
    }
}

fn hex_color(s: &str) -> Color32 {
    let s = s.trim_start_matches('#');
    if s.len() < 6 {
        return Color32::WHITE;
    }
    let r = u8::from_str_radix(&s[0..2], 16).unwrap_or(255);
    let g = u8::from_str_radix(&s[2..4], 16).unwrap_or(255);
    let b = u8::from_str_radix(&s[4..6], 16).unwrap_or(255);
    Color32::from_rgb(r, g, b)
}

#[derive(Clone, Copy)]
struct Palette {
    bg: Color32,
    surface: Color32,
    border: Color32,
    text: Color32,
    muted: Color32,
    accent: Color32,
    ok: Color32,
    danger: Color32,
    focus: Color32,
    slider_fill: Color32,
}

fn palette(theme: &str) -> Palette {
    match theme {
        "dark" => Palette {
            bg: hex_color("#262624"),
            surface: hex_color("#32312E"),
            border: hex_color("#403E3A"),
            text: hex_color("#F5F4EF"),
            muted: hex_color("#A3A099"),
            accent: hex_color("#D97757"),
            ok: hex_color("#7FB07F"),
            danger: hex_color("#E06C4F"),
            focus: hex_color("#F2B098"),
            slider_fill: hex_color("#A3A099"),
        },
        "contrast" => Palette {
            bg: hex_color("#020603"),
            surface: hex_color("#07120A"),
            border: hex_color("#164A2A"),
            text: hex_color("#3DFF9A"),
            muted: hex_color("#2CD685"),
            accent: hex_color("#00FFA3"),
            ok: hex_color("#3DFF9A"),
            danger: hex_color("#FF5A5A"),
            focus: hex_color("#00FFA3"),
            slider_fill: hex_color("#2CD685"),
        },
        _ => Palette {
            bg: hex_color("#F0EEE6"),
            surface: hex_color("#E5DED2"),
            border: hex_color("#82746B"),
            text: hex_color("#191919"),
            muted: hex_color("#625B55"),
            accent: hex_color("#9E3F28"),
            ok: hex_color("#39683F"),
            danger: hex_color("#96351F"),
            focus: hex_color("#7A321F"),
            slider_fill: hex_color("#82746B"),
        },
    }
}

trait ToF32 {
    fn to_f32(self) -> f32;
}
impl ToF32 for f32 {
    fn to_f32(self) -> f32 {
        self
    }
}
impl ToF32 for i32 {
    fn to_f32(self) -> f32 {
        self as f32
    }
}
impl ToF32 for u32 {
    fn to_f32(self) -> f32 {
        self as f32
    }
}

struct Gfx {
    ctx: egui::Context,
    scale: f32,
    user_scale: f32,
}

impl Gfx {
    fn u(&self, base: impl ToF32) -> i32 {
        let base = base.to_f32();
        ((base * self.scale * self.user_scale).round() as i32).max(1)
    }
    fn font_id(&self, size: i32, mono: bool) -> FontId {
        FontId::new(
            size.max(1) as f32,
            if mono {
                FontFamily::Monospace
            } else {
                FontFamily::Proportional
            },
        )
    }
    fn measure(&self, text: &str, size: i32, mono: bool) -> i32 {
        if text.is_empty() {
            return 0;
        }
        let font = self.font_id(size, mono);
        let g = self
            .ctx
            .fonts(|f| f.layout_no_wrap(text.to_owned(), font, Color32::BLACK));
        g.size().x.round() as i32
    }
    fn line_h(&self, size: i32, mono: bool) -> i32 {
        let font = self.font_id(size, mono);
        let g = self.ctx.fonts(|f| {
            f.layout_no_wrap("Ag".to_owned(), font, Color32::BLACK)
        });
        (g.size().y.round() as i32).max(1)
    }
}

fn clip_text(gfx: &Gfx, text: &str, size: i32, mono: bool, max_w: i32) -> String {
    if max_w <= 8 || text.is_empty() {
        return String::new();
    }
    if gfx.measure(text, size, mono) <= max_w {
        return text.to_string();
    }
    let ell = "…";
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let mut trial: String = chars[..mid].iter().collect();
        trial.push_str(ell);
        if gfx.measure(&trial, size, mono) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let mut out: String = chars[..lo].iter().collect();
    out.push_str(ell);
    out
}

fn wrap_hint(gfx: &Gfx, text: &str, width: i32, small: i32) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.split('\n') {
        let words: Vec<&str> = para.split_whitespace().collect();
        if words.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut line = words[0].to_string();
        for w in &words[1..] {
            let trial = format!("{} {}", line, w);
            if gfx.measure(&trial, small, false) <= width {
                line = trial;
            } else {
                out.push(line);
                line = w.to_string();
            }
        }
        out.push(line);
    }
    out
}

fn pack_corners(nw: u8, ne: u8, sw: u8, se: u8) -> CornerRadius {
    CornerRadius { nw, ne, sw, se }
}

fn rr(radius: i32) -> CornerRadius {
    CornerRadius::same(radius.clamp(0, 255) as u8)
}

fn pr_rect(p: &egui::Painter, r: &R, radius: i32, color: Color32) {
    p.rect_filled(r.to_rect(), rr(radius), color);
}

fn pr_stroke(p: &egui::Painter, r: &R, radius: i32, width: f32, color: Color32) {
    p.rect_stroke(
        r.to_rect(),
        rr(radius),
        Stroke::new(width, color),
        StrokeKind::Inside,
    );
}

fn pline(p: &egui::Painter, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, color: Color32) {
    p.line_segment(
        [Pos2::new(x1, y1), Pos2::new(x2, y2)],
        Stroke::new(width, color),
    );
}

fn ppoly(p: &egui::Painter, pts: &[(f32, f32)], closed: bool, width: f32, color: Color32) {
    for w in pts.windows(2) {
        pline(p, w[0].0, w[0].1, w[1].0, w[1].1, width, color);
    }
    if closed && pts.len() >= 2 {
        let a = pts[pts.len() - 1];
        let b = pts[0];
        pline(p, a.0, a.1, b.0, b.1, width, color);
    }
}

fn ptri(p: &egui::Painter, pts: &[(f32, f32)], color: Color32) {
    let v: Vec<Pos2> = pts.iter().map(|(x, y)| Pos2::new(*x, *y)).collect();
    p.add(Shape::convex_polygon(v, color, Stroke::NONE));
}

fn ptext(
    p: &egui::Painter,
    gfx: &Gfx,
    text: &str,
    x: f32,
    y: f32,
    size: i32,
    mono: bool,
    color: Color32,
    anchor: Align2,
) {
    if text.is_empty() {
        return;
    }
    p.text(
        Pos2::new(x, y),
        anchor,
        text,
        gfx.font_id(size, mono),
        color,
    );
}

// ---------------------------------------------------------------------------
// Layout items
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum PairPos {
    Left,
    Mid,
    Right,
}

#[derive(Clone)]
enum HKind {
    Tile {
        label: String,
        value_text: String,
        on: bool,
        compact: bool,
    },
    Toggle {
        label: String,
        on: bool,
        hint: String,
        segments_only: bool,
    },
    Slider {
        label: String,
        value: f32,
        lo: f32,
        hi: f32,
        value_text: String,
        hint: String,
        mark: Option<f32>,
        ticks: i32,
        label_h: i32,
        bare: bool,
    },
    Choice {
        label: String,
        current: String,
        options: Vec<String>,
        labels: Vec<String>,
        hint: String,
        label_h: i32,
    },
    Segmented {
        label: String,
        current: String,
        options: Vec<String>,
        labels: Vec<String>,
    },
    Fold {
        label: String,
        summary: String,
        open: bool,
    },
    Button {
        label: String,
        filled: bool,
        flat: bool,
        pair: Option<PairPos>,
        icon: Option<String>,
        small: bool,
        segment: bool,
        disabled: bool,
    },
    Action {
        label: String,
        danger: bool,
        square: bool,
        square_danger: bool,
    },
    Icon {
        name: String,
    },
    Info {
        label: String,
        value: String,
        cell: bool,
    },
    Tab {
        label: String,
        active: bool,
    },
    Section {
        title: String,
    },
    Note {
        text: String,
    },
    Hotkey {
        label: String,
        key_text: String,
        capturing: bool,
    },
    WindowRow {
        title: String,
        size: String,
        selected: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Main,
    Settings,
    Windows,
}

#[derive(Clone)]
struct Item {
    key: String,
    rect: R,
    hit: Option<R>,
    kind: HKind,
}

#[derive(Clone)]
struct OptItem {
    key: String,
    rect: R,
    label: String,
    selected: bool,
    highlighted: bool,
    payload: String,
}

struct Layout {
    panel: R,
    title_bar: R,
    grip: R,
    edge: R,
    viewport: R,
    content_h: i32,
    max_scroll: i32,
    scroll: i32,
    scroll_track: R,
    scroll_thumb: R,
    stats: R,
    rule: R,
    items: Vec<Item>,
    options: Vec<OptItem>,
    opt_track: R,
    opt_thumb: R,
    opt_max_scroll: i32,
    seg_groups: Vec<(R, Vec<i32>)>,
    is_bar: bool,
}

struct Lay<'a> {
    gfx: &'a Gfx,
    settings: &'a Settings,
    status: &'a Status,
    screen_w: i32,
    screen_h: i32,
    pad: i32,
    label_h: i32,
    ctrl_h: i32,
    gap: i32,
    inner_w: i32,
    act_h: i32,
    font_size: i32,
    small_size: i32,
    title_size: i32,
    small_lh: i32,
    font_lh: i32,
    cy: i32,
    items: Vec<Item>,
    seg_groups: Vec<(R, Vec<i32>)>,
    stats_rel: R,
    rule_rel: R,
    renaming: Option<&'a str>,
    rename_text: &'a str,
}

impl<'a> Lay<'a> {
    fn u(&self, base: impl ToF32) -> i32 {
        self.gfx.u(base)
    }
    fn tw(&self, text: &str, small: bool) -> i32 {
        self.gfx.measure(
            text,
            if small { self.small_size } else { self.font_size },
            false,
        )
    }
    fn hint_height(&self, hint: &str, width: i32) -> i32 {
        if hint.is_empty() {
            return 0;
        }
        wrap_hint(self.gfx, hint, width, self.small_size).len() as i32
            * (self.small_lh + self.u(4))
    }
    fn slider(
        &mut self,
        key: &str,
        lo: f32,
        hi: f32,
        value: f32,
        label: &str,
        hint: &str,
        value_text: &str,
        mark: Option<f32>,
        bare: bool,
        ticks: i32,
    ) {
        let row_label_h = if bare { 0 } else { self.label_h };
        let below_base = self.u(RULER_DROP) + self.u(4);
        let hint_h = if hint.is_empty() {
            0
        } else {
            self.u(6) + self.hint_height(hint, self.inner_w)
        };
        let below = below_base + hint_h;
        let y = self.cy;
        let track_y = y + row_label_h + self.u(10);
        let hit = R::new(
            self.pad,
            track_y - self.u(6),
            self.inner_w,
            self.u(SLIDER_H) + self.u(12),
        );
        let h = row_label_h + self.ctrl_h + below;
        let rect = R::new(self.pad, y, self.inner_w, h);
        self.items.push(Item {
            key: key.to_string(),
            rect,
            hit: Some(hit),
            kind: HKind::Slider {
                label: label.to_string(),
                value,
                lo,
                hi,
                value_text: value_text.to_string(),
                hint: hint.to_string(),
                mark,
                ticks,
                label_h: row_label_h,
                bare,
            },
        });
        let gap = self.gap;
        let air = if !hint.is_empty() {
            gap
        } else {
            self.u(8).max(gap - below)
        };
        self.cy = y + h + air;
    }
    fn choice(
        &mut self,
        key: &str,
        label: &str,
        current: &str,
        options: &[&str],
        labels: Vec<String>,
        hint: &str,
    ) {
        let hint_h = if hint.is_empty() {
            0
        } else {
            self.u(8) + self.hint_height(hint, self.inner_w) - self.u(4)
        };
        let y = self.cy;
        let rect = R::new(self.pad, y, self.inner_w, self.label_h + self.ctrl_h + hint_h);
        let hit = R::new(self.pad, y + self.label_h, self.inner_w, self.ctrl_h);
        self.items.push(Item {
            key: key.to_string(),
            rect,
            hit: Some(hit),
            kind: HKind::Choice {
                label: label.to_string(),
                current: current.to_string(),
                options: options.iter().map(|s| s.to_string()).collect(),
                labels,
                hint: hint.to_string(),
                label_h: self.label_h,
            },
        });
        let gap = self.gap;
        self.cy = y + rect.h + gap;
    }
    fn segmented(
        &mut self,
        key: &str,
        label: &str,
        current: &str,
        options: &[&str],
        labels: &[&str],
        height: Option<i32>,
    ) {
        let seg_w = if !label.is_empty() {
            let widest = labels
                .iter()
                .map(|t| self.tw(t, true))
                .max()
                .unwrap_or(0);
            let need = self.u(60).max(widest + self.u(22));
            (self.inner_w - self.u(150)).min(need * options.len() as i32 + self.u(60))
        } else {
            self.inner_w
        };
        let seg_h = height.unwrap_or(self.ctrl_h);
        let rect = R::new(self.pad + self.inner_w - seg_w, self.cy, seg_w, seg_h);
        self.items.push(Item {
            key: key.to_string(),
            rect,
            hit: Some(rect),
            kind: HKind::Segmented {
                label: label.to_string(),
                current: current.to_string(),
                options: options.iter().map(|s| s.to_string()).collect(),
                labels: labels.iter().map(|s| s.to_string()).collect(),
            },
        });
        let gap = self.gap;
        self.cy += seg_h + gap;
    }
    fn toggle(&mut self, key: &str, label: &str, on: bool, hint: &str, segments_only: bool) {
        let hint_h = if hint.is_empty() {
            0
        } else {
            let line_h = self.small_lh + self.u(4);
            self.u(8) + (hint.matches('\n').count() as i32 + 1) * line_h - self.u(4)
        };
        let y = self.cy;
        let rect = R::new(self.pad, y, self.inner_w, self.ctrl_h + hint_h);
        let hit = if segments_only {
            None
        } else {
            let switch_size = self.u(20);
            let switch_w = (switch_size as f32 * 1.8) as i32;
            let switch_x = self.pad + self.inner_w - switch_w;
            Some(R::new(
                switch_x - self.u(6),
                y,
                switch_w + self.u(12),
                self.ctrl_h,
            ))
        };
        self.items.push(Item {
            key: key.to_string(),
            rect,
            hit,
            kind: HKind::Toggle {
                label: label.to_string(),
                on,
                hint: hint.to_string(),
                segments_only,
            },
        });
        let gap = self.gap;
        self.cy = y + rect.h + gap;
    }
    fn fold(&mut self, key: &str, label: &str, summary: &str) -> bool {
        let is_open = self.settings.menu_folds.iter().any(|f| f == key);
        let y = self.cy;
        let rect = R::new(self.pad, y, self.inner_w, self.u(FOLD_H));
        self.items.push(Item {
            key: key.to_string(),
            rect,
            hit: Some(rect),
            kind: HKind::Fold {
                label: label.to_string(),
                summary: summary.to_string(),
                open: is_open,
            },
        });
        let gap = self.u(12);
        self.cy = y + rect.h + if is_open { gap } else { 0 };
        is_open
    }
    fn button(
        &mut self,
        key: &str,
        label: &str,
        rect: R,
        filled: bool,
        flat: bool,
        pair: Option<PairPos>,
        icon: Option<&str>,
        small: bool,
        segment: bool,
        disabled: bool,
    ) {
        self.items.push(Item {
            key: key.to_string(),
            rect,
            hit: Some(rect),
            kind: HKind::Button {
                label: label.to_string(),
                filled,
                flat,
                pair,
                icon: icon.map(|s| s.to_string()),
                small,
                segment,
                disabled,
            },
        });
    }
    fn section(&mut self, title: &str) {
        // Air above the block then a small uppercase caption with a hairline.
        self.cy += self.u(6);
        let y = self.cy;
        let h = self.u(SMALL_SIZE) + self.u(12);
        let rect = R::new(self.pad, y, self.inner_w, h);
        self.items.push(Item {
            key: String::new(),
            rect,
            hit: None,
            kind: HKind::Section {
                title: title.to_string(),
            },
        });
        self.cy = y + h + self.u(4);
    }
    fn tab(&mut self, key: &str, label: &str, rect: R, active: bool) {
        self.items.push(Item {
            key: key.to_string(),
            rect,
            hit: Some(rect),
            kind: HKind::Tab {
                label: label.to_string(),
                active,
            },
        });
    }
    fn note(&mut self, key: &str, text: &str) {
        let lines = wrap_hint(self.gfx, text, self.inner_w, self.small_size);
        let line_h = self.small_lh + self.u(4);
        let h = (lines.len() as i32).max(1) * line_h + self.u(2);
        let y = self.cy;
        let rect = R::new(self.pad, y, self.inner_w, h);
        self.items.push(Item {
            key: key.to_string(),
            rect,
            hit: None,
            kind: HKind::Note {
                text: text.to_string(),
            },
        });
        self.cy = y + h + self.gap;
    }
    fn hotkey(&mut self, cmd: &str, label: &str, key_text: &str, capturing: bool) {
        let y = self.cy;
        let rect = R::new(self.pad, y, self.inner_w, self.ctrl_h);
        let fw = self.u(170);
        let hit = R::new(self.pad + self.inner_w - fw, y, fw, self.ctrl_h);
        self.items.push(Item {
            key: cmd.to_string(),
            rect,
            hit: Some(hit),
            kind: HKind::Hotkey {
                label: label.to_string(),
                key_text: key_text.to_string(),
                capturing,
            },
        });
        self.cy = y + self.ctrl_h + self.u(6);
    }
    fn toggle_row(
        &mut self,
        key: &str,
        label: &str,
        on: bool,
        hint: &str,
        segments_only: bool,
        inline: Option<Vec<(String, String, bool)>>,
    ) {
        let row_y = self.cy;
        self.toggle(key, label, on, hint, segments_only);
        if let Some(cells) = inline {
            let cell_h = self.ctrl_h;
            let widths: Vec<i32> = cells
                .iter()
                .map(|(_, lbl, _)| self.u(44).max(self.tw(lbl, true) + self.u(20)))
                .collect();
            let group_w: i32 = widths.iter().sum();
            let right = self.pad + self.inner_w;
            let mut bx = right - group_w;
            let group_y = row_y + (self.ctrl_h - cell_h) / 2;
            let group_x = bx;
            let mut splits = Vec::new();
            for (i, (cell_key, cell_label, filled)) in cells.iter().enumerate() {
                let cw = widths[i];
                let cr = R::new(bx, group_y, cw, cell_h);
                self.button(
                    cell_key, cell_label, cr, *filled, false, None, None, true, true, false,
                );
                bx += cw;
                if bx < right {
                    splits.push(bx - group_x);
                }
            }
            self.seg_groups
                .push((R::new(group_x, group_y, group_w, cell_h), splits));
        }
    }
}

fn layout_main(
    gfx: &Gfx,
    settings: &Settings,
    status: &Status,
    screen_w: i32,
    screen_h: i32,
    scroll_in: i32,
    open_choice: Option<&str>,
    opt_scroll_in: i32,
    opt_index_in: i32,
    renaming: Option<&str>,
    rename_text: &str,
    page: Page,
    settings_tab: usize,
    capturing: Option<&str>,
    windows: &[winutil::WindowInfo],
) -> Layout {
    let pad = gfx.u(PAD);
    let label_h = gfx.u(LABEL_H);
    let ctrl_h = gfx.u(CTRL_H);
    let gap = gfx.u(ROW_GAP);
    let act_h = gfx.u(ACTION_H);
    let mut w = gfx.u(PANEL_W);
    if screen_w > 0 {
        w = w.min(screen_w);
    }
    let inner_w = w - pad * 2;
    let small_size = gfx.u(SMALL_SIZE);
    let font_size = gfx.u(FONT_SIZE);
    let title_size = gfx.u(TITLE_SIZE);
    let small_lh = gfx.line_h(small_size, false);
    let font_lh = gfx.line_h(font_size, false);

    let mut lay = Lay {
        gfx,
        settings,
        status,
        screen_w,
        screen_h,
        pad,
        label_h,
        ctrl_h,
        gap,
        inner_w,
        act_h,
        font_size,
        small_size,
        title_size,
        small_lh,
        font_lh,
        cy: 0,
        items: Vec::new(),
        seg_groups: Vec::new(),
        stats_rel: R::new(0, 0, 0, 0),
        rule_rel: R::new(0, 0, 0, 0),
        renaming,
        rename_text,
    };

    // Header icons (help, gear, mini, min, x), laid out right to left.
    let iw = gfx.u(ICON_W);
    let igap = gfx.u(8);
    let iy = gfx.u(TITLE_H) / 2 - iw / 2;
    let order: &[&str] = if matches!(page, Page::Settings | Page::Windows) {
        &["x", "min"]
    } else {
        &["x", "min", "mini", "gear", "help"]
    };
    for (idx, kind) in order.iter().enumerate() {
        let ix = pad + inner_w - iw - (idx as i32) * (iw + igap);
        let r = R::new(ix, iy, iw, iw);
        lay.items.push(Item {
            key: kind.to_string(),
            rect: r,
            hit: Some(r),
            kind: HKind::Icon {
                name: kind.to_string(),
            },
        });
    }

    let mut cy = gfx.u(TITLE_H) + gfx.u(SECTION_GAP);
    if page == Page::Settings {
        layout_settings(
            &mut lay,
            cy,
            settings_tab,
            capturing,
            w,
            inner_w,
            pad,
        );
        return finish_layout(
            lay,
            w,
            inner_w,
            pad,
            ctrl_h,
            screen_w,
            screen_h,
            scroll_in,
            open_choice,
            opt_scroll_in,
            opt_index_in,
        );
    }
    if page == Page::Windows {
        layout_windows(&mut lay, cy, windows, status, inner_w, pad);
        return finish_layout(
            lay,
            w,
            inner_w,
            pad,
            ctrl_h,
            screen_w,
            screen_h,
            scroll_in,
            open_choice,
            opt_scroll_in,
            opt_index_in,
        );
    }
    let line_h = gfx.u(SMALL_SIZE) + gfx.u(18);
    lay.stats_rel = R::new(pad, cy, inner_w, line_h);
    cy += line_h + gap;

    // Status tiles.
    let nr_on = settings.nr_on;
    let fg = settings.frame_generation;
    let multiplier = settings.frame_multiplier.clamp(2, 6);
    let live_mult = if status.fg_multiplier_active >= 2 && status.frames > 0 {
        status.fg_multiplier_active.clamp(2, 6)
    } else {
        multiplier
    };
    let boost = settings.nr_small;
    let reflex2 = settings.reflex2;
    let lens_on = settings.lens;
    let vsr = crate::rtx_vsr::snapshot();
    let tile_gap = gfx.u(8);
    let tile_h = gfx.u(TILE_H);
    let off_s = "Off";
    let on_s = "On";
    let tiles = [
        (
            "rtx_vsr",
            "RTX VSR",
            vsr.value_text().to_string(),
            vsr.on(),
        ),
        (
            "nr",
            "NR",
            if nr_on { on_s } else { off_s }.to_string(),
            nr_on,
        ),
        (
            "frame_generation",
            "FG",
            if fg {
                format!("×{}", live_mult)
            } else {
                off_s.to_string()
            },
            fg,
        ),
        (
            "boost",
            "Boost",
            if boost { on_s } else { off_s }.to_string(),
            boost,
        ),
        (
            "reflex2",
            "Reflex 2",
            if reflex2 { on_s } else { off_s }.to_string(),
            reflex2,
        ),
        (
            "lens",
            "Camera",
            if lens_on { on_s } else { off_s }.to_string(),
            lens_on,
        ),
    ];
    let tile_w = (inner_w - tile_gap * (tiles.len() as i32 - 1)) / tiles.len() as i32;
    for (idx, (key, label, value_text, on)) in tiles.iter().enumerate() {
        let tx = pad + idx as i32 * (tile_w + tile_gap);
        let w_here = if idx == tiles.len() - 1 {
            pad + inner_w - tx
        } else {
            tile_w
        };
        let r = R::new(tx, cy, w_here, tile_h);
        lay.items.push(Item {
            key: key.to_string(),
            rect: r,
            hit: Some(r),
            kind: HKind::Tile {
                label: label.to_string(),
                value_text: value_text.clone(),
                on: *on,
                compact: false,
            },
        });
    }
    cy += tile_h + gap;

    // DLSS 4.5 FG multiplier row (segmented group at the right edge).
    let fg_cells: Vec<(String, String, bool)> = (2..=6u32)
        .map(|m| {
            (
                format!("frame_multiplier:{}", m),
                format!("×{}", m),
                fg && multiplier == m,
            )
        })
        .collect();
    let fg_hint = if fg && settings.fg_match_display && status.frames > 0 {
        format!(
            "matched to the display: x{} (up to x{})",
            live_mult, multiplier
        )
    } else if fg && status.fg_active && live_mult != multiplier {
        format!(
            "the runtime caps this card at x{}; x{} is retried next time",
            live_mult, multiplier
        )
    } else {
        String::new()
    };
    lay.cy = cy;
    lay.toggle_row(
        "frame_multiplier",
        "DLSS 4.5 FG",
        fg,
        &fg_hint,
        true,
        Some(fg_cells),
    );
    cy = lay.cy;

    // Profile choice + revert link.
    let profile_names = settings.profile_names();
    let plabels: Vec<String> = profile_names.clone();
    let popts: Vec<&str> = profile_names.iter().map(|s| s.as_str()).collect();
    lay.choice(
        "profile",
        "Profile",
        &settings.profile,
        &popts,
        plabels,
        "",
    );
    cy = lay.cy;
    let defaults = settings.profile_defaults(&settings.profile);
    if settings.profile_modified() {
        let r = R::new(pad, cy, inner_w, gfx.u(SMALL_SIZE) + gfx.u(6));
        lay.button("revert_profile", S_MODIFIED, r, false, true, None, None, true, false, false);
        cy += gfx.u(SMALL_SIZE) + gfx.u(6) + gfx.u(4);
    }
    lay.cy = cy;

    // Effect parameter sliders.
    let d_int = defaults.as_ref().map(|d| d.intensity);
    lay.slider(
        "intensity",
        0.0,
        1.0,
        settings.intensity,
        "Intensity",
        "",
        &format!("{:.2}", settings.intensity),
        d_int,
        false,
        5,
    );
    cy = lay.cy;

    // ---- Network fold ---------------------------------------------------
    let limit_mode = settings.frame_limit_mode.as_str();
    let custom_fps = settings.frame_limit_custom;
    let limit_label = |mode: &str| -> String {
        match mode {
            "30" => "30 fps".into(),
            "60" => "60 fps".into(),
            "custom" => format!("{} fps", custom_fps),
            _ => "Unlimited".into(),
        }
    };
    let passes_now = settings.nr_passes.clamp(1, 4);
    let mut net_bits: Vec<String> = Vec::new();
    if boost {
        let ws = settings.work_size_text();
        if !ws.is_empty() {
            net_bits.push(ws);
        }
        if passes_now > 1 {
            net_bits.push(format!("NR passes {}", passes_now));
        }
    }
    net_bits.push(limit_label(limit_mode));
    if lay.fold("net", "Network", &net_bits.join(" · ")) {
        lay.toggle(
            "fg_ui_protect",
            "Protect the interface in FG",
            settings.fg_ui_protect,
            "still HUD and text keep the real frame",
            false,
        );
        lay.toggle(
            "fg_lite",
            "FG Lite",
            settings.fg_lite,
            "cheaper generated frames (DLSS-G preset C)",
            false,
        );
        lay.toggle(
            "fg_match_display",
            "FG matched to the display",
            settings.fg_match_display,
            "the step that fills the refresh rate, up to the chosen one",
            false,
        );
        lay.choice(
            "frame_limit_mode",
            "Frame limit",
            limit_mode,
            &["30", "60", "custom", "unlimited"],
            vec![
                "30 fps".into(),
                "60 fps".into(),
                "Custom".into(),
                "Unlimited".into(),
            ],
            "caps the source frames; generated ones are extra",
        );
        if limit_mode == "custom" {
            lay.slider(
                "frame_limit_custom",
                15.0,
                240.0,
                custom_fps as f32,
                "Custom limit",
                "",
                &format!("{} fps", custom_fps),
                None,
                false,
                5,
            );
        }
        if boost {
            let cap = settings.work_scale_cap();
            let pos = settings.work_scale.clamp(0.1, cap);
            let work = settings.work_size_text();
            let vt = if work.is_empty() {
                format!("{:.2}", pos)
            } else {
                work
            };
            lay.slider(
                "nr_res",
                0.1,
                cap,
                pos,
                "Resolution the network runs at",
                "",
                &vt,
                None,
                false,
                5,
            );
            lay.segmented(
                "nr_passes",
                "NR passes",
                &passes_now.to_string(),
                &["1", "2", "3", "4"],
                &["1", "2", "3", "4"],
                None,
            );
            if passes_now >= 2 {
                let per_pass = settings.nr_pass_params.as_ref();
                lay.toggle(
                    "pass_params",
                    "Own set for passes 2+",
                    per_pass.is_some(),
                    "Passes 2 and later use these values; pass 1 still follows the profile",
                    false,
                );
                if let Some(pp) = per_pass {
                    let pstyle = pp.style.min(2).to_string();
                    lay.segmented(
                        "pass_style",
                        "Model",
                        &pstyle,
                        &["0", "1", "2"],
                        &["Default", "Natural", "Cinematic"],
                        None,
                    );
                    for (key, label, lo, hi, val, mark) in [
                        (
                            "pass_intensity",
                            "Intensity",
                            0.0f32,
                            1.0f32,
                            pp.intensity,
                            defaults.as_ref().map(|d| d.intensity),
                        ),
                        (
                            "pass_local_tone",
                            "Local tone",
                            0.0,
                            2.0,
                            pp.local_tone,
                            defaults.as_ref().map(|d| d.local_tone),
                        ),
                        (
                            "pass_local_structure",
                            "Local structure",
                            0.0,
                            2.0,
                            pp.local_structure,
                            defaults.as_ref().map(|d| d.local_structure),
                        ),
                        (
                            "pass_skin_structure",
                            "Skin structure",
                            -1.0,
                            2.5,
                            pp.skin_structure,
                            defaults.as_ref().map(|d| d.skin_structure),
                        ),
                    ] {
                        lay.slider(
                            key,
                            lo,
                            hi,
                            val,
                            label,
                            "",
                            &format!("{:.2}", val),
                            mark,
                            false,
                            5,
                        );
                    }
                }
            }
        }
    }

    // ---- Fine tuning fold -------------------------------------------------
    let style_now = settings.style.min(2);
    let style_label = ["Default", "Natural", "Cinematic"][style_now as usize];
    if lay.fold("tune", "Fine tuning", style_label) {
        lay.segmented(
            "style",
            "Model",
            &style_now.to_string(),
            &["0", "1", "2"],
            &["Default", "Natural", "Cinematic"],
            None,
        );
        let single_model = !status.nr_runtime.starts_with("310.9");
        if single_model {
            let ver = status
                .nr_runtime
                .split_whitespace()
                .next()
                .unwrap_or("310.8.0");
            let version = if status.nr_runtime.is_empty() { "" } else { ver };
            let r = R::new(pad, lay.cy, inner_w, label_h);
            lay.items.push(Item {
                key: "nr_preset".into(),
                rect: r,
                hit: Some(r),
                kind: HKind::Info {
                    label: "NR preset".into(),
                    value: if version.is_empty() {
                        "one model".into()
                    } else {
                        format!("one model ({})", version)
                    },
                    cell: false,
                },
            });
            lay.cy += label_h + gap;
        } else {
            lay.segmented(
                "nr_preset",
                "NR preset",
                &settings.nr_preset,
                &["default", "a", "b"],
                &["Auto", "A", "B"],
                None,
            );
        }
        for (key, label, range, vt, mark) in [
            (
                "local_tone",
                "Local tone",
                (0.0f32, 2.0f32),
                format!("{:.2}", settings.local_tone),
                defaults.as_ref().map(|d| d.local_tone),
            ),
            (
                "local_structure",
                "Local structure",
                (0.0f32, 2.0f32),
                format!("{:.2}", settings.local_structure),
                defaults.as_ref().map(|d| d.local_structure),
            ),
            (
                "skin_structure",
                "Skin structure",
                (-1.0f32, 2.5f32),
                if settings.skin_structure < 0.0 {
                    "Off".to_string()
                } else {
                    format!("{:.2}", settings.skin_structure)
                },
                defaults.as_ref().map(|d| d.skin_structure),
            ),
        ] {
            let val = match key {
                "local_tone" => settings.local_tone,
                "local_structure" => settings.local_structure,
                _ => settings.skin_structure,
            };
            lay.slider(key, range.0, range.1, val, label, "", &vt, mark, false, 5);
        }
        // Save / Delete preset pair.
        let bw = inner_w / 2;
        let delete_disabled = !settings.presets.contains_key(&settings.profile);
        let save_r = R::new(pad, lay.cy, bw, act_h);
        let del_r = R::new(pad + bw, lay.cy, inner_w - bw, act_h);
        lay.button("save_preset", "Save preset", save_r, false, false, Some(PairPos::Left), None, false, false, false);
        lay.button("delete_preset", "Delete preset", del_r, false, false, Some(PairPos::Right), None, false, false, delete_disabled);
        lay.cy += act_h + gap;
        if delete_disabled == false || lay.renaming.is_some() {
            let renaming = lay.renaming.is_some();
            let label = if renaming {
                format!("{}|", lay.rename_text)
            } else {
                "Rename preset".to_string()
            };
            let r = R::new(pad, lay.cy, inner_w, act_h);
            lay.button("rename_preset", &label, r, renaming, false, None, None, false, false, false);
            lay.cy += act_h + gap;
        }
    }

    // ---- Camera fold ------------------------------------------------------
    if lay.fold("camera", "Camera", if lens_on { on_s } else { off_s }) {
        lay.toggle("lens_bend", "Fisheye", settings.lens_bend, "", false);
        if settings.lens_bend {
            lay.slider(
                "lens_fov",
                60.0,
                170.0,
                settings.lens_fov,
                "Field of view",
                "set it to the game's FOV; clicks off the centre land elsewhere",
                &format!("{}°", settings.lens_fov.round() as i32),
                None,
                false,
                5,
            );
        }
        for (key, label, val) in [
            ("lens_noise", "Webcam noise", settings.lens_noise),
            ("lens_vignette", "Vignette", settings.lens_vignette),
            ("lens_aberration", "Chromatic aberration", settings.lens_aberration),
            ("lens_sensor", "Small sensor", settings.lens_sensor),
            ("lens_soft", "Soft corners", settings.lens_soft),
        ] {
            lay.slider(
                key,
                0.0,
                1.0,
                val,
                label,
                "",
                &format!("{}%", (val * 100.0).round() as i32),
                None,
                false,
                5,
            );
        }
    }

    // ---- Colour fold ------------------------------------------------------
    let colour_keys = [
        ("lens_saturation", "Saturation", settings.lens_saturation),
        ("lens_exposure", "Exposure", settings.lens_exposure),
        ("lens_contrast", "Contrast", settings.lens_contrast),
        ("lens_warmth", "Warmth", settings.lens_warmth),
        ("lens_tint", "Tint", settings.lens_tint),
    ];
    let changed = colour_keys
        .iter()
        .filter(|(_, _, v)| v.abs() >= 0.005)
        .count();
    let csum = if changed > 0 {
        format!("Changed: {}", changed)
    } else {
        "As it is".to_string()
    };
    if lay.fold("colour", "Colour", &csum) {
        for (key, label, val) in colour_keys {
            let vt = if key == "lens_exposure" {
                if val.abs() >= 0.005 {
                    format!("{:+.2} EV", val)
                } else {
                    "0 EV".to_string()
                }
            } else {
                let pct = (val * 100.0).round() as i32;
                if pct != 0 {
                    format!("{:+}%", pct)
                } else {
                    "0%".to_string()
                }
            };
            lay.slider(key, -1.0, 1.0, val, label, "", &vt, Some(0.0), false, 5);
        }
    }

    // ---- Source and comparison fold --------------------------------------
    let split_val = settings.split;
    let in_window = status.window_active || status.window_hwnd != 0;
    let mut src_bits = vec![if in_window {
        "Window mode".to_string()
    } else {
        "Fullscreen".to_string()
    }];
    if split_val > 0.0 {
        src_bits.push(format!("{}%", (split_val * 100.0).round() as i32));
    }
    if lay.fold("source", "Source and comparison", &src_bits.join(" · ")) {
        lay.segmented(
            "source",
            "",
            if in_window { "window" } else { "fullscreen" },
            &["fullscreen", "window"],
            &["Fullscreen", "Window mode"],
            Some(act_h),
        );
        if in_window {
            let title = if status.window_title.trim().is_empty() {
                "Window mode".to_string()
            } else {
                status.window_title.clone()
            };
            let work = if status.window_work.trim().is_empty() {
                settings.work_size_text()
            } else {
                status.window_work.clone()
            };
            let now_r = R::new(pad, lay.cy, inner_w, ctrl_h);
            lay.items.push(Item {
                key: "source_now".into(),
                rect: now_r,
                hit: Some(now_r),
                kind: HKind::Info {
                    label: title,
                    value: work,
                    cell: false,
                },
            });
            lay.cy += ctrl_h + gfx.u(8);
            let bl_label = if status.borderless {
                "Restore the frame"
            } else {
                "Borderless, full monitor"
            };
            let bl_r = R::new(pad, lay.cy, inner_w, ctrl_h);
            lay.button(
                "borderless",
                bl_label,
                bl_r,
                false,
                false,
                None,
                None,
                false,
                false,
                false,
            );
            lay.cy += ctrl_h + gfx.u(10);
        }
        lay.slider(
            "split",
            0.0,
            1.0,
            split_val,
            "Before / after wipe",
            "share of the frame left unprocessed; 0% = wipe off",
            &format!("{}%", (split_val * 100.0).round() as i32),
            None,
            false,
            11,
        );
    }
    lay.cy += gfx.u(10);

    // ---- Action strip: Screenshot / Record / Convert ---------------------
    let ik = SMALL_SIZE / FONT_SIZE;
    let icon_w = ((gfx.u(17) as f32 * ik).round() as i32) + gfx.u(9);
    let labels = [S_SCREENSHOT, S_RECORD, S_CONVERT];
    let needs: Vec<i32> = labels
        .iter()
        .map(|t| gfx.measure(t, small_size, false) + icon_w + gfx.u(16))
        .collect();
    let third = inner_w / 3;
    let mut widths: Vec<i32> = if needs.iter().all(|n| *n <= third) {
        vec![third; 3]
    } else {
        let spare = (inner_w - needs.iter().sum::<i32>()).max(0) / 3;
        needs.iter().map(|n| n + spare).collect()
    };
    let last_w = inner_w - widths[0] - widths[1];
    widths[2] = last_w;
    let mut x = pad;
    let keys = ["screenshot", "record", "convert"];
    for (idx, key) in keys.iter().enumerate() {
        let cw = widths[idx];
        let r = R::new(x, lay.cy, cw, act_h);
        let pair = if idx == 0 {
            PairPos::Left
        } else if idx == 2 {
            PairPos::Right
        } else {
            PairPos::Mid
        };
        lay.button(
            key,
            labels[idx],
            r,
            false,
            false,
            Some(pair),
            Some(key),
            false,
            false,
            false,
        );
        x += cw;
    }
    lay.cy += act_h + gfx.u(8);

    // ---- Footer ----------------------------------------------------------
    lay.cy += gfx.u(6);
    lay.rule_rel = R::new(pad, lay.cy, inner_w, 1);
    lay.cy += gfx.u(14);
    let exit_r = R::new(pad, lay.cy, inner_w, act_h);
    lay.items.push(Item {
        key: "exit".into(),
        rect: exit_r,
        hit: Some(exit_r),
        kind: HKind::Action {
            label: S_QUIT.into(),
            danger: true,
            square: true,
            square_danger: true,
        },
    });
    lay.cy += act_h + pad;

    finish_layout(
        lay,
        w,
        inner_w,
        pad,
        ctrl_h,
        screen_w,
        screen_h,
        scroll_in,
        open_choice,
        opt_scroll_in,
        opt_index_in,
    )
}

fn layout_windows(
    lay: &mut Lay,
    cy_in: i32,
    windows: &[winutil::WindowInfo],
    status: &Status,
    inner_w: i32,
    pad: i32,
) {
    lay.cy = cy_in;
    lay.section("Windows");
    if windows.is_empty() {
        let r = R::new(pad, lay.cy, inner_w, lay.u(ACTION_H));
        lay.items.push(Item {
            key: "no_windows".into(),
            rect: r,
            hit: None,
            kind: HKind::Button {
                label: "No windows".into(),
                filled: false,
                flat: false,
                pair: None,
                icon: None,
                small: false,
                segment: false,
                disabled: true,
            },
        });
        lay.cy += lay.u(ACTION_H) + lay.u(PAD);
    } else {
        let row_h = lay.u(CTRL_H) + lay.u(8);
        for w in windows {
            let r = R::new(pad, lay.cy, inner_w, row_h);
            let size = if w.w > 0 && w.h > 0 {
                format!("{}x{}", w.w, w.h)
            } else {
                String::new()
            };
            lay.items.push(Item {
                key: format!("window_row:{}", w.hwnd),
                rect: r,
                hit: Some(r),
                kind: HKind::WindowRow {
                    title: w.title.clone(),
                    size,
                    selected: status.window_active && status.window_hwnd == w.hwnd,
                },
            });
            lay.cy += row_h + lay.u(4);
        }
        lay.cy += lay.u(4);
    }
    lay.cy += lay.u(6);
    lay.rule_rel = R::new(pad, lay.cy, inner_w, 1);
    lay.cy += lay.u(14);
    let bgap = lay.u(8);
    let bw = (inner_w - bgap) / 2;
    let bh = lay.u(ACTION_H);
    let back_r = R::new(pad, lay.cy, bw, bh);
    lay.items.push(Item {
        key: "back".into(),
        rect: back_r,
        hit: Some(back_r),
        kind: HKind::Action {
            label: "Back".into(),
            danger: false,
            square: false,
            square_danger: false,
        },
    });
    let ref_r = R::new(pad + bw + bgap, lay.cy, inner_w - bw - bgap, bh);
    lay.items.push(Item {
        key: "refresh_windows".into(),
        rect: ref_r,
        hit: Some(ref_r),
        kind: HKind::Action {
            label: "Refresh list".into(),
            danger: false,
            square: false,
            square_danger: false,
        },
    });
    lay.cy += bh + lay.u(PAD);
}

#[allow(clippy::too_many_arguments)]
fn layout_settings(
    lay: &mut Lay,
    cy_in: i32,
    tab: usize,
    capturing: Option<&str>,
    _w: i32,
    inner_w: i32,
    pad: i32,
) {
    lay.cy = cy_in;
    let settings = lay.settings;
    let tabs = [
        ("capture", "Capture"),
        ("rec", "Media"),
        ("keys", "Keys"),
        ("app", "Program"),
    ];
    let tab_h = lay.u(15) + 2 * lay.u(10);
    let tab_w = inner_w / tabs.len() as i32;
    for (idx, (key, label)) in tabs.iter().enumerate() {
        let cw = if idx < tabs.len() - 1 {
            tab_w
        } else {
            inner_w - tab_w * (tabs.len() as i32 - 1)
        };
        let r = R::new(pad + idx as i32 * tab_w, lay.cy, cw, tab_h);
        lay.tab(key, label, r, idx == tab);
    }
    lay.cy += tab_h + lay.u(4);

    let path_row = |lay: &mut Lay, key: &str, path: &str, dialog_title: &str| {
        let _ = dialog_title;
        let bgap = lay.u(8);
        let btn_w = lay.u(120).max(inner_w / 3);
        let path_r = R::new(pad, lay.cy, inner_w - btn_w - bgap, lay.ctrl_h);
        let shown = if path.trim().is_empty() {
            "(default)".to_string()
        } else {
            path.to_string()
        };
        lay.items.push(Item {
            key: format!("{}_path", key),
            rect: path_r,
            hit: None,
            kind: HKind::Info {
                label: String::new(),
                value: shown,
                cell: false,
            },
        });
        let btn_r = R::new(pad + inner_w - btn_w, lay.cy, btn_w, lay.ctrl_h);
        lay.button(
            key,
            "Change folder...",
            btn_r,
            false,
            false,
            None,
            None,
            true,
            false,
            false,
        );
        lay.cy += lay.ctrl_h + lay.gap;
    };

    match tab {
        0 => {
            // ---- Capture -------------------------------------------------
            lay.section("capture");
            let monitors = winutil::list_monitors();
            let monitors = if monitors.is_empty() {
                vec![format!("Display 1 ({}x{})", settings.full_w, settings.full_h)]
            } else {
                monitors
            };
            let mopts: Vec<String> = (0..monitors.len()).map(|i| i.to_string()).collect();
            let mopt_refs: Vec<&str> = mopts.iter().map(|s| s.as_str()).collect();
            let cur_mon = settings.monitor.to_string();
            lay.choice(
                "monitor",
                "Monitor",
                &cur_mon,
                &mopt_refs,
                monitors.clone(),
                if monitors.len() > 1 {
                    "a layer over the whole monitor - it cannot be dragged"
                } else {
                    ""
                },
            );
            if !lay.status.gpu_name.is_empty() {
                let r = R::new(pad, lay.cy, inner_w, lay.label_h);
                lay.items.push(Item {
                    key: "capture_gpu".into(),
                    rect: r,
                    hit: None,
                    kind: HKind::Info {
                        label: "GPU".into(),
                        value: lay.status.gpu_name.clone(),
                        cell: false,
                    },
                });
                lay.cy += lay.label_h + lay.u(4);
            }
            lay.toggle(
                "hdr",
                "HDR compatibility (experimental)",
                settings.hdr,
                "captures an HDR screen in FP16; restarts the worker",
                false,
            );
            lay.toggle(
                "window_follow",
                "Follow the focused window",
                settings.window_follow,
                "Window mode: the window in focus for 2.5 s becomes the source",
                false,
            );
            lay.choice(
                "motion_backend",
                "Motion estimation",
                &settings.motion_backend,
                &["nvofa", "cpu"],
                vec!["NVOFA".into(), "CPU DIS".into()],
                "Restarts worker; CPU fallback if unavailable",
            );
            lay.choice(
                "screenshot_mode",
                "Screenshot saving",
                &settings.screenshot_mode,
                &["ask", "auto"],
                vec!["Save As".into(), "Save automatically".into()],
                "",
            );
            lay.segmented(
                "screenshot_format",
                "Screenshot format",
                &settings.screenshot_format,
                &["png", "jpg"],
                &["PNG", "JPG"],
                None,
            );
            path_row(lay, "shot_dir", &settings.screenshot_dir, "Screenshot folder");
        }
        1 => {
            // ---- Media: recording, frame counter, conversion ------------
            lay.section("recording");
            let mut rec_label = "Recording folder...".to_string();
            if !settings.recording_dir.is_empty() {
                rec_label = format!("{}  ·  {}", rec_label, settings.recording_dir);
            }
            let r = R::new(pad, lay.cy, inner_w, lay.ctrl_h);
            lay.button(
                "record_dir",
                &rec_label,
                r,
                false,
                false,
                None,
                None,
                false,
                false,
                false,
            );
            lay.cy += lay.ctrl_h + lay.gap;
            lay.toggle(
                "gpu_record",
                "Record on the GPU",
                settings.gpu_record,
                "no FPS cost; the menu is not recorded",
                false,
            );
            lay.toggle(
                "record_audio",
                "Record audio",
                settings.record_audio,
                "",
                false,
            );
            lay.segmented(
                "record_codec",
                "Recording codec",
                &settings.record_codec,
                &["auto", "av1", "hevc", "h264"],
                &["Auto", "AV1", "HEVC", "H.264"],
                None,
            );
            lay.toggle(
                "spout",
                "Spout2 output (OBS)",
                settings.spout,
                "adds a Spout2 Capture source in OBS, in any mode",
                false,
            );
            lay.toggle(
                "rec_indicator",
                "Recording indicator",
                settings.rec_indicator,
                "",
                false,
            );
            lay.segmented(
                "fps_overlay",
                "Frame counter",
                &settings.fps_overlay,
                &["off", "tl", "tr", "bl", "br"],
                &["—", "↖", "↗", "↙", "↘"],
                None,
            );
            lay.section("file conversion");
            let r = R::new(pad, lay.cy, inner_w, lay.ctrl_h);
            lay.button(
                "convert",
                "Convert a file...",
                r,
                false,
                false,
                None,
                None,
                false,
                false,
                false,
            );
            lay.cy += lay.ctrl_h + lay.gap;
            lay.note(
                "convert_hint",
                "the picture your sliders are set to, applied to a file",
            );
            lay.segmented(
                "convert_dest",
                "Destination",
                &settings.convert_dest,
                &["source", "folder"],
                &["Next to the file", "Folder"],
                None,
            );
            if settings.convert_dest == "folder" {
                path_row(lay, "convert_dir", &settings.convert_dir, "Conversion folder");
            }
            lay.segmented(
                "convert_codec",
                "Codec",
                &settings.convert_codec,
                &["auto", "av1", "hevc", "h264"],
                &["Auto", "AV1", "HEVC", "H.264"],
                None,
            );
            lay.segmented(
                "convert_quality",
                "Quality",
                &settings.convert_quality,
                &["high", "balanced", "small"],
                &["High", "Balanced", "Small"],
                None,
            );
            lay.segmented(
                "convert_image_format",
                "Images",
                &settings.convert_image_format,
                &["keep", "png", "jpg"],
                &["Keep", "PNG", "JPG"],
                None,
            );
            lay.toggle(
                "convert_audio",
                "Audio",
                settings.convert_audio,
                "",
                false,
            );
        }
        2 => {
            // ---- Keys ----------------------------------------------------
            lay.section("hotkeys");
            lay.toggle(
                "hotkeys_enabled",
                "Global hotkeys",
                settings.hotkeys_enabled,
                "the numpad is free for other programs while they are off",
                false,
            );
            for (cmd, label, default) in crate::hotkeys::HOTKEY_ROWS {
                let raw = settings
                    .hotkeys
                    .get(cmd)
                    .cloned()
                    .unwrap_or_else(|| default.to_string());
                let key_text = if raw.trim().is_empty() || raw.trim() == "—" {
                    "none".to_string()
                } else {
                    raw
                };
                lay.hotkey(cmd, label, &key_text, capturing == Some(cmd));
            }
            lay.cy += lay.u(8);
            lay.note(
                "keys_hint",
                "the keys live here, and nowhere else in the menu\nBackspace clears a key",
            );
        }
        _ => {
            // ---- Program ------------------------------------------------
            lay.section("behaviour");
            lay.toggle(
                "open_on_start",
                "Open menu on launch",
                settings.open_menu_on_start,
                "",
                false,
            );
            lay.toggle(
                "autostart",
                "Autostart with Windows",
                settings.autostart,
                "",
                false,
            );
            lay.toggle(
                "tray_on_minimise",
                "Minimise to tray",
                settings.tray_on_minimise,
                "the neural pass keeps running in the tray",
                false,
            );
            lay.toggle(
                "tray_on_close",
                "Close to tray",
                settings.tray_on_close,
                "",
                false,
            );
            lay.toggle(
                "keep_speed_when_hidden",
                "Keep full speed when hidden",
                settings.keep_speed_when_hidden,
                "costs power and heat",
                false,
            );
            lay.toggle(
                "dim_on_rebuild",
                "Dim while rebuilding",
                settings.dim_on_rebuild,
                "",
                false,
            );
            lay.section("appearance");
            let langs = [
                ("en", "English"),
                ("ru", "Русский"),
                ("fr", "Français"),
                ("de", "Deutsch"),
                ("es", "Español"),
                ("it", "Italiano"),
                ("pt", "Português"),
                ("pl", "Polski"),
                ("uk", "Українська"),
                ("zh", "中文"),
                ("ja", "日本語"),
                ("ko", "한국어"),
            ];
            let lopts: Vec<&str> = langs.iter().map(|(c, _)| *c).collect();
            let llabels: Vec<String> = langs.iter().map(|(_, l)| l.to_string()).collect();
            lay.choice(
                "lang",
                "Language",
                &settings.lang,
                &lopts,
                llabels,
                "",
            );
            lay.segmented(
                "theme",
                "Theme",
                &settings.theme,
                &["light", "dark", "contrast"],
                &["Light", "Dark", "Contrast"],
                None,
            );
            lay.segmented(
                "notifications",
                "Notifications",
                &settings.notifications,
                &["all", "errors", "none"],
                &["All", "Errors", "None"],
                None,
            );
            lay.segmented(
                "process_priority",
                "Process priority",
                &settings.process_priority,
                &["normal", "above_normal", "high"],
                &["Normal", "Above normal", "High"],
                None,
            );
            let steps = ["0.8", "0.9", "1", "1.15", "1.3"];
            let step = steps
                .iter()
                .min_by(|a, b| {
                    let da = (a.parse::<f32>().unwrap_or(1.0) - settings.menu_scale).abs();
                    let db = (b.parse::<f32>().unwrap_or(1.0) - settings.menu_scale).abs();
                    da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                })
                .copied()
                .unwrap_or("1");
            lay.segmented(
                "menu_scale",
                "Scale",
                step,
                &steps,
                &["80%", "90%", "100%", "115%", "130%"],
                None,
            );

            lay.section("about");
            let about_rows = [
                ("about_version", "Version", APP_VERSION.to_string()),
                (
                    "about_gpu",
                    "GPU",
                    if lay.status.gpu_name.is_empty() {
                        "—".to_string()
                    } else {
                        lay.status.gpu_name.clone()
                    },
                ),
                ("about_driver", "Driver", "NVIDIA".to_string()),
                ("about_windows", "Windows", "Windows".to_string()),
                (
                    "about_compat",
                    "Compatibility",
                    if lay.status.nr_ready {
                        "validated".to_string()
                    } else {
                        "not run".to_string()
                    },
                ),
            ];
            for (key, label, value) in about_rows {
                let r = R::new(pad, lay.cy, inner_w, lay.label_h);
                lay.items.push(Item {
                    key: key.to_string(),
                    rect: r,
                    hit: None,
                    kind: HKind::Info {
                        label: label.to_string(),
                        value,
                        cell: false,
                    },
                });
                lay.cy += lay.label_h + lay.u(4);
            }
            lay.cy += lay.u(4);
            for (key, label) in [
                ("diagnostics", "Create diagnostic package"),
                ("diagnostics_open", "Open diagnostic package folder"),
                ("channel", "Channel: @perseval_BLR"),
            ] {
                let r = R::new(pad, lay.cy, inner_w, lay.act_h);
                lay.button(
                    key,
                    label,
                    r,
                    false,
                    false,
                    None,
                    None,
                    false,
                    false,
                    false,
                );
                lay.cy += lay.act_h + lay.u(6);
            }
        }
    }

    // Footer: Back, matching the original settings page.
    lay.cy += lay.u(6);
    lay.rule_rel = R::new(pad, lay.cy, inner_w, 1);
    lay.cy += lay.u(14);
    let back_r = R::new(pad, lay.cy, inner_w, lay.act_h);
    lay.items.push(Item {
        key: "back".into(),
        rect: back_r,
        hit: Some(back_r),
        kind: HKind::Action {
            label: "Back".into(),
            danger: false,
            square: false,
            square_danger: false,
        },
    });
    lay.cy += lay.act_h + lay.pad;
}

#[allow(clippy::too_many_arguments)]
fn finish_layout(
    mut lay: Lay,
    w: i32,
    inner_w: i32,
    pad: i32,
    ctrl_h: i32,
    screen_w: i32,
    screen_h: i32,
    scroll_in: i32,
    open_choice: Option<&str>,
    opt_scroll_in: i32,
    opt_index_in: i32,
) -> Layout {
    let gfx = lay.gfx;
    let settings = lay.settings;
    // ---- Panel rect, scroll clamp, coordinate translation ---------------
    let content_h = lay.cy;
    let title_h = gfx.u(TITLE_H);
    let min_h = title_h + gfx.u(140);
    let mut h = settings.menu_height.unwrap_or(content_h);
    h = h.min(content_h).min((screen_h - gfx.u(40)).max(0));
    h = h.max(min_h.min(content_h));
    let max_scroll = (content_h - h).max(0);
    let scroll = scroll_in.clamp(0, max_scroll);
    let mut x = (screen_w - w) / 2 + settings.menu_offset[0];
    let mut y = (screen_h - h) / 2 + settings.menu_offset[1];
    x = x.clamp(0, (screen_w - w).max(0));
    y = y.clamp(0, (screen_h - h).max(0));
    let panel = R::new(x, y, w, h);
    let title_bar = R::new(x, y, w, title_h);
    let grip_sz = gfx.u(26);
    let grip = R::new(x + w - grip_sz, y + h - grip_sz, grip_sz, grip_sz);
    let edge_sz = gfx.u(7);
    let edge = R::new(x, y + h - edge_sz, (w - grip_sz).max(0), edge_sz);
    let viewport = R::new(x, y + title_h, w, (h - title_h).max(0));
    let sy = y - scroll;

    let mut items = std::mem::take(&mut lay.items);
    for it in items.iter_mut() {
        if matches!(it.kind, HKind::Icon { .. }) {
            it.rect = it.rect.moved(x, y);
            if let Some(h) = it.hit {
                it.hit = Some(h.moved(x, y));
            }
        } else {
            it.rect = it.rect.moved(x, sy);
            if let Some(h) = it.hit {
                it.hit = Some(h.moved(x, sy));
            }
        }
    }
    let seg_groups: Vec<(R, Vec<i32>)> = std::mem::take(&mut lay.seg_groups)
        .into_iter()
        .map(|(r, s)| (r.moved(x, sy), s))
        .collect();
    let stats = lay.stats_rel.moved(x, sy);
    let rule = lay.rule_rel.moved(x, sy);

    // Scrollbar (only when the content is taller than the panel).
    let (scroll_track, scroll_thumb) = if max_scroll > 0 {
        let bar_w = gfx.u(3).max(2);
        let track = R::new(
            x + w - gfx.u(7) - bar_w,
            y + title_h + gfx.u(4),
            bar_w,
            (viewport.h - gfx.u(8)).max(1),
        );
        let thumb_h = gfx
            .u(26)
            .max((track.h as f32 * viewport.h as f32 / content_h.max(1) as f32) as i32);
        let travel = (track.h - thumb_h).max(0);
        let ty = track.y
            + (travel as f32 * (scroll as f32 / max_scroll as f32)).round() as i32;
        (track, R::new(track.x, ty, bar_w, thumb_h))
    } else {
        (R::new(0, 0, 0, 0), R::new(0, 0, 0, 0))
    };

    // Expanded drop-down list.
    let mut options = Vec::new();
    let mut opt_track = R::new(0, 0, 0, 0);
    let mut opt_thumb = R::new(0, 0, 0, 0);
    let mut opt_max_scroll = 0;
    if let Some(open_key) = open_choice {
        if let Some(src) = items
            .iter()
            .find(|i| matches!(i.kind, HKind::Choice { .. }) && i.key == open_key)
        {
            if let HKind::Choice {
                current,
                options: opts,
                labels,
                label_h: lh,
                ..
            } = &src.kind
            {
                let strip = R::new(src.rect.x, src.rect.y + *lh, src.rect.w, ctrl_h);
                let oh = ctrl_h + gfx.u(6);
                let total = opts.len();
                let down_room = viewport.bottom() - strip.bottom() - gfx.u(8);
                let up_room = strip.y - viewport.y - gfx.u(8);
                let open_up = down_room < 2 * oh && up_room > down_room;
                let room = if open_up { up_room } else { down_room };
                let max_rows = (room / oh).max(1);
                let fits_viewport = (viewport.h / oh).max(1);
                let visible = total.min(max_rows as usize).min(fits_viewport as usize);
                opt_max_scroll = (total.saturating_sub(visible)) as i32;
                let opt_scroll = opt_scroll_in.clamp(0, opt_max_scroll);
                let opt_index = opt_index_in.clamp(0, total.saturating_sub(1) as i32);
                let mut base_y = if open_up {
                    strip.y - gfx.u(4) - visible as i32 * oh
                } else {
                    strip.bottom() + gfx.u(4)
                };
                base_y = base_y.max(viewport.y);
                base_y = base_y.min(viewport.bottom() - visible as i32 * oh);
                opt_track = R::new(
                    strip.right() - gfx.u(7) - gfx.u(3).max(2),
                    base_y,
                    gfx.u(3).max(2),
                    visible as i32 * oh,
                );
                if opt_max_scroll > 0 && total > 0 {
                    let thumb_h = gfx.u(12).max(
                        (opt_track.h as f32 * visible as f32 / total as f32) as i32,
                    );
                    let travel = (opt_track.h - thumb_h).max(0);
                    let ty = opt_track.y
                        + (travel as f32
                            * (opt_scroll as f32 / opt_max_scroll as f32))
                            .round() as i32;
                    opt_thumb = R::new(opt_track.x, ty, opt_track.w, thumb_h);
                }
                for idx in (opt_scroll as usize)
                    .min(total)
                    .saturating_sub(0)
                    ..(opt_scroll as usize + visible).min(total)
                {
                    let payload = opts[idx].clone();
                    let label = labels
                        .get(idx)
                        .cloned()
                        .unwrap_or_else(|| payload.clone());
                    options.push(OptItem {
                        key: open_key.to_string(),
                        rect: R::new(
                            strip.x,
                            base_y + (idx as i32 - opt_scroll) * oh,
                            strip.w,
                            oh,
                        ),
                        label,
                        selected: payload == *current,
                        highlighted: idx as i32 == opt_index,
                        payload,
                    });
                }
            }
        }
    }

    Layout {
        panel,
        title_bar,
        grip,
        edge,
        viewport,
        content_h,
        max_scroll,
        scroll,
        scroll_track,
        scroll_thumb,
        stats,
        rule,
        items,
        options,
        opt_track,
        opt_thumb,
        opt_max_scroll,
        seg_groups,
        is_bar: false,
    }
}


fn layout_bar(
    gfx: &Gfx,
    settings: &Settings,
    _status: &Status,
    screen_w: i32,
    screen_h: i32,
    small_size: i32,
) -> Layout {
    let h = gfx.u(BAR_H);
    let edge = gfx.u(8);
    let gap = gfx.u(6);
    let btn_h = h - 2 * edge;
    let handle_w = gfx.u(26);
    let fg = settings.frame_generation;
    let multiplier = settings.frame_multiplier.clamp(2, 6);
    let vsr = crate::rtx_vsr::snapshot();
    let tiles = [
        ("rtx_vsr", "RTX VSR".to_string(), vsr.on()),
        ("nr", "NR".to_string(), settings.nr_on),
        (
            "frame_generation",
            if fg {
                format!("FG ×{}", multiplier)
            } else {
                "FG".to_string()
            },
            fg,
        ),
        ("boost", "Boost".to_string(), settings.nr_small),
        ("reflex2", "Reflex 2".to_string(), settings.reflex2),
        ("lens", "Camera".to_string(), settings.lens),
    ];
    let mut items: Vec<Item> = Vec::new();
    let mut x = edge + handle_w + gap;
    for (key, label, on) in tiles {
        let tw = gfx.measure(&label, small_size, false) + gfx.u(24);
        let r = R::new(x, edge, tw, btn_h);
        items.push(Item {
            key: key.to_string(),
            rect: r,
            hit: Some(r),
            kind: HKind::Tile {
                label,
                value_text: String::new(),
                on,
                compact: true,
            },
        });
        x += tw + gap;
    }
    x += gfx.u(6);
    for key in ["screenshot", "record"] {
        let r = R::new(x, edge, btn_h, btn_h);
        items.push(Item {
            key: key.to_string(),
            rect: r,
            hit: Some(r),
            kind: HKind::Button {
                label: if key == "screenshot" {
                    S_SCREENSHOT.into()
                } else {
                    S_RECORD.into()
                },
                filled: false,
                flat: false,
                pair: None,
                icon: Some(key.to_string()),
                small: false,
                segment: false,
                disabled: false,
            },
        });
        x += btn_h + gap;
    }
    x += gfx.u(6);
    for key in ["mini", "min"] {
        let r = R::new(x, edge, btn_h, btn_h);
        items.push(Item {
            key: key.to_string(),
            rect: r,
            hit: Some(r),
            kind: HKind::Icon {
                name: key.to_string(),
            },
        });
        x += btn_h + gap;
    }
    let w = x - gap + edge;
    let mut bx = (screen_w - w) / 2 + settings.menu_bar_offset[0];
    let mut by = gfx.u(12) + settings.menu_bar_offset[1];
    bx = bx.clamp(0, (screen_w - w).max(0));
    by = by.clamp(0, (screen_h - h).max(0));
    for it in items.iter_mut() {
        it.rect = it.rect.moved(bx, by);
        if let Some(hh) = it.hit {
            it.hit = Some(hh.moved(bx, by));
        }
    }
    let panel = R::new(bx, by, w, h);
    let title_bar = R::new(bx, by, edge + handle_w, h);
    let empty = R::new(0, 0, 0, 0);
    Layout {
        panel,
        title_bar,
        grip: empty,
        edge: empty,
        viewport: panel,
        content_h: h,
        max_scroll: 0,
        scroll: 0,
        scroll_track: empty,
        scroll_thumb: empty,
        stats: empty,
        rule: empty,
        items,
        options: Vec::new(),
        opt_track: empty,
        opt_thumb: empty,
        opt_max_scroll: 0,
        seg_groups: Vec::new(),
        is_bar: true,
    }
}

// ---------------------------------------------------------------------------
// Status text helpers
// ---------------------------------------------------------------------------

fn gpu_failed(status: &Status) -> bool {
    !status.nr_ready && status.nr_result != 0
}

fn status_readings(settings: &Settings, status: &Status) -> Vec<String> {
    if gpu_failed(status) && settings.nr_on {
        return Vec::new();
    }
    let paused = !settings.nr_on;
    let mut out = Vec::new();
    let fps = if status.frames > 0 {
        Some(status.source_fps)
    } else {
        None
    };
    let nr_text = match fps {
        Some(v) => format!("{:.1}", v),
        None => "—".to_string(),
    };
    let shown = status.fg_display_fps.filter(|v| *v > 0.0);
    let has_fg = shown.is_some();
    if !paused && has_fg {
        out.push(format!("FG {:.0} ({})", shown.unwrap(), nr_text));
    } else if !paused {
        out.push(format!("NR {}", nr_text));
    }
    if has_fg && paused {
        out.push(format!("FG {:.0}", shown.unwrap()));
    }
    out
}

fn status_text(settings: &Settings, status: &Status) -> String {
    let paused = !settings.nr_on;
    let failed = gpu_failed(status) && !paused;
    let framegen = settings.frame_generation && paused;
    if framegen && status.fg_display_fps.is_some() {
        return "frame generation".into();
    }
    if paused {
        if framegen {
            return "frame generation starting".into();
        }
        return "not processing".into();
    }
    if failed {
        return "no neural pass".into();
    }
    if let Some(err) = &status.error {
        if err.starts_with("OUT1 failed") {
            return "NR is on, but the worker is not processing - restart it or pick another source".into();
        }
    }
    "processing".into()
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

#[derive(Clone, PartialEq, Eq)]
enum Hover {
    None,
    Title,
    Grip,
    Edge,
    Scroll,
    Icon(usize),
    Item(usize),
    Option(usize),
}

fn item_zone(it: &Item) -> Option<R> {
    match &it.kind {
        HKind::Toggle { segments_only, .. } if *segments_only => None,
        HKind::Section { .. } | HKind::Note { .. } => None,
        HKind::Icon { .. } => it.hit,
        _ => it.hit.or(Some(it.rect)),
    }
}

fn hit_test(layout: &Layout, px: f32, py: f32) -> Hover {
    // Icons sit in the title bar and win over the title drag zone.
    for (idx, it) in layout.items.iter().enumerate() {
        if matches!(it.kind, HKind::Icon { .. }) && it.rect.contains(px, py) {
            return Hover::Icon(idx);
        }
    }
    if layout.grip.w > 0 && layout.grip.contains(px, py) {
        return Hover::Grip;
    }
    if layout.edge.w > 0 && layout.edge.contains(px, py) {
        return Hover::Edge;
    }
    if layout.title_bar.contains(px, py) {
        return Hover::Title;
    }
    if layout.viewport.h > 0 && !layout.viewport.contains(px, py) {
        return Hover::None;
    }
    if layout.max_scroll > 0 && layout.scroll_track.h > 0 {
        let sb = R::new(
            layout.scroll_track.x - 10,
            layout.scroll_track.y,
            layout.scroll_track.w + 20,
            layout.scroll_track.h,
        );
        if sb.contains(px, py) {
            return Hover::Scroll;
        }
    }
    for (idx, opt) in layout.options.iter().enumerate() {
        if opt.rect.contains(px, py) {
            return Hover::Option(idx);
        }
    }
    let mut best: Option<(i32, usize)> = None;
    for (idx, it) in layout.items.iter().enumerate() {
        if matches!(it.kind, HKind::Icon { .. }) {
            continue;
        }
        let Some(zone) = item_zone(it) else {
            continue;
        };
        if !zone.contains(px, py) {
            continue;
        }
        if let HKind::Toggle { hint, .. } = &it.kind {
            if !hint.is_empty() {
                // A hint below the switch is a caption, not a hit target.
                // The switch hit rect already stops at the control height.
            }
        }
        // Segmented group: no interactive cell? still whole rect.
        let area = zone.w.max(1) * zone.h.max(1);
        if best.map(|(ba, _)| area < ba).unwrap_or(true) {
            best = Some((area, idx));
        }
    }
    match best {
        Some((_, idx)) => Hover::Item(idx),
        None => Hover::None,
    }
}

fn draw_number_cell(
    p: &egui::Painter,
    gfx: &Gfx,
    pal: &Palette,
    text: &str,
    right: i32,
    mid_y: i32,
    mono_size: i32,
) -> i32 {
    let tw = gfx.measure(text, mono_size, true);
    let th = gfx.line_h(mono_size, true);
    let pad_x = gfx.u(NUM_CELL_PAD_X);
    let pad_y = gfx.u(NUM_CELL_PAD_Y);
    let w = tw + 2 * pad_x;
    let h = th + 2 * pad_y;
    let rect = R::new(right - w, mid_y - h / 2, w, h);
    pr_rect(p, &rect, gfx.u(4), pal.surface);
    pr_stroke(p, &rect, gfx.u(4), gfx.u(1) as f32, pal.border);
    ptext(
        p,
        gfx,
        text,
        (rect.x + pad_x) as f32,
        (rect.y + pad_y) as f32,
        mono_size,
        true,
        pal.text,
        Align2::LEFT_TOP,
    );
    rect.x
}

#[allow(clippy::too_many_arguments)]
fn draw_action_icon(
    p: &egui::Painter,
    gfx: &Gfx,
    pal: &Palette,
    key: &str,
    cx: f32,
    cy: f32,
    k: f32,
) {
    let col = pal.text;
    let uu = |base: f32| -> f32 {
        ((gfx.u(base) as f32) * k).round().max(1.0)
    };
    let w = if uu(2.0) < 2.0 { 1.0 } else { 2.0 };
    match key {
        "screenshot" => {
            let bw = uu(17.0);
            let bh = uu(15.0);
            let x0 = cx - bw / 2.0;
            let y0 = cy - bh / 2.0;
            let body = R::new(
                x0.round() as i32,
                (y0 + uu(4.0)).round() as i32,
                bw as i32,
                (bh - uu(4.0)) as i32,
            );
            p.rect_stroke(body.to_rect(), rr(uu(2.0) as i32), Stroke::new(w, col), StrokeKind::Inside);
            ppoly(
                p,
                &[
                    (x0 + uu(3.0), y0 + uu(4.0)),
                    (x0 + uu(6.0), y0 + uu(1.0)),
                    (x0 + uu(11.0), y0 + uu(1.0)),
                    (x0 + uu(14.0), y0 + uu(4.0)),
                ],
                true,
                w,
                col,
            );
            p.circle_stroke(Pos2::new(cx, cy + uu(2.0)), uu(3.0), Stroke::new(w, col));
        }
        "record" => {
            p.circle_stroke(Pos2::new(cx, cy), uu(6.0), Stroke::new(w, col));
            p.circle_filled(Pos2::new(cx, cy), uu(3.0), pal.danger);
        }
        "convert" => {
            let bw = uu(12.0);
            let bh = uu(15.0);
            let x0 = cx - uu(17.0) / 2.0;
            let y0 = cy - bh / 2.0;
            let fold = uu(4.0);
            ppoly(
                p,
                &[
                    (x0, y0),
                    (x0 + bw - fold, y0),
                    (x0 + bw, y0 + fold),
                    (x0 + bw, y0 + bh),
                    (x0, y0 + bh),
                ],
                true,
                w,
                col,
            );
            pline(p, x0 + bw - fold, y0, x0 + bw - fold, y0 + fold, w, col);
            pline(p, x0 + bw - fold, y0 + fold, x0 + bw, y0 + fold, w, col);
            let ay = cy + uu(2.0);
            pline(p, x0 + uu(3.0), ay, x0 + uu(17.0), ay, w, col);
            ppoly(
                p,
                &[
                    (x0 + uu(14.0), ay - uu(3.0)),
                    (x0 + uu(17.0), ay),
                    (x0 + uu(14.0), ay + uu(3.0)),
                ],
                false,
                w,
                col,
            );
        }
        _ => {}
    }
}

fn draw_state_square(p: &egui::Painter, gfx: &Gfx, pal: &Palette, x: i32, cy: i32, filled: bool, hollow: bool, danger: bool) {
    let size = gfx.u(7);
    let boxr = R::new(x, cy - size / 2, size, size);
    if filled {
        pr_rect(p, &boxr, 0, if danger { pal.danger } else { pal.accent });
    } else if hollow {
        pr_stroke(p, &boxr, 0, gfx.u(1) as f32, pal.muted);
    } else {
        pr_rect(p, &boxr, 0, pal.muted);
    }
}

fn draw_icon(
    p: &egui::Painter,
    gfx: &Gfx,
    pal: &Palette,
    it: &Item,
    hot: bool,
    mini_on: bool,
) {
    let HKind::Icon { name } = &it.kind else { return };
    let rect = it.rect;
    let radius = gfx.u(8);
    if hot {
        pr_rect(p, &rect, radius, pal.surface);
    }
    let col = if hot { pal.accent } else { pal.text };
    pr_stroke(
        p,
        &rect,
        radius,
        gfx.u(1).max(1) as f32,
        if hot { pal.accent } else { pal.border },
    );
    let cx = rect.cx() as f32;
    let cy = rect.cy() as f32;
    let lw = gfx.u(2).max(2) as f32;
    match name.as_str() {
        "help" => {
            ptext(p, gfx, "?", cx, cy, gfx.u(FONT_SIZE), false, col, Align2::CENTER_CENTER);
        }
        "mini" => {
            let w1 = gfx.u(13);
            let w2 = gfx.u(7);
            let h = gfx.u(4);
            let top = R::new(
                rect.cx() - w1 / 2,
                rect.cy() - h - gfx.u(2),
                w1,
                h,
            );
            let low = R::new(rect.cx() - w1 / 2, rect.cy() + gfx.u(2), w2, h);
            let fill_w = if mini_on { 0 } else { gfx.u(1).max(1) } as f32;
            for r in [top, low] {
                if fill_w <= 0.0 {
                    pr_rect(p, &r, gfx.u(1), col);
                } else {
                    pr_stroke(p, &r, gfx.u(1), fill_w, col);
                }
            }
        }
        "x" => {
            let d = gfx.u(5).max(3) as f32;
            pline(p, cx - d, cy - d, cx + d, cy + d, lw, col);
            pline(p, cx + d, cy - d, cx - d, cy + d, lw, col);
        }
        "min" => {
            let half = gfx.u(7).max(5) as f32;
            pline(p, cx - half, cy, cx + half, cy, lw, col);
        }
        _ => {
            // Gear: three slider lines with knobs.
            let half = gfx.u(7).max(5) as f32;
            let step = gfx.u(5).max(3) as f32;
            let knobs = [0.65f32, 0.35, 0.55];
            for (i, kx) in knobs.iter().enumerate() {
                let ly = cy + (i as f32 - 1.0) * step;
                pline(p, cx - half, ly, cx + half, ly, gfx.u(1).max(1) as f32, col);
                let px = (cx - half + 2.0 * half * kx).round();
                let rad = gfx.u(2).max(2) as f32;
                p.circle_filled(Pos2::new(px, ly), rad, pal.bg);
                p.circle_stroke(Pos2::new(px, ly), rad, Stroke::new(gfx.u(1).max(1) as f32, col));
            }
        }
    }
}

fn draw_stats(
    p: &egui::Painter,
    gfx: &Gfx,
    pal: &Palette,
    lay: &Layout,
    settings: &Settings,
    status: &Status,
) {
    let rect = lay.stats;
    if rect.w <= 0 {
        return;
    }
    pr_rect(p, &rect, gfx.u(RADIUS / 2.0), pal.surface);
    let pad = gfx.u(STAT_PAD);
    let paused = !settings.nr_on;
    let failed = gpu_failed(status);
    let dot = if paused || (!status.nr_ready && !failed) {
        pal.muted
    } else if failed {
        pal.danger
    } else {
        pal.ok
    };
    let rad = gfx.u(4).max(3);
    let cyr = rect.cy();
    p.circle_filled(
        Pos2::new((rect.x + pad + rad) as f32, cyr as f32),
        rad as f32,
        dot,
    );
    let label = status_text(settings, status);
    let lx = rect.x + pad + rad * 2 + gfx.u(9);
    let label_w = gfx.measure(&label, gfx.u(SMALL_SIZE), false);
    ptext(
        p,
        gfx,
        &label,
        lx as f32,
        cyr as f32,
        gfx.u(SMALL_SIZE),
        false,
        pal.text,
        Align2::LEFT_CENTER,
    );
    let readings = status_readings(settings, status);
    let gap = gfx.u(14);
    let right = rect.right() - pad;
    let budget = right - (rect.x + pad);
    let small = gfx.u(SMALL_SIZE);
    let fit = |vals: &[String]| -> Option<Vec<i32>> {
        let mut widths = Vec::new();
        let mut used = 0;
        for (i, v) in vals.iter().enumerate() {
            let w = gfx.measure(v, small, true);
            let extra = w + if i > 0 { gap } else { 0 };
            if used + extra > budget {
                return None;
            }
            widths.push(w);
            used += extra;
        }
        Some(widths)
    };
    let mut imgs: Option<(Vec<String>, Vec<i32>)> = None;
    for n in [readings.len(), readings.len().min(2), readings.len().min(1)] {
        if n == 0 {
            continue;
        }
        let sub: Vec<String> = readings[..n].to_vec();
        if let Some(w) = fit(&sub) {
            imgs = Some((sub, w));
            break;
        }
    }
    let Some((drawn, widths)) = imgs else {
        return;
    };
    let mut x = right as f32;
    for i in (0..drawn.len()).rev() {
        let w = widths[i];
        x -= w as f32;
        ptext(
            p,
            gfx,
            &drawn[i],
            x.round(),
            cyr as f32,
            small,
            true,
            pal.muted,
            Align2::LEFT_CENTER,
        );
        x -= gap as f32;
    }
    let name = status.gpu_name.as_str();
    if !name.is_empty() && !drawn.is_empty() {
        let left_edge = (x + gap as f32).round() as i32;
        let name_x = lx + label_w + gfx.u(14);
        let room = (left_edge - gfx.u(14) - name_x).max(0);
        if room > gfx.u(24) {
            let txt = clip_text(gfx, name, small, false, room);
            ptext(
                p,
                gfx,
                &txt,
                name_x as f32,
                cyr as f32,
                small,
                false,
                pal.muted,
                Align2::LEFT_CENTER,
            );
        }
    }
}

fn draw_grip(p: &egui::Painter, gfx: &Gfx, pal: &Palette, lay: &Layout, active: bool) {
    let g = lay.grip;
    if g.w <= 0 {
        return;
    }
    if active {
        let bg = Rect::from_min_size(g.to_rect().min, g.to_rect().size());
        p.rect_filled(bg, pack_corners(0, 0, 0, gfx.u(RADIUS) as u8), pal.bg);
        p.rect_stroke(
            bg,
            pack_corners(0, 0, 0, gfx.u(RADIUS) as u8),
            Stroke::new(gfx.u(1) as f32, pal.accent),
            StrokeKind::Inside,
        );
    }
    let color = if active { pal.accent } else { pal.muted };
    let width = gfx.u(if active { 3.0 } else { 2.0 }).max(2) as f32;
    let step = gfx.u(6).max(3);
    for i in 1..=3 {
        let off = i * step;
        pline(
            p,
            (g.right() - off) as f32,
            (g.bottom() - gfx.u(3)) as f32,
            (g.right() - gfx.u(3)) as f32,
            (g.bottom() - off) as f32,
            width,
            color,
        );
    }
}

fn draw_option_list(
    p: &egui::Painter,
    gfx: &Gfx,
    pal: &Palette,
    lay: &Layout,
    hover: &Hover,
) {
    for (i, opt) in lay.options.iter().enumerate() {
        let hovered = *hover == Hover::Option(i);
        let fill = if opt.selected {
            pal.accent
        } else if opt.highlighted || hovered {
            pal.surface
        } else {
            pal.bg
        };
        let edge = if opt.highlighted { pal.focus } else { pal.border };
        pr_rect(p, &opt.rect, gfx.u(RADIUS / 2.0), fill);
        pr_stroke(
            p,
            &opt.rect,
            gfx.u(RADIUS / 2.0),
            if opt.highlighted {
                gfx.u(2).max(2) as f32
            } else {
                gfx.u(1) as f32
            },
            edge,
        );
        let color = if opt.selected { pal.bg } else { pal.text };
        let txt = clip_text(gfx, &opt.label, gfx.u(FONT_SIZE), false, opt.rect.w - gfx.u(24));
        ptext(
            p,
            gfx,
            &txt,
            (opt.rect.x + gfx.u(12)) as f32,
            opt.rect.cy() as f32,
            gfx.u(FONT_SIZE),
            false,
            color,
            Align2::LEFT_CENTER,
        );
    }
    if lay.opt_max_scroll > 0 && lay.opt_track.w > 0 {
        pr_rect(p, &lay.opt_track, gfx.u(2), pal.border);
        pr_rect(p, &lay.opt_thumb, gfx.u(2), pal.muted);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_panel(
    p: &egui::Painter,
    gfx: &Gfx,
    pal: &Palette,
    lay: &Layout,
    settings: &Settings,
    status: &Status,
    hover: &Hover,
    open_choice: Option<&str>,
    dragging_title: bool,
    dragging_grip: bool,
    dragging_edge: bool,
    dragging_scroll: bool,
) {
    if lay.is_bar {
        draw_bar(p, gfx, pal, lay, settings, hover);
        return;
    }
    let panel = lay.panel;
    let pad = gfx.u(PAD);
    pr_rect(p, &panel, gfx.u(RADIUS), pal.bg);
    pr_stroke(p, &panel, gfx.u(RADIUS), gfx.u(1) as f32, pal.border);

    let title_hot = *hover == Hover::Title || dragging_title;
    if title_hot {
        let tb = lay.title_bar;
        p.rect_filled(
            tb.to_rect(),
            pack_corners(gfx.u(RADIUS) as u8, gfx.u(RADIUS) as u8, 0, 0),
            pal.surface,
        );
        let y = (tb.bottom() - 1) as f32;
        pline(
            p,
            (tb.x + gfx.u(RADIUS)) as f32,
            y,
            (tb.right() - gfx.u(RADIUS)) as f32,
            y,
            gfx.u(2).max(2) as f32,
            pal.accent,
        );
    }
    let title = "NeuralScreenRust";
    let title_size = gfx.u(TITLE_SIZE);
    let title_w = gfx.measure(title, title_size, false);
    ptext(
        p,
        gfx,
        title,
        (panel.x + pad) as f32,
        (panel.y + gfx.u(16)) as f32,
        title_size,
        false,
        pal.text,
        Align2::LEFT_TOP,
    );
    ptext(
        p,
        gfx,
        &format!("v{}", APP_VERSION),
        (panel.x + pad + title_w + gfx.u(10)) as f32,
        (panel.y + gfx.u(22)) as f32,
        gfx.u(SMALL_SIZE),
        true,
        pal.muted,
        Align2::LEFT_TOP,
    );

    let clip = lay.viewport.to_rect();
    let cp = p.with_clip_rect(clip);
    draw_stats(&cp, gfx, pal, lay, settings, status);
    if lay.rule.h > 0 {
        pline(
            &cp,
            lay.rule.x as f32,
            lay.rule.y as f32,
            lay.rule.right() as f32,
            lay.rule.y as f32,
            gfx.u(1) as f32,
            pal.border,
        );
    }
    draw_grip(
        &cp,
        gfx,
        pal,
        lay,
        *hover == Hover::Grip || dragging_grip,
    );

    draw_items(&cp, gfx, pal, lay, settings, status, hover, open_choice);
    // Segment group frames and dividers.
    for (rect, splits) in &lay.seg_groups {
        if rect.w <= 0 {
            continue;
        }
        pr_stroke(&cp, rect, gfx.u(4), gfx.u(1) as f32, pal.border);
        for off in splits {
            let x = (rect.x + *off) as f32;
            pline(
                &cp,
                x,
                (rect.y + gfx.u(1)) as f32,
                x,
                (rect.bottom() - gfx.u(1)) as f32,
                gfx.u(1) as f32,
                pal.border,
            );
        }
    }
    draw_option_list(&cp, gfx, pal, lay, hover);

    // Scrollbar.
    if lay.max_scroll > 0 {
        let radius = lay.scroll_thumb.w / 2;
        pr_rect(p, &lay.scroll_track, radius, pal.surface);
        let active = *hover == Hover::Scroll || dragging_scroll;
        pr_rect(
            p,
            &lay.scroll_thumb,
            radius,
            if active { pal.accent } else { pal.muted },
        );
    }
    // Header icons above the clip.
    for (idx, it) in lay.items.iter().enumerate() {
        if matches!(it.kind, HKind::Icon { .. }) {
            draw_icon(p, gfx, pal, it, *hover == Hover::Icon(idx), settings.menu_mini);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_bar(
    p: &egui::Painter,
    gfx: &Gfx,
    pal: &Palette,
    lay: &Layout,
    settings: &Settings,
    hover: &Hover,
) {
    let r = lay.panel;
    pr_rect(p, &r, gfx.u(RADIUS), pal.bg);
    pr_stroke(p, &r, gfx.u(RADIUS), gfx.u(1) as f32, pal.border);
    let tb = lay.title_bar;
    let hot = *hover == Hover::Title;
    let dot = if settings.nr_on { pal.ok } else { pal.muted };
    let cx = tb.x + gfx.u(8) + gfx.u(13);
    p.circle_filled(
        Pos2::new(cx as f32, (tb.cy() - gfx.u(6)) as f32),
        gfx.u(4).max(3) as f32,
        dot,
    );
    let tone = if hot { pal.accent } else { pal.border };
    for dy in [gfx.u(4), gfx.u(9)] {
        pline(
            p,
            (cx - gfx.u(6)) as f32,
            (tb.cy() + dy) as f32,
            (cx + gfx.u(6)) as f32,
            (tb.cy() + dy) as f32,
            gfx.u(2).max(1) as f32,
            tone,
        );
    }
    let cp = p.with_clip_rect(r.to_rect());
    for (idx, it) in lay.items.iter().enumerate() {
        let h = *hover == Hover::Item(idx) || *hover == Hover::Icon(idx);
        match &it.kind {
            HKind::Tile { .. } | HKind::Button { .. } => {
                let hov = if h {
                    Hover::Item(idx)
                } else {
                    Hover::None
                };
                draw_item(&cp, gfx, pal, it, settings, None, &hov, None);
            }
            HKind::Icon { .. } => {
                draw_icon(&cp, gfx, pal, it, h, settings.menu_mini);
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_items(
    p: &egui::Painter,
    gfx: &Gfx,
    pal: &Palette,
    lay: &Layout,
    settings: &Settings,
    status: &Status,
    hover: &Hover,
    open_choice: Option<&str>,
) {
    for (idx, it) in lay.items.iter().enumerate() {
        if matches!(it.kind, HKind::Icon { .. }) {
            continue;
        }
        let is_hot = *hover == Hover::Item(idx);
        let h = if is_hot {
            Hover::Item(idx)
        } else {
            Hover::None
        };
        draw_item(p, gfx, pal, it, settings, Some(status), &h, open_choice);
    }
}

fn draw_tile(
    p: &egui::Painter,
    gfx: &Gfx,
    pal: &Palette,
    it: &Item,
    hot: bool,
    compact: bool,
    on: bool,
) {
    let HKind::Tile {
        label,
        value_text,
        compact: c,
        ..
    } = &it.kind
    else {
        return;
    };
    let radius = gfx.u(if compact { RADIUS / 2.0 } else { 8.0 });
    pr_rect(p, &it.rect, radius, pal.surface);
    let border = if on {
        pal.accent
    } else if hot {
        pal.focus
    } else {
        pal.border
    };
    pr_stroke(p, &it.rect, radius, gfx.u(1).max(1) as f32, border);
    if hot && on {
        pr_stroke(p, &it.rect, radius, gfx.u(2).max(1) as f32, pal.focus);
    }
    if *c {
        let txt = clip_text(gfx, label, gfx.u(SMALL_SIZE), false, it.rect.w - gfx.u(8));
        ptext(
            p,
            gfx,
            &txt,
            it.rect.cx() as f32,
            it.rect.cy() as f32,
            gfx.u(SMALL_SIZE),
            false,
            if on { pal.text } else { pal.muted },
            Align2::CENTER_CENTER,
        );
        return;
    }
    let inset = gfx.u(10);
    let cap = clip_text(
        gfx,
        label,
        gfx.u(SMALL_SIZE),
        false,
        it.rect.w - 2 * inset,
    );
    ptext(
        p,
        gfx,
        &cap,
        (it.rect.x + inset) as f32,
        (it.rect.y + gfx.u(8)) as f32,
        gfx.u(SMALL_SIZE),
        false,
        pal.muted,
        Align2::LEFT_TOP,
    );
    let val = clip_text(
        gfx,
        value_text,
        gfx.u(FONT_SIZE),
        false,
        it.rect.w - 2 * inset,
    );
    let vh = gfx.line_h(gfx.u(FONT_SIZE), false);
    ptext(
        p,
        gfx,
        &val,
        (it.rect.x + inset) as f32,
        (it.rect.bottom() - gfx.u(8) - vh) as f32,
        gfx.u(FONT_SIZE),
        false,
        if on { pal.text } else { pal.muted },
        Align2::LEFT_TOP,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_item(
    p: &egui::Painter,
    gfx: &Gfx,
    pal: &Palette,
    it: &Item,
    settings: &Settings,
    status: Option<&Status>,
    hovered: &Hover,
    open_choice: Option<&str>,
) {
    let hot = matches!(hovered, Hover::Item(_)) || matches!(hovered, Hover::Option(_));
    let small = gfx.u(SMALL_SIZE);
    let font = gfx.u(FONT_SIZE);
    let small_lh = gfx.line_h(small, false);
    let font_lh = gfx.line_h(font, false);
    match &it.kind {
        HKind::Tile { compact, on, .. } => {
            draw_tile(p, gfx, pal, it, hot, *compact, *on);
        }
        HKind::Toggle {
            label,
            on,
            hint,
            segments_only,
        } => {
            let size = gfx.u(20);
            let track_w = gfx.u(46);
            let track_h = gfx.u(24);
            let mut bx = it.rect.right() - track_w;
            let mut by = it.rect.cy() - track_h / 2;
            if !hint.is_empty() {
                by = it.rect.y + (gfx.u(CTRL_H) - track_h) / 2;
            }
            if !*segments_only {
                let boxr = R::new(bx, by, track_w, track_h);
                let radius = gfx.u(4);
                pr_rect(
                    p,
                    &boxr,
                    radius,
                    if *on { pal.accent } else { pal.surface },
                );
                if !*on {
                    pr_stroke(p, &boxr, radius, gfx.u(1) as f32, pal.border);
                }
                let knob = size;
                let pad = gfx.u(2);
                let knob_x = if *on {
                    boxr.right() - pad - knob
                } else {
                    boxr.x + pad
                };
                let kr = R::new(knob_x, boxr.y + (track_h - knob) / 2, knob, knob);
                pr_rect(
                    p,
                    &kr,
                    radius,
                    if *on { pal.bg } else { pal.muted },
                );
                bx = knob_x;
                by = kr.y;
                let _ = (bx, by);
            }
            let room = it.rect.w - 2 * gfx.u(12);
            let txt = clip_text(gfx, label, font, false, room);
            ptext(
                p,
                gfx,
                &txt,
                it.rect.x as f32,
                (it.rect.y as f32 + gfx.u(CTRL_H) as f32 / 2.0),
                font,
                false,
                if *on { pal.text } else { pal.muted },
                Align2::LEFT_CENTER,
            );
            if !hint.is_empty() {
                let mut y = it.rect.y + gfx.u(CTRL_H) + gfx.u(8);
                for line in hint.split('\n') {
                    let t = clip_text(gfx, line, small, false, it.rect.w);
                    ptext(
                        p,
                        gfx,
                        &t,
                        it.rect.x as f32,
                        y as f32,
                        small,
                        false,
                        pal.muted,
                        Align2::LEFT_TOP,
                    );
                    y += small_lh + gfx.u(4);
                }
            }
        }
        HKind::Slider {
            label,
            value,
            lo,
            hi,
            value_text,
            hint,
            mark,
            ticks,
            label_h,
            bare,
        } => {
            let cell_h = gfx.line_h(font, true);
            let cell_w = if *bare {
                0
            } else {
                gfx.measure(value_text, font, true) + 2 * gfx.u(NUM_CELL_PAD_X)
            };
            let label_max = it.rect.right() - cell_w - gfx.u(12) - it.rect.x;
            if !*bare {
                let ltxt = clip_text(gfx, label, font, false, label_max);
                ptext(
                    p,
                    gfx,
                    &ltxt,
                    it.rect.x as f32,
                    it.rect.y as f32,
                    font,
                    false,
                    pal.text,
                    Align2::LEFT_TOP,
                );
                let mid_y = it.rect.y + font_lh / 2;
                draw_number_cell(p, gfx, pal, value_text, it.rect.right(), mid_y, font);
            }
            let track_y = it.rect.y + *label_h + gfx.u(10);
            let track = R::new(it.rect.x, track_y, it.rect.w, gfx.u(SLIDER_H));
            let radius = gfx.u(SLIDER_H / 2.0).max(1);
            pr_rect(p, &track, radius, pal.surface);
            let span = (hi - lo).max(1e-6);
            let frac = ((value - lo) / span).clamp(0.0, 1.0);
            let fill_w = (track.w as f32 * frac) as i32;
            if fill_w > 0 {
                let fr = R::new(track.x, track.y, fill_w, track.h);
                pr_rect(p, &fr, radius, pal.slider_fill);
            }
            let mk = mark.or_else(|| {
                if *lo < 0.0 && 0.0 < *hi {
                    Some(0.0)
                } else {
                    None
                }
            });
            if let Some(m) = mk {
                if *lo <= m && m <= *hi {
                    let mx = track.x
                        + (((m - lo) / span) * track.w as f32).round() as i32;
                    let mr = R::new(
                        mx - gfx.u(1).max(1),
                        track.y - gfx.u(3),
                        gfx.u(2).max(2),
                        track.h + gfx.u(6),
                    );
                    pr_rect(p, &mr, gfx.u(1).max(1), pal.text);
                }
            }
            let cx = track.x + (frac * track.w as f32) as i32;
            let kh = gfx.u(16);
            let kw = gfx.u(10);
            let kr = R::new(cx - kw / 2, track.cy() - kh / 2, kw, kh);
            pr_rect(p, &kr, gfx.u(2), pal.text);
            let n = *ticks;
            if n >= 2 {
                let ty = track.bottom() + gfx.u(RULER_DROP);
                for i in 0..n {
                    let fx = i as f32 / (n - 1) as f32;
                    let tx = track.x
                        + ((track.w - gfx.u(1)) as f32 * fx).round() as i32;
                    let passed = *bare && tx <= cx;
                    let tr = R::new(tx, ty, gfx.u(1).max(1), gfx.u(4));
                    pr_rect(
                        p,
                        &tr,
                        0,
                        if passed { pal.text } else { pal.border },
                    );
                }
            }
            if !hint.is_empty() {
                let mut y = track.bottom()
                    + gfx.u(RULER_DROP)
                    + gfx.u(4)
                    + gfx.u(6);
                for line in wrap_hint(gfx, hint, it.rect.w, small) {
                    let t = clip_text(gfx, &line, small, false, it.rect.w);
                    ptext(
                        p,
                        gfx,
                        &t,
                        it.rect.x as f32,
                        y as f32,
                        small,
                        false,
                        pal.muted,
                        Align2::LEFT_TOP,
                    );
                    y += small_lh + gfx.u(4);
                }
            }
        }
        HKind::Choice {
            label,
            current,
            options,
            labels,
            hint,
            label_h,
        } => {
            let ltxt = clip_text(gfx, label, font, false, it.rect.w);
            ptext(
                p,
                gfx,
                &ltxt,
                it.rect.x as f32,
                it.rect.y as f32,
                font,
                false,
                pal.text,
                Align2::LEFT_TOP,
            );
            let strip = R::new(
                it.rect.x,
                it.rect.y + *label_h,
                it.rect.w,
                gfx.u(CTRL_H),
            );
            let radius = gfx.u(RADIUS / 2.0);
            pr_rect(p, &strip, radius, pal.surface);
            pr_stroke(p, &strip, radius, gfx.u(1) as f32, pal.border);
            let cur_val = if let Some(pos) = options.iter().position(|o| o == current) {
                labels.get(pos).cloned().unwrap_or_else(|| current.clone())
            } else {
                current.clone()
            };
            let ct = clip_text(gfx, &cur_val, font, false, strip.w - gfx.u(12) - gfx.u(32));
            ptext(
                p,
                gfx,
                &ct,
                (strip.x + gfx.u(12)) as f32,
                strip.cy() as f32,
                font,
                false,
                pal.text,
                Align2::LEFT_CENTER,
            );
            let arrow_w = gfx.u(32);
            let arrow_x = strip.right() - arrow_w;
            pline(
                p,
                arrow_x as f32,
                (strip.y + gfx.u(5)) as f32,
                arrow_x as f32,
                (strip.bottom() - gfx.u(5)) as f32,
                1.0,
                pal.border,
            );
            let cx = (arrow_x + arrow_w / 2) as f32;
            let cy = strip.cy() as f32;
            let size = gfx.u(5) as f32;
            let up = open_choice == Some(it.key.as_str());
            let pts = if up {
                [
                    (cx - size, cy + size / 2.0),
                    (cx + size, cy + size / 2.0),
                    (cx, cy - size),
                ]
            } else {
                [
                    (cx - size, cy - size / 2.0),
                    (cx + size, cy - size / 2.0),
                    (cx, cy + size),
                ]
            };
            ptri(p, &pts, pal.accent);
            if !hint.is_empty() {
                let mut y = strip.bottom() + gfx.u(8);
                for line in wrap_hint(gfx, hint, it.rect.w, small) {
                    let t = clip_text(gfx, &line, small, false, it.rect.w);
                    ptext(
                        p,
                        gfx,
                        &t,
                        it.rect.x as f32,
                        y as f32,
                        small,
                        false,
                        pal.muted,
                        Align2::LEFT_TOP,
                    );
                    y += small_lh + gfx.u(4);
                }
            }
        }
        HKind::Segmented {
            label,
            current,
            options,
            labels,
        } => {
            let panel_x = (settings.menu_offset[0]).max(0); // unused placeholder
            let _ = panel_x;
            if !label.is_empty() {
                let panel_left = it.rect.x - (it.rect.w); // not used; fallback below
                let _ = panel_left;
            }
            // The caption lives at the panel's left padding. Recover it from
            // the item rect (segmented groups are right-aligned at pad+inner_w).
            let left_pad = gfx.u(PAD);
            let panel_right = it.rect.right();
            let panel_left = panel_right - (gfx.u(PANEL_W) - 2 * left_pad);
            if !label.is_empty() {
                let ltxt = clip_text(gfx, label, font, false, it.rect.w);
                let _ = panel_left;
                // rect.right() == panel.x + panel.w - pad, so panel.x + pad
                // is the right edge less the inner width.
                let label_x = it.rect.right() - (gfx.u(PANEL_W) - 2 * left_pad);
                ptext(
                    p,
                    gfx,
                    &ltxt,
                    label_x as f32,
                    it.rect.cy() as f32,
                    font,
                    false,
                    pal.muted,
                    Align2::LEFT_CENTER,
                );
            }
            let radius = gfx.u(RADIUS / 2.0);
            pr_rect(p, &it.rect, radius, pal.surface);
            if options.is_empty() {
                return;
            }
            let cell = it.rect.w / options.len() as i32;
            for (idx, opt) in options.iter().enumerate() {
                let cr = R::new(
                    it.rect.x + idx as i32 * cell,
                    it.rect.y,
                    cell,
                    it.rect.h,
                );
                let active = opt == current;
                if active {
                    pr_rect(p, &cr, radius, pal.accent);
                }
                let txt = clip_text(
                    gfx,
                    labels.get(idx).map(|s| s.as_str()).unwrap_or(opt),
                    small,
                    false,
                    cr.w - gfx.u(8),
                );
                ptext(
                    p,
                    gfx,
                    &txt,
                    cr.cx() as f32,
                    cr.cy() as f32,
                    small,
                    false,
                    if active { pal.bg } else { pal.muted },
                    Align2::CENTER_CENTER,
                );
            }
        }
        HKind::Fold {
            label,
            summary,
            open,
        } => {
            if hot {
                pr_rect(p, &it.rect, gfx.u(4), pal.surface);
            }
            pline(
                p,
                it.rect.x as f32,
                it.rect.y as f32,
                it.rect.right() as f32,
                it.rect.y as f32,
                gfx.u(1).max(1) as f32,
                pal.border,
            );
            let inset = gfx.u(4);
            let ltxt = clip_text(gfx, label, font, false, it.rect.w / 2);
            let lw = gfx.measure(&ltxt, font, false);
            ptext(
                p,
                gfx,
                &ltxt,
                (it.rect.x + inset) as f32,
                it.rect.cy() as f32,
                font,
                false,
                if hot { pal.accent } else { pal.text },
                Align2::LEFT_CENTER,
            );
            let cx = (it.rect.right() - gfx.u(10)) as f32;
            let cy = it.rect.cy() as f32;
            let d = gfx.u(4) as f32;
            let lw2 = gfx.u(2).max(2) as f32;
            if *open {
                ppoly(
                    p,
                    &[(cx - d, cy - d / 2.0), (cx, cy + d / 2.0), (cx + d, cy - d / 2.0)],
                    false,
                    lw2,
                    pal.muted,
                );
            } else {
                ppoly(
                    p,
                    &[(cx - d / 2.0, cy - d), (cx + d / 2.0, cy), (cx - d / 2.0, cy + d)],
                    false,
                    lw2,
                    pal.muted,
                );
            }
            if !summary.is_empty() {
                let room = (cx as i32 - gfx.u(14)) - (it.rect.x + inset + lw + gfx.u(16));
                if room > gfx.u(24) {
                    let st = clip_text(gfx, summary, small, false, room);
                    let sw = gfx.measure(&st, small, false);
                    ptext(
                        p,
                        gfx,
                        &st,
                        (cx as i32 - gfx.u(14) - sw) as f32,
                        cy,
                        small,
                        false,
                        pal.muted,
                        Align2::LEFT_CENTER,
                    );
                }
            }
        }
        HKind::Button {
            label,
            filled,
            flat,
            pair,
            icon,
            small: is_small,
            segment,
            disabled,
        } => {
            let disabled = *disabled;
            if *flat {
                let tone = if disabled {
                    pal.muted
                } else if hot {
                    pal.focus
                } else {
                    pal.accent
                };
                let txt = clip_text(gfx, label, small, false, it.rect.w);
                let tw = gfx.measure(&txt, small, false);
                ptext(
                    p,
                    gfx,
                    &txt,
                    (it.rect.right() - tw) as f32,
                    it.rect.cy() as f32,
                    small,
                    false,
                    tone,
                    Align2::LEFT_CENTER,
                );
                return;
            }
            let filled = *filled && !disabled;
            if let Some(pair) = pair {
                let radius = gfx.u(RADIUS / 2.0) as u8;
                let (nw, ne, sw, se) = match pair {
                    PairPos::Left => (radius, 0, radius, 0),
                    PairPos::Right => (0, radius, 0, radius),
                    PairPos::Mid => (0, 0, 0, 0),
                };
                p.rect_filled(it.rect.to_rect(), pack_corners(nw, ne, sw, se), pal.surface);
                if *pair != PairPos::Left {
                    pline(
                        p,
                        it.rect.x as f32,
                        (it.rect.y + gfx.u(6)) as f32,
                        it.rect.x as f32,
                        (it.rect.bottom() - gfx.u(6)) as f32,
                        gfx.u(1).max(1) as f32,
                        pal.border,
                    );
                }
                let tone = if disabled {
                    pal.muted
                } else if hot {
                    pal.accent
                } else {
                    pal.text
                };
                let ik = SMALL_SIZE / FONT_SIZE;
                let icon_w = if icon.is_some() {
                    ((gfx.u(17) as f32 * ik).round() as i32) + gfx.u(9)
                } else {
                    0
                };
                let txt = clip_text(
                    gfx,
                    label,
                    small,
                    false,
                    it.rect.w - gfx.u(16) - icon_w,
                );
                let tw = gfx.measure(&txt, small, false);
                let x = it.rect.cx() as f32 - (icon_w + tw) as f32 / 2.0;
                if let Some(ic) = icon {
                    let cx = x + ((gfx.u(17) as f32 * ik).round() / 2.0);
                    draw_action_icon(p, gfx, pal, ic, cx, it.rect.cy() as f32, ik);
                }
                ptext(
                    p,
                    gfx,
                    &txt,
                    x + icon_w as f32,
                    it.rect.cy() as f32,
                    small,
                    false,
                    tone,
                    Align2::LEFT_CENTER,
                );
                return;
            }
            if *is_small && *segment {
                if filled {
                    pr_rect(p, &it.rect, gfx.u(1), pal.accent);
                }
                let txt = clip_text(gfx, label, small, false, it.rect.w - gfx.u(8));
                ptext(
                    p,
                    gfx,
                    &txt,
                    it.rect.cx() as f32,
                    it.rect.cy() as f32,
                    small,
                    false,
                    if filled {
                        pal.bg
                    } else if hot && !disabled {
                        pal.accent
                    } else {
                        pal.muted
                    },
                    Align2::CENTER_CENTER,
                );
                return;
            }
            let radius = gfx.u(RADIUS / 2.0);
            pr_rect(
                p,
                &it.rect,
                radius,
                if filled { pal.accent } else { pal.surface },
            );
            pr_stroke(
                p,
                &it.rect,
                radius,
                gfx.u(1) as f32,
                if (hot && !disabled) || filled {
                    pal.accent
                } else {
                    pal.border
                },
            );
            let icon_w = if !*is_small && icon.is_some() {
                gfx.u(17) + gfx.u(9)
            } else {
                0
            };
            let sz = if *is_small { small } else { font };
            let txt = clip_text(
                gfx,
                label,
                sz,
                false,
                it.rect.w - gfx.u(if *is_small { 12 } else { 16 }) - icon_w,
            );
            let tw = gfx.measure(&txt, sz, false);
            let left = it.rect.cx() as f32 - (icon_w + tw) as f32 / 2.0;
            if !*is_small {
                if let Some(ic) = icon {
                    draw_action_icon(
                        p,
                        gfx,
                        pal,
                        ic,
                        left + gfx.u(17) as f32 / 2.0,
                        it.rect.cy() as f32,
                        1.0,
                    );
                }
            }
            ptext(
                p,
                gfx,
                &txt,
                left + icon_w as f32,
                it.rect.cy() as f32,
                sz,
                false,
                if filled {
                    pal.bg
                } else if disabled {
                    pal.muted
                } else {
                    pal.text
                },
                Align2::LEFT_CENTER,
            );
        }
        HKind::Action {
            label,
            danger,
            square,
            square_danger,
        } => {
            let radius = gfx.u(RADIUS / 2.0);
            pr_rect(p, &it.rect, radius, pal.surface);
            let edge = if *danger {
                pal.danger
            } else if hot {
                pal.accent
            } else {
                pal.border
            };
            pr_stroke(
                p,
                &it.rect,
                radius,
                if *danger {
                    gfx.u(2).max(1) as f32
                } else {
                    gfx.u(1) as f32
                },
                edge,
            );
            let txt = clip_text(gfx, label, font, false, it.rect.w - gfx.u(16));
            let tw = gfx.measure(&txt, font, false);
            let gap = gfx.u(9);
            let lead = if *square { gfx.u(7) + gap } else { 0 };
            let left = it.rect.cx() - (lead + tw) / 2;
            if *square {
                draw_state_square(
                    p,
                    gfx,
                    pal,
                    left,
                    it.rect.cy(),
                    true,
                    false,
                    *square_danger,
                );
            }
            ptext(
                p,
                gfx,
                &txt,
                (left + lead) as f32,
                it.rect.cy() as f32,
                font,
                false,
                pal.text,
                Align2::LEFT_CENTER,
            );
        }
        HKind::Icon { .. } => {}
        HKind::WindowRow {
            title,
            size,
            selected,
        } => {
            let radius = gfx.u(RADIUS / 2.0);
            let fill = if *selected || hot {
                pal.surface
            } else {
                pal.bg
            };
            pr_rect(p, &it.rect, radius, fill);
            let edge = if *selected {
                pal.accent
            } else if hot {
                pal.focus
            } else {
                pal.border
            };
            pr_stroke(p, &it.rect, radius, gfx.u(1) as f32, edge);
            let padx = gfx.u(12);
            let size_w = if size.is_empty() {
                0
            } else {
                gfx.measure(size, small, false) + padx
            };
            let txt = clip_text(
                gfx,
                title,
                font,
                false,
                (it.rect.w - 2 * padx - size_w).max(10),
            );
            ptext(
                p,
                gfx,
                &txt,
                (it.rect.x + padx) as f32,
                it.rect.cy() as f32,
                font,
                false,
                pal.text,
                Align2::LEFT_CENTER,
            );
            if !size.is_empty() {
                ptext(
                    p,
                    gfx,
                    size,
                    (it.rect.right() - padx) as f32,
                    it.rect.cy() as f32,
                    small,
                    true,
                    pal.muted,
                    Align2::RIGHT_CENTER,
                );
            }
        }
        HKind::Info { label, value, cell } => {
            let has_label = !label.is_empty();
            let label_floor = if !value.is_empty() && has_label {
                gfx.u(90)
            } else {
                0
            };
            let val_room = if !value.is_empty() {
                gfx.u(60).max(it.rect.w - label_floor - gfx.u(12))
            } else {
                0
            };
            let vtxt = if !value.is_empty() {
                clip_text(gfx, value, small, true, val_room)
            } else {
                String::new()
            };
            let vw = gfx.measure(&vtxt, small, true);
            let room = it.rect.w - vw - gfx.u(12);
            let ltxt = clip_text(gfx, label, font, false, room);
            ptext(
                p,
                gfx,
                &ltxt,
                it.rect.x as f32,
                it.rect.cy() as f32,
                font,
                false,
                pal.text,
                Align2::LEFT_CENTER,
            );
            if !vtxt.is_empty() {
                if *cell {
                    draw_number_cell(p, gfx, pal, &vtxt, it.rect.right(), it.rect.cy(), font);
                } else {
                    ptext(
                        p,
                        gfx,
                        &vtxt,
                        (it.rect.right() - vw) as f32,
                        it.rect.cy() as f32,
                        small,
                        true,
                        pal.muted,
                        Align2::LEFT_CENTER,
                    );
                }
            }
        }
        HKind::Tab { label, active } => {
            let radius = gfx.u(4);
            if *active || hot {
                pr_rect(p, &it.rect, radius, pal.surface);
            }
            if *active {
                let txt = clip_text(gfx, label, small, false, it.rect.w - gfx.u(24));
                let tw = gfx.measure(&txt, small, false);
                let gap = gfx.u(9);
                let sq = gfx.u(7);
                let total = sq + gap + tw;
                let left = it.rect.cx() - total / 2;
                let sq_r = R::new(left, it.rect.cy() - sq / 2, sq, sq);
                pr_rect(p, &sq_r, gfx.u(1), pal.accent);
                ptext(
                    p,
                    gfx,
                    &txt,
                    (left + sq + gap) as f32,
                    it.rect.cy() as f32,
                    small,
                    false,
                    pal.text,
                    Align2::LEFT_CENTER,
                );
            } else {
                let txt = clip_text(gfx, label, small, false, it.rect.w - gfx.u(8));
                ptext(
                    p,
                    gfx,
                    &txt,
                    it.rect.cx() as f32,
                    it.rect.cy() as f32,
                    small,
                    false,
                    pal.muted,
                    Align2::CENTER_CENTER,
                );
            }
        }
        HKind::Section { title } => {
            let txt = clip_text(gfx, &title.to_uppercase(), small, true, it.rect.w - gfx.u(8));
            ptext(
                p,
                gfx,
                &txt,
                it.rect.x as f32,
                it.rect.cy() as f32,
                small,
                true,
                pal.muted,
                Align2::LEFT_CENTER,
            );
            let tw = gfx.measure(&txt, small, true);
            let lx = it.rect.x + tw + gfx.u(10);
            if lx < it.rect.right() {
                pline(
                    p,
                    lx as f32,
                    it.rect.cy() as f32,
                    it.rect.right() as f32,
                    it.rect.cy() as f32,
                    gfx.u(1).max(1) as f32,
                    pal.border,
                );
            }
        }
        HKind::Note { text } => {
            let mut y = it.rect.y + gfx.u(2);
            for line in wrap_hint(gfx, text, it.rect.w, small) {
                let t = clip_text(gfx, &line, small, false, it.rect.w);
                ptext(
                    p,
                    gfx,
                    &t,
                    it.rect.x as f32,
                    y as f32,
                    small,
                    false,
                    pal.muted,
                    Align2::LEFT_TOP,
                );
                y += small_lh + gfx.u(4);
            }
        }
        HKind::Hotkey {
            label,
            key_text,
            capturing,
        } => {
            let ltxt = clip_text(gfx, label, small, false, it.rect.w - gfx.u(180));
            ptext(
                p,
                gfx,
                &ltxt,
                it.rect.x as f32,
                it.rect.cy() as f32,
                small,
                false,
                pal.text,
                Align2::LEFT_CENTER,
            );
            let fw = gfx.u(170);
            let field = R::new(it.rect.right() - fw, it.rect.y, fw, it.rect.h);
            let radius = gfx.u(RADIUS / 2.0);
            if *capturing {
                pr_rect(p, &field, radius, pal.bg);
                pr_stroke(p, &field, radius, gfx.u(2).max(2) as f32, pal.accent);
                let txt = clip_text(gfx, "press a key...", small, false, field.w - gfx.u(10));
                ptext(
                    p,
                    gfx,
                    &txt,
                    field.cx() as f32,
                    field.cy() as f32,
                    small,
                    false,
                    pal.accent,
                    Align2::CENTER_CENTER,
                );
            } else {
                pr_rect(p, &field, radius, pal.surface);
                pr_stroke(
                    p,
                    &field,
                    radius,
                    gfx.u(1) as f32,
                    if hot { pal.accent } else { pal.border },
                );
                let none = key_text.is_empty() || key_text == "—" || key_text == "none";
                let (txt, mono, color) = if none {
                    ("none".to_string(), false, pal.muted)
                } else {
                    (
                        clip_text(gfx, key_text, small, true, field.w - gfx.u(10)),
                        true,
                        pal.text,
                    )
                };
                ptext(
                    p,
                    gfx,
                    &txt,
                    field.cx() as f32,
                    field.cy() as f32,
                    small,
                    mono,
                    color,
                    Align2::CENTER_CENTER,
                );
            }
        }
    }
}

fn draw_badge(
    p: &egui::Painter,
    gfx: &Gfx,
    pal: &Palette,
    settings: &Settings,
    status: &Status,
    screen_w: i32,
    screen_h: i32,
) -> Option<R> {
    let corner = settings.fps_overlay.as_str();
    if !matches!(corner, "tl" | "tr" | "bl" | "br") {
        return None;
    }
    let readings = status_readings(settings, status);
    if readings.is_empty() {
        return None;
    }
    let text = readings.join("   ");
    let scale = gfx.scale;
    let size = ((FONT_SIZE * scale).round() as i32).max(8);
    let pad_x = (10.0 * scale).round() as i32;
    let pad_y = (6.0 * scale).round() as i32;
    let tw = gfx.measure(&text, size, true);
    let th = gfx.line_h(size, true);
    let w = tw + 2 * pad_x;
    let h = th + 2 * pad_y;
    let radius = (8.0 * scale).round() as i32;
    let margin = (14.0 * scale).round() as i32;
    let x = if corner == "tl" || corner == "bl" {
        margin
    } else {
        screen_w - w - margin
    };
    let y = if corner == "tl" || corner == "tr" {
        margin
    } else {
        screen_h - h - margin
    };
    let rect = R::new(x, y, w, h);
    pr_rect(p, &rect, radius, pal.bg);
    pr_stroke(
        p,
        &rect,
        radius,
        (1.0 * scale).round().max(1.0) as f32,
        pal.border,
    );
    ptext(
        p,
        gfx,
        &text,
        (x + pad_x) as f32,
        (y + pad_y) as f32,
        size,
        true,
        pal.text,
        Align2::LEFT_TOP,
    );
    Some(rect)
}

fn draw_alerts(
    p: &egui::Painter,
    gfx: &Gfx,
    pal: &Palette,
    alerts: &[(String, Instant)],
    screen_w: i32,
    screen_h: i32,
) -> Option<R> {
    let now = Instant::now();
    let last = alerts.iter().rev().find(|(_, exp)| *exp > now)?;
    let text = &last.0;
    let scale = gfx.scale;
    let pad_x = (26.0 * scale).round() as i32;
    let pad_y = (14.0 * scale).round() as i32;
    let edge = (8.0 * scale).round() as i32;
    let size = ((28.0 * scale).round() as i32).max(10);
    let max_w = screen_w - 2 * (pad_x + edge);
    let txt = clip_text(gfx, text, size, false, max_w);
    let tw = gfx.measure(&txt, size, false);
    let th = gfx.line_h(size, false);
    let w = tw + 2 * pad_x;
    let h = th + 2 * pad_y;
    let margin = (28.0 * scale).round() as i32;
    let mut x = (screen_w - w) / 2;
    let mut y = margin;
    if screen_w > w + 2 * edge {
        x = x.clamp(edge, screen_w - w - edge);
    } else {
        x = 0;
    }
    if screen_h > h + 2 * edge {
        y = y.clamp(edge, screen_h - h - edge);
    } else {
        y = 0;
    }
    let rect = R::new(x, y, w, h);
    let radius = (10.0 * scale).round() as i32;
    pr_rect(p, &rect, radius, pal.bg);
    pr_stroke(
        p,
        &rect,
        radius,
        (1.0 * scale).round().max(1.0) as f32,
        pal.border,
    );
    ptext(
        p,
        gfx,
        &txt,
        (x + pad_x) as f32,
        (y + pad_y) as f32,
        size,
        false,
        pal.text,
        Align2::LEFT_TOP,
    );
    Some(rect)
}

// ---------------------------------------------------------------------------
// Fonts
// ---------------------------------------------------------------------------

fn install_fonts(ctx: &egui::Context, app_dir: &Path) {
    let mut fonts = egui::FontDefinitions::default();
    let mut add = |fonts: &mut egui::FontDefinitions,
                   name: &str,
                   path: &Path,
                   family: egui::FontFamily| {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert(name.to_owned(), egui::FontData::from_owned(bytes).into());
            fonts
                .families
                .entry(family)
                .or_default()
                .insert(0, name.to_owned());
            return true;
        }
        false
    };
    let fdir = app_dir.join("fonts");
    let ok_ui = add(
        &mut fonts,
        "plex-sans",
        &fdir.join("IBMPlexSans-Regular.ttf"),
        FontFamily::Proportional,
    );
    let ok_mono = add(
        &mut fonts,
        "plex-mono",
        &fdir.join("IBMPlexMono-Regular.ttf"),
        FontFamily::Monospace,
    );
    if !ok_ui {
        let _ = add(
            &mut fonts,
            "segoe",
            Path::new(r"C:\Windows\Fonts\segoeui.ttf"),
            FontFamily::Proportional,
        );
    }
    if !ok_mono {
        let _ = add(
            &mut fonts,
            "consola",
            Path::new(r"C:\Windows\Fonts\consola.ttf"),
            FontFamily::Monospace,
        );
    }
    ctx.set_fonts(fonts);
}

// ---------------------------------------------------------------------------
// Application
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum Drag {
    None,
    MovePanel { start: Pos2, base: [i32; 2] },
    MoveBar { start: Pos2, base: [i32; 2] },
    Scale { start: Pos2, base: f32 },
    Height { start_y: i32, base: i32 },
    Scroll { start_y: i32, base: i32 },
    Slider { key: String, pending_restart: bool },
}

pub struct UiApp {
    state: Arc<Mutex<AppState>>,
    tx: Sender<EngineCommand>,
    hwnd: isize,
    app_dir: std::path::PathBuf,
    last_toggle_seq: u64,
    seen_settings_rev: u64,
    settings: Settings,
    page: Page,
    settings_tab: usize,
    capturing: Option<String>,
    scroll: i32,
    open_choice: Option<String>,
    opt_scroll: i32,
    opt_index: i32,
    drag: Drag,
    renaming: Option<String>,
    rename_text: String,
    alerts: Vec<(String, Instant)>,
    last_passthrough: Option<bool>,
    shown_once: bool,
    z_tick: u32,
    last_z: &'static str,
    window_list: Vec<winutil::WindowInfo>,
    minimized_hidden: bool,
}

impl UiApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        state: Arc<Mutex<AppState>>,
        tx: Sender<EngineCommand>,
        app_dir: std::path::PathBuf,
    ) -> Self {
        install_fonts(&cc.egui_ctx, &app_dir);
        let settings = state.lock().map(|st| st.settings.clone()).unwrap();
        let mut app = UiApp {
            state,
            tx,
            hwnd: 0,
            app_dir,
            last_toggle_seq: 0,
            seen_settings_rev: 0,
            settings,
            page: Page::Main,
            settings_tab: 0,
            capturing: None,
            scroll: 0,
            open_choice: None,
            opt_scroll: 0,
            opt_index: 0,
            drag: Drag::None,
            renaming: None,
            rename_text: String::new(),
            alerts: Vec::new(),
            last_passthrough: None,
            shown_once: false,
            z_tick: 0,
            last_z: "",
            window_list: Vec::new(),
            minimized_hidden: false,
        };
        // Prepare the window before its first frame: layered + chroma key,
        // hidden from capture, empty region and hidden so a blank full-screen
        // window can never flash over the desktop during GPU warm-up.
        let h = winutil::find_window_by_title(WINDOW_TITLE);
        if !h.is_null() {
            app.hwnd = h as isize;
            winutil::configure_overlay_window(h, true);
            winutil::hide_overlay_window(h);
        }
        app.sync_from_state(true);
        crate::rtx_vsr::refresh();
        app
    }

    fn sync_from_state(&mut self, force: bool) {
        let snap = self.state.lock().ok().map(|st| {
            (
                st.settings_rev,
                st.settings.clone(),
                st.menu_toggle_seq,
            )
        });
        if let Some((rev, settings, toggle_seq)) = snap {
            if force || rev != self.seen_settings_rev {
                self.seen_settings_rev = rev;
                self.settings = settings;
            }
            if toggle_seq != self.last_toggle_seq {
                self.last_toggle_seq = toggle_seq;
                if let Ok(mut st) = self.state.lock() {
                    st.menu_open = !st.menu_open;
                }
                self.open_choice = None;
                self.drag = Drag::None;
                self.last_passthrough = None;
            }
        }
    }

    fn push_update(&mut self, restart: bool) {
        let _ = self.tx.send(EngineCommand::Update {
            settings: self.settings.clone(),
            restart,
        });
    }

    fn notify(&mut self, text: impl Into<String>) {
        let text = text.into();
        let mode = self.settings.notifications.as_str();
        let is_error = text.to_lowercase().contains("fail")
            || text.to_lowercase().contains("error")
            || text.to_lowercase().contains("not recognised");
        if mode == "none" || (mode == "errors" && !is_error) {
            return;
        }
        self.alerts
            .push((text, Instant::now() + Duration::from_millis(4200)));
    }

    fn window_active(&self) -> bool {
        self.state
            .lock()
            .map(|st| st.window_hwnd != 0 || st.status.window_active)
            .unwrap_or(false)
    }

    fn open_windows_page(&mut self) {
        self.page = Page::Windows;
        self.scroll = 0;
        self.open_choice = None;
        self.capturing = None;
        self.window_list = winutil::list_capturable_windows();
    }

    fn refresh_windows(&mut self) {
        self.window_list = winutil::list_capturable_windows();
        self.scroll = 0;
    }

    fn apply_hotkeys(&self) {
        crate::hotkeys::update_bindings(&self.settings.hotkeys, self.settings.hotkeys_enabled);
    }

    fn menu_open(&self) -> bool {
        self.state.lock().map(|st| st.menu_open).unwrap_or(false)
    }

    fn apply_region(
        &self,
        ctx: &egui::Context,
        rect: R,
        full: bool,
        screen_w: i32,
        screen_h: i32,
    ) {
        if self.hwnd == 0 {
            return;
        }
        let hwnd = self.hwnd as *mut std::ffi::c_void;
        let ppp = ctx.pixels_per_point();
        if rect.right() <= rect.x || rect.bottom() <= rect.y {
            winutil::set_overlay_region(hwnd, 0, 0, 0, 0);
            return;
        }
        let r = if full {
            R::new(0, 0, screen_w, screen_h)
        } else {
            rect.inflate(2)
        };
        winutil::set_overlay_region(
            hwnd,
            (r.x as f32 * ppp).floor() as i32,
            (r.y as f32 * ppp).floor() as i32,
            (r.right() as f32 * ppp).ceil() as i32,
            (r.bottom() as f32 * ppp).ceil() as i32,
        );
    }

    fn handle_window(
        &mut self,
        ctx: &egui::Context,
        menu_open: bool,
        panel: R,
        window_active: bool,
        window_hwnd: u64,
    ) {
        if self.hwnd == 0 {
            let h = winutil::find_window_by_title(WINDOW_TITLE);
            if !h.is_null() {
                self.hwnd = h as isize;
            }
        }
        if self.hwnd == 0 {
            return;
        }
        let hwnd = self.hwnd as *mut std::ffi::c_void;
        // In single-window mode the overlay is not hidden from capture and it
        // hides itself while the captured window is minimised (unless the
        // menu is open, so the user can still pick another window).
        winutil::set_overlay_hidden_from_capture(!window_active);
        if window_active && window_hwnd != 0 {
            let target = window_hwnd as usize as *mut std::ffi::c_void;
            let iconic = winutil::is_iconic(target);
            if iconic && !menu_open {
                if !self.minimized_hidden {
                    winutil::hide_overlay_window(hwnd);
                    self.minimized_hidden = true;
                }
                return;
            }
            if self.minimized_hidden {
                winutil::show_overlay_window(hwnd);
                self.minimized_hidden = false;
            }
        } else if self.minimized_hidden {
            winutil::show_overlay_window(hwnd);
            self.minimized_hidden = false;
        }
        let passthrough = !menu_open;
        winutil::configure_overlay_window(hwnd, passthrough);
        let transition = self.last_passthrough != Some(passthrough);
        if transition {
            if passthrough {
                winutil::clear_menu_rect();
            }
            // Deliberately never call SetForegroundWindow: activating this
            // full-screen window makes DWM enter full-screen optimisations
            // and breaks the worker's Desktop Duplication session.
            self.last_passthrough = Some(passthrough);
            ctx.request_repaint();
        }
        // Z-order guard: ~twice a second (and immediately on a menu state
        // change), only doing SetWindowPos when something actually took the
        // top slot. This mirrors the original display.py raise_topmost.
        self.z_tick = self.z_tick.wrapping_add(1);
        if transition || self.z_tick % 15 == 0 {
            let decision = winutil::raise_topmost_guard(hwnd);
            if decision != self.last_z {
                self.last_z = decision;
                if let Ok(mut f) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(self.app_dir.join("NeuralScreen-ui.log"))
                {
                    use std::io::Write;
                    let _ = writeln!(f, "[z] {}", decision);
                }
            }
        }
        if !passthrough {
            let ppp = ctx.pixels_per_point();
            winutil::set_menu_rect(
                (panel.x as f32 * ppp).floor() as i32,
                (panel.y as f32 * ppp).floor() as i32,
                (panel.right() as f32 * ppp).ceil() as i32,
                (panel.bottom() as f32 * ppp).ceil() as i32,
            );
        }
    }

    fn next_preset_name(&self) -> String {
        let mut n = 1;
        loop {
            let name = format!("Preset {}", n);
            if !self.settings.presets.contains_key(&name)
                && !PROFILES.iter().any(|p| p.name == name)
            {
                return name;
            }
            n += 1;
        }
    }

    fn snapshot_preset(&self) -> Preset {
        Preset {
            style: self.settings.style,
            auto_mask: self.settings.auto_mask,
            intensity: self.settings.intensity,
            local_tone: self.settings.local_tone,
            local_structure: self.settings.local_structure,
            skin_structure: self.settings.skin_structure,
            lens_saturation: self.settings.lens_saturation,
            lens_exposure: self.settings.lens_exposure,
            lens_contrast: self.settings.lens_contrast,
            lens_warmth: self.settings.lens_warmth,
            lens_tint: self.settings.lens_tint,
        }
    }

    fn commit_rename(&mut self, keep: bool) {
        let old = self.renaming.take();
        let new = self.rename_text.trim().to_string();
        self.rename_text.clear();
        if !keep {
            return;
        }
        let Some(old) = old else { return };
        if new.is_empty() || new == old {
            return;
        }
        if PROFILES.iter().any(|p| p.name == new) || self.settings.presets.contains_key(&new) {
            self.notify("That preset name is already in use");
            return;
        }
        if let Some(p) = self.settings.presets.remove(&old) {
            self.settings.presets.insert(new.clone(), p);
            if self.settings.profile == old {
                self.settings.profile = new;
            }
            self.push_update(false);
        }
    }

    fn apply_slider_value(&mut self, key: &str, value: f32, item: &Item) {
        let (lo, hi) = match &item.kind {
            HKind::Slider { lo, hi, .. } => (*lo, *hi),
            _ => return,
        };
        let value = value.clamp(lo, hi);
        let is_nr_res = key == "nr_res";
        let changed = match key {
            "intensity" | "local_tone" | "local_structure" | "skin_structure" => {
                let v = ((value / 0.05).round() * 0.05 * 100.0).round() / 100.0;
                let old = match key {
                    "intensity" => self.settings.intensity,
                    "local_tone" => self.settings.local_tone,
                    "local_structure" => self.settings.local_structure,
                    _ => self.settings.skin_structure,
                };
                if (v - old).abs() < 1e-6 {
                    false
                } else {
                    match key {
                        "intensity" => self.settings.intensity = v,
                        "local_tone" => self.settings.local_tone = v,
                        "local_structure" => self.settings.local_structure = v,
                        _ => self.settings.skin_structure = v,
                    }
                    true
                }
            }
            key if key.starts_with("pass_") => {
                let v = ((value / 0.05).round() * 0.05 * 100.0).round() / 100.0;
                let Some(pp) = self.settings.nr_pass_params.as_mut() else {
                    return;
                };
                let slot = match &key[5..] {
                    "intensity" => &mut pp.intensity,
                    "local_tone" => &mut pp.local_tone,
                    "local_structure" => &mut pp.local_structure,
                    "skin_structure" => &mut pp.skin_structure,
                    _ => return,
                };
                if (*slot - v).abs() < 1e-6 {
                    false
                } else {
                    *slot = v;
                    true
                }
            }
            "frame_limit_custom" => {
                let v = (value + 0.5).floor().clamp(15.0, 240.0) as u32;
                if v == self.settings.frame_limit_custom {
                    false
                } else {
                    self.settings.frame_limit_custom = v;
                    true
                }
            }
            "nr_res" => {
                let v = ((value / 0.05).round() * 0.05 * 100.0).round() / 100.0;
                if (v - self.settings.work_scale).abs() < 1e-6 {
                    false
                } else {
                    self.settings.work_scale = v;
                    self.settings.recompute_work();
                    true
                }
            }
            "lens_fov" => {
                let v = (value + 0.5).floor().clamp(60.0, 170.0) as f32;
                if (v - self.settings.lens_fov).abs() < 1e-6 {
                    false
                } else {
                    self.settings.lens_fov = v;
                    true
                }
            }
            "lens_noise" | "lens_vignette" | "lens_aberration" | "lens_sensor" | "lens_soft" => {
                let v = ((value / 0.05).round() * 0.05 * 100.0).round() / 100.0;
                let slot = match key {
                    "lens_noise" => &mut self.settings.lens_noise,
                    "lens_vignette" => &mut self.settings.lens_vignette,
                    "lens_aberration" => &mut self.settings.lens_aberration,
                    "lens_sensor" => &mut self.settings.lens_sensor,
                    _ => &mut self.settings.lens_soft,
                };
                if (*slot - v).abs() < 1e-6 {
                    false
                } else {
                    *slot = v;
                    true
                }
            }
            "lens_saturation" | "lens_exposure" | "lens_contrast" | "lens_warmth"
            | "lens_tint" => {
                let v = ((value / 0.05).round() * 0.05 * 100.0).round() / 100.0;
                let slot = match key {
                    "lens_saturation" => &mut self.settings.lens_saturation,
                    "lens_exposure" => &mut self.settings.lens_exposure,
                    "lens_contrast" => &mut self.settings.lens_contrast,
                    "lens_warmth" => &mut self.settings.lens_warmth,
                    _ => &mut self.settings.lens_tint,
                };
                if (*slot - v).abs() < 1e-6 {
                    false
                } else {
                    *slot = v;
                    true
                }
            }
            "split" => {
                let v = ((value / 0.05).round() * 0.05 * 100.0).round() / 100.0;
                if (v - self.settings.split).abs() < 1e-6 {
                    false
                } else {
                    self.settings.split = v;
                    true
                }
            }
            _ => false,
        };
        if changed {
            if is_nr_res {
                if let Drag::Slider { pending_restart, .. } = &mut self.drag {
                    *pending_restart = true;
                }
            } else {
                self.push_update(false);
            }
        }
    }

    fn pick_option(&mut self, key: &str, value: &str) {
        match key {
            "profile" => {
                self.settings.apply_profile_name(value);
                self.push_update(false);
            }
            "frame_limit_mode" => {
                if matches!(value, "30" | "60" | "custom" | "unlimited") {
                    self.settings.frame_limit_mode = value.to_string();
                    self.push_update(false);
                }
            }
            "monitor" => {
                if let Ok(v) = value.parse::<u32>() {
                    self.settings.monitor = v;
                    self.push_update(false);
                }
            }
            "motion_backend" => {
                if matches!(value, "nvofa" | "cpu") {
                    self.settings.motion_backend = value.to_string();
                    self.push_update(true);
                }
            }
            "screenshot_mode" => {
                if matches!(value, "ask" | "auto") {
                    self.settings.screenshot_mode = value.to_string();
                    self.push_update(false);
                }
            }
            "lang" => {
                if matches!(
                    value,
                    "en" | "ru" | "fr" | "de" | "es" | "it" | "pt" | "pl" | "uk" | "zh" | "ja" | "ko"
                ) {
                    self.settings.lang = value.to_string();
                    self.push_update(false);
                }
            }
            _ => {}
        }
        self.open_choice = None;
    }

    fn activate_item(&mut self, lay: &Layout, idx: usize, px: f32, py: f32) {
        let item = lay.items[idx].clone();
        let key = item.key.clone();
        match &item.kind {
            HKind::Tile { .. } => match key.as_str() {
                "rtx_vsr" => match crate::rtx_vsr::toggle() {
                    Ok(outcome) => {
                        let s = outcome.snapshot;
                        let mut msg = if s.on() {
                            if s.value == 5 {
                                "RTX Video Super Resolution on (Auto)".to_string()
                            } else {
                                format!(
                                    "RTX Video Super Resolution on ({})",
                                    s.value_text()
                                )
                            }
                        } else {
                            "RTX Video Super Resolution off".to_string()
                        };
                        if !outcome.browser_accel_fixed.is_empty() {
                            let names = outcome.browser_accel_fixed.join("/");
                            msg.push_str(&format!(
                                " - enabled hardware acceleration in {names} (restart {names} to apply)"
                            ));
                        }
                        self.notify(msg);
                    }
                    Err(e) => self.notify(e),
                },
                "nr" => {
                    self.settings.nr_on = !self.settings.nr_on;
                    self.push_update(false);
                }
                "frame_generation" => {
                    self.settings.frame_generation = !self.settings.frame_generation;
                    self.push_update(false);
                }
                "boost" => {
                    self.settings.nr_small = !self.settings.nr_small;
                    self.push_update(false);
                }
                "reflex2" => {
                    self.settings.reflex2 = !self.settings.reflex2;
                    let on = self.settings.reflex2;
                    // Live update: never restart the worker from this tile.
                    // A worker restart throws away the present window and
                    // leaves the screen on the bare desktop for the ~8 s
                    // NGX warm-up; the high-priority worker class is applied
                    // live, and the GPU queue priority env is picked up the
                    // next time the worker is spawned (launch/rebuild).
                    self.push_update(false);
                    self.notify(if on {
                        "Reflex 2 low-latency on"
                    } else {
                        "Reflex 2 low-latency off"
                    });
                }
                "lens" => {
                    self.settings.lens = !self.settings.lens;
                    self.push_update(false);
                }
                _ => {}
            },
            HKind::Toggle { on, .. } => {
                let new = !*on;
                let mut restart = false;
                match key.as_str() {
                    "fg_ui_protect" => self.settings.fg_ui_protect = new,
                    "fg_lite" => self.settings.fg_lite = new,
                    "fg_match_display" => self.settings.fg_match_display = new,
                    "lens_bend" => self.settings.lens_bend = new,
                    "pass_params" => {
                        if self.settings.nr_pass_params.is_some() {
                            self.settings.nr_pass_params = None;
                        } else {
                            // Seed from the main set with local tone 0 so
                            // switching the set on does not change the picture.
                            self.settings.nr_pass_params = Some(PassParams {
                                style: self.settings.style,
                                auto_mask: self.settings.auto_mask,
                                intensity: self.settings.intensity,
                                local_tone: 0.0,
                                local_structure: self.settings.local_structure,
                                skin_structure: self.settings.skin_structure,
                            });
                        }
                    }
                    "hdr" => {
                        self.settings.hdr = new;
                        restart = true;
                    }
                    "window_follow" => self.settings.window_follow = new,
                    "gpu_record" => self.settings.gpu_record = new,
                    "record_audio" => self.settings.record_audio = new,
                    "spout" => self.settings.spout = new,
                    "rec_indicator" => self.settings.rec_indicator = new,
                    "convert_audio" => self.settings.convert_audio = new,
                    "dim_on_rebuild" => self.settings.dim_on_rebuild = new,
                    "hotkeys_enabled" => {
                        self.settings.hotkeys_enabled = new;
                        self.apply_hotkeys();
                    }
                    "open_on_start" => self.settings.open_menu_on_start = new,
                    "autostart" => match winutil::set_autostart(new) {
                        Ok(()) => {
                            self.settings.autostart = new;
                            self.notify(if new { "Autostart ON" } else { "Autostart OFF" });
                        }
                        Err(e) => self.notify(format!("Autostart failed: {}", e)),
                    },
                    "tray_on_minimise" => self.settings.tray_on_minimise = new,
                    "tray_on_close" => self.settings.tray_on_close = new,
                    "keep_speed_when_hidden" => self.settings.keep_speed_when_hidden = new,
                    _ => {}
                }
                self.push_update(restart);
            }
            HKind::Tab { .. } => {
                self.settings_tab = match key.as_str() {
                    "capture" => 0,
                    "rec" => 1,
                    "keys" => 2,
                    "app" => 3,
                    _ => 0,
                };
                self.scroll = 0;
                self.open_choice = None;
                self.capturing = None;
            }
            HKind::Hotkey { .. } => {
                if self.capturing.as_deref() == Some(key.as_str()) {
                    self.capturing = None;
                } else {
                    self.capturing = Some(key.clone());
                }
            }
            HKind::Section { .. } | HKind::Note { .. } => {}
            HKind::Slider { .. } => {
                self.drag = Drag::Slider {
                    key: key.clone(),
                    pending_restart: false,
                };
                self.slide_item(&item, px);
            }
            HKind::Choice { .. } => {
                if self.open_choice.as_deref() == Some(key.as_str()) {
                    self.open_choice = None;
                } else {
                    self.open_choice = Some(key.clone());
                    self.opt_scroll = 0;
                    if let HKind::Choice { current, options, .. } = &item.kind {
                        self.opt_index = options
                            .iter()
                            .position(|o| o == current)
                            .unwrap_or(0) as i32;
                    }
                }
            }
            HKind::Fold { open, .. } => {
                if let Some(pos) = self.settings.menu_folds.iter().position(|f| f == &key) {
                    self.settings.menu_folds.remove(pos);
                } else if *open == false {
                    self.settings.menu_folds.push(key.clone());
                }
                self.open_choice = None;
                self.push_update(false);
            }
            HKind::Segmented {
                options, current, ..
            } => {
                let n = options.len() as i32;
                if n <= 0 {
                    return;
                }
                let cell = item.rect.w / n;
                let rel = ((px as i32) - item.rect.x).max(0);
                let idx_cell = (rel / cell.max(1)).clamp(0, n - 1) as usize;
                let value = &options[idx_cell];
                let _ = current;
                match key.as_str() {
                    "nr_passes" => {
                        if let Ok(v) = value.parse::<u32>() {
                            let v = v.clamp(1, 4);
                            if v != self.settings.nr_passes {
                                self.settings.nr_passes = v;
                                self.push_update(false);
                            }
                        }
                    }
                    "style" => {
                        if let Ok(v) = value.parse::<u32>() {
                            let v = v.min(2);
                            if v != self.settings.style {
                                self.settings.style = v;
                                self.push_update(false);
                            }
                        }
                    }
                    "nr_preset" => {
                        if matches!(value.as_str(), "default" | "a" | "b")
                            && self.settings.nr_preset != *value
                        {
                            self.settings.nr_preset = value.clone();
                            self.push_update(true);
                        }
                    }
                    "pass_style" => {
                        if let Ok(v) = value.parse::<u32>() {
                            if let Some(pp) = self.settings.nr_pass_params.as_mut() {
                                let v = v.min(2);
                                if pp.style != v {
                                    pp.style = v;
                                    self.push_update(false);
                                }
                            }
                        }
                    }
                    "source" => {
                        if value == "window" {
                            self.open_windows_page();
                        } else if self.window_active() {
                            let _ = self.tx.send(EngineCommand::WindowFullscreen);
                        } else {
                            self.notify("Fullscreen is already active");
                        }
                    }
                    "screenshot_format" => {
                        if matches!(value.as_str(), "png" | "jpg") {
                            self.settings.screenshot_format = value.clone();
                            self.push_update(false);
                        }
                    }
                    "record_codec" => {
                        if matches!(value.as_str(), "auto" | "av1" | "hevc" | "h264") {
                            self.settings.record_codec = value.clone();
                            self.push_update(false);
                        }
                    }
                    "fps_overlay" => {
                        if matches!(value.as_str(), "off" | "tl" | "tr" | "bl" | "br") {
                            self.settings.fps_overlay = value.clone();
                            self.push_update(false);
                        }
                    }
                    "convert_dest" => {
                        if matches!(value.as_str(), "source" | "folder") {
                            self.settings.convert_dest = value.clone();
                            self.push_update(false);
                        }
                    }
                    "convert_codec" => {
                        if matches!(value.as_str(), "auto" | "av1" | "hevc" | "h264") {
                            self.settings.convert_codec = value.clone();
                            self.push_update(false);
                        }
                    }
                    "convert_quality" => {
                        if matches!(value.as_str(), "high" | "balanced" | "small") {
                            self.settings.convert_quality = value.clone();
                            self.push_update(false);
                        }
                    }
                    "convert_image_format" => {
                        if matches!(value.as_str(), "keep" | "png" | "jpg") {
                            self.settings.convert_image_format = value.clone();
                            self.push_update(false);
                        }
                    }
                    "theme" => {
                        if matches!(value.as_str(), "light" | "dark" | "contrast") {
                            self.settings.theme = value.clone();
                            self.push_update(false);
                        }
                    }
                    "notifications" => {
                        if matches!(value.as_str(), "all" | "errors" | "none") {
                            self.settings.notifications = value.clone();
                            self.push_update(false);
                        }
                    }
                    "process_priority" => {
                        if matches!(value.as_str(), "normal" | "above_normal" | "high") {
                            self.settings.process_priority = value.clone();
                            winutil::set_own_priority(&self.settings.process_priority);
                            self.push_update(false);
                        }
                    }
                    "menu_scale" => {
                        if let Ok(v) = value.parse::<f32>() {
                            let v = v.clamp(0.6, 2.0);
                            if (v - self.settings.menu_scale).abs() > 1e-4 {
                                self.settings.menu_scale = v;
                                self.push_update(false);
                            }
                        }
                    }
                    _ => {}
                }
            }
            HKind::Button {
                disabled, flat, ..
            } => {
                if *disabled {
                    return;
                }
                if key.starts_with("frame_multiplier:") {
                    if let Ok(m) = key
                        .split(':')
                        .nth(1)
                        .unwrap_or("")
                        .parse::<u32>()
                    {
                        let m = m.clamp(2, 6);
                        let was_off = !self.settings.frame_generation;
                        self.settings.frame_multiplier = m;
                        self.settings.frame_generation = true;
                        if was_off || true {
                            self.push_update(false);
                        }
                    }
                } else if *flat {
                    if key == "revert_profile" {
                        if let Some(d) = self.settings.profile_defaults(&self.settings.profile) {
                            self.settings.intensity = d.intensity;
                            self.settings.local_tone = d.local_tone;
                            self.settings.local_structure = d.local_structure;
                            self.settings.skin_structure = d.skin_structure;
                            self.push_update(false);
                        }
                    }
                } else {
                    match key.as_str() {
                        "save_preset" => {
                            let name = self.next_preset_name();
                            let p = self.snapshot_preset();
                            self.settings.presets.insert(name.clone(), p);
                            self.push_update(false);
                            self.notify(format!("Preset saved: {}", name));
                        }
                        "delete_preset" => {
                            let cur = self.settings.profile.clone();
                            if self.settings.presets.remove(&cur).is_some() {
                                self.settings.apply_profile_name("Natural");
                                self.push_update(false);
                                self.notify(format!("Preset deleted: {}", cur));
                            }
                        }
                        "rename_preset" => {
                            if self.renaming.is_some() {
                                self.commit_rename(true);
                            } else if self.settings.presets.contains_key(&self.settings.profile) {
                                self.renaming = Some(self.settings.profile.clone());
                                self.rename_text = self.settings.profile.clone();
                            }
                        }
                        "borderless" => {
                            let _ = self.tx.send(EngineCommand::ToggleBorderless);
                        }
                        "screenshot" => {
                            self.notify("Screenshot is not available in the Rust build yet");
                        }
                        "record" => {
                            self.notify("Recording is not available in the Rust build yet");
                        }
                        "convert" => {
                            self.notify("File conversion is not available in the Rust build yet");
                        }
                        "shot_dir" | "record_dir" | "convert_dir" => {
                            let owner = self.hwnd as *mut std::ffi::c_void;
                            let title = match key.as_str() {
                                "shot_dir" => "Screenshot folder",
                                "record_dir" => "Recording folder",
                                _ => "Conversion folder",
                            };
                            if let Some(dir) = winutil::pick_folder(owner, title) {
                                match key.as_str() {
                                    "shot_dir" => self.settings.screenshot_dir = dir,
                                    "record_dir" => self.settings.recording_dir = dir,
                                    _ => self.settings.convert_dir = dir,
                                }
                                self.push_update(false);
                            }
                        }
                        "diagnostics" => {
                            let dir = self.app_dir.join("diagnostics");
                            let _ = std::fs::create_dir_all(&dir);
                            for name in [
                                "NeuralScreen-rs.log",
                                "NeuralScreen-ui.log",
                                "ns_fg_patch.log",
                                "config.json",
                            ] {
                                let src = self.app_dir.join(name);
                                if src.is_file() {
                                    let _ = std::fs::copy(&src, dir.join(name));
                                }
                            }
                            let info = format!(
                                "NeuralScreenRust {}\nGPU: {}\nNR runtime: {}\nphase: {}\nNR ready: {}\nFG active: {}\nerror: {:?}\nfg_error: {:?}\n",
                                APP_VERSION,
                                self.state.lock().map(|s| s.status.gpu_name.clone()).unwrap_or_default(),
                                self.state.lock().map(|s| s.status.nr_runtime.clone()).unwrap_or_default(),
                                self.state.lock().map(|s| s.status.phase.clone()).unwrap_or_default(),
                                self.state.lock().map(|s| s.status.nr_ready).unwrap_or(false),
                                self.state.lock().map(|s| s.status.fg_active).unwrap_or(false),
                                self.state.lock().map(|s| s.status.error.clone()).unwrap_or(None),
                                self.state.lock().map(|s| s.status.fg_error.clone()).unwrap_or(None),
                            );
                            let _ = std::fs::write(dir.join("info.txt"), info);
                            self.notify(format!("Diagnostic package: {}", dir.display()));
                        }
                        "diagnostics_open" => {
                            let _ = Command::new("explorer").arg(&self.app_dir).spawn();
                            self.notify("Opened diagnostic package folder");
                        }
                        "channel" => {
                            let _ = Command::new("rundll32")
                                .args(["url.dll,FileProtocolHandler", CHANNEL_URL])
                                .spawn();
                            self.notify("Opened in browser");
                        }
                        _ => {}
                    }
                }
            }
            HKind::Icon { name } => match name.as_str() {
                "help" => {
                    let _ = Command::new("rundll32")
                        .args(["url.dll,FileProtocolHandler", REPO_URL])
                        .spawn();
                    self.notify("Opened in browser");
                }
                "gear" => {
                    self.page = Page::Settings;
                    self.settings_tab = 0;
                    self.scroll = 0;
                    self.open_choice = None;
                    self.capturing = None;
                }
                "mini" => {
                    self.settings.menu_mini = !self.settings.menu_mini;
                    self.scroll = 0;
                    self.open_choice = None;
                    self.push_update(false);
                }
                "min" => {
                    if let Ok(mut st) = self.state.lock() {
                        st.menu_open = false;
                    }
                    self.last_passthrough = None;
                }
                "x" => {
                    let _ = self.tx.send(EngineCommand::Quit);
                }
                _ => {}
            },
            HKind::Action { .. } => {
                if key == "exit" {
                    let _ = self.tx.send(EngineCommand::Quit);
                } else if key == "back" {
                    self.page = Page::Main;
                    self.scroll = 0;
                    self.open_choice = None;
                    self.capturing = None;
                } else if key == "refresh_windows" {
                    self.refresh_windows();
                }
            }
            HKind::Info { .. } => {
                if key == "source_now" {
                    self.open_windows_page();
                }
            }
            HKind::WindowRow { .. } => {
                if let Some(h) = key
                    .strip_prefix("window_row:")
                    .and_then(|v| v.parse::<u64>().ok())
                {
                    let _ = self.tx.send(EngineCommand::SelectWindow(h));
                    self.page = Page::Main;
                    self.scroll = 0;
                    self.open_choice = None;
                    self.capturing = None;
                }
            }
        }
        let _ = (px, py);
    }

    fn slide_item(&mut self, item: &Item, px: f32) {
        let (lo, hi, label_h) = match &item.kind {
            HKind::Slider { lo, hi, label_h, .. } => (*lo, *hi, *label_h),
            _ => return,
        };
        let track_x = item.rect.x;
        let track_w = item.rect.w.max(1);
        let frac = ((px - track_x as f32) / track_w as f32).clamp(0.0, 1.0);
        let value = lo + frac * (hi - lo);
        let key = item.key.clone();
        self.apply_slider_value(&key, value, item);
        let _ = label_h;
    }

    fn handle_events(
        &mut self,
        ctx: &egui::Context,
        lay: &Layout,
        gfx: &Gfx,
        ptr: Option<Pos2>,
        hover: &Hover,
    ) -> bool {
        let mut changed = false;
        let events = ctx.input(|i| i.events.clone());
        // Rename text field consumes keyboard while active.
        if self.renaming.is_some() {
            for ev in &events {
                match ev {
                    egui::Event::Text(t) => {
                        for ch in t.chars() {
                            if !ch.is_control() && self.rename_text.len() < 48 {
                                self.rename_text.push(ch);
                            }
                        }
                        changed = true;
                    }
                    egui::Event::Key {
                        key,
                        pressed: true,
                        ..
                    } => match key {
                        egui::Key::Backspace => {
                            self.rename_text.pop();
                            changed = true;
                        }
                        egui::Key::Enter => {
                            self.commit_rename(true);
                            changed = true;
                        }
                        egui::Key::Escape => {
                            self.commit_rename(false);
                            changed = true;
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
        } else {
            for ev in &events {
                if let egui::Event::Key {
                    key: egui::Key::Escape,
                    pressed: true,
                    ..
                } = ev
                {
                    if self.open_choice.is_some() {
                        self.open_choice = None;
                    } else if let Ok(mut st) = self.state.lock() {
                        st.menu_open = false;
                    }
                    self.last_passthrough = None;
                    changed = true;
                }
            }
        }

        // Hotkey rebinding capture. The overlay is never foreground, so egui
        // never receives keyboard events here; winutil polls GetAsyncKeyState
        // for the next non-modifier key edge and swallows nothing.
        if let Some(cmd) = self.capturing.clone() {
            if let Some(ev) = winutil::poll_hotkey_key() {
                match ev {
                    winutil::CapturedKey::Clear => {
                        self.settings.hotkeys.insert(cmd.clone(), "none".to_string());
                        self.capturing = None;
                        self.apply_hotkeys();
                        self.push_update(false);
                        changed = true;
                    }
                    winutil::CapturedKey::Binding(text) => {
                        if crate::hotkeys::parse_binding(&text).is_some() {
                            self.settings.hotkeys.insert(cmd.clone(), text);
                            self.capturing = None;
                            self.apply_hotkeys();
                            self.push_update(false);
                            changed = true;
                        } else {
                            self.notify("key combination not recognised");
                            changed = true;
                        }
                    }
                }
            }
        }

        // Mouse wheel. The overlay never becomes the foreground window, so
        // Windows sends wheel messages elsewhere; winutil's low-level hook
        // captures them while the cursor is over the open panel. egui input is
        // still added for completeness (e.g. touchpad sources that do arrive).
        let hook_delta = winutil::take_wheel_delta();
        let scroll_y = ctx.input(|i| i.smooth_scroll_delta.y) + hook_delta as f32 / 3.0;
        if scroll_y.abs() > 0.1 {
            let steps = ((scroll_y.abs() / 40.0).ceil() as i32).max(1)
                * if scroll_y > 0.0 { 1 } else { -1 };
            if self.open_choice.is_some() && lay.opt_max_scroll > 0 {
                self.opt_scroll = (self.opt_scroll - steps).clamp(0, lay.opt_max_scroll);
                changed = true;
            } else if lay.max_scroll > 0 {
                if let Some(p) = ptr {
                    if lay.panel.contains(p.x, p.y) {
                        self.scroll = (self.scroll - steps * gfx.u(48))
                            .clamp(0, lay.max_scroll);
                        changed = true;
                    }
                } else {
                    self.scroll = (self.scroll - steps * gfx.u(48))
                        .clamp(0, lay.max_scroll);
                    changed = true;
                }
            }
        }

        let (pressed, down, released) = if let Some(pi) = winutil::take_pointer_input() {
            (pi.pressed, pi.down, false)
        } else {
            (
                ctx.input(|i| i.pointer.primary_pressed()),
                ctx.input(|i| i.pointer.primary_down()),
                ctx.input(|i| i.pointer.primary_released()),
            )
        };

        if pressed {
            if let Some(p) = ptr {
                match hover {
                    Hover::Icon(i) => {
                        let idx = *i;
                        self.activate_item(lay, idx, p.x, p.y);
                        changed = true;
                    }
                    Hover::Option(i) => {
                        if let Some(opt) = lay.options.get(*i) {
                            let key = opt.key.clone();
                            let payload = opt.payload.clone();
                            self.pick_option(&key, &payload);
                            changed = true;
                        }
                    }
                    Hover::Item(i) => {
                        let item = lay.items[*i].clone();
                        self.activate_item(lay, *i, p.x, p.y);
                        // If a slider started, pending_restart is set and the
                        // first value was already applied.
                        let _ = item;
                        changed = true;
                    }
                    Hover::Grip => {
                        self.drag = Drag::Scale {
                            start: p,
                            base: self.settings.menu_scale,
                        };
                    }
                    Hover::Edge => {
                        let base = self.settings.menu_height.unwrap_or(lay.panel.h);
                        self.drag = Drag::Height {
                            start_y: p.y as i32,
                            base,
                        };
                    }
                    Hover::Scroll => {
                        if !lay.scroll_thumb.contains(p.x, p.y) {
                            let travel =
                                (lay.scroll_track.h - lay.scroll_thumb.h).max(1) as f32;
                            let frac = ((p.y - lay.scroll_track.y as f32
                                - lay.scroll_thumb.h as f32 / 2.0)
                                / travel)
                                .clamp(0.0, 1.0);
                            let ns = (lay.max_scroll as f32 * frac).round() as i32;
                            if ns != self.scroll {
                                self.scroll = ns.clamp(0, lay.max_scroll);
                                changed = true;
                            }
                        }
                        self.drag = Drag::Scroll {
                            start_y: p.y as i32,
                            base: self.scroll,
                        };
                    }
                    Hover::Title => {
                        if lay.is_bar {
                            self.drag = Drag::MoveBar {
                                start: p,
                                base: self.settings.menu_bar_offset,
                            };
                        } else {
                            self.drag = Drag::MovePanel {
                                start: p,
                                base: self.settings.menu_offset,
                            };
                        }
                    }
                    Hover::None => {
                        if self.open_choice.is_some() {
                            self.open_choice = None;
                            changed = true;
                        }
                    }
                }
            }
        }

        if down {
            if let Some(p) = ptr {
                match self.drag.clone() {
                    Drag::Slider { key, .. } => {
                        if let Some(it) = lay.items.iter().find(|i| i.key == key) {
                            self.slide_item(it, p.x);
                            changed = true;
                        }
                    }
                    Drag::MovePanel { start, base } => {
                        let nx = base[0] + (p.x - start.x).round() as i32;
                        let ny = base[1] + (p.y - start.y).round() as i32;
                        if self.settings.menu_offset != [nx, ny] {
                            self.settings.menu_offset = [nx, ny];
                            changed = true;
                        }
                    }
                    Drag::MoveBar { start, base } => {
                        let nx = base[0] + (p.x - start.x).round() as i32;
                        let ny = base[1] + (p.y - start.y).round() as i32;
                        if self.settings.menu_bar_offset != [nx, ny] {
                            self.settings.menu_bar_offset = [nx, ny];
                            changed = true;
                        }
                    }
                    Drag::Scale { start, base } => {
                        let delta = ((p.x - start.x) + (p.y - start.y)) / 900.0;
                        let nv = ((base + delta) * 100.0).round() / 100.0;
                        let nv = nv.clamp(0.6, 2.0);
                        if (nv - self.settings.menu_scale).abs() > 0.001 {
                            self.settings.menu_scale = nv;
                            self.settings.menu_scale_auto = false;
                            changed = true;
                        }
                    }
                    Drag::Height { start_y, base } => {
                        let nh = (base + (p.y as i32 - start_y)).max(1);
                        if self.settings.menu_height != Some(nh) {
                            self.settings.menu_height = Some(nh);
                            changed = true;
                        }
                    }
                    Drag::Scroll { start_y, base } => {
                        let travel =
                            (lay.scroll_track.h - lay.scroll_thumb.h).max(1) as f32;
                        let ns = (base as f32
                            + ((p.y as i32 - start_y) as f32 / travel)
                                * lay.max_scroll as f32)
                            .round() as i32;
                        let ns = ns.clamp(0, lay.max_scroll);
                        if ns != self.scroll {
                            self.scroll = ns;
                            changed = true;
                        }
                    }
                    Drag::None => {}
                }
            }
        } else if !matches!(self.drag, Drag::None) {
            // Button released (or lost): commit the drag.
            let drag = std::mem::replace(&mut self.drag, Drag::None);
            match drag {
                Drag::Slider {
                    key,
                    pending_restart,
                } => {
                    if key == "nr_res" && pending_restart {
                        self.push_update(true);
                    }
                }
                Drag::MovePanel { .. } | Drag::MoveBar { .. } | Drag::Scale { .. } => {
                    self.push_update(false);
                }
                Drag::Height { .. } => {
                    if lay.max_scroll == 0 {
                        self.settings.menu_height = None;
                    } else {
                        self.settings.menu_height = Some(lay.panel.h);
                    }
                    self.push_update(false);
                }
                Drag::Scroll { .. } => {}
                Drag::None => {}
            }
            changed = true;
        } else if released {
            // no drag
        }
        changed
    }
}

// Small helper only to satisfy an internal borrow pattern in icon clicks.
fn clone_layout_for_single(_lay: &Layout, _item: &Item) -> Layout {
    Layout {
        panel: R::new(0, 0, 0, 0),
        title_bar: R::new(0, 0, 0, 0),
        grip: R::new(0, 0, 0, 0),
        edge: R::new(0, 0, 0, 0),
        viewport: R::new(0, 0, 0, 0),
        content_h: 0,
        max_scroll: 0,
        scroll: 0,
        scroll_track: R::new(0, 0, 0, 0),
        scroll_thumb: R::new(0, 0, 0, 0),
        stats: R::new(0, 0, 0, 0),
        rule: R::new(0, 0, 0, 0),
        items: Vec::new(),
        options: Vec::new(),
        opt_track: R::new(0, 0, 0, 0),
        opt_thumb: R::new(0, 0, 0, 0),
        opt_max_scroll: 0,
        seg_groups: Vec::new(),
        is_bar: false,
    }
}

impl eframe::App for UiApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        // Must match winutil::CHROMA_KEYREF (magenta) so the layered colour
        // key removes the background around the panel instead of painting a
        // black slab over the desktop / processed picture.
        [1.0, 0.0, 1.0, 1.0]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        crate::rtx_vsr::poll_if_due();
        self.sync_from_state(false);
        let (status, menu_open, quit) = match self.state.lock() {
            Ok(st) => (st.status.clone(), st.menu_open, st.quit),
            Err(_) => return,
        };
        if quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        let screen = ctx.screen_rect();
        let screen_w = screen.width().round() as i32;
        let screen_h = screen.height().round() as i32;
        let scale = (screen_h as f32 / 1800.0).max(1.0);
        let user_scale = self.settings.menu_scale.clamp(0.6, 2.0);
        let gfx = Gfx {
            ctx: ctx.clone(),
            scale,
            user_scale,
        };
        let pal = palette(&self.settings.theme);

        let ptr_egui = ctx.input(|i| i.pointer.interact_pos().or(i.pointer.hover_pos()));
        let ppp = ctx.pixels_per_point();
        let ptr = if menu_open {
            winutil::cursor_client_pos()
                .map(|(x, y)| egui::pos2(x / ppp, y / ppp))
                .or(ptr_egui)
        } else {
            ptr_egui
        };
        let recompute = |app: &UiApp, ctx: &egui::Context| -> (Layout, Gfx, Palette) {
            let g = Gfx {
                ctx: ctx.clone(),
                scale,
                user_scale: app.settings.menu_scale.clamp(0.6, 2.0),
            };
            let lay = if app.settings.menu_mini {
                layout_bar(
                    &g,
                    &app.settings,
                    &status,
                    screen_w,
                    screen_h,
                    g.u(SMALL_SIZE),
                )
            } else {
                layout_main(
                    &g,
                    &app.settings,
                    &status,
                    screen_w,
                    screen_h,
                    app.scroll,
                    app.open_choice.as_deref(),
                    app.opt_scroll,
                    app.opt_index,
                    app.renaming.as_deref(),
                    &app.rename_text,
                    app.page,
                    app.settings_tab,
                    app.capturing.as_deref(),
                    &app.window_list,
                )
            };
            (lay, g, palette(&app.settings.theme))
        };

        // Layout for hit testing / this frame's input.
        let (lay1, _, _) = recompute(self, ctx);
        let hover1 = if menu_open {
            match ptr {
                Some(p) => {
                    if matches!(self.drag, Drag::MovePanel { .. } | Drag::MoveBar { .. }) {
                        Hover::Title
                    } else if matches!(self.drag, Drag::Scale { .. }) {
                        Hover::Grip
                    } else if matches!(self.drag, Drag::Height { .. }) {
                        Hover::Edge
                    } else if matches!(self.drag, Drag::Scroll { .. }) {
                        Hover::Scroll
                    } else {
                        hit_test(&lay1, p.x, p.y)
                    }
                }
                None => Hover::None,
            }
        } else {
            Hover::None
        };
        let mut changed = false;
        if menu_open {
            changed = self.handle_events(ctx, &lay1, &gfx, ptr, &hover1);
        }
        // Clamp scroll into the valid range WITHOUT discarding changes made by
        // handle_events (wheel / scrollbar drag) this frame.
        let clamped = self.scroll.clamp(0, lay1.max_scroll);
        if self.scroll != clamped {
            self.scroll = clamped;
        }

        // Rebuild layout after any state change so the frame shows it now.
        let (lay2, g2, pal2) = if changed {
            recompute(self, ctx)
        } else {
            (lay1, gfx, pal)
        };
        let clamped2 = self.scroll.clamp(0, lay2.max_scroll);
        if self.scroll != clamped2 {
            self.scroll = clamped2;
        }
        let hover2 = if menu_open {
            match ptr {
                Some(p) => {
                    if matches!(self.drag, Drag::MovePanel { .. } | Drag::MoveBar { .. }) {
                        Hover::Title
                    } else if matches!(self.drag, Drag::Scale { .. }) {
                        Hover::Grip
                    } else if matches!(self.drag, Drag::Height { .. }) {
                        Hover::Edge
                    } else if matches!(self.drag, Drag::Scroll { .. }) {
                        Hover::Scroll
                    } else {
                        hit_test(&lay2, p.x, p.y)
                    }
                }
                None => Hover::None,
            }
        } else {
            Hover::None
        };

        // Cursor.
        if menu_open {
            let cur = match &hover2 {
                Hover::Title => egui::CursorIcon::Move,
                Hover::Grip => egui::CursorIcon::ResizeNwSe,
                Hover::Edge => egui::CursorIcon::ResizeVertical,
                Hover::Scroll => egui::CursorIcon::Default,
                Hover::Icon(_) | Hover::Option(_) | Hover::Item(_) => {
                    egui::CursorIcon::PointingHand
                }
                _ => egui::CursorIcon::Default,
            };
            ctx.set_cursor_icon(cur);
        }

        // Paint.
        let hover_win_rect = if menu_open && self.page == Page::Windows {
            match &hover2 {
                Hover::Item(i) => lay2
                    .items
                    .get(*i)
                    .and_then(|it| it.key.strip_prefix("window_row:"))
                    .and_then(|v| v.parse::<u64>().ok())
                    .and_then(|h| self.window_list.iter().find(|w| w.hwnd == h))
                    .map(|w| w.rect),
                _ => None,
            }
        } else {
            None
        };
        let ppp = ctx.pixels_per_point();
        let mut visible: Option<R> = None;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(Color32::TRANSPARENT))
            .show(ctx, |ui| {
                let p = ui.painter().clone();
                if menu_open {
                    draw_panel(
                        &p,
                        &g2,
                        &pal2,
                        &lay2,
                        &self.settings,
                        &status,
                        &hover2,
                        self.open_choice.as_deref(),
                        matches!(self.drag, Drag::MovePanel { .. }),
                        matches!(self.drag, Drag::Scale { .. }),
                        matches!(self.drag, Drag::Height { .. }),
                        matches!(self.drag, Drag::Scroll { .. }),
                    );
                    if let Some((wx, wy, ww, wh)) = hover_win_rect {
                        if ww > 0 && wh > 0 {
                            let rr = Rect::from_min_size(
                                Pos2::new(wx as f32 / ppp, wy as f32 / ppp),
                                Vec2::new(ww as f32 / ppp, wh as f32 / ppp),
                            );
                            p.rect_stroke(
                                rr,
                                egui::CornerRadius::ZERO,
                                Stroke::new(2.0, pal2.accent),
                                StrokeKind::Inside,
                            );
                        }
                    }
                    visible = Some(lay2.panel);
                } else if let Some(br) = draw_badge(
                    &p,
                    &g2,
                    &pal2,
                    &self.settings,
                    &status,
                    screen_w,
                    screen_h,
                ) {
                    visible = Some(br);
                }
                // Alerts draw above everything.
                self.alerts.retain(|(_, exp)| *exp > Instant::now());
                if let Some(ar) = draw_alerts(
                    &p,
                    &g2,
                    &pal2,
                    &self.alerts,
                    screen_w,
                    screen_h,
                ) {
                    visible = Some(match visible {
                        Some(v) => v.union(&ar),
                        None => ar,
                    });
                }
            });

        let panel_rect = if menu_open { lay2.panel } else { R::new(0, 0, 1, 1) };
        self.handle_window(
            ctx,
            menu_open,
            panel_rect,
            status.window_active,
            status.window_hwnd,
        );
        // The overlay stays a full-screen layered window cut out by the
        // magenta colour key (exactly like the original Python HUD). Do NOT
        // use SetWindowRgn here: resizing the region of this topmost full
        // screen window makes DXGI Desktop Duplication lose access
        // (0x887A0026) in a loop, which is what blacked out / flickered the
        // worker's picture. Click-through is handled by the colour key,
        // WS_EX_TRANSPARENT when closed and HTTRANSPARENT outside the panel.
        let _ = visible;
        if !self.minimized_hidden && !self.shown_once && self.hwnd != 0 {
            winutil::show_overlay_window(self.hwnd as *mut std::ffi::c_void);
            self.shown_once = true;
        }

        ctx.request_repaint_after(Duration::from_millis(33));
        let _ = &self.app_dir;
    }
}
