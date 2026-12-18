//! FG still-interface protection detector, ported from app/ui_protect.py.
//! Input is the worker's 320x180 luminance (GRAY channel); output rectangles
//! are normalised to 1/65535ths of the frame (UIRC).
#![allow(dead_code)]

pub const TILE: usize = 10;
pub const MOVE_DIFF: f32 = 3.0;
pub const STILL_DIFF: f32 = 0.8;
pub const TEXTURE: f32 = 6.0;
pub const MOVING_SHARE: f32 = 0.12;
pub const EVIDENCE: i32 = 8;
pub const MAX_RECTS: usize = 32;
pub const MAX_AREA: f32 = 0.20;

pub struct UiDetector {
    prev: Option<Vec<f32>>,
    streak: Vec<i32>,
    tw: usize,
    th: usize,
    last: Vec<[u16; 4]>,
}

impl UiDetector {
    pub fn new() -> Self {
        UiDetector {
            prev: None,
            streak: Vec::new(),
            tw: 0,
            th: 0,
            last: Vec::new(),
        }
    }
    pub fn reset(&mut self) {
        self.prev = None;
        self.streak.clear();
        self.last.clear();
    }

    /// `gray` is a flat w*h luminance buffer. Returns normalised rectangles
    /// as [x, y, w, h] in 1/65535ths of the frame.
    pub fn update(&mut self, gray: &[u8], w: usize, h: usize) -> Vec<[u16; 4]> {
        let th = h / TILE;
        let tw = w / TILE;
        if th == 0 || tw == 0 || w * h > gray.len() {
            return Vec::new();
        }
        let gw = tw * TILE;
        let gh = th * TILE;
        let mut g = vec![0.0f32; gw * gh];
        for y in 0..gh {
            let src = y * w;
            let dst = y * gw;
            for x in 0..gw {
                g[dst + x] = gray[src + x] as f32;
            }
        }
        let mut texture = vec![0.0f32; tw * th];
        for ty in 0..th {
            for tx in 0..tw {
                let mut sum = 0.0f32;
                let mut sq = 0.0f32;
                for dy in 0..TILE {
                    let row = (ty * TILE + dy) * gw + tx * TILE;
                    for dx in 0..TILE {
                        let v = g[row + dx];
                        sum += v;
                        sq += v * v;
                    }
                }
                let n = (TILE * TILE) as f32;
                let mean = sum / n;
                let var = (sq / n - mean * mean).max(0.0);
                texture[ty * tw + tx] = var.sqrt();
            }
        }
        let prev = match self.prev.take() {
            Some(p) if p.len() == g.len() => p,
            _ => {
                self.streak = vec![0; tw * th];
                self.tw = tw;
                self.th = th;
                self.prev = Some(g);
                return Vec::new();
            }
        };
        let mut diff = vec![0.0f32; tw * th];
        let mut any = false;
        for ty in 0..th {
            for tx in 0..tw {
                let mut sum = 0.0f32;
                for dy in 0..TILE {
                    let row = (ty * TILE + dy) * gw + tx * TILE;
                    for dx in 0..TILE {
                        sum += (g[row + dx] - prev[row + dx]).abs();
                    }
                }
                let d = sum / (TILE * TILE) as f32;
                if d != 0.0 {
                    any = true;
                }
                diff[ty * tw + tx] = d;
            }
        }
        self.prev = Some(g);
        if !any {
            return self.last.clone();
        }
        if self.tw != tw || self.th != th {
            self.streak = vec![0; tw * th];
            self.tw = tw;
            self.th = th;
        }
        let mut moving = 0usize;
        for i in 0..tw * th {
            let is_moving = diff[i] > MOVE_DIFF;
            let is_still = diff[i] < STILL_DIFF && texture[i] > TEXTURE;
            if is_moving {
                moving += 1;
            }
            self.streak[i] = if is_still { self.streak[i] + 1 } else { 0 };
        }
        if (moving as f32) / ((tw * th) as f32) < MOVING_SHARE {
            self.last.clear();
            return Vec::new();
        }
        let keep: Vec<bool> = self.streak.iter().map(|v| *v >= EVIDENCE).collect();
        self.last = rects(&keep, tw, th);
        self.last.clone()
    }
}

fn rects(keep: &[bool], tw: usize, th: usize) -> Vec<[u16; 4]> {
    let mut open: std::collections::HashMap<(usize, usize), usize> = std::collections::HashMap::new();
    let mut boxes: Vec<(usize, usize, usize, usize)> = Vec::new();
    for y in 0..=th {
        let mut runs: Vec<(usize, usize)> = Vec::new();
        if y < th {
            let mut x = 0;
            while x < tw {
                if keep[y * tw + x] {
                    let x0 = x;
                    while x < tw && keep[y * tw + x] {
                        x += 1;
                    }
                    runs.push((x0, x));
                } else {
                    x += 1;
                }
            }
        }
        let spans: Vec<(usize, usize)> = open.keys().copied().collect();
        for span in spans {
            if !runs.contains(&span) {
                let top = open.remove(&span).unwrap();
                boxes.push((span.0, top, span.1 - span.0, y - top));
            }
        }
        for span in runs {
            open.entry(span).or_insert(y);
        }
    }
    boxes.sort_by(|a, b| (b.2 * b.3).cmp(&(a.2 * a.3)));
    let total = th * tw;
    let mut out = Vec::new();
    let mut used = 0usize;
    for (bx, by, bw, bh) in boxes {
        if out.len() >= MAX_RECTS || (used + bw * bh) as f32 > MAX_AREA * total as f32 {
            continue;
        }
        used += bw * bh;
        let norm = |v: usize, d: usize| -> u16 {
            ((v as f32) * 65535.0 / d as f32).round().clamp(0.0, 65535.0) as u16
        };
        out.push([norm(bx, tw), norm(by, th), norm(bw, tw), norm(bh, th)]);
    }
    out
}
