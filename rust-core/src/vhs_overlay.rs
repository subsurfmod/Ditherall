//! Authentic, fully customizable VHS Camcorder / VCR OSD Overlay renderer (`VhsOverlay`).
//! Pure Rust (zero external font/image dependencies), deterministic, FPS-independent via `RenderContext`,
//! supporting custom text, transport badges, live ticking timecode, battery/viewfinder/tracking HUD,
//! phosphor glow, horizontal chroma bleed, scanline jitter, CRT scanlines, tape snow, and head-switching noise.

use crate::render_core::RenderContext;
use rayon::prelude::*;
use std::collections::HashMap;

/// Deterministic integer hash for fast per-pixel/per-row analog tape noise.
#[inline]
fn hash_u32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7FEB_352D);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846C_A68B);
    x ^= x >> 16;
    x
}

#[inline]
fn hash_f32(a: u32, b: u32, seed: u32) -> f32 {
    let h = hash_u32(a.wrapping_mul(374_761_393) ^ b.wrapping_mul(668_265_263) ^ seed);
    (h & 0x00FF_FFFF) as f32 * (1.0 / 16_777_215.0)
}

/// Crisp 5×7 VCR OSD bitmap font (each byte holds bits 4..0 left-to-right across 7 rows).
fn glyph_5x7(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00110, 0b01000, 0b10000, 0b11111],
        '3' => [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b01110, 0b10000, 0b11110, 0b10001, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11100, 0b10010, 0b10001, 0b10001, 0b10001, 0b10010, 0b11100],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b01110, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b10010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10101, 0b10010, 0b01101],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b11011, 0b10001],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
        ',' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00100, 0b00100, 0b01000],
        ':' => [0b00000, 0b00110, 0b00110, 0b00000, 0b00110, 0b00110, 0b00000],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        '+' => [0b00000, 0b00100, 0b00100, 0b11111, 0b00100, 0b00100, 0b00000],
        '/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        '_' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100],
        '?' => [0b01110, 0b10001, 0b00010, 0b00100, 0b00100, 0b00000, 0b00100],
        '[' => [0b01110, 0b01000, 0b01000, 0b01000, 0b01000, 0b01000, 0b01110],
        ']' => [0b01110, 0b00010, 0b00010, 0b00010, 0b00010, 0b00010, 0b01110],
        '(' => [0b00010, 0b00100, 0b01000, 0b01000, 0b01000, 0b00100, 0b00010],
        ')' => [0b01000, 0b00100, 0b00010, 0b00010, 0b00010, 0b00100, 0b01000],
        '|' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        '=' => [0b00000, 0b00000, 0b11111, 0b00000, 0b11111, 0b00000, 0b00000],
        '*' => [0b00000, 0b10101, 0b01110, 0b11111, 0b01110, 0b10101, 0b00000],
        '\'' => [0b00100, 0b00100, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000],
        '#' => [0b01010, 0b11111, 0b01010, 0b01010, 0b11111, 0b01010, 0b00000],
        // VCR transport icons encoded as control characters in our internal overlay strings:
        '\x01' => [0b10000, 0b11000, 0b11100, 0b11110, 0b11100, 0b11000, 0b10000], // PLAY ▶
        '\x02' => [0b01110, 0b11111, 0b11111, 0b11111, 0b11111, 0b11111, 0b01110], // REC ●
        '\x03' => [0b11011, 0b11011, 0b11011, 0b11011, 0b11011, 0b11011, 0b11011], // PAUSE ❚❚
        '\x04' => [0b00000, 0b11111, 0b11111, 0b11111, 0b11111, 0b11111, 0b00000], // STOP ■
        '\x05' => [0b00010, 0b00110, 0b01110, 0b11110, 0b01110, 0b00110, 0b00010], // REW ◀
        _ => [0u8; 7],
    }
}

struct OsdCanvas {
    w: usize,
    h: usize,
    /// Straight RGBA8 layer (`[r, g, b, a]`) — 4× smaller than `[f32; 4]`, empty when OSD disabled.
    rgba: Vec<[u8; 4]>,
    /// Per-row active X span `[min_x, max_x)` (`min_x >= max_x` means empty row).
    row_span: Vec<(usize, usize)>,
}

impl OsdCanvas {
    fn new(w: usize, h: usize, alloc: bool) -> Self {
        Self {
            w,
            h,
            rgba: if alloc { vec![[0u8; 4]; w * h] } else { Vec::new() },
            row_span: vec![(usize::MAX, 0); h],
        }
    }

    #[inline]
    fn fill_rect(&mut self, x0: i32, y0: i32, rw: i32, rh: i32, col: [f32; 3], a: f32) {
        if self.rgba.is_empty() || rw <= 0 || rh <= 0 || a <= 0.0 {
            return;
        }
        let sx = x0.max(0) as usize;
        let sy = y0.max(0) as usize;
        let ex = (x0 + rw).min(self.w as i32).max(0) as usize;
        let ey = (y0 + rh).min(self.h as i32).max(0) as usize;
        if sx >= ex || sy >= ey {
            return;
        }
        let r8 = (col[0].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let g8 = (col[1].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let b8 = (col[2].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        let a8 = (a.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        if a8 == 0 {
            return;
        }
        let px = [r8, g8, b8, a8];
        for y in sy..ey {
            let span = &mut self.row_span[y];
            if sx < span.0 { span.0 = sx; }
            if ex > span.1 { span.1 = ex; }
            let row = y * self.w;
            for x in sx..ex {
                let dst = &mut self.rgba[row + x];
                if a8 >= dst[3] {
                    *dst = px;
                }
            }
        }
    }

    /// Draw a VCR text string where `scale_x` / `scale_y` control crisp block pixel dimensions.
    fn draw_text(
        &mut self,
        text: &str,
        x: i32,
        y: i32,
        scale_x: i32,
        scale_y: i32,
        col: [f32; 3],
        special_icon_col: Option<[f32; 3]>,
        alpha: f32,
    ) {
        let sx = scale_x.max(1);
        let sy = scale_y.max(1);
        let adv = 6 * sx;
        let mut cx = x;
        for ch in text.chars() {
            let bits = glyph_5x7(ch);
            let use_col = if ch == '\x02' {
                special_icon_col.unwrap_or(col)
            } else {
                col
            };
            for (gy, &row_bits) in bits.iter().enumerate() {
                if row_bits == 0 {
                    continue;
                }
                for gx in 0..5 {
                    if (row_bits & (1 << (4 - gx))) != 0 {
                        self.fill_rect(
                            cx + gx * sx,
                            y + (gy as i32) * sy,
                            sx,
                            sy,
                            use_col,
                            alpha,
                        );
                    }
                }
            }
            cx += adv;
        }
    }

    #[inline]
    fn text_width(text: &str, scale_x: i32) -> i32 {
        let count = text.chars().count() as i32;
        if count <= 0 {
            return 0;
        }
        (count * 6 - 1) * scale_x.max(1)
    }

    /// Draw classic segmented VHS camcorder battery icon.
    fn draw_battery(
        &mut self,
        x: i32,
        y: i32,
        scale_x: i32,
        scale_y: i32,
        level: f32,
        col: [f32; 3],
        alpha: f32,
    ) {
        let sx = scale_x.max(1);
        let sy = scale_y.max(1);
        let bw = 13 * sx;
        let bh = 7 * sy;
        // Outer shell
        self.fill_rect(x, y, bw, sy, col, alpha);
        self.fill_rect(x, y + bh - sy, bw, sy, col, alpha);
        self.fill_rect(x, y, sx, bh, col, alpha);
        self.fill_rect(x + bw - sx, y, sx, bh, col, alpha);
        // Positive terminal nub on right
        self.fill_rect(x + bw, y + 2 * sy, sx, 3 * sy, col, alpha);
        // 3 interior charge bars
        let bars = (level.clamp(0.0, 1.0) * 3.0 + 0.15).floor() as i32;
        let fill_col = if level < 0.22 { [0.98, 0.20, 0.18] } else { col };
        for i in 0..bars.clamp(0, 3) {
            self.fill_rect(
                x + (2 + i * 3) * sx,
                y + 2 * sy,
                2 * sx,
                3 * sy,
                fill_col,
                alpha,
            );
        }
    }
}

fn format_timecode(total_sec: f64, fps: f64, fmt: &str, blink_colon_off: bool) -> String {
    let sec_pos = total_sec.max(0.0);
    let whole_s = sec_pos.floor() as u64;
    let sep = if blink_colon_off { ' ' } else { ':' };
    match fmt {
        "tape_counter" => {
            let count = (whole_s % 10_000) as u32;
            format!("{count:04}")
        }
        "am_pm" => {
            let day_s = whole_s % 86_400;
            let h24 = day_s / 3600;
            let m = (day_s % 3600) / 60;
            let s = day_s % 60;
            let ampm = if h24 >= 12 { "PM" } else { "AM" };
            let h12 = match h24 % 12 {
                0 => 12,
                v => v,
            };
            format!("{ampm} {h12:2}{sep}{m:02}{sep}{s:02}")
        }
        "hh_mm_ss_ff" => {
            let h = (whole_s / 3600) % 100;
            let m = (whole_s % 3600) / 60;
            let s = whole_s % 60;
            let f_rate = fps.max(1.0);
            let f = ((sec_pos - sec_pos.floor()) * f_rate).floor() as u32 % (f_rate.round().max(1.0) as u32);
            format!("{h:02}{sep}{m:02}{sep}{s:02}{sep}{f:02}")
        }
        _ => {
            let h = (whole_s / 3600) % 100;
            let m = (whole_s % 3600) / 60;
            let s = whole_s % 60;
            format!("{h:02}{sep}{m:02}{sep}{s:02}")
        }
    }
}

fn corner_origin(
    corner: &str,
    w: i32,
    h: i32,
    mx: i32,
    my: i32,
    item_w: i32,
    item_h: i32,
) -> (i32, i32) {
    match corner {
        "top_right" => (w - mx - item_w, my),
        "bottom_left" => (mx, h - my - item_h),
        "bottom_right" => (w - mx - item_w, h - my - item_h),
        _ => (mx, my),
    }
}

fn resolve_osd_color(preset: &str, nums: &HashMap<String, f32>) -> [f32; 3] {
    match preset {
        "phosphor_amber" => [1.0, 0.68, 0.06],
        "camcorder_green" => [0.12, 1.0, 0.26],
        "crt_cyan" => [0.08, 0.94, 1.0],
        "rec_red" => [1.0, 0.16, 0.16],
        "custom_rgb" => [
            nums.get("custom_r").copied().unwrap_or(0.95).clamp(0.0, 1.0),
            nums.get("custom_g").copied().unwrap_or(0.96).clamp(0.0, 1.0),
            nums.get("custom_b").copied().unwrap_or(0.92).clamp(0.0, 1.0),
        ],
        _ => [0.96, 0.97, 0.94], // "vcr_white"
    }
}

/// Apply the fully customizable `VHS Overlay` (`VhsOverlay`) effect.
pub fn fx_vhs_overlay_v2(
    src_rgba: &[u8],
    w: u32,
    h: u32,
    nums: &HashMap<String, f32>,
    strs: &HashMap<String, String>,
    ctx: &RenderContext,
) -> Vec<u8> {
    let wi = w as usize;
    let hi = h as usize;
    let n = wi * hi;
    if n == 0 || src_rgba.len() < n * 4 {
        return src_rgba.to_vec();
    }

    let get_f = |k: &str, def: f32| nums.get(k).copied().filter(|v| v.is_finite()).unwrap_or(def);
    let get_b = |k: &str, def: bool| {
        nums.get(k)
            .copied()
            .map(|v| v >= 0.5)
            .unwrap_or(def)
    };
    let get_s = |k: &str, def: &'static str| -> &str {
        strs.get(k)
            .map(|s| s.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(def)
    };

    let style = get_s("style", "camcorder_90s");
    let color_preset = get_s("color_preset", "vcr_white");
    let osd_col = resolve_osd_color(color_preset, nums);
    let osd_opacity = get_f("osd_opacity", 0.92).clamp(0.0, 1.0);
    let font_scale_mul = get_f("font_scale", 1.0).clamp(0.35, 3.5);
    let margin_x_frac = get_f("margin_x", 0.055).clamp(0.01, 0.25);
    let margin_y_frac = get_f("margin_y", 0.055).clamp(0.01, 0.25);

    // Style defaults when user hasn't explicitly toggled overrides
    let (def_status, def_chan, def_batt, def_vf, def_date_corner, def_chan_corner) = match style {
        "retro_80s_tape" => (true, false, false, false, "bottom_left", "top_right"),
        "vcr_deck" => (true, true, false, false, "bottom_left", "top_right"),
        "security_cctv" => (true, true, false, true, "bottom_left", "top_left"),
        "minimal_stamp" => (false, false, false, false, "bottom_right", "top_right"),
        _ => (true, true, true, true, "bottom_left", "top_right"), // camcorder_90s / custom
    };

    let show_status = if style == "minimal_stamp" {
        nums.get("show_status").copied().map(|v| v >= 0.5).unwrap_or(def_status)
    } else {
        get_b("show_status", def_status)
    };
    let status_mode = get_s("status_mode", if style == "security_cctv" { "rec" } else { "play" });
    let status_custom = strs.get("status_text").map(|s| s.as_str()).unwrap_or("PLAY");
    let status_corner = get_s(
        "status_corner",
        if style == "security_cctv" { "top_right" } else { "top_left" },
    );
    let rec_dot_color = get_s("rec_dot_color", "red");
    let blink_rate = get_f("blink_rate", 1.0).clamp(0.0, 4.0) as f64;

    let show_timecode = get_b("show_timecode", true);
    let tc_format = get_s("tc_format", "hh_mm_ss");
    let tc_start_sec = get_f("tc_start_sec", 42125.0).clamp(0.0, 86_399.0) as f64;
    let tc_speed = get_f("tc_speed", 1.0).clamp(-10.0, 10.0) as f64;
    let show_date = get_b("show_date", true);
    let date_text = strs
        .get("date_text")
        .map(|s| s.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("DEC. 05 1994");
    let date_corner = get_s("date_corner", def_date_corner);

    let show_channel = if style == "minimal_stamp" {
        nums.get("show_channel").copied().map(|v| v >= 0.5).unwrap_or(def_chan)
    } else {
        get_b("show_channel", def_chan)
    };
    let channel_text = strs
        .get("channel_text")
        .map(|s| s.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(if style == "security_cctv" {
            "CAM 01"
        } else if style == "vcr_deck" {
            "HI-FI  CH-03"
        } else {
            "SP  CH-03"
        });
    let channel_corner = get_s("channel_corner", def_chan_corner);

    let show_battery = if style == "vcr_deck" || style == "security_cctv" || style == "minimal_stamp" {
        nums.get("show_battery").copied().map(|v| v >= 0.5).unwrap_or(def_batt)
    } else {
        get_b("show_battery", def_batt)
    };
    let battery_level = get_f("battery_level", 0.75).clamp(0.0, 1.0);

    let show_tape_bar = get_b("show_tape_bar", false);
    let tape_bar_level = get_f("tape_bar_level", 0.62).clamp(0.0, 1.0);

    let show_viewfinder = if style == "vcr_deck" || style == "minimal_stamp" {
        nums.get("show_viewfinder").copied().map(|v| v >= 0.5).unwrap_or(def_vf)
    } else {
        get_b("show_viewfinder", def_vf)
    };
    let vf_crosshair = get_b("viewfinder_crosshair", true);
    let vf_size_frac = get_f("viewfinder_size", 0.08).clamp(0.02, 0.24);

    let outline_strength = get_f("outline_strength", 0.85).clamp(0.0, 1.0);
    let osd_glow = get_f("osd_glow", 0.35).clamp(0.0, 1.0);
    let osd_chroma_bleed = get_f("osd_chroma_bleed", 2.5).clamp(0.0, 14.0);
    let osd_jitter = get_f("osd_jitter", 1.2).clamp(0.0, 12.0);
    let scanlines = get_f("scanlines", 0.28).clamp(0.0, 1.0);
    let tape_noise = get_f("tape_noise", 0.18).clamp(0.0, 1.0);
    let tape_damage = get_f("tape_damage", 0.28).clamp(0.0, 1.0);
    let head_switch_bar = get_f("head_switch_bar", 0.35).clamp(0.0, 1.0);
    let tracking_lines = get_f("tracking_lines", 0.22).clamp(0.0, 1.0);
    let ff_rew_bars = get_f("ff_rew_bars", 0.0).clamp(0.0, 1.0);
    let vhs_grade = get_f("vhs_grade", 0.22).clamp(0.0, 1.0);
    let crt_frame = get_s("crt_frame", if style == "retro_80s_tape" { "tape_edges" } else { "off" });
    let vsync_roll = get_f("vsync_roll", 0.0).clamp(0.0, 1.0);
    let vignette = get_f("vignette", 0.25).clamp(0.0, 1.0);

    let seed_val: u32 = strs
        .get("seed")
        .and_then(|s| s.parse::<u32>().ok())
        .or_else(|| nums.get("seed").map(|&v| v as u32))
        .unwrap_or(1994);

    // Resolution-proportional OSD pixel block size (classic VHS characters are slightly taller/stretched)
    let base_unit = ((hi as f32 / 240.0) * font_scale_mul).max(1.0);
    let sx = (base_unit * 1.15).round().max(1.0) as i32;
    let sy = (base_unit * 1.35).round().max(1.0) as i32;
    let char_h = 7 * sy;
    let line_gap = (3 * sy).max(2);
    // Optional 4:3 pillarbox active X region (computed before OSD layout so text/brackets stay inside 4:3!)
    let (frame_x0, frame_x1) = if crt_frame == "pillarbox_43" {
        let target_w = ((hi as f32 * (4.0 / 3.0)).round() as i32).min(wi as i32);
        let pad = ((wi as i32 - target_w) / 2).max(0);
        (pad, wi as i32 - pad)
    } else {
        (0, wi as i32)
    };
    let active_w = (frame_x1 - frame_x0).max(1);
    let edge_extra = if crt_frame == "tape_edges" || crt_frame == "pillarbox_43" {
        ((wi as f32 * 0.018).round() as i32).max(4)
    } else {
        0
    };
    let mx = frame_x0 + edge_extra + ((active_w as f32 * margin_x_frac).round() as i32).max(4);
    let my = ((hi as f32 * margin_y_frac).round() as i32).max(4);

    let blink_on = if blink_rate <= 1e-4 {
        true
    } else {
        ((ctx.time_seconds * blink_rate).fract() + 1.0).fract() < 0.55
    };

    let dot_col = match rec_dot_color {
        "match_osd" => osd_col,
        "amber" => [1.0, 0.72, 0.14],
        _ => [0.98, 0.18, 0.16],
    };

    let mut osd = OsdCanvas::new(wi, hi, osd_opacity > 1e-4);

    // 1. Viewfinder corner brackets & optional center crosshair
    if show_viewfinder && osd_opacity > 1e-4 {
        let arm = ((wi.min(hi) as f32 * vf_size_frac).round() as i32).max(6);
        let thick = (base_unit * 0.85).round().max(1.0) as i32;
        let pad_x = (mx as f32 * 0.65).round() as i32;
        let pad_y = (my as f32 * 0.65).round() as i32;
        let vf_a = osd_opacity * 0.78;
        let wi_i = wi as i32;
        let hi_i = hi as i32;
        // Top-left
        osd.fill_rect(pad_x, pad_y, arm, thick, osd_col, vf_a);
        osd.fill_rect(pad_x, pad_y, thick, arm, osd_col, vf_a);
        // Top-right
        osd.fill_rect(wi_i - pad_x - arm, pad_y, arm, thick, osd_col, vf_a);
        osd.fill_rect(wi_i - pad_x - thick, pad_y, thick, arm, osd_col, vf_a);
        // Bottom-left
        osd.fill_rect(pad_x, hi_i - pad_y - thick, arm, thick, osd_col, vf_a);
        osd.fill_rect(pad_x, hi_i - pad_y - arm, thick, arm, osd_col, vf_a);
        // Bottom-right
        osd.fill_rect(wi_i - pad_x - arm, hi_i - pad_y - thick, arm, thick, osd_col, vf_a);
        osd.fill_rect(wi_i - pad_x - thick, hi_i - pad_y - arm, thick, arm, osd_col, vf_a);
        if vf_crosshair {
            let cx_i = wi_i / 2;
            let cy_i = hi_i / 2;
            let ch_arm = (arm / 3).max(4);
            let ch_gap = (thick * 2).max(3);
            osd.fill_rect(cx_i - ch_gap - ch_arm, cy_i - thick / 2, ch_arm, thick, osd_col, vf_a * 0.85);
            osd.fill_rect(cx_i + ch_gap, cy_i - thick / 2, ch_arm, thick, osd_col, vf_a * 0.85);
            osd.fill_rect(cx_i - thick / 2, cy_i - ch_gap - ch_arm, thick, ch_arm, osd_col, vf_a * 0.85);
            osd.fill_rect(cx_i - thick / 2, cy_i + ch_gap, thick, ch_arm, osd_col, vf_a * 0.85);
        }
    }

    // Track per-corner vertical stack cursor [TL, TR, BL, BR] so elements assigned to the same corner never collide!
    let mut corner_y_off = [0i32; 4];
    let mut alloc_corner = |corner: &str, item_w: i32, item_h: i32| -> (i32, i32) {
        let cidx = match corner {
            "top_right" => 1,
            "bottom_left" => 2,
            "bottom_right" => 3,
            _ => 0,
        };
        let used = corner_y_off[cidx];
        let (bx, by) = corner_origin(corner, wi as i32, hi as i32, mx, my, item_w, item_h);
        let y = if corner.starts_with("bottom") {
            by - used
        } else {
            by + used
        };
        corner_y_off[cidx] = used + item_h + line_gap;
        (bx, y)
    };

    // 2. Transport Status badge (`PLAY ▶`, `REC ●`, `PAUSE ❚❚`, etc.)
    if show_status && osd_opacity > 1e-4 {
        let status_str = match status_mode {
            "rec" => {
                if blink_on {
                    "REC \x02".to_string()
                } else {
                    "REC  ".to_string()
                }
            }
            "pause" => "PAUSE \x03".to_string(),
            "ff" => "FF \x01\x01".to_string(),
            "rew" => "REW \x05\x05".to_string(),
            "stop" => "STOP \x04".to_string(),
            "stby" => "STBY".to_string(),
            "custom" => status_custom.to_string(),
            _ => "PLAY \x01".to_string(),
        };
        let tw = OsdCanvas::text_width(&status_str, sx);
        let (tx, ty) = alloc_corner(status_corner, tw, char_h);
        osd.draw_text(&status_str, tx, ty, sx, sy, osd_col, Some(dot_col), osd_opacity);
    }

    // 3. Channel / Tape Speed (`SP  CH-03` / `CAM 01`) & Battery icon
    if (show_channel || show_battery) && osd_opacity > 1e-4 {
        let batt_w = if show_battery { 15 * sx } else { 0 };
        let ch_w = if show_channel {
            OsdCanvas::text_width(channel_text, sx)
        } else {
            0
        };
        let gap = if show_channel && show_battery { 3 * sx } else { 0 };
        let tot_w = ch_w + gap + batt_w;
        let (bx, by) = alloc_corner(channel_corner, tot_w, char_h);
        if show_channel {
            osd.draw_text(channel_text, bx, by, sx, sy, osd_col, None, osd_opacity);
        }
        if show_battery {
            let low_blink = battery_level >= 0.22 || blink_on;
            if low_blink {
                osd.draw_battery(bx + ch_w + gap, by, sx, sy, battery_level, osd_col, osd_opacity);
            }
        }
    }

    // 4. Date Stamp & Live Ticking Timecode
    if (show_date || show_timecode) && osd_opacity > 1e-4 {
        let tc_str = if show_timecode {
            let cur_sec = tc_start_sec + ctx.time_seconds * tc_speed;
            format_timecode(cur_sec, ctx.fps, tc_format, !blink_on && tc_speed.abs() > 1e-4)
        } else {
            String::new()
        };
        // Bottom corners stack bottom-up: draw date on bottom line and timecode directly above it.
        if date_corner.starts_with("bottom") {
            if show_date {
                let dw = OsdCanvas::text_width(date_text, sx);
                let (dx, dy) = alloc_corner(date_corner, dw, char_h);
                osd.draw_text(date_text, dx, dy, sx, sy, osd_col, None, osd_opacity);
            }
            if show_timecode {
                let tw = OsdCanvas::text_width(&tc_str, sx);
                let (tx, ty) = alloc_corner(date_corner, tw, char_h);
                osd.draw_text(&tc_str, tx, ty, sx, sy, osd_col, None, osd_opacity);
            }
        } else {
            if show_timecode {
                let tw = OsdCanvas::text_width(&tc_str, sx);
                let (tx, ty) = alloc_corner(date_corner, tw, char_h);
                osd.draw_text(&tc_str, tx, ty, sx, sy, osd_col, None, osd_opacity);
            }
            if show_date {
                let dw = OsdCanvas::text_width(date_text, sx);
                let (dx, dy) = alloc_corner(date_corner, dw, char_h);
                osd.draw_text(date_text, dx, dy, sx, sy, osd_col, None, osd_opacity);
            }
        }
    }

    // 5. Optional VCR Tracking / Volume Bar at Bottom-Center
    if show_tape_bar && osd_opacity > 1e-4 {
        let lbl = "TRACKING";
        let segs = 12i32;
        let seg_w = (2 * sx).max(2);
        let seg_gap = sx.max(1);
        let bar_w = segs * (seg_w + seg_gap) - seg_gap;
        let lbl_w = OsdCanvas::text_width(lbl, sx);
        let tot_w = lbl_w + 3 * sx + bar_w;
        let bx = ((wi as i32 - tot_w) / 2).max(mx);
        let by = (hi as i32 - my - char_h).max(my);
        osd.draw_text(lbl, bx, by, sx, sy, osd_col, None, osd_opacity);
        let active_segs = (tape_bar_level * segs as f32 + 0.5).floor() as i32;
        let bar_x = bx + lbl_w + 3 * sx;
        for s in 0..segs {
            let x_s = bar_x + s * (seg_w + seg_gap);
            if s < active_segs {
                osd.fill_rect(x_s, by + sy, seg_w, char_h - 2 * sy, osd_col, osd_opacity);
            } else {
                osd.fill_rect(x_s, by + char_h / 2, seg_w, sy, osd_col, osd_opacity * 0.45);
            }
        }
    }

    // Precompute separable O(N) dark outline mask + compact active-row 2-pass CRT phosphor bloom
    let scale_x_res = (wi as f32 / 640.0).clamp(0.75, 2.5);
    let out_rad = (base_unit * 0.95).round().clamp(1.0, 5.0) as usize;
    let drop_off = (out_rad as i32).max(1);
    let bleed_px = (osd_chroma_bleed * scale_x_res).round().clamp(0.0, 36.0) as i32;
    let frame_seed = seed_val.wrapping_add(ctx.frame_idx.wrapping_mul(7919));

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum CrtFrameMode {
        Off,
        TapeEdgesOrPillarbox,
        CrtBezel,
    }
    let crt_frame_mode = match crt_frame {
        "tape_edges" | "pillarbox_43" => CrtFrameMode::TapeEdgesOrPillarbox,
        "crt_bezel" => CrtFrameMode::CrtBezel,
        _ => CrtFrameMode::Off,
    };

    let any_osd = osd_opacity > 1e-4 && osd.row_span.iter().any(|&(a, b)| a < b);

    // Exact identity fast path when all effects are off
    if !any_osd
        && scanlines <= 1e-4
        && tape_noise <= 1e-4
        && tape_damage <= 1e-4
        && head_switch_bar <= 1e-4
        && tracking_lines <= 1e-4
        && ff_rew_bars <= 1e-4
        && vhs_grade <= 1e-4
        && vsync_roll <= 1e-4
        && vignette <= 1e-4
        && osd_jitter <= 1.5
        && crt_frame_mode == CrtFrameMode::Off
    {
        return src_rgba[..n * 4].to_vec();
    }

    // O(N) sparse separable max dilation in u8 (4× smaller than f32, skips empty rows & spans!)
    let (outline_mask, outline_span): (Vec<u8>, Vec<(usize, usize)>) = if any_osd && outline_strength > 1e-4 {
        let mut h_max = vec![0u8; n];
        let mut h_span = vec![(usize::MAX, 0usize); hi];
        for y in 0..hi {
            let (sx, ex) = osd.row_span[y];
            if sx < ex {
                h_span[y] = (sx.saturating_sub(out_rad), (ex + out_rad).min(wi));
            }
        }
        h_max.par_chunks_exact_mut(wi).enumerate().for_each(|(y, dst)| {
            let (ax0, ax1) = h_span[y];
            if ax0 >= ax1 {
                return;
            }
            let row = &osd.rgba[y * wi..(y + 1) * wi];
            for x in ax0..ax1 {
                let x0 = x.saturating_sub(out_rad);
                let x1 = (x + out_rad).min(wi - 1);
                let mut m = 0u8;
                for sx_i in x0..=x1 {
                    let a = row[sx_i][3];
                    if a > m {
                        m = a;
                    }
                }
                dst[x] = m;
            }
        });
        let mut v_span = vec![(usize::MAX, 0usize); hi];
        for y in 0..hi {
            let y0 = y.saturating_sub(out_rad);
            let y1 = (y + out_rad).min(hi - 1);
            let mut mn = usize::MAX;
            let mut mx = 0usize;
            for ry in y0..=y1 {
                let (a, b) = h_span[ry];
                if a < b {
                    if a < mn { mn = a; }
                    if b > mx { mx = b; }
                }
            }
            v_span[y] = (mn, mx);
        }
        let mut v_max = vec![0u8; n];
        v_max.par_chunks_exact_mut(wi).enumerate().for_each(|(y, dst)| {
            let (ax0, ax1) = v_span[y];
            if ax0 >= ax1 {
                return;
            }
            let y0 = y.saturating_sub(out_rad);
            let y1 = (y + out_rad).min(hi - 1);
            for ry in y0..=y1 {
                let (rx0, rx1) = h_span[ry];
                if rx0 >= rx1 {
                    continue;
                }
                let srow = &h_max[ry * wi..(ry + 1) * wi];
                let lo = ax0.max(rx0);
                let hi_x = ax1.min(rx1);
                for x in lo..hi_x {
                    let a = srow[x];
                    if a > dst[x] {
                        dst[x] = a;
                    }
                }
            }
        });
        (v_max, v_span)
    } else {
        (Vec::new(), Vec::new())
    };

    // Compact active-row 2-pass O(1)-sliding-window separable box blur for CRT phosphor bloom halo:
    // allocates ONLY rows within ±2*glow_rad of active OSD (cuts ~166 MB -> ~10-18 MB @ 1080p!).
    let (glow_buf, glow_row_map): (Vec<[f32; 4]>, Vec<u32>) = if any_osd && osd_glow > 1e-4 {
        let glow_rad = ((base_unit * (1.5 + 3.8 * osd_glow)).round() as usize).clamp(2, 26);

        // Identify active row sets at pass 0 (OSD), pass 1 (±r), and pass 2 (±2r)
        let mut p0_map = vec![u32::MAX; hi];
        let mut p0_ys = Vec::new();
        for y in 0..hi {
            if osd.row_span[y].0 < osd.row_span[y].1 {
                p0_map[y] = p0_ys.len() as u32;
                p0_ys.push(y);
            }
        }
        let mut p1_map = vec![u32::MAX; hi];
        let mut p1_ys = Vec::new();
        for y in 0..hi {
            let y0 = y.saturating_sub(glow_rad);
            let y1 = (y + glow_rad + 1).min(hi);
            if (y0..y1).any(|ry| p0_map[ry] != u32::MAX) {
                p1_map[y] = p1_ys.len() as u32;
                p1_ys.push(y);
            }
        }
        let mut p2_map = vec![u32::MAX; hi];
        let mut p2_ys = Vec::new();
        for y in 0..hi {
            let y0 = y.saturating_sub(glow_rad);
            let y1 = (y + glow_rad + 1).min(hi);
            if (y0..y1).any(|ry| p1_map[ry] != u32::MAX) {
                p2_map[y] = p2_ys.len() as u32;
                p2_ys.push(y);
            }
        }

        // Helper: O(1) vertical sliding-window box blur from compact `src_buf` (indexed by `src_map`)
        // into compact `dst_buf` (rows listed in `dst_ys`), parallelized in strips of 64 compact rows.
        let v_box_blur_compact = |src_buf: &[[f32; 4]],
                                  src_map: &[u32],
                                  dst_ys: &[usize],
                                  dst_buf: &mut [[f32; 4]]| {
            const STRIP: usize = 64;
            dst_buf
                .par_chunks_mut(STRIP * wi)
                .enumerate()
                .for_each(|(s_idx, chunk)| {
                    let k0 = s_idx * STRIP;
                    let k_count = chunk.len() / wi;
                    let mut acc = vec![[0.0f32; 4]; wi];
                    let mut prev_y = usize::MAX;
                    for lk in 0..k_count {
                        let y = dst_ys[k0 + lk];
                        let y0 = y.saturating_sub(glow_rad);
                        let y1 = (y + glow_rad + 1).min(hi);
                        if prev_y != usize::MAX && y == prev_y + 1 {
                            if y > glow_rad {
                                let leave_y = y - 1 - glow_rad;
                                let m = src_map[leave_y];
                                if m != u32::MAX {
                                    let srow = &src_buf[m as usize * wi..(m as usize + 1) * wi];
                                    for x in 0..wi {
                                        let v = srow[x];
                                        acc[x][0] -= v[0];
                                        acc[x][1] -= v[1];
                                        acc[x][2] -= v[2];
                                        acc[x][3] -= v[3];
                                    }
                                }
                            }
                            if y + glow_rad < hi {
                                let enter_y = y + glow_rad;
                                let m = src_map[enter_y];
                                if m != u32::MAX {
                                    let srow = &src_buf[m as usize * wi..(m as usize + 1) * wi];
                                    for x in 0..wi {
                                        let v = srow[x];
                                        acc[x][0] += v[0];
                                        acc[x][1] += v[1];
                                        acc[x][2] += v[2];
                                        acc[x][3] += v[3];
                                    }
                                }
                            }
                        } else {
                            for slot in &mut acc {
                                *slot = [0.0; 4];
                            }
                            for ry in y0..y1 {
                                let m = src_map[ry];
                                if m != u32::MAX {
                                    let srow = &src_buf[m as usize * wi..(m as usize + 1) * wi];
                                    for x in 0..wi {
                                        let v = srow[x];
                                        acc[x][0] += v[0];
                                        acc[x][1] += v[1];
                                        acc[x][2] += v[2];
                                        acc[x][3] += v[3];
                                    }
                                }
                            }
                        }
                        prev_y = y;
                        let inv = 1.0 / ((y1 - y0) as f32);
                        let drow = &mut chunk[lk * wi..(lk + 1) * wi];
                        for x in 0..wi {
                            let a = acc[x];
                            drow[x] = [
                                a[0].max(0.0) * inv,
                                a[1].max(0.0) * inv,
                                a[2].max(0.0) * inv,
                                a[3].max(0.0) * inv,
                            ];
                        }
                    }
                });
        };

        // Pass 1 H-blur directly from straight RGBA8 OSD (premultiplying on the fly!)
        let inv255 = 1.0f32 / 255.0;
        let inv255_sq = inv255 * inv255;
        let mut h1 = vec![[0.0f32; 4]; p0_ys.len() * wi];
        h1.par_chunks_exact_mut(wi)
            .zip(p0_ys.par_iter())
            .for_each(|(dst, &y)| {
                let srow = &osd.rgba[y * wi..(y + 1) * wi];
                let mut acc = [0.0f32; 4];
                let init_end = (glow_rad + 1).min(wi);
                for x in 0..init_end {
                    let p = srow[x];
                    if p[3] != 0 {
                        let a = p[3] as f32 * inv255;
                        let sc = p[3] as f32 * inv255_sq;
                        acc[0] += p[0] as f32 * sc;
                        acc[1] += p[1] as f32 * sc;
                        acc[2] += p[2] as f32 * sc;
                        acc[3] += a;
                    }
                }
                for x in 0..wi {
                    let x0 = x.saturating_sub(glow_rad);
                    let x1 = (x + glow_rad + 1).min(wi);
                    let inv = 1.0 / ((x1 - x0) as f32);
                    dst[x] = [
                        acc[0].max(0.0) * inv,
                        acc[1].max(0.0) * inv,
                        acc[2].max(0.0) * inv,
                        acc[3].max(0.0) * inv,
                    ];
                    if x >= glow_rad {
                        let p = srow[x - glow_rad];
                        if p[3] != 0 {
                            let a = p[3] as f32 * inv255;
                            let sc = p[3] as f32 * inv255_sq;
                            acc[0] -= p[0] as f32 * sc;
                            acc[1] -= p[1] as f32 * sc;
                            acc[2] -= p[2] as f32 * sc;
                            acc[3] -= a;
                        }
                    }
                    if x + glow_rad + 1 < wi {
                        let p = srow[x + glow_rad + 1];
                        if p[3] != 0 {
                            let a = p[3] as f32 * inv255;
                            let sc = p[3] as f32 * inv255_sq;
                            acc[0] += p[0] as f32 * sc;
                            acc[1] += p[1] as f32 * sc;
                            acc[2] += p[2] as f32 * sc;
                            acc[3] += a;
                        }
                    }
                }
            });

        // Pass 1 V-blur -> p1
        let mut p1 = vec![[0.0f32; 4]; p1_ys.len() * wi];
        v_box_blur_compact(&h1, &p0_map, &p1_ys, &mut p1);
        drop(h1);

        // Pass 2 H-blur -> h2 (only p1_ys rows)
        let mut h2 = vec![[0.0f32; 4]; p1_ys.len() * wi];
        h2.par_chunks_exact_mut(wi)
            .zip(p1.par_chunks_exact(wi))
            .for_each(|(dst, row)| {
                let mut acc = [0.0f32; 4];
                let init_end = (glow_rad + 1).min(wi);
                for x in 0..init_end {
                    let v = row[x];
                    acc[0] += v[0]; acc[1] += v[1]; acc[2] += v[2]; acc[3] += v[3];
                }
                for x in 0..wi {
                    let x0 = x.saturating_sub(glow_rad);
                    let x1 = (x + glow_rad + 1).min(wi);
                    let inv = 1.0 / ((x1 - x0) as f32);
                    dst[x] = [
                        acc[0].max(0.0) * inv,
                        acc[1].max(0.0) * inv,
                        acc[2].max(0.0) * inv,
                        acc[3].max(0.0) * inv,
                    ];
                    if x >= glow_rad {
                        let o = row[x - glow_rad];
                        acc[0] -= o[0]; acc[1] -= o[1]; acc[2] -= o[2]; acc[3] -= o[3];
                    }
                    if x + glow_rad + 1 < wi {
                        let add = row[x + glow_rad + 1];
                        acc[0] += add[0]; acc[1] += add[1]; acc[2] += add[2]; acc[3] += add[3];
                    }
                }
            });
        drop(p1);

        // Pass 2 V-blur -> final compact glow buffer (p2_ys rows)
        let mut p2 = vec![[0.0f32; 4]; p2_ys.len() * wi];
        v_box_blur_compact(&h2, &p1_map, &p2_ys, &mut p2);
        (p2, p2_map)
    } else {
        (Vec::new(), Vec::new())
    };

    // Precompute rolling tracking interference bands (FPS-independent, resolution-proportional)
    let track_y0 = ((ctx.time_seconds * 0.24 + (seed_val % 97) as f64 * 0.01 + 0.28).fract() as f32) * hi as f32;
    let track_y1 = ((ctx.time_seconds * 0.13 + 0.71).fract() as f32) * hi as f32;
    let track_sigma0 = (hi as f32 * (0.018 + 0.024 * tracking_lines)).max(5.0);
    let track_sigma1 = (track_sigma0 * 0.58).max(3.5);
    let inv_2s0 = 1.0 / (2.0 * track_sigma0 * track_sigma0);
    let inv_2s1 = 1.0 / (2.0 * track_sigma1 * track_sigma1);

    // Authentic bottom 2.5%–7% head-switching noise zone
    let head_rows = if head_switch_bar > 1e-4 {
        ((hi as f32 * (0.022 + 0.048 * head_switch_bar)).round() as usize).max(5).min(hi)
    } else {
        0
    };

    // Real CRT scanline pitch (resolution-aware so scanlines are crisp at 480p, 720p, 1080p, and 4K)
    let scan_pitch = ((hi as f32 / 240.0).round()).clamp(2.0, 6.0);

    // Classic VHS V-Sync vertical picture roll & horizontal blanking bar
    let (vsync_roll_rows, vsync_blank_h) = if vsync_roll > 1e-4 {
        let phase = (ctx.time_seconds * (0.28 + 1.15 * vsync_roll as f64) + 0.17).fract();
        let roll_r = (phase * hi as f64).round() as usize % hi;
        let bh = ((hi as f32 * (0.032 + 0.048 * vsync_roll)).round() as usize).max(4).min(hi / 4);
        (roll_r, bh)
    } else {
        (0, 0)
    };

    // FF / REW twin thick static ribbons (slightly slanted helical scan bands, gently drifting)
    let ff_y_top = (0.14 + 0.04 * (ctx.time_seconds as f32 * 1.9).sin()) * hi as f32;
    let ff_y_bot = (0.85 + 0.04 * (ctx.time_seconds as f32 * 2.3 + 1.2).cos()) * hi as f32;
    let ff_band_h = (hi as f32 * (0.026 + 0.038 * ff_rew_bars)).max(7.0);
    let ff_slant = hi as f32 * 0.022;

    // 80s VHS footage horizontal RGB smear offset
    let grade_rgb_px = if vhs_grade > 1e-4 {
        ((2.5 * vhs_grade * scale_x_res).round() as i32).max(1)
    } else {
        0
    };

    let overscan_edge_w = ((wi as f32 * 0.018).round() as i32).max(4);

    let mut out = vec![0u8; n * 4];
    let inv_w = 1.0 / (wi.max(1) as f32);
    let inv_h = 1.0 / (hi.max(1) as f32);
    let inv255 = 1.0f32 / 255.0;
    let has_outline = !outline_mask.is_empty();
    let has_glow = !glow_buf.is_empty();
    let wi_i = wi as i32;
    let wi_m1_i = wi_i - 1;
    let mix_c = vhs_grade * 0.58;
    let inv_mix_c = 1.0 - mix_c;
    let grade_sat = 1.0 - 0.22 * vhs_grade;
    let grade_lift = 0.105 * vhs_grade;
    let grade_comp = 1.0 - 0.16 * vhs_grade;
    let min_vig = 1.0 - vignette * 0.92;
    let g_boost = osd_glow * 1.45;

    out.par_chunks_exact_mut(wi * 4).enumerate().for_each(|(y, dst_row)| {
        let yf = y as f32;
        let ny = yf * inv_h - 0.5;
        let ny2 = ny * ny;
        let uy_bezel = (yf * inv_h * 2.0 - 1.0).abs();
        let uy6_bezel = {
            let u2 = uy_bezel * uy_bezel;
            u2 * u2 * u2
        };
        let even_row = (y & 1) == 0;

        // V-Sync vertical roll wraps source scanline and exposes a dark blanking bar with static edges
        let src_y = if vsync_blank_h > 0 { (y + vsync_roll_rows) % hi } else { y };
        let in_vsync_blank = vsync_blank_h > 0 && src_y < vsync_blank_h;
        let in_vsync_edge = vsync_blank_h > 0
            && (src_y == vsync_blank_h || src_y == vsync_blank_h + 1 || src_y + 2 >= hi);

        // Per-row popping VHS horizontal scratch / line dropout (Enchanted Studios "Popping Lines")
        let pop_r = if tape_damage > 1e-4 {
            hash_f32(y as u32 / 2, ctx.frame_idx.wrapping_mul(3), frame_seed ^ 0x51A7)
        } else {
            1.0
        };
        let has_pop_line = tape_damage > 1e-4 && pop_r < tape_damage * 0.085;
        let (pop_x0, pop_x1, pop_bright, pop_chroma) = if has_pop_line {
            let p0 = hash_f32(y as u32, ctx.frame_idx, frame_seed ^ 0x1111);
            let plen = 0.08 + hash_f32(y as u32, ctx.frame_idx, frame_seed ^ 0x2222) * 0.84;
            let sx0 = (p0 * (wi as f32 * 0.85)) as usize;
            let sx1 = ((sx0 as f32 + plen * wi as f32) as usize).min(wi);
            let is_dark = hash_f32(y as u32, ctx.frame_idx, frame_seed ^ 0x3333) < 0.22;
            let has_col = hash_f32(y as u32, ctx.frame_idx, frame_seed ^ 0x4444) < 0.35;
            (sx0, sx1, !is_dark, has_col)
        } else {
            (0, 0, true, false)
        };

        // Per-row VHS timebase jitter (resolution-scaled)
        let (jitter_dx, bg_jitter_dx) = if osd_jitter > 1e-4 {
            let row_rnd = hash_f32(y as u32, ctx.frame_idx, frame_seed) * 2.0 - 1.0;
            let row_jump = if hash_f32(y as u32 / 3, ctx.frame_idx.wrapping_add(17), frame_seed ^ 0xBEEF) > 0.94 {
                (hash_f32(y as u32, 31, frame_seed) * 2.0 - 1.0) * 1.6
            } else {
                0.0
            };
            let row_wave = ((yf * 0.11 + ctx.time_seconds as f32 * 18.0).sin()) * 0.45 + row_rnd * 0.55 + row_jump;
            let jdx = (row_wave * osd_jitter * scale_x_res).round() as i32;
            let bjdx = if osd_jitter > 1.5 {
                ((row_wave * (osd_jitter - 1.5) * 0.28 * scale_x_res)).round() as i32
            } else {
                0
            };
            (jdx, bjdx)
        } else {
            (0, 0)
        };

        // Head-switching distortion in the bottom 2.5%–7% of frame
        let in_head_band = head_rows > 0 && y + head_rows >= hi;
        let head_t = if in_head_band {
            1.0 - (hi - 1 - y) as f32 / (head_rows as f32).max(1.0)
        } else {
            0.0
        };
        let head_seam = in_head_band && head_t < 0.16;
        let head_shift = if in_head_band {
            let h_rnd = hash_f32(y as u32, 91, frame_seed) - 0.5;
            (((head_t * head_t * 46.0 + h_rnd * 28.0) * head_switch_bar * scale_x_res)).round() as i32
        } else {
            0
        };

        // Rolling tracking snow band strength (proper two-way wraparound)
        let tr_band = if tracking_lines > 1e-4 {
            let raw0 = (yf - track_y0).abs();
            let d0 = raw0.min(hi as f32 - raw0);
            let raw1 = (yf - track_y1).abs();
            let d1 = raw1.min(hi as f32 - raw1);
            let b0 = (-d0 * d0 * inv_2s0).exp();
            let b1 = (-d1 * d1 * inv_2s1).exp() * 0.72;
            (b0 + b1).min(1.0) * tracking_lines
        } else {
            0.0
        };
        let tr_shift = if tr_band > 0.04 {
            let tr_rnd = hash_f32(y as u32, ctx.frame_idx ^ 0x4141, frame_seed) * 2.0 - 1.0;
            (tr_rnd * 22.0 * tr_band * scale_x_res).round() as i32
        } else {
            0
        };

        // Real CRT horizontal scanlines (fixes sin(y * PI) == 0 bug!)
        let (scan_mul, osd_scan_mul) = if scanlines > 1e-4 {
            let cycle = (yf % scan_pitch) / scan_pitch; // [0, 1)
            let beam = (cycle * std::f32::consts::PI).sin(); // 0 in gap, 1 at beam center
            let b2 = beam * beam;
            let mul = (1.0 - scanlines * 0.74 * (1.0 - b2)) + scanlines * 0.10 * b2;
            let omul = 1.0 - scanlines * 0.42 * (1.0 - b2);
            (mul, omul)
        } else {
            (1.0, 1.0)
        };

        // Ragged per-row VHS overscan left/right indentation
        let (left_b, right_b) = if crt_frame_mode == CrtFrameMode::TapeEdgesOrPillarbox {
            let edge_jit_l = (hash_f32(y as u32, ctx.frame_idx, frame_seed ^ 0xE011) * 4.0) as i32;
            let edge_jit_r = (hash_f32(y as u32, ctx.frame_idx, frame_seed ^ 0xE022) * 4.0) as i32;
            (frame_x0 + edge_jit_l, frame_x1 - edge_jit_r)
        } else {
            (0, wi_i)
        };

        // Per-row OSD / outline / glow activity flags (skip all OSD memory traffic on empty ~70% of rows!)
        let row_has_osd = any_osd && osd.row_span[y].0 < osd.row_span[y].1;
        let row_has_cur_outline = has_outline && outline_span[y].0 < outline_span[y].1;
        let sy_drop = y as i32 - drop_off;
        let row_has_drop_outline = has_outline && sy_drop >= 0 && outline_span[sy_drop as usize].0 < outline_span[sy_drop as usize].1;
        let row_has_outline = row_has_cur_outline || row_has_drop_outline;
        let row_glow_idx = if has_glow { glow_row_map[y] } else { u32::MAX };
        let row_has_glow = row_glow_idx != u32::MAX;
        let row_osd_active = row_has_osd || row_has_outline || row_has_glow;
        let osd_row_slice: &[[u8; 4]] = if row_has_osd {
            &osd.rgba[y * wi..(y + 1) * wi]
        } else {
            &[]
        };
        let outline_cur_row: &[u8] = if row_has_cur_outline {
            &outline_mask[y * wi..(y + 1) * wi]
        } else {
            &[]
        };
        let outline_drop_row: &[u8] = if row_has_drop_outline {
            let sdu = sy_drop as usize;
            &outline_mask[sdu * wi..(sdu + 1) * wi]
        } else {
            &[]
        };
        let glow_row_slice: &[[f32; 4]] = if row_has_glow {
            let gi = row_glow_idx as usize;
            &glow_buf[gi * wi..(gi + 1) * wi]
        } else {
            &[]
        };

        // Per-row FF/REW early cull (if row is far from both bands, skip per-pixel FF check!)
        let row_can_ff = ff_rew_bars > 1e-4 && {
            let max_d = ff_band_h + 0.5 * ff_slant.abs() + 1.0;
            (yf - ff_y_top).abs() < max_d || (yf - ff_y_bot).abs() < max_d
        };
        let ff_row_rnd = if row_can_ff {
            (hash_f32(y as u32, ctx.frame_idx ^ 0xF0F0, frame_seed) - 0.5) * 44.0 * scale_x_res
        } else {
            0.0
        };

        // Cached block-constant noise state along X (bit-identical to x/4, x/6, x/5, x/14)
        let mut n1_cached = 0.0f32;
        let mut nc_cached = 0.0f32;
        let mut fleck_cached = 0.0f32;
        let mut rem6 = 0usize;
        let mut b6 = 0u32;
        let mut rem5 = 0usize;
        let mut b5 = 0u32;
        let mut fl_active = false;
        let mut fl_sub_len = 0.0f32;
        let mut fl_is_w = false;
        let mut rem14 = 0usize;
        let mut b14 = 0u32;
        let fl_thresh = 1.0 - tape_damage * 0.018;
        let fleck_hi = 1.0 - tape_noise * 0.065;
        let fleck_lo = tape_noise * 0.035;

        let src_row_base = src_y * wi * 4;
        let total_bg_shift = head_shift + tr_shift + bg_jitter_dx;
        for x in 0..wi {
            let xf_norm = x as f32 * inv_w;

            // FF / REW slanted twin thick static bands (only on rows overlapping the bands)
            let ff_strength = if row_can_ff {
                let slant_off = (xf_norm - 0.5) * ff_slant;
                let d_top = (yf - (ff_y_top + slant_off)).abs();
                let d_bot = (yf - (ff_y_bot + slant_off)).abs();
                let w_top = (1.0 - d_top / ff_band_h).max(0.0);
                let w_bot = (1.0 - d_bot / ff_band_h).max(0.0);
                let w_ff = w_top.max(w_bot);
                if w_ff > 0.0 {
                    (w_ff * w_ff * (3.0 - 2.0 * w_ff)) * ff_rew_bars
                } else {
                    0.0
                }
            } else {
                0.0
            };
            let ff_shift = if ff_strength > 0.05 {
                (ff_row_rnd * ff_strength).round() as i32
            } else {
                0
            };

            let sx_src = ((x as i32 + total_bg_shift + ff_shift).clamp(0, wi_m1_i)) as usize;
            let so = src_row_base + sx_src * 4;
            let mut r = src_rgba[so] as f32 * inv255;
            let mut g = src_rgba[so + 1] as f32 * inv255;
            let mut b = src_rgba[so + 2] as f32 * inv255;
            let mut a_out = src_rgba[so + 3] as f32 * inv255;

            // 80s VHS tape cast: subtle horizontal RGB composite smear + lifted milky shadows + warm analog tint
            if vhs_grade > 1e-4 {
                let sx_r = ((sx_src as i32 - grade_rgb_px).clamp(0, wi_m1_i)) as usize;
                let sx_b = ((sx_src as i32 + grade_rgb_px).clamp(0, wi_m1_i)) as usize;
                let r_shift = src_rgba[src_row_base + sx_r * 4] as f32 * inv255;
                let b_shift = src_rgba[src_row_base + sx_b * 4 + 2] as f32 * inv255;
                r = r * inv_mix_c + r_shift * mix_c;
                b = b * inv_mix_c + b_shift * mix_c;

                let luma = 0.299 * r + 0.587 * g + 0.114 * b;
                r = luma + (r - luma) * grade_sat;
                g = luma + (g - luma) * grade_sat;
                b = luma + (b - luma) * grade_sat;

                r = (r * grade_comp + grade_lift + 0.055 * vhs_grade * (0.4 + 0.6 * luma)).clamp(0.0, 1.0);
                g = (g * grade_comp + grade_lift + 0.025 * vhs_grade * luma).clamp(0.0, 1.0);
                b = (b * grade_comp + grade_lift * 1.15 - 0.045 * vhs_grade * luma).clamp(0.0, 1.0);
            }

            // V-Sync vertical blanking black bar + jagged sync static borders
            if in_vsync_blank {
                let b_noise = (hash_f32(x as u32 / 3, y as u32, frame_seed ^ 0x6789) - 0.5) * 0.06;
                r = 0.04 + b_noise;
                g = 0.045 + b_noise;
                b = 0.06 + b_noise;
                a_out = 1.0;
            } else if in_vsync_edge {
                let e_snow = hash_f32(x as u32 / 4, y as u32, frame_seed ^ 0xABCD);
                if e_snow > 0.35 {
                    let v = 0.65 + e_snow * 0.35;
                    r = v;
                    g = v;
                    b = v;
                    a_out = 1.0;
                }
            }

            // Lens / CRT bezel vignette
            if vignette > 1e-4 {
                let nx = xf_norm - 0.5;
                let r2 = (nx * nx + ny2) * 2.35;
                let vig = (1.0 - r2 * vignette * 0.92).clamp(min_vig, 1.0);
                r *= vig;
                g *= vig;
                b *= vig;
            }

            // CRT scanlines on background footage
            if scanlines > 1e-4 {
                r *= scan_mul;
                g *= scan_mul;
                b *= scan_mul;
            }

            // Analog VHS tape grain, chroma hiss & flecks (block-constant hashes cached across 4/5/6-px runs)
            if tape_noise > 1e-4 {
                let n0 = hash_f32(x as u32, y as u32, frame_seed) - 0.5;
                if (x & 3) == 0 {
                    n1_cached = hash_f32((x >> 2) as u32, y as u32, frame_seed ^ 0xA5A5) - 0.5;
                }
                if rem6 == 0 {
                    nc_cached = hash_f32(b6, y as u32, frame_seed ^ 0x3C3C) - 0.5;
                    b6 += 1;
                    rem6 = 6;
                }
                rem6 -= 1;
                if rem5 == 0 {
                    fleck_cached = hash_f32(b5, y as u32, frame_seed ^ 0x7711);
                    b5 += 1;
                    rem5 = 5;
                }
                rem5 -= 1;
                let mut grain = n0 * tape_noise * 0.36 + n1_cached * tape_noise * 0.30;
                if fleck_cached > fleck_hi {
                    grain += 0.58 * tape_noise;
                } else if fleck_cached < fleck_lo {
                    grain -= 0.40 * tape_noise;
                }
                r += grain + nc_cached * tape_noise * 0.14;
                g += grain - nc_cached * tape_noise * 0.05;
                b += grain - nc_cached * tape_noise * 0.12;
            }

            // Enchanted Studios VHS "Popping Lines & Flecks" tape damage
            if tape_damage > 1e-4 {
                if has_pop_line && x >= pop_x0 && x < pop_x1 {
                    let seg_n = hash_f32(x as u32 / 6, y as u32, frame_seed ^ 0x5555);
                    if seg_n > 0.18 {
                        let k_pop = (0.55 + 0.45 * tape_damage).min(1.0);
                        if pop_bright {
                            let (pr, pg, pb) = if pop_chroma && (x & 3) < 2 {
                                (0.98, 0.72, 1.0)
                            } else {
                                (0.96, 0.97, 0.99)
                            };
                            r = r * (1.0 - k_pop) + pr * k_pop;
                            g = g * (1.0 - k_pop) + pg * k_pop;
                            b = b * (1.0 - k_pop) + pb * k_pop;
                            a_out = a_out.max(k_pop);
                        } else {
                            let d = 1.0 - k_pop * 0.85;
                            r *= d;
                            g *= d;
                            b *= d;
                        }
                    }
                }
                // Short horizontal white/black VHS tape flecks (even rows only, cached per 14-px run)
                if even_row {
                    if rem14 == 0 {
                        let fl_cell = hash_f32(b14, (y >> 1) as u32, frame_seed ^ 0x89AB);
                        if fl_cell > fl_thresh {
                            fl_active = true;
                            fl_sub_len = 0.25 + hash_f32(b14, y as u32, frame_seed ^ 0xCDEF) * 0.65;
                            fl_is_w = hash_f32(b14, y as u32 + 7, frame_seed) > 0.28;
                        } else {
                            fl_active = false;
                        }
                        b14 += 1;
                        rem14 = 14;
                    }
                    let sub_x = (14 - rem14) as f32 * (1.0 / 14.0);
                    rem14 -= 1;
                    if fl_active && sub_x < fl_sub_len {
                        let k = 0.65 + 0.35 * tape_damage;
                        if fl_is_w {
                            r = r * (1.0 - k) + 0.95 * k;
                            g = g * (1.0 - k) + 0.96 * k;
                            b = b * (1.0 - k) + 0.98 * k;
                            a_out = a_out.max(k);
                        } else {
                            let d = 1.0 - k * 0.8;
                            r *= d;
                            g *= d;
                            b *= d;
                        }
                    }
                }
            }

            // FF / REW Twin Thick Fuzzy White Static Tracking Ribbons
            if ff_strength > 0.04 {
                let s_long = hash_f32(x as u32 / 9, y as u32, frame_seed ^ 0xF123);
                let s_med = hash_f32(x as u32 / 3, y as u32, frame_seed ^ 0xF456);
                let s_pix = hash_f32(x as u32, y as u32, frame_seed ^ 0xF789);
                let snow_mix = (s_long * 0.55 + s_med * 0.30 + s_pix * 0.15) * ff_strength;
                if s_long > 0.28 {
                    let w_val = (0.62 + 0.38 * s_med) * ff_strength;
                    let blend = (w_val * 0.92).min(0.96);
                    r = r * (1.0 - blend) + (0.92 + 0.08 * s_pix) * blend;
                    g = g * (1.0 - blend) + (0.93 + 0.07 * s_med) * blend;
                    b = b * (1.0 - blend) + (0.96 + 0.04 * s_long) * blend;
                    a_out = a_out.max(blend);
                } else {
                    let d = 1.0 - snow_mix * 0.85;
                    r *= d;
                    g *= d;
                    b *= d;
                }
            }

            if tr_band > 0.04 {
                let streak = hash_f32(x as u32 / 6, y as u32, frame_seed ^ 0x55AA);
                let fine = hash_f32(x as u32, y as u32, frame_seed ^ 0x9933) - 0.5;
                let band_static = fine * tr_band * 0.42;
                r += band_static;
                g += band_static;
                b += band_static;
                if streak > (1.0 - tr_band * 0.46) {
                    let s_val = (0.55 + streak * 0.45) * tr_band * 0.95;
                    let k_tr = 1.0 - tr_band * 0.55;
                    r = r * k_tr + s_val;
                    g = g * k_tr + s_val;
                    b = b * k_tr + s_val;
                    a_out = a_out.max(tr_band * 0.75);
                } else if streak < tr_band * 0.16 {
                    let dark = 1.0 - tr_band * 0.65;
                    r *= dark;
                    g *= dark;
                    b *= dark;
                }
            }

            if in_head_band {
                let h_streak = hash_f32(x as u32 / 7, y as u32, frame_seed ^ 0x1337);
                let h_fine = hash_f32(x as u32, y as u32, frame_seed ^ 0x4242) - 0.5;
                if head_seam {
                    let seam_s = (0.35 + h_streak * 0.55) * head_switch_bar;
                    r += seam_s;
                    g += seam_s;
                    b += seam_s;
                    a_out = a_out.max(head_switch_bar * 0.6);
                } else {
                    let snow = h_fine * (0.35 + head_t * 0.55) * head_switch_bar;
                    r += snow;
                    g += snow;
                    b += snow;
                    if h_streak > 1.0 - head_switch_bar * (0.28 + head_t * 0.35) {
                        let w_burst = (0.65 + 0.35 * head_t) * head_switch_bar;
                        let k_wb = 1.0 - w_burst * 0.65;
                        r = r * k_wb + w_burst;
                        g = g * k_wb + w_burst;
                        b = b * k_wb + w_burst;
                        a_out = a_out.max(w_burst * 0.8);
                    } else if h_streak < head_switch_bar * 0.18 {
                        let d_mul = 1.0 - head_switch_bar * 0.7;
                        r *= d_mul;
                        g *= d_mul;
                        b *= d_mul;
                    }
                }
            }

            // Composite OSD ONLY on active OSD/outline/glow rows!
            if row_osd_active {
                let ox = x as i32 - jitter_dx;
                let center_u8 = if row_has_osd && ox >= 0 && ox < wi_i {
                    osd_row_slice[ox as usize]
                } else {
                    [0u8; 4]
                };
                let center_a = center_u8[3] as f32 * inv255;

                // 1. Crisp gap-free dark outline + classic bottom-right VCR drop shadow
                if row_has_outline && center_u8[3] < 253 {
                    let mut sa = 0.0f32;
                    if row_has_cur_outline && ox >= 0 && ox < wi_i {
                        sa = outline_cur_row[ox as usize] as f32 * inv255;
                    }
                    let sx_drop = ox - drop_off;
                    if row_has_drop_outline && sx_drop >= 0 && sx_drop < wi_i {
                        sa = sa.max(outline_drop_row[sx_drop as usize] as f32 * inv255 * 0.92);
                    }
                    let shadow_a = sa * outline_strength * 0.92;
                    if shadow_a > 1e-4 {
                        let inv_s = 1.0 - shadow_a;
                        r *= inv_s;
                        g *= inv_s;
                        b *= inv_s;
                        a_out = a_out.max(shadow_a);
                    }
                }

                // 2. Soft 2-pass CRT phosphor bloom halo around OSD characters & icons
                if row_has_glow && ox >= 0 && ox < wi_i {
                    let gv = glow_row_slice[ox as usize];
                    if gv[3] > 1e-4 {
                        r += gv[0] * g_boost;
                        g += gv[1] * g_boost;
                        b += gv[2] * g_boost;
                        a_out = a_out.max((gv[3] * g_boost).min(1.0));
                    }
                }

                // 3. Vivid analog composite horizontal RGB chroma bleed on OSD
                if row_has_osd && bleed_px > 0 {
                    let sample_row_u8 = |px: i32| -> [u8; 4] {
                        if px >= 0 && px < wi_i {
                            osd_row_slice[px as usize]
                        } else {
                            [0u8; 4]
                        }
                    };
                    let sr = sample_row_u8(ox - bleed_px);
                    let sb = sample_row_u8(ox + bleed_px);
                    let sr_mid = sample_row_u8(ox - bleed_px / 2);
                    let sb_mid = sample_row_u8(ox + bleed_px / 2);

                    let sr_a = sr[3] as f32 * inv255;
                    let sr_mid_a = sr_mid[3] as f32 * inv255;
                    let sb_a = sb[3] as f32 * inv255;
                    let sb_mid_a = sb_mid[3] as f32 * inv255;

                    let red_fringe_a = (sr_a * 0.68 + sr_mid_a * 0.35).min(0.85) * (1.0 - center_a * 0.6);
                    let cyan_fringe_a = (sb_a * 0.68 + sb_mid_a * 0.35).min(0.85) * (1.0 - center_a * 0.6);

                    if red_fringe_a > 1e-4 {
                        let r_luma = ((0.299 * sr[0] as f32 + 0.587 * sr[1] as f32 + 0.114 * sr[2] as f32) * inv255).max(0.55);
                        r = (r + r_luma * red_fringe_a * 0.95).min(1.0);
                        g = (g + r_luma * red_fringe_a * 0.16).min(1.0);
                        a_out = a_out.max(red_fringe_a * 0.75);
                    }
                    if cyan_fringe_a > 1e-4 {
                        let b_luma = ((0.299 * sb[0] as f32 + 0.587 * sb[1] as f32 + 0.114 * sb[2] as f32) * inv255).max(0.55);
                        g = (g + b_luma * cyan_fringe_a * 0.42).min(1.0);
                        b = (b + b_luma * cyan_fringe_a * 0.98).min(1.0);
                        a_out = a_out.max(cyan_fringe_a * 0.75);
                    }
                }

                // 4. Core OSD ink with CRT scanline modulation
                if center_u8[3] != 0 {
                    let ca = center_a;
                    let cr = center_u8[0] as f32 * inv255 * osd_scan_mul;
                    let cg = center_u8[1] as f32 * inv255 * osd_scan_mul;
                    let cb = center_u8[2] as f32 * inv255 * osd_scan_mul;
                    let inv_ca = 1.0 - ca;
                    r = r * inv_ca + cr * ca;
                    g = g * inv_ca + cg * ca;
                    b = b * inv_ca + cb * ca;
                    a_out = a_out.max(ca);
                }
            }

            // Optional VHS Tape Overscan Edges / Rounded CRT Tube Bezel / 4:3 Retro Tape Frame
            match crt_frame_mode {
                CrtFrameMode::TapeEdgesOrPillarbox => {
                    let xi = x as i32;
                    if xi < left_b || xi >= right_b {
                        let bn = hash_f32(x as u32, y as u32, frame_seed ^ 0x9090) * 0.04;
                        r = 0.02 + bn;
                        g = 0.025 + bn;
                        b = 0.03 + bn;
                        a_out = 1.0;
                    } else {
                        let d_edge = (xi - left_b).min(right_b - 1 - xi);
                        if d_edge < overscan_edge_w {
                            let t_edge = 1.0 - d_edge as f32 / overscan_edge_w as f32;
                            let en = hash_f32(x as u32 / 2, y as u32, frame_seed ^ 0xE777);
                            let dark_m = 1.0 - t_edge * t_edge * 0.72;
                            r = r * dark_m + t_edge * (0.18 + en * 0.14);
                            g = g * dark_m + t_edge * (0.09 + en * 0.08);
                            b = b * dark_m + t_edge * (0.04 + en * 0.06);
                        }
                    }
                }
                CrtFrameMode::CrtBezel => {
                    let ux = (xf_norm * 2.0 - 1.0).abs();
                    let u2 = ux * ux;
                    let super_r = u2 * u2 * u2 + uy6_bezel;
                    if super_r > 0.94 {
                        let mask = ((super_r - 0.94) * (1.0 / 0.06)).clamp(0.0, 1.0);
                        let keep = 1.0 - mask * mask * (3.0 - 2.0 * mask);
                        r = r * keep + 0.025 * (1.0 - keep);
                        g = g * keep + 0.025 * (1.0 - keep);
                        b = b * keep + 0.030 * (1.0 - keep);
                        a_out = 1.0;
                    } else if super_r > 0.82 {
                        let rim = (super_r - 0.82) * (1.0 / 0.12);
                        let shade = 1.0 - rim * 0.25;
                        r *= shade;
                        g *= shade;
                        b *= shade;
                    }
                }
                CrtFrameMode::Off => {}
            }

            let o = x * 4;
            dst_row[o] = (r.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            dst_row[o + 1] = (g.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            dst_row[o + 2] = (b.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
            dst_row[o + 3] = (a_out.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        }
    });

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vhs_overlay_renders_custom_text_and_ticks_timecode() {
        let src = vec![40u8; 320 * 240 * 4];
        let mut nums = HashMap::new();
        let mut strs = HashMap::new();
        strs.insert("style".into(), "camcorder_90s".into());
        strs.insert("status_mode".into(), "custom".into());
        strs.insert("status_text".into(), "TAPE 94".into());
        strs.insert("date_text".into(), "OCT. 24 1994".into());
        strs.insert("channel_text".into(), "SLP CH-04".into());
        nums.insert("show_tape_bar".into(), 1.0);
        nums.insert("osd_opacity".into(), 1.0);

        let ctx0 = RenderContext::for_frame(0, 30.0, 320, 240);
        let ctx1 = RenderContext::for_frame(60, 30.0, 320, 240); // +2.0s later
        let out0 = fx_vhs_overlay_v2(&src, 320, 240, &nums, &strs, &ctx0);
        let out1 = fx_vhs_overlay_v2(&src, 320, 240, &nums, &strs, &ctx1);

        assert_eq!(out0.len(), src.len());
        // Must actually draw bright OSD pixels on top of dark source
        let bright0 = out0.chunks_exact(4).filter(|p| p[0] > 180 && p[1] > 180).count();
        assert!(bright0 > 100, "Expected visible VHS OSD pixels, got {bright0}");
        // Timecode/blink/noise must evolve cleanly between t=0s and t=2s
        assert_ne!(out0, out1, "Expected timecode/noise to advance between frame 0 and frame 60");
    }

    #[test]
    fn vhs_overlay_crt_and_tape_controls_each_produce_visible_effect() {
        let w = 320u32;
        let h = 240u32;
        let mut src = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let o = ((y * w + x) * 4) as usize;
                src[o] = 128;
                src[o + 1] = 128;
                src[o + 2] = 128;
                src[o + 3] = 255;
            }
        }
        let ctx = RenderContext::for_frame(12, 30.0, w, h);
        let base_zero = || {
            let mut m = HashMap::new();
            m.insert("osd_opacity".into(), 0.95);
            m.insert("outline_strength".into(), 0.0);
            m.insert("osd_glow".into(), 0.0);
            m.insert("osd_chroma_bleed".into(), 0.0);
            m.insert("osd_jitter".into(), 0.0);
            m.insert("scanlines".into(), 0.0);
            m.insert("tape_noise".into(), 0.0);
            m.insert("tape_damage".into(), 0.0);
            m.insert("head_switch_bar".into(), 0.0);
            m.insert("tracking_lines".into(), 0.0);
            m.insert("ff_rew_bars".into(), 0.0);
            m.insert("vhs_grade".into(), 0.0);
            m.insert("vsync_roll".into(), 0.0);
            m.insert("vignette".into(), 0.0);
            m
        };
        let baseline = fx_vhs_overlay_v2(&src, w, h, &base_zero(), &HashMap::new(), &ctx);

        // Every single CRT & Tape slider must visibly alter the output vs 0.0
        for &(param, val) in &[
            ("outline_strength", 1.0),
            ("osd_glow", 1.0),
            ("osd_chroma_bleed", 8.0),
            ("osd_jitter", 8.0),
            ("scanlines", 0.8),
            ("tape_noise", 0.7),
            ("tape_damage", 0.85),
            ("head_switch_bar", 0.8),
            ("tracking_lines", 0.8),
            ("ff_rew_bars", 0.85),
            ("vhs_grade", 0.85),
            ("vsync_roll", 0.75),
            ("vignette", 0.8),
        ] {
            let mut m = base_zero();
            m.insert(param.into(), val);
            let out = fx_vhs_overlay_v2(&src, w, h, &m, &HashMap::new(), &ctx);
            let diff_px = out
                .chunks_exact(4)
                .zip(baseline.chunks_exact(4))
                .filter(|(a, b)| {
                    (a[0] as i32 - b[0] as i32).abs()
                        + (a[1] as i32 - b[1] as i32).abs()
                        + (a[2] as i32 - b[2] as i32).abs()
                        > 18
                })
                .count();
            assert!(
                diff_px > 200,
                "CRT & Tape param '{param}={val}' produced only {diff_px} changed pixels!"
            );
        }

        // Specifically verify CRT scanlines alternate row luminance (not uniform dimming!)
        let mut sc = base_zero();
        sc.insert("osd_opacity".into(), 0.0);
        sc.insert("scanlines".into(), 0.85);
        let out_sc = fx_vhs_overlay_v2(&src, w, h, &sc, &HashMap::new(), &ctx);
        let row_luma = |y: u32| -> i32 {
            let o = ((y * w + w / 2) * 4) as usize;
            out_sc[o] as i32
        };
        let mut min_r = 255;
        let mut max_r = 0;
        for y in 100..112 {
            let l = row_luma(y);
            min_r = min_r.min(l);
            max_r = max_r.max(l);
        }
        assert!(
            max_r - min_r > 40,
            "CRT scanlines must alternate bright/dark rows, got range {min_r}..{max_r}"
        );
    }

    #[test]
    fn vhs_overlay_zero_effects_preserves_image() {
        let mut src = vec![0u8; 64 * 64 * 4];
        for (i, px) in src.chunks_exact_mut(4).enumerate() {
            px[0] = (i % 255) as u8;
            px[1] = ((i * 3) % 255) as u8;
            px[2] = ((i * 7) % 255) as u8;
            px[3] = 255;
        }
        let mut nums = HashMap::new();
        nums.insert("osd_opacity".into(), 0.0);
        nums.insert("scanlines".into(), 0.0);
        nums.insert("tape_noise".into(), 0.0);
        nums.insert("tape_damage".into(), 0.0);
        nums.insert("head_switch_bar".into(), 0.0);
        nums.insert("tracking_lines".into(), 0.0);
        nums.insert("ff_rew_bars".into(), 0.0);
        nums.insert("vhs_grade".into(), 0.0);
        nums.insert("vsync_roll".into(), 0.0);
        nums.insert("vignette".into(), 0.0);
        let ctx = RenderContext::for_frame(0, 30.0, 64, 64);
        let out = fx_vhs_overlay_v2(&src, 64, 64, &nums, &HashMap::new(), &ctx);
        assert_eq!(out, src, "All-zero VhsOverlay must be exact identity");
    }
}
