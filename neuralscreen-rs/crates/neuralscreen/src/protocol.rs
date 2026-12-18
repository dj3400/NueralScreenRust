//! GPU worker wire protocol (reverse engineered from NeuralScreen v2.7.3).
//! Little-endian; the worker is `native\nvngx.dll --live`.
#![allow(dead_code)]

use std::io::{self, Read, Write};

pub const VIDEO_MAGIC: u32 = 0x3356_3544; // 'D5V3'
pub const CACK_MAGIC: u32 = 0x4B43_4143; // 'CACK'
pub const FRAME_MAGIC: u32 = 0x314D_5246; // 'FRM1'
pub const OUT1_MAGIC: u32 = 0x3154_554F; // 'OUT1'
pub const MOTION_MAGIC: u32 = 0x5354_4F4D; // 'MOTS'
pub const MACK_MAGIC: u32 = 0x4B43_414D; // 'MACK'
pub const WINDOW_MAGIC: u32 = 0x4F44_4E57; // 'WNDO'
pub const WACK_MAGIC: u32 = 0x4B43_4157; // 'WACK'
pub const DDA_MAGIC: u32 = 0x3141_4444; // 'DDA1'
pub const DACK_MAGIC: u32 = 0x4B43_4144; // 'DACK'
pub const WGC_MAGIC: u32 = 0x5743_4757; // 'WGCW'
pub const WGC_ACK_MAGIC: u32 = 0x4B41_4757; // 'WGAK'
pub const RESIZE_MAGIC: u32 = 0x5A53_4E52; // 'RNSZ'
pub const RACK_MAGIC: u32 = 0x4B43_4152; // 'RACK'
pub const PER_PASS_MAGIC: u32 = 0x4D52_5050; // 'PPRM'
pub const PER_PASS_ACK_MAGIC: u32 = 0x5041_4150; // 'PAAP'
pub const LENS_MAGIC: u32 = 0x534E_454C; // 'LENS'
pub const LENS_ACK_MAGIC: u32 = 0x4B41_4E4C; // 'LNAK'
pub const GRAY_MAGIC: u32 = 0x5941_5247; // 'GRAY'
pub const GRAY_ACK_MAGIC: u32 = 0x4B43_4147; // 'GACK'
pub const UI_RECTS_MAGIC: u32 = 0x4352_4955; // 'UIRC'
pub const UI_RECTS_MAX: usize = 32;

// OUT1 status bits
pub const OUT_STATUS_OK: u32 = 0x1;
pub const OUT_STATUS_FRESH: u32 = 0x2;
pub const OUT_STATUS_SCENE: u32 = 0x4;
pub const OUT_STATUS_SCENE_CUT: u32 = 0x8;

// FRM1 flags
pub const FRAME_FLAG_MOTION_SMALL: u32 = 0x4;
pub const FRAME_FLAG_NO_COLOR: u32 = 0x8;
pub const FRAME_FLAG_BYPASS: u32 = 0x10;
pub const FRAME_FLAG_SPLIT: u32 = 0x20;
pub const FRAME_FLAG_FG_LITE: u32 = 0x40;
pub const FRAME_FLAG_FG_ON: u32 = 0x100;
pub const FRAME_FLAG_FG_EXPLICIT: u32 = 0x800;
pub const FRAME_FLAG_EARLY_REPLY: u32 = 0x2000;
pub const FRAME_FLAG_WORKER_SCENE: u32 = 0x4000;
pub const FRAME_FLAG_FG_MULT_HIGH: u32 = 0x8000;

// RNSZ flags (in the frame_count slot)
pub const RESIZE_FLAG_NR_SMALL: u32 = 0x1;
pub const RESIZE_FLAG_NR_DIRECT: u32 = 0x2;
pub const RESIZE_FLAG_PASSES_SHIFT: u32 = 2;
pub const NR_MAX_PASSES: u32 = 4;
pub const FG_MULTIPLIER_MAX: u32 = 6;

#[derive(Debug, Clone)]
pub struct Ack {
    pub magic: u32,
    pub ok: u32,
    pub arg1: u32,
    pub arg2: u32,
    pub pts: i64,
}

#[derive(Debug, Clone)]
pub struct FrameReply {
    pub index: u32,
    pub ok: u32,
    pub bytes: u32,
    pub ngx_result: u32,
    pub pts: i64,
}

#[derive(Debug, Clone)]
pub enum Reply {
    Ack(Ack),
    Out(FrameReply),
}

fn push_u32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn push_i64(b: &mut Vec<u8>, v: i64) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn push_f32(b: &mut Vec<u8>, v: f32) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn rd_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
fn rd_i64(b: &[u8], off: usize) -> i64 {
    i64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}

pub struct VideoParams {
    pub style: u32,
    pub auto_mask: u32,
    pub intensity: f32,
    pub local_tone: f32,
    pub local_structure: f32,
    pub skin_structure: f32,
}

pub fn pack_header(
    work_w: u32,
    work_h: u32,
    warmup: u32,
    full_w: u32,
    full_h: u32,
    p: &VideoParams,
) -> Vec<u8> {
    let mut b = Vec::with_capacity(64);
    push_u32(&mut b, VIDEO_MAGIC);
    push_u32(&mut b, work_w);
    push_u32(&mut b, work_h);
    push_u32(&mut b, warmup);
    push_u32(&mut b, 0); // frame_count = 0 -> endless live loop
    push_u32(&mut b, 0); // profile (dead in 310.8)
    push_u32(&mut b, 0); // preset (dead)
    push_u32(&mut b, p.style);
    push_u32(&mut b, p.auto_mask);
    push_u32(&mut b, 0); // ui_correction
    push_f32(&mut b, p.intensity);
    push_f32(&mut b, p.local_tone);
    push_f32(&mut b, p.local_structure);
    push_f32(&mut b, p.skin_structure);
    push_u32(&mut b, full_w);
    push_u32(&mut b, full_h);
    b
}

pub fn pack_resize(
    work_w: u32,
    work_h: u32,
    warmup: u32,
    full_w: u32,
    full_h: u32,
    nr_small: bool,
    nr_direct: bool,
    nr_passes: u32,
    p: &VideoParams,
) -> Vec<u8> {
    let mut b = pack_header(work_w, work_h, warmup, full_w, full_h, p);
    b[0..4].copy_from_slice(&RESIZE_MAGIC.to_le_bytes());
    let passes = nr_passes.clamp(1, NR_MAX_PASSES);
    let flags = (if nr_small { RESIZE_FLAG_NR_SMALL } else { 0 })
        | (if nr_direct { RESIZE_FLAG_NR_DIRECT } else { 0 })
        | (passes << RESIZE_FLAG_PASSES_SHIFT);
    b[16..20].copy_from_slice(&flags.to_le_bytes()); // frame_count slot
    b
}

pub fn pack_ack_cmd(magic: u32, a: u32, b: u32, pts: i64) -> Vec<u8> {
    let mut v = Vec::with_capacity(24);
    push_u32(&mut v, magic);
    push_u32(&mut v, a);
    push_u32(&mut v, b);
    push_u32(&mut v, 0);
    push_i64(&mut v, pts);
    v
}

/// WGCW: capture one window with Windows Graphics Capture.
/// `<4IqQ`: magic, width(0), height(0), flags(0), pts(0), hwnd. hwnd=0 stops.
pub fn pack_wgc(hwnd: u64, pts: i64) -> Vec<u8> {
    let mut v = Vec::with_capacity(32);
    push_u32(&mut v, WGC_MAGIC);
    push_u32(&mut v, 0);
    push_u32(&mut v, 0);
    push_u32(&mut v, 0);
    push_i64(&mut v, pts);
    v.extend_from_slice(&hwnd.to_le_bytes());
    v
}

pub fn pack_frame(index: u32, reset: bool, flags: u32, pts: i64) -> Vec<u8> {
    let mut v = Vec::with_capacity(24);
    push_u32(&mut v, FRAME_MAGIC);
    push_u32(&mut v, index);
    push_u32(&mut v, if reset { 1 } else { 0 });
    push_u32(&mut v, flags);
    push_i64(&mut v, pts);
    v
}

#[allow(clippy::too_many_arguments)]
pub fn pack_lens(
    enabled: bool,
    bend: bool,
    fov: f32,
    noise: f32,
    vignette: f32,
    aberration: f32,
    sensor: f32,
    soft: f32,
    saturation: f32,
    exposure: f32,
    contrast: f32,
    warmth: f32,
    tint: f32,
    pts: i64,
) -> Vec<u8> {
    fn step(v: f32, top: f32) -> u32 {
        if v.is_nan() {
            0
        } else {
            ((v.clamp(0.0, 1.0) * top).round()) as u32
        }
    }
    let flags = (if enabled { 0x1u32 } else { 0 })
        | (if bend { 0x2u32 } else { 0 })
        | (step(soft, 63.0) << 2)
        | (step(vignette, 255.0) << 8)
        | (step(aberration, 255.0) << 16)
        | (step(sensor, 255.0) << 24);
    let mut v = Vec::with_capacity(48);
    push_u32(&mut v, LENS_MAGIC);
    push_u32(&mut v, flags);
    push_f32(&mut v, fov.clamp(30.0, 170.0));
    push_f32(&mut v, noise.clamp(0.0, 1.0));
    push_i64(&mut v, pts);
    for x in [saturation, exposure, contrast, warmth, tint] {
        let x = if x.is_nan() { 0.0 } else { x.clamp(-1.0, 1.0) };
        push_f32(&mut v, x);
    }
    push_f32(&mut v, 0.0);
    v
}

#[allow(clippy::too_many_arguments)]
pub fn pack_per_pass(
    enabled: bool,
    style: u32,
    auto_mask: u32,
    intensity: f32,
    local_tone: f32,
    local_structure: f32,
    skin_structure: f32,
    pts: i64,
) -> Vec<u8> {
    let mut v = Vec::with_capacity(40);
    push_u32(&mut v, PER_PASS_MAGIC);
    push_u32(&mut v, if enabled { 0x1 } else { 0 });
    push_u32(&mut v, style);
    push_u32(&mut v, auto_mask);
    push_f32(&mut v, intensity);
    push_f32(&mut v, local_tone);
    push_f32(&mut v, local_structure);
    push_f32(&mut v, skin_structure);
    push_i64(&mut v, pts);
    v
}

/// GRAY: name of the reverse mapping where the worker writes luminance.
pub fn pack_gray(width: u32, height: u32, pts: i64, name: &str) -> Vec<u8> {
    let mut v = Vec::with_capacity(88);
    push_u32(&mut v, GRAY_MAGIC);
    push_u32(&mut v, width);
    push_u32(&mut v, height);
    push_u32(&mut v, 0);
    push_i64(&mut v, pts);
    let mut nm = [0u8; 64];
    let bytes = name.as_bytes();
    let n = bytes.len().min(63);
    nm[..n].copy_from_slice(&bytes[..n]);
    v.extend_from_slice(&nm);
    v
}

/// UIRC: still-interface rectangles (normalised to 1/65535), no reply.
pub fn pack_ui_rects(rects: &[[u16; 4]], pts: i64) -> Vec<u8> {
    let mut v = Vec::with_capacity(280);
    push_u32(&mut v, UI_RECTS_MAGIC);
    push_u32(&mut v, rects.len().min(UI_RECTS_MAX) as u32);
    push_u32(&mut v, 0);
    push_u32(&mut v, 0);
    push_i64(&mut v, pts);
    for i in 0..UI_RECTS_MAX {
        let r = rects.get(i).copied().unwrap_or([0, 0, 0, 0]);
        for x in r {
            v.extend_from_slice(&x.to_le_bytes());
        }
    }
    v
}

pub fn fg_flags(on: bool, multiplier: u32, lite: bool) -> u32 {
    let mut f = FRAME_FLAG_FG_EXPLICIT;
    if on {
        f |= FRAME_FLAG_FG_ON;
        let mult = multiplier.clamp(2, FG_MULTIPLIER_MAX);
        let step = mult - 2;
        f |= (step & 3) << 9;
        if step & 4 != 0 {
            f |= FRAME_FLAG_FG_MULT_HIGH;
        }
        if lite {
            f |= FRAME_FLAG_FG_LITE;
        }
    }
    f
}

fn read_exact_or_eof<R: Read>(r: &mut R, buf: &mut [u8]) -> io::Result<()> {
    r.read_exact(buf)
}

pub fn read_reply<R: Read>(r: &mut R) -> io::Result<Reply> {
    let mut head = [0u8; 4];
    read_exact_or_eof(r, &mut head)?;
    let magic = u32::from_le_bytes(head);
    if magic == OUT1_MAGIC {
        let mut rest = [0u8; 24];
        read_exact_or_eof(r, &mut rest)?;
        return Ok(Reply::Out(FrameReply {
            index: rd_u32(&rest, 0),
            ok: rd_u32(&rest, 4),
            bytes: rd_u32(&rest, 8),
            ngx_result: rd_u32(&rest, 12),
            pts: rd_i64(&rest, 16),
        }));
    }
    let mut rest = [0u8; 20];
    read_exact_or_eof(r, &mut rest)?;
    Ok(Reply::Ack(Ack {
        magic,
        ok: rd_u32(&rest, 0),
        arg1: rd_u32(&rest, 4),
        arg2: rd_u32(&rest, 8),
        pts: rd_i64(&rest, 12),
    }))
}

pub fn write_all<W: Write>(w: &mut W, buf: &[u8]) -> io::Result<()> {
    w.write_all(buf)?;
    w.flush()
}

pub fn msg_name(magic: u32) -> &'static str {
    match magic {
        CACK_MAGIC => "CACK",
        OUT1_MAGIC => "OUT1",
        MACK_MAGIC => "MACK",
        WACK_MAGIC => "WACK",
        DACK_MAGIC => "DACK",
        WGC_ACK_MAGIC => "WGAK",
        RACK_MAGIC => "RACK",
        PER_PASS_ACK_MAGIC => "PAAP",
        LENS_ACK_MAGIC => "LNAK",
        GRAY_ACK_MAGIC => "GACK",
        _ => "?",
    }
}
