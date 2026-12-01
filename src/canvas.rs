use crate::geo::FlagPixels;
use std::{f32::consts::TAU, mem::size_of, ptr};
use windows_sys::Win32::{
    Foundation::RECT,
    Graphics::Gdi::{
        BitBlt, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject,
        DrawTextW, GdiFlush, SelectObject, SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS,
        DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
        FF_SWISS, HBITMAP, HDC, HFONT, OUT_DEFAULT_PRECIS, SRCCOPY, TRANSPARENT,
    },
};

#[derive(Clone, Copy)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            r: (self.r as f32 + (other.r as f32 - self.r as f32) * t).round() as u8,
            g: (self.g as f32 + (other.g as f32 - self.g as f32) * t).round() as u8,
            b: (self.b as f32 + (other.b as f32 - self.b as f32) * t).round() as u8,
        }
    }

    #[inline(always)]
    pub const fn to_pixel(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | (self.b as u32)
    }

    #[inline(always)]
    pub const fn to_colorref(self) -> u32 {
        ((self.b as u32) << 16) | ((self.g as u32) << 8) | (self.r as u32)
    }
}

#[derive(Clone, Copy)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Align {
    Left,
    Center,
    Right,
}

pub struct Fonts {
    pub title_brand: HFONT,
    pub hero_title: HFONT,
    pub heading: HFONT,
    pub body: HFONT,
    pub body_bold: HFONT,
    pub small: HFONT,
    pub micro: HFONT,
}

impl Fonts {
    pub fn new(scale: f32) -> Self {
        let make = |pt: f32, weight: i32, face: &str| -> HFONT {
            let h = -(pt * scale).round() as i32;
            let wide_face: Vec<u16> = face.encode_utf16().chain(Some(0)).collect();
            unsafe {
                CreateFontW(
                    h,
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET as u32,
                    OUT_DEFAULT_PRECIS as u32,
                    CLIP_DEFAULT_PRECIS as u32,
                    CLEARTYPE_QUALITY as u32,
                    (DEFAULT_PITCH | FF_SWISS) as u32,
                    wide_face.as_ptr(),
                )
            }
        };
        Self {
            title_brand: make(12.5, 600, "Segoe UI"),
            hero_title: make(19.5, 700, "Segoe UI"),
            heading: make(15.0, 600, "Segoe UI"),
            body: make(12.5, 400, "Segoe UI"),
            body_bold: make(12.5, 600, "Segoe UI"),
            small: make(11.0, 400, "Segoe UI"),
            micro: make(10.0, 600, "Segoe UI"),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            for f in [
                self.title_brand,
                self.hero_title,
                self.heading,
                self.body,
                self.body_bold,
                self.small,
                self.micro,
            ] {
                if !f.is_null() {
                    DeleteObject(f as _);
                }
            }
        }
    }
}

pub struct Star {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub speed: f32,
    pub soft: bool,
    pub brightness: f32,
}

pub struct TextSprite {
    pub w_l: f32,
    pub h_l: f32,
    pub offset_cx_l: f32,
    pub offset_cy_l: f32,
    pub pw: usize,
    pub ph: usize,
    pub alpha: Vec<u8>,
}

pub struct Canvas {
    pub width: i32,
    pub height: i32,
    pub scale: f32,
    hdc: HDC,
    bitmap: HBITMAP,
    old_bitmap: *mut std::ffi::c_void,
    bits: *mut u32,
    bg_cache: Vec<u32>,
    pub fonts: Fonts,
    sphere_pts: Vec<[f32; 3]>,
}

impl Canvas {
    pub fn new(logical_w: i32, logical_h: i32, scale: f32, sidebar_w: f32) -> Self {
        let width = (logical_w as f32 * scale).round() as i32;
        let height = (logical_h as f32 * scale).round() as i32;

        let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = width;
        bmi.bmiHeader.biHeight = -height;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut bits_ptr: *mut std::ffi::c_void = ptr::null_mut();
        let hdc = unsafe { CreateCompatibleDC(ptr::null_mut()) };
        let bitmap = unsafe {
            CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, ptr::null_mut(), 0)
        };
        let old_bitmap = unsafe { SelectObject(hdc, bitmap as _) };
        unsafe {
            SetBkMode(hdc, TRANSPARENT as i32);
        }

        let bg_cache = build_flux_background(width, height, (sidebar_w * scale).round() as i32, (38.0 * scale).round() as i32);
        let sphere_pts = build_fibonacci_sphere(96);

        Self {
            width,
            height,
            scale,
            hdc,
            bitmap,
            old_bitmap,
            bits: bits_ptr.cast(),
            bg_cache,
            fonts: Fonts::new(scale),
            sphere_pts,
        }
    }

    #[inline(always)]
    fn buf(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.width * self.height) as usize) }
    }

    pub fn clear_with_space(&mut self) {
        let bg = &self.bg_cache;
        let buf = unsafe { std::slice::from_raw_parts_mut(self.bits, bg.len()) };
        buf.copy_from_slice(bg);
    }

    pub fn capture_frame(&mut self, frame: &mut Vec<u32>) {
        unsafe { GdiFlush() };
        frame.clear();
        frame.extend_from_slice(self.buf());
    }

    pub fn blend_from_frame(&mut self, frame: &[u32], opacity: f32) {
        unsafe { GdiFlush() };
        for (pixel, &background) in self.buf().iter_mut().zip(frame) {
            let foreground = Color::rgb((*pixel >> 16) as u8, (*pixel >> 8) as u8, *pixel as u8);
            *pixel = Self::blend_px(background, foreground, opacity);
        }
    }

    pub fn present(&self, target_hdc: HDC) {
        unsafe {
            BitBlt(target_hdc, 0, 0, self.width, self.height, self.hdc, 0, 0, SRCCOPY);
        }
    }

    #[inline(always)]
    fn blend_px_u32(dst: u32, src: Color, a: u32) -> u32 {
        if a == 0 {
            return dst;
        }
        if a >= 255 {
            return src.to_pixel();
        }
        let inv = 255 - a;
        let dr = (dst >> 16) & 0xFF;
        let dg = (dst >> 8) & 0xFF;
        let db = dst & 0xFF;
        let r = (dr * inv + src.r as u32 * a) >> 8;
        let g = (dg * inv + src.g as u32 * a) >> 8;
        let b = (db * inv + src.b as u32 * a) >> 8;
        (r << 16) | (g << 8) | b
    }

    #[inline(always)]
    fn blend_px(dst: u32, src: Color, alpha: f32) -> u32 {
        let a = (alpha.clamp(0.0, 1.0) * 255.0) as u32;
        Self::blend_px_u32(dst, src, a)
    }

    #[inline(always)]
    fn add_px(dst: u32, src: Color, alpha: f32) -> u32 {
        let a = alpha.clamp(0.0, 1.0);
        if a <= 0.002 {
            return dst;
        }
        let dr = (dst >> 16) & 0xFF;
        let dg = (dst >> 8) & 0xFF;
        let db = dst & 0xFF;
        let r = (dr + (src.r as f32 * a) as u32).min(255);
        let g = (dg + (src.g as f32 * a) as u32).min(255);
        let b = (db + (src.b as f32 * a) as u32).min(255);
        (r << 16) | (g << 8) | b
    }

    pub fn draw_glow_clipped(
        &mut self,
        cx_l: f32,
        cy_l: f32,
        radius_l: f32,
        color: Color,
        intensity: f32,
        min_x_l: f32,
        min_y_l: f32,
    ) {
        let cx = cx_l * self.scale;
        let cy = cy_l * self.scale;
        let r = radius_l * self.scale;
        if r <= 0.5 || intensity <= 0.002 {
            return;
        }
        let x0 = ((cx - r).floor() as i32).max((min_x_l * self.scale).ceil() as i32).max(0);
        let x1 = ((cx + r).ceil() as i32).min(self.width - 1);
        let y0 = ((cy - r).floor() as i32).max((min_y_l * self.scale).ceil() as i32).max(0);
        let y1 = ((cy + r).ceil() as i32).min(self.height - 1);
        if x0 > x1 || y0 > y1 {
            return;
        }
        let inv_r2 = 1.0 / (r * r);
        let w = self.width;
        let buf = self.buf();

        for py in y0..=y1 {
            let dy = py as f32 - cy;
            let dy2 = dy * dy;
            let row = (py * w) as usize;
            for px in x0..=x1 {
                let dx = px as f32 - cx;
                let d2 = (dx * dx + dy2) * inv_r2;
                if d2 < 1.0 {
                    let falloff = (1.0 - d2) * (1.0 - d2);
                    let idx = row + px as usize;
                    buf[idx] = Self::add_px(buf[idx], color, falloff * intensity);
                }
            }
        }
    }

    pub fn draw_circle(&mut self, cx_l: f32, cy_l: f32, radius_l: f32, color: Color, alpha: f32) {
        let cx = cx_l * self.scale;
        let cy = cy_l * self.scale;
        let r = radius_l * self.scale;
        let x0 = ((cx - r - 1.0).floor() as i32).max(0);
        let x1 = ((cx + r + 1.0).ceil() as i32).min(self.width - 1);
        let y0 = ((cy - r - 1.0).floor() as i32).max(0);
        let y1 = ((cy + r + 1.0).ceil() as i32).min(self.height - 1);
        let w = self.width;
        let buf = self.buf();

        for py in y0..=y1 {
            let dy = py as f32 - cy;
            let row = (py * w) as usize;
            for px in x0..=x1 {
                let dx = px as f32 - cx;
                let dist = (dx * dx + dy * dy).sqrt() - r;
                if dist < 1.0 {
                    let cov = (0.5 - dist).clamp(0.0, 1.0) * alpha;
                    if cov > 0.002 {
                        let idx = row + px as usize;
                        buf[idx] = Self::blend_px(buf[idx], color, cov);
                    }
                }
            }
        }
    }

    pub fn draw_line(
        &mut self,
        x0_l: f32,
        y0_l: f32,
        x1_l: f32,
        y1_l: f32,
        thickness_l: f32,
        color: Color,
        alpha: f32,
    ) {
        let x0 = x0_l * self.scale;
        let y0 = y0_l * self.scale;
        let x1 = x1_l * self.scale;
        let y1 = y1_l * self.scale;
        let half_t = (thickness_l * self.scale) * 0.5;

        let min_x = (x0.min(x1) - half_t - 1.5).floor() as i32;
        let max_x = (x0.max(x1) + half_t + 1.5).ceil() as i32;
        let min_y = (y0.min(y1) - half_t - 1.5).floor() as i32;
        let max_y = (y0.max(y1) + half_t + 1.5).ceil() as i32;

        let bx0 = min_x.max(0);
        let bx1 = max_x.min(self.width - 1);
        let by0 = min_y.max(0);
        let by1 = max_y.min(self.height - 1);

        let vx = x1 - x0;
        let vy = y1 - y0;
        let len2 = vx * vx + vy * vy;
        if len2 < 0.0001 {
            return;
        }
        let inv_len2 = 1.0 / len2;
        let w = self.width;
        let buf = self.buf();

        for py in by0..=by1 {
            let wy = py as f32 - y0;
            let row = (py * w) as usize;
            for px in bx0..=bx1 {
                let wx = px as f32 - x0;
                let t = ((wx * vx + wy * vy) * inv_len2).clamp(0.0, 1.0);
                let dx = wx - vx * t;
                let dy = wy - vy * t;
                let dist = (dx * dx + dy * dy).sqrt() - half_t;
                if dist < 1.0 {
                    let cov = (0.6 - dist).clamp(0.0, 1.0) * alpha;
                    if cov > 0.002 {
                        let idx = row + px as usize;
                        buf[idx] = Self::blend_px(buf[idx], color, cov);
                    }
                }
            }
        }
    }

    pub fn draw_rounded_rect(
        &mut self,
        rect: RectF,
        radius_l: f32,
        fill: Color,
        fill_alpha: f32,
        border: Option<(Color, f32)>,
    ) {
        let x = rect.x * self.scale;
        let y = rect.y * self.scale;
        let rw = rect.w * self.scale;
        let rh = rect.h * self.scale;
        let r = (radius_l * self.scale).min(rw * 0.5).min(rh * 0.5);

        let cx = x + rw * 0.5;
        let cy = y + rh * 0.5;
        let hx = rw * 0.5 - r;
        let hy = rh * 0.5 - r;

        let x0 = ((x - 1.0).floor() as i32).max(0);
        let x1 = ((x + rw + 1.0).ceil() as i32).min(self.width - 1);
        let y0 = ((y - 1.0).floor() as i32).max(0);
        let y1 = ((y + rh + 1.0).ceil() as i32).min(self.height - 1);

        let stroke = 1.0 * self.scale.max(1.0);
        let fill_a_u32 = (fill_alpha.clamp(0.0, 1.0) * 255.0) as u32;
        let w = self.width;
        let buf = self.buf();

        let inner_y0 = (cy - hy).ceil() as i32;
        let inner_y1 = (cy + hy).floor() as i32;
        let inner_x0 = (cx - hx).ceil() as i32;
        let inner_x1 = (cx + hx).floor() as i32;

        for py in y0..=y1 {
            let row = (py * w) as usize;
            if py >= inner_y0 && py <= inner_y1 && border.is_none() && fill_a_u32 > 0 {
                let s_x0 = inner_x0.max(x0).max(0);
                let s_x1 = inner_x1.min(x1).min(w - 1);
                for px in s_x0..=s_x1 {
                    buf[row + px as usize] = Self::blend_px_u32(buf[row + px as usize], fill, fill_a_u32);
                }
            }

            let dy = (py as f32 - cy).abs() - hy;
            for px in x0..=x1 {
                if py >= inner_y0 && py <= inner_y1 && px >= inner_x0 && px <= inner_x1 {
                    if let Some((bc, ba)) = border {
                        let dx_edge = (px as f32 - cx).abs() - (hx + r);
                        if dx_edge > -stroke - 1.0 {
                            let b_cov = (0.5 - (dx_edge + stroke * 0.5).abs() + stroke * 0.5).clamp(0.0, 1.0);
                            let idx = row + px as usize;
                            let mut p = Self::blend_px_u32(buf[idx], fill, fill_a_u32);
                            if b_cov > 0.002 {
                                p = Self::blend_px(p, bc, b_cov * ba);
                            }
                            buf[idx] = p;
                        } else if fill_a_u32 > 0 {
                            buf[row + px as usize] = Self::blend_px_u32(buf[row + px as usize], fill, fill_a_u32);
                        }
                    }
                    continue;
                }

                let dx = (px as f32 - cx).abs() - hx;
                let dist = if dx > 0.0 && dy > 0.0 {
                    (dx * dx + dy * dy).sqrt() - r
                } else {
                    dx.max(dy) - r
                };

                if dist < 1.0 {
                    let fill_cov = (0.5 - dist).clamp(0.0, 1.0);
                    let idx = row + px as usize;
                    let mut p = buf[idx];
                    if fill_alpha > 0.001 {
                        p = Self::blend_px(p, fill, fill_cov * fill_alpha);
                    }
                    if let Some((bc, ba)) = border {
                        let b_cov = (0.5 - (dist + stroke * 0.5).abs() + stroke * 0.5).clamp(0.0, 1.0);
                        if b_cov > 0.002 {
                            p = Self::blend_px(p, bc, b_cov * ba);
                        }
                    }
                    buf[idx] = p;
                }
            }
        }
    }

    pub fn draw_flag_circle(&mut self, cx_l: f32, cy_l: f32, radius_l: f32, flag: &FlagPixels) {
        let cx = cx_l * self.scale;
        let cy = cy_l * self.scale;
        let r = radius_l * self.scale;
        let x0 = ((cx - r - 1.0).floor() as i32).max(0);
        let x1 = ((cx + r + 1.0).ceil() as i32).min(self.width - 1);
        let y0 = ((cy - r - 1.0).floor() as i32).max(0);
        let y1 = ((cy + r + 1.0).ceil() as i32).min(self.height - 1);

        let fw = flag.width as f32;
        let fh = flag.height as f32;
        // Center-crop square inside rectangular flag (cover mode)
        let side = fw.min(fh);
        let u_off = (fw - side) * 0.5;
        let v_off = (fh - side) * 0.5;

        let w = self.width;
        let buf = self.buf();

        for py in y0..=y1 {
            let dy = py as f32 - cy;
            let row = (py * w) as usize;
            let v_norm = ((dy + r) / (2.0 * r)).clamp(0.0, 1.0);
            let v = (v_off + v_norm * (side - 1.0)).clamp(0.0, fh - 1.001);
            let iy0 = v.floor() as usize;
            let iy1 = (iy0 + 1).min(flag.height - 1);
            let fy = v - iy0 as f32;

            for px in x0..=x1 {
                let dx = px as f32 - cx;
                let dist = (dx * dx + dy * dy).sqrt() - r;
                if dist < 1.0 {
                    let cov = (0.5 - dist).clamp(0.0, 1.0);
                    let u_norm = ((dx + r) / (2.0 * r)).clamp(0.0, 1.0);
                    let u = (u_off + u_norm * (side - 1.0)).clamp(0.0, fw - 1.001);
                    let ix0 = u.floor() as usize;
                    let ix1 = (ix0 + 1).min(flag.width - 1);
                    let fx = u - ix0 as f32;

                    let p00 = flag.pixels[iy0 * flag.width + ix0];
                    let p10 = flag.pixels[iy0 * flag.width + ix1];
                    let p01 = flag.pixels[iy1 * flag.width + ix0];
                    let p11 = flag.pixels[iy1 * flag.width + ix1];

                    let c = bilerp_argb(p00, p10, p01, p11, fx, fy);
                    let idx = row + px as usize;
                    buf[idx] = Self::blend_px(buf[idx], c, cov);
                    let b_cov = (0.5 - (dist + 0.5).abs() + 0.5).clamp(0.0, 1.0);
                    if b_cov > 0.002 {
                        buf[idx] = Self::blend_px(buf[idx], Color::rgb(255, 255, 255), b_cov * 0.16);
                    }
                }
            }
        }
    }

    pub fn draw_starfield_in_rect(
        &mut self,
        stars: &[Star],
        x_start_l: f32,
        y_start_l: f32,
        area_w_l: f32,
        area_h_l: f32,
    ) {
        let cx = x_start_l + area_w_l * 0.5;
        let cy = y_start_l + area_h_l * 0.45;
        for s in stars {
            let inv_z = 1.0 / s.z.max(0.08);
            let sx = cx + s.x * inv_z * 230.0;
            let sy = cy + s.y * inv_z * 210.0;
            if sx < x_start_l + 2.0
                || sx > x_start_l + area_w_l - 2.0
                || sy < y_start_l + 2.0
                || sy > y_start_l + area_h_l - 2.0
            {
                continue;
            }
            let fade_in = ((1.0 - s.z) * 2.2).clamp(0.0, 1.0);
            let alpha = (0.14 + (1.0 - s.z) * 0.72) * fade_in * s.brightness;
            let size = (0.45 + (1.0 - s.z) * 1.15).min(1.8);
            let col = Color::rgb(240, 244, 252);
            if s.soft {
                self.draw_glow_clipped(sx, sy, size * 4.5, col, alpha * 0.35, x_start_l, y_start_l);
            }
            self.draw_circle(sx, sy, size, col, alpha);
        }
    }

    pub fn draw_3d_planet(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        time: f32,
        accent: Color,
        speed_mult: f32,
    ) {
        self.draw_glow_clipped(cx, cy, radius * 1.6, accent, 0.12, 280.0, 38.0);

        let rot_y = time * 0.40 * speed_mult;
        let rot_x: f32 = 0.28;
        let (sy, cy_rot) = rot_y.sin_cos();
        let (sx, cx_rot) = rot_x.sin_cos();

        let project = |px: f32, py: f32, pz: f32| -> (f32, f32, f32) {
            let x1 = px * cy_rot + pz * sy;
            let z1 = -px * sy + pz * cy_rot;
            let y2 = py * cx_rot - z1 * sx;
            let z2 = py * sx + z1 * cx_rot;
            let persp = 3.2 / (3.2 - z2);
            (cx + x1 * radius * persp, cy + y2 * radius * persp, z2)
        };

        self.draw_orbit_ring(cx, cy, radius * 1.42, 0.36, -0.34, time * 0.60 * speed_mult, accent, true);
        self.draw_circle(cx, cy, radius * 0.92, Color::rgb(8, 9, 12), 0.78);

        let pts = self.sphere_pts.clone();
        let bright = Color::rgb(235, 240, 248);
        let dim = Color::rgb(85, 92, 108);
        for p in &pts {
            let (x2d, y2d, z) = project(p[0], p[1], p[2]);
            let depth = ((z + 1.0) * 0.5).clamp(0.0, 1.0);
            let col = dim.lerp(bright.lerp(accent, 0.25), depth);
            let alpha = 0.12 + depth * depth * 0.78;
            let r = 0.7 + depth * 1.1;
            self.draw_circle(x2d, y2d, r, col, alpha);
        }

        self.draw_orbit_ring(cx, cy, radius * 1.42, 0.36, -0.34, time * 0.60 * speed_mult, accent, false);
    }

    fn draw_orbit_ring(
        &mut self,
        cx: f32,
        cy: f32,
        r: f32,
        tilt_a: f32,
        tilt_b: f32,
        phase: f32,
        color: Color,
        back_half: bool,
    ) {
        let (sa, ca) = tilt_a.sin_cos();
        let (sb, cb) = tilt_b.sin_cos();

        let eval = |theta: f32| -> (f32, f32, f32) {
            let x0 = theta.cos();
            let z0 = theta.sin();
            let y1 = -z0 * sa;
            let z1 = z0 * ca;
            let x2 = x0 * cb - y1 * sb;
            let y2 = x0 * sb + y1 * cb;
            let persp = 3.2 / (3.2 - z1 * 0.8);
            (cx + x2 * r * persp, cy + y2 * r * persp, z1)
        };

        let segs = 36;
        let ring_col = Color::rgb(200, 206, 220).lerp(color, 0.35);
        for i in 0..segs {
            let t0 = (i as f32 / segs as f32) * TAU;
            let t1 = ((i + 1) as f32 / segs as f32) * TAU;
            let (x0, y0, z0) = eval(t0);
            let (x1, y1, z1) = eval(t1);
            let zm = (z0 + z1) * 0.5;
            if back_half && zm >= 0.0 {
                continue;
            }
            if !back_half && zm < 0.0 {
                continue;
            }
            let alpha = if back_half { 0.10 } else { 0.24 + zm * 0.24 };
            self.draw_line(x0, y0, x1, y1, 1.0, ring_col, alpha);
        }

        let (sx, sy, sz) = eval(phase);
        if (back_half && sz < 0.0) || (!back_half && sz >= 0.0) {
            let glow_a = if back_half { 0.2 } else { 0.85 };
            self.draw_circle(sx, sy, 4.0, color, glow_a * 0.25);
            self.draw_circle(sx, sy, 2.0, Color::rgb(255, 255, 255), glow_a);
        }
    }

    pub fn draw_pulse_icon(&mut self, cx: f32, cy: f32, color: Color) {
        self.draw_line(cx - 6.5, cy, cx - 3.5, cy, 1.4, color, 0.95);
        self.draw_line(cx - 3.5, cy, cx - 1.5, cy - 4.5, 1.4, color, 0.95);
        self.draw_line(cx - 1.5, cy - 4.5, cx + 1.5, cy + 4.5, 1.4, color, 0.95);
        self.draw_line(cx + 1.5, cy + 4.5, cx + 3.5, cy, 1.4, color, 0.95);
        self.draw_line(cx + 3.5, cy, cx + 6.5, cy, 1.4, color, 0.95);
    }

    pub fn draw_plus_icon(&mut self, cx: f32, cy: f32, color: Color) {
        self.draw_line(cx - 5.0, cy, cx + 5.0, cy, 1.5, color, 0.95);
        self.draw_line(cx, cy - 5.0, cx, cy + 5.0, 1.5, color, 0.95);
    }

    pub fn draw_folder_icon(&mut self, cx: f32, cy: f32, color: Color) {
        self.draw_rounded_rect(
            RectF::new(cx - 6.5, cy - 3.5, 13.0, 9.0),
            2.0,
            color,
            0.0,
            Some((color, 0.85)),
        );
        self.draw_line(cx - 6.0, cy - 4.5, cx - 1.0, cy - 4.5, 1.3, color, 0.85);
    }

    pub fn draw_bolt_icon(&mut self, cx: f32, cy: f32, color: Color) {
        self.draw_line(cx + 1.5, cy - 5.5, cx - 3.0, cy + 0.5, 1.5, color, 0.95);
        self.draw_line(cx - 3.0, cy + 0.5, cx + 2.5, cy + 0.5, 1.5, color, 0.95);
        self.draw_line(cx + 2.5, cy + 0.5, cx - 1.5, cy + 5.5, 1.5, color, 0.95);
    }

    pub fn draw_turbo_icon(&mut self, cx: f32, cy: f32, color: Color) {
        for offset in [-5.0, 0.0] {
            let x = cx + offset;
            self.draw_line(x, cy - 4.0, x + 4.0, cy, 1.55, color, 0.98);
            self.draw_line(x + 4.0, cy, x, cy + 4.0, 1.55, color, 0.98);
        }
    }

    pub fn draw_settings_icon(&mut self, cx: f32, cy: f32, color: Color) {
        for (dy, dx) in [(-5.0, -2.0), (0.0, 2.5), (5.0, -1.0)] {
            let y = cy + dy;
            let knob = cx + dx;
            self.draw_line(cx - 7.0, y, knob - 2.4, y, 1.25, color, 0.9);
            self.draw_line(knob + 2.4, y, cx + 7.0, y, 1.25, color, 0.9);
            self.draw_circle(knob, y, 1.65, color, 1.0);
        }
    }

    pub fn draw_refresh_icon(&mut self, cx: f32, cy: f32, angle: f32, color: Color) {
        let r = 6.0;
        let span = 2.12;
        for arc in 0..2 {
            let base = angle + arc as f32 * std::f32::consts::PI;
            let mid = base + span * 0.5;
            self.draw_arc_sdf(cx, cy, r, mid, span * 0.5, 1.4, color, 0.95);
            let tip_a = base + span;
            let tx = cx + tip_a.cos() * r;
            let ty = cy + tip_a.sin() * r;
            let tangent = tip_a + std::f32::consts::FRAC_PI_2;
            let arrow_len = 2.8;
            self.draw_line(
                tx,
                ty,
                tx - (tangent - 0.65).cos() * arrow_len,
                ty - (tangent - 0.65).sin() * arrow_len,
                1.4,
                color,
                0.95,
            );
            self.draw_line(
                tx,
                ty,
                tx - (tangent + 0.65).cos() * arrow_len,
                ty - (tangent + 0.65).sin() * arrow_len,
                1.4,
                color,
                0.95,
            );
        }
    }

    fn draw_arc_sdf(
        &mut self,
        cx_l: f32,
        cy_l: f32,
        r_l: f32,
        mid_angle: f32,
        half_span: f32,
        thickness_l: f32,
        color: Color,
        alpha: f32,
    ) {
        let cx = cx_l * self.scale;
        let cy = cy_l * self.scale;
        let r = r_l * self.scale;
        let half_t = (thickness_l * self.scale) * 0.5;
        let bound = r + half_t + 2.0;

        let x0 = ((cx - bound).floor() as i32).max(0);
        let x1 = ((cx + bound).ceil() as i32).min(self.width - 1);
        let y0 = ((cy - bound).floor() as i32).max(0);
        let y1 = ((cy + bound).ceil() as i32).min(self.height - 1);

        let (sin_m, cos_m) = (-mid_angle).sin_cos();
        let end_x = r * half_span.cos();
        let end_y = r * half_span.sin();
        let w = self.width;
        let buf = self.buf();

        for py in y0..=y1 {
            let dy = py as f32 - cy;
            let row = (py * w) as usize;
            for px in x0..=x1 {
                let dx = px as f32 - cx;
                let qx = dx * cos_m - dy * sin_m;
                let qy = (dx * sin_m + dy * cos_m).abs();
                let ang = qy.atan2(qx);
                let dist = if ang <= half_span {
                    ((qx * qx + qy * qy).sqrt() - r).abs() - half_t
                } else {
                    let ex = qx - end_x;
                    let ey = qy - end_y;
                    (ex * ex + ey * ey).sqrt() - half_t
                };
                if dist < 1.0 {
                    let cov = (0.55 - dist).clamp(0.0, 1.0) * alpha;
                    if cov > 0.002 {
                        let idx = row + px as usize;
                        buf[idx] = Self::blend_px(buf[idx], color, cov);
                    }
                }
            }
        }
    }

    pub fn draw_chevron(&mut self, cx: f32, cy: f32, up: bool, color: Color) {
        let dir = if up { -1.0 } else { 1.0 };
        self.draw_line(cx - 3.8, cy - 1.6 * dir, cx, cy + 2.0 * dir, 1.4, color, 0.9);
        self.draw_line(cx, cy + 2.0 * dir, cx + 3.8, cy - 1.6 * dir, 1.4, color, 0.9);
    }

    pub fn draw_minimize_icon(&mut self, cx: f32, cy: f32, color: Color) {
        self.draw_line(cx - 5.0, cy, cx + 5.0, cy, 1.3, color, 0.92);
    }

    pub fn draw_close_icon(&mut self, cx: f32, cy: f32, color: Color) {
        self.draw_line(cx - 4.0, cy - 4.0, cx + 4.0, cy + 4.0, 1.3, color, 0.92);
        self.draw_line(cx - 4.0, cy + 4.0, cx + 4.0, cy - 4.0, 1.3, color, 0.92);
    }

    pub fn draw_brand_icon(&mut self, cx_l: f32, cy_l: f32, accent: Color) {
        let cx = cx_l * self.scale;
        let cy = cy_l * self.scale;
        let s = self.scale;
        let bound = 10.5 * s;
        let x0 = ((cx - bound).floor() as i32).max(0);
        let x1 = ((cx + bound).ceil() as i32).min(self.width - 1);
        let y0 = ((cy - bound).floor() as i32).max(0);
        let y1 = ((cy + bound).ceil() as i32).min(self.height - 1);

        let planet_r = 4.1 * s;
        let sat_x = 5.0 * s;
        let sat_y = -3.4 * s;
        let sat_r = 1.7 * s;
        let (sin_r, cos_r) = (-0.55_f32).sin_cos();
        let ring_rx = 7.8 * s;
        let ring_ry = 2.7 * s;
        let ring_t = 0.6 * s;

        let planet_light = Color::rgb(245, 248, 255);
        let planet_dark = Color::rgb(138, 148, 170);
        let ring_col = Color::rgb(200, 210, 228);

        let w = self.width;
        let buf = self.buf();

        const SS: i32 = 4;
        const INV_SS2: f32 = 1.0 / 16.0;
        for py in y0..=y1 {
            let row = (py * w) as usize;
            for px in x0..=x1 {
                let mut acc_r = 0.0_f32;
                let mut acc_g = 0.0_f32;
                let mut acc_b = 0.0_f32;
                let mut acc_a = 0.0_f32;

                for sy in 0..SS {
                    let y = py as f32 + (sy as f32 + 0.5) / SS as f32 - 0.5 - cy;
                    for sx in 0..SS {
                        let x = px as f32 + (sx as f32 + 0.5) / SS as f32 - 0.5 - cx;

                        let d_planet = (x * x + y * y).sqrt();
                        let in_planet = d_planet <= planet_r;

                        let rx = x * cos_r - y * sin_r;
                        let ry = x * sin_r + y * cos_r;
                        let e_val = ((rx / ring_rx).powi(2) + (ry / ring_ry).powi(2)).sqrt();
                        let grad_len = ((2.0 * rx / (ring_rx * ring_rx)).powi(2)
                            + (2.0 * ry / (ring_ry * ring_ry)).powi(2))
                        .sqrt()
                        .max(1e-5);
                        let d_ring = ((e_val * e_val - 1.0) / grad_len).abs();
                        let front_ring = ry >= 0.0;
                        let in_ring = d_ring <= ring_t;

                        let d_sat = ((x - sat_x).powi(2) + (y - sat_y).powi(2)).sqrt();
                        let in_sat = d_sat <= sat_r;

                        let mut sr_c = 0.0_f32;
                        let mut sg_c = 0.0_f32;
                        let mut sb_c = 0.0_f32;
                        let mut sa_c = 0.0_f32;

                        if in_ring && !front_ring && !in_planet {
                            sr_c = ring_col.r as f32;
                            sg_c = ring_col.g as f32;
                            sb_c = ring_col.b as f32;
                            sa_c = 0.40;
                        } else if in_planet {
                            let light_t = (((-x - y) / (planet_r * 1.8)) + 0.5).clamp(0.0, 1.0);
                            let c = planet_dark.lerp(planet_light, light_t);
                            sr_c = c.r as f32;
                            sg_c = c.g as f32;
                            sb_c = c.b as f32;
                            sa_c = 0.96;
                        }

                        if in_ring && front_ring {
                            let ra = 0.70;
                            sr_c = sr_c * (1.0 - ra) + ring_col.r as f32 * ra;
                            sg_c = sg_c * (1.0 - ra) + ring_col.g as f32 * ra;
                            sb_c = sb_c * (1.0 - ra) + ring_col.b as f32 * ra;
                            sa_c = sa_c.max(ra);
                        }

                        if in_sat {
                            sr_c = accent.r as f32;
                            sg_c = accent.g as f32;
                            sb_c = accent.b as f32;
                            sa_c = 1.0;
                        }

                        if sa_c > 0.0 {
                            acc_r += sr_c * sa_c;
                            acc_g += sg_c * sa_c;
                            acc_b += sb_c * sa_c;
                            acc_a += sa_c;
                        }
                    }
                }

                if acc_a > 0.004 {
                    let a = (acc_a * INV_SS2).clamp(0.0, 1.0);
                    let col = Color::rgb(
                        (acc_r / acc_a).round() as u8,
                        (acc_g / acc_a).round() as u8,
                        (acc_b / acc_a).round() as u8,
                    );
                    let idx = row + px as usize;
                    buf[idx] = Self::blend_px(buf[idx], col, a);
                }
            }
        }
    }

    pub fn draw_text(&self, text: &str, rect: RectF, font: HFONT, color: Color, align: Align) {
        self.draw_text_opts(text, rect, font, color, align, true);
    }

    pub fn draw_text_plain(&self, text: &str, rect: RectF, font: HFONT, color: Color, align: Align) {
        self.draw_text_opts(text, rect, font, color, align, false);
    }

    fn draw_text_opts(
        &self,
        text: &str,
        rect: RectF,
        font: HFONT,
        color: Color,
        align: Align,
        ellipsis: bool,
    ) {
        if text.is_empty() {
            return;
        }
        let mut r = RECT {
            left: (rect.x * self.scale).round() as i32,
            top: (rect.y * self.scale).round() as i32,
            right: ((rect.x + rect.w) * self.scale).round() as i32,
            bottom: ((rect.y + rect.h) * self.scale).round() as i32,
        };
        let wide_txt: Vec<u16> = text.encode_utf16().collect();
        let align_flag = match align {
            Align::Left => DT_LEFT,
            Align::Center => DT_CENTER,
            Align::Right => DT_RIGHT,
        };
        let extra = if ellipsis { DT_END_ELLIPSIS } else { 0 };
        unsafe {
            let old = SelectObject(self.hdc, font as _);
            SetTextColor(self.hdc, color.to_colorref());
            DrawTextW(
                self.hdc,
                wide_txt.as_ptr(),
                wide_txt.len() as i32,
                &mut r,
                align_flag | DT_VCENTER | DT_SINGLELINE | extra | DT_NOPREFIX,
            );
            SelectObject(self.hdc, old);
        }
    }

    #[allow(dead_code)]
    pub fn make_text_sprite(&self, text: &str, w_l: f32, h_l: f32, pt: f32, weight: i32, face: &str, align: Align) -> TextSprite {
        let ss = 2.0_f32;
        let full_pw = ((w_l * self.scale * ss).ceil() as i32).max(2) as usize;
        let full_ph = ((h_l * self.scale * ss).ceil() as i32).max(2) as usize;

        let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = full_pw as i32;
        bmi.bmiHeader.biHeight = -(full_ph as i32);
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;

        let mut bits_ptr: *mut std::ffi::c_void = ptr::null_mut();
        let hdc = unsafe { CreateCompatibleDC(ptr::null_mut()) };
        let bmp = unsafe {
            CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, ptr::null_mut(), 0)
        };
        let old_bmp = unsafe { SelectObject(hdc, bmp as _) };

        let fh = -(pt * self.scale * ss).round() as i32;
        let wide_face: Vec<u16> = face.encode_utf16().chain(Some(0)).collect();
        let font = unsafe {
            CreateFontW(
                fh,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                (DEFAULT_PITCH | FF_SWISS) as u32,
                wide_face.as_ptr(),
            )
        };

        let mut full_alpha = vec![0u8; full_pw * full_ph];
        if !bits_ptr.is_null() {
            unsafe {
                let slice = std::slice::from_raw_parts_mut(bits_ptr as *mut u32, full_pw * full_ph);
                slice.fill(0);
                SetBkMode(hdc, TRANSPARENT as i32);
                SetTextColor(hdc, 0x00FF_FFFF);
                let old_font = SelectObject(hdc, font as _);
                let mut r = RECT {
                    left: 0,
                    top: 0,
                    right: full_pw as i32,
                    bottom: full_ph as i32,
                };
                let wide_txt: Vec<u16> = text.encode_utf16().collect();
                let align_flag = match align {
                    Align::Left => DT_LEFT,
                    Align::Center => DT_CENTER,
                    Align::Right => DT_RIGHT,
                };
                DrawTextW(
                    hdc,
                    wide_txt.as_ptr(),
                    wide_txt.len() as i32,
                    &mut r,
                    align_flag | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                SelectObject(hdc, old_font);
                for (i, &px) in slice.iter().enumerate() {
                    let cr = (px >> 16) & 0xFF;
                    let cg = (px >> 8) & 0xFF;
                    let cb = px & 0xFF;
                    full_alpha[i] = ((cr + cg * 2 + cb) >> 2) as u8;
                }
            }
        }

        unsafe {
            DeleteObject(font as _);
            SelectObject(hdc, old_bmp);
            DeleteObject(bmp as _);
            DeleteDC(hdc);
        }

        let mut min_x = full_pw;
        let mut min_y = full_ph;
        let mut max_x = 0usize;
        let mut max_y = 0usize;
        for y in 0..full_ph {
            let row = y * full_pw;
            for x in 0..full_pw {
                if full_alpha[row + x] > 0 {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
            }
        }

        if min_x > max_x || min_y > max_y {
            return TextSprite {
                w_l: 0.0,
                h_l: 0.0,
                offset_cx_l: 0.0,
                offset_cy_l: 0.0,
                pw: 0,
                ph: 0,
                alpha: Vec::new(),
            };
        }

        let pw = (max_x - min_x + 1).max(2);
        let ph = (max_y - min_y + 1).max(2);
        let mut alpha = Vec::with_capacity(pw * ph);
        for y in min_y..min_y + ph {
            let y_clamped = y.min(full_ph - 1);
            let row = y_clamped * full_pw;
            for x in min_x..min_x + pw {
                let x_clamped = x.min(full_pw - 1);
                alpha.push(full_alpha[row + x_clamped]);
            }
        }

        let px_to_l = 1.0 / (self.scale * ss);
        let tight_w_l = pw as f32 * px_to_l;
        let tight_h_l = ph as f32 * px_to_l;
        let tight_cx_l = (min_x as f32 + pw as f32 * 0.5) * px_to_l;
        let tight_cy_l = (min_y as f32 + ph as f32 * 0.5) * px_to_l;

        TextSprite {
            w_l: tight_w_l,
            h_l: tight_h_l,
            offset_cx_l: tight_cx_l - w_l * 0.5,
            offset_cy_l: tight_cy_l - h_l * 0.5,
            pw,
            ph,
            alpha,
        }
    }

    #[allow(dead_code)]
    pub fn draw_text_sprite(
        &mut self,
        sprite: &TextSprite,
        rect_cx_l: f32,
        rect_cy_l: f32,
        zoom: f32,
        color: Color,
        opacity: f32,
    ) {
        if opacity <= 0.005 || sprite.pw < 2 || sprite.ph < 2 {
            return;
        }
        let cx_l = rect_cx_l + sprite.offset_cx_l * zoom;
        let cy_l = rect_cy_l + sprite.offset_cy_l * zoom;
        let dst_w = sprite.w_l * self.scale * zoom;
        let dst_h = sprite.h_l * self.scale * zoom;
        let x_start = cx_l * self.scale - dst_w * 0.5;
        let y_start = cy_l * self.scale - dst_h * 0.5;

        let x0 = (x_start.floor() as i32).max(0);
        let x1 = ((x_start + dst_w).ceil() as i32).min(self.width - 1);
        let y0 = (y_start.floor() as i32).max(0);
        let y1 = ((y_start + dst_h).ceil() as i32).min(self.height - 1);

        let sw = sprite.pw as f32;
        let sh = sprite.ph as f32;
        let w = self.width;
        let buf = self.buf();

        for py in y0..=y1 {
            let v = (((py as f32 - y_start) / dst_h) * (sh - 1.0)).clamp(0.0, sh - 1.001);
            let iy0 = v.floor() as usize;
            let iy1 = (iy0 + 1).min(sprite.ph - 1);
            let fy = v - iy0 as f32;
            let row = (py * w) as usize;
            for px in x0..=x1 {
                let u = (((px as f32 - x_start) / dst_w) * (sw - 1.0)).clamp(0.0, sw - 1.001);
                let ix0 = u.floor() as usize;
                let ix1 = (ix0 + 1).min(sprite.pw - 1);
                let fx = u - ix0 as f32;

                let a00 = sprite.alpha[iy0 * sprite.pw + ix0] as f32;
                let a10 = sprite.alpha[iy0 * sprite.pw + ix1] as f32;
                let a01 = sprite.alpha[iy1 * sprite.pw + ix0] as f32;
                let a11 = sprite.alpha[iy1 * sprite.pw + ix1] as f32;

                let top = a00 + (a10 - a00) * fx;
                let bot = a01 + (a11 - a01) * fx;
                let cov = ((top + (bot - top) * fy) / 255.0) * opacity;
                if cov > 0.005 {
                    let idx = row + px as usize;
                    buf[idx] = Self::blend_px(buf[idx], color, cov);
                }
            }
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old_bitmap);
            DeleteObject(self.bitmap as _);
            DeleteDC(self.hdc);
        }
    }
}

fn bilerp_argb(p00: u32, p10: u32, p01: u32, p11: u32, fx: f32, fy: f32) -> Color {
    let ch = |shift: u32| -> u8 {
        let c00 = ((p00 >> shift) & 0xFF) as f32;
        let c10 = ((p10 >> shift) & 0xFF) as f32;
        let c01 = ((p01 >> shift) & 0xFF) as f32;
        let c11 = ((p11 >> shift) & 0xFF) as f32;
        let top = c00 + (c10 - c00) * fx;
        let bot = c01 + (c11 - c01) * fx;
        (top + (bot - top) * fy).round().clamp(0.0, 255.0) as u8
    };
    Color::rgb(ch(16), ch(8), ch(0))
}

fn build_flux_background(w: i32, h: i32, sidebar_px: i32, header_px: i32) -> Vec<u32> {
    let mut out = vec![0u32; (w * h) as usize];
    let c_header = Color::rgb(12, 12, 15).to_pixel();
    let c_sidebar = Color::rgb(14, 14, 17).to_pixel();
    let c_space = Color::rgb(6, 6, 8).to_pixel();
    let c_divider = Color::rgb(26, 26, 32).to_pixel();

    for y in 0..h {
        let row = (y * w) as usize;
        if y < header_px {
            let p = if y == header_px - 1 { c_divider } else { c_header };
            for x in 0..w {
                out[row + x as usize] = p;
            }
        } else {
            for x in 0..w {
                out[row + x as usize] = if x < sidebar_px {
                    c_sidebar
                } else if x == sidebar_px {
                    c_divider
                } else {
                    c_space
                };
            }
        }
    }
    out
}

fn build_fibonacci_sphere(count: usize) -> Vec<[f32; 3]> {
    let golden = std::f32::consts::PI * (3.0 - 5.0_f32.sqrt());
    (0..count)
        .map(|i| {
            let y = 1.0 - (i as f32 / (count - 1) as f32) * 2.0;
            let r = (1.0 - y * y).max(0.0).sqrt();
            let theta = golden * i as f32;
            [theta.cos() * r, y, theta.sin() * r]
        })
        .collect()
}
