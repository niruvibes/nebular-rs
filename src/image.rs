use std::{ops::Range, path::Path, sync::OnceLock};

use ab_glyph::{Font, FontArc, ScaleFont, point};
use font8x8::UnicodeFonts;
use image::{
    DynamicImage, ImageDecoder, ImageReader, Rgb, RgbImage,
    imageops::{self, FilterType},
};
use serde::{Deserialize, Serialize};

use crate::{Result, error::invalid};

pub const WIDTH: u32 = 384;
pub const HEIGHT: u32 = 184;
pub const ROW_BYTES: usize = 23;
pub const PLANE_LEN: usize = WIDTH as usize * ROW_BYTES;
pub const FRAME_LEN: usize = PLANE_LEN * 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "cli", derive(clap::ValueEnum))]
#[repr(u8)]
pub enum Color {
    White,
    Black,
    Red,
}

impl Color {
    pub const fn rgb(self) -> [u8; 3] {
        match self {
            Self::White => [255, 255, 255],
            Self::Black => [0, 0, 0],
            Self::Red => [220, 0, 0],
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "cli", derive(clap::ValueEnum))]
pub enum DitherMode {
    #[default]
    Threshold,
    #[cfg_attr(feature = "cli", value(name = "floyd-steinberg-bw"))]
    FloydSteinbergBw,
    #[cfg_attr(feature = "cli", value(name = "floyd-steinberg-bwr"))]
    FloydSteinbergBwr,
    #[cfg_attr(feature = "cli", value(name = "atkinson-bw"))]
    AtkinsonBw,
    #[cfg_attr(feature = "cli", value(name = "atkinson-bwr"))]
    AtkinsonBwr,
    #[cfg_attr(feature = "cli", value(name = "ordered-bayer4x4-bw"))]
    OrderedBayer4x4Bw,
    #[cfg_attr(feature = "cli", value(name = "ordered-bayer4x4-bwr"))]
    OrderedBayer4x4Bwr,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "cli", derive(clap::ValueEnum))]
pub enum FitMode {
    #[default]
    Contain,
    Cover,
    Stretch,
    Center,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "cli", derive(clap::ValueEnum))]
pub enum Rotation {
    #[default]
    #[cfg_attr(feature = "cli", value(name = "0"))]
    Deg0,
    #[cfg_attr(feature = "cli", value(name = "90"))]
    Deg90,
    #[cfg_attr(feature = "cli", value(name = "180"))]
    Deg180,
    #[cfg_attr(feature = "cli", value(name = "270"))]
    Deg270,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}
impl Rect {
    pub fn window(self) -> Result<Window> {
        let right = self.x.checked_add(self.width);
        let bottom = self.y.checked_add(self.height);
        match (right, bottom) {
            (Some(right), Some(bottom))
                if self.width > 0 && self.height > 0 && right <= WIDTH && bottom <= HEIGHT =>
            {
                Ok(Window {
                    a: self.y / 8,
                    b: (bottom - 1) / 8,
                    c: WIDTH - right,
                    d: WIDTH - 1 - self.x,
                })
            }
            _ => Err(invalid("rectangle must be nonempty and within 384x184")),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Window {
    a: u32,
    b: u32,
    c: u32,
    d: u32,
}
impl Window {
    pub fn new(a: u32, b: u32, c: u32, d: u32) -> Result<Self> {
        if a > b || b >= ROW_BYTES as u32 || c > d || d >= WIDTH {
            return Err(invalid(
                "panel window must be ordered and within bytes 0..22 and lines 0..383",
            ));
        }
        Ok(Self { a, b, c, d })
    }

    pub const fn args(self) -> [u32; 4] {
        [self.a, self.b, self.c, self.d]
    }
    pub const FULL: Self = Self {
        a: 0,
        b: 22,
        c: 0,
        d: 383,
    };
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Framebuffer {
    bytes: Box<[u8; FRAME_LEN]>,
}

impl Default for Framebuffer {
    fn default() -> Self {
        Self::filled(Color::White)
    }
}

impl Framebuffer {
    pub fn filled(color: Color) -> Self {
        let mut bytes = Box::new([0; FRAME_LEN]);
        match color {
            Color::White => {}
            Color::Black => bytes[..PLANE_LEN].fill(0xff),
            Color::Red => bytes[PLANE_LEN..].fill(0xff),
        }
        Self { bytes }
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        let bytes: [u8; FRAME_LEN] = bytes
            .try_into()
            .map_err(|_| invalid("frame must be exactly 17664 bytes"))?;
        Ok(Self {
            bytes: Box::new(bytes),
        })
    }

    pub fn from_canvas(canvas: &Canvas, dither: DitherMode) -> Result<Self> {
        if canvas.dimensions() != (WIDTH, HEIGHT) {
            return Err(invalid("full framebuffer canvas must be 384x184"));
        }
        let mut frame = Self::default();
        for (index, color) in quantize(&canvas.pixels, dither).into_iter().enumerate() {
            frame.set_pixel(index as u32 % WIDTH, index as u32 / WIDTH, color);
        }
        Ok(frame)
    }

    pub fn as_bytes(&self) -> &[u8; FRAME_LEN] {
        &self.bytes
    }

    pub fn get_pixel(&self, x: u32, y: u32) -> Option<Color> {
        let (offset, bit) = location(x, y)?;
        Some(if self.bytes[PLANE_LEN + offset] & bit != 0 {
            Color::Red
        } else if self.bytes[offset] & bit != 0 {
            Color::Black
        } else {
            Color::White
        })
    }

    pub fn set_pixel(&mut self, x: u32, y: u32, color: Color) {
        let Some((offset, bit)) = location(x, y) else {
            return;
        };
        self.bytes[offset] &= !bit;
        self.bytes[offset + PLANE_LEN] &= !bit;
        match color {
            Color::White => {}
            Color::Black => self.bytes[offset] |= bit,
            Color::Red => self.bytes[offset + PLANE_LEN] |= bit,
        }
    }

    pub fn to_rgb(&self) -> RgbImage {
        RgbImage::from_fn(WIDTH, HEIGHT, |x, y| {
            Rgb(self.get_pixel(x, y).unwrap().rgb())
        })
    }

    pub fn save_png(&self, path: impl AsRef<Path>) -> Result<()> {
        self.to_rgb()
            .save_with_format(path, image::ImageFormat::Png)?;
        Ok(())
    }

    pub fn red_in_window(&self, window: Window) -> bool {
        (window.c..=window.d).any(|line| {
            let base = PLANE_LEN + line as usize * ROW_BYTES;
            self.bytes[base + window.a as usize..=base + window.b as usize]
                .iter()
                .any(|&byte| byte != 0)
        })
    }

    pub fn patch_rect(&self, rect: Rect, tile: &Canvas, dither: DitherMode) -> Result<Patch> {
        let window = rect.window()?;
        if tile.dimensions() != (rect.width, rect.height) {
            return Err(invalid(
                "patch canvas dimensions must match the requested rectangle",
            ));
        }
        let mut frame = self.clone();
        for (index, color) in quantize(&tile.pixels, dither).into_iter().enumerate() {
            frame.set_pixel(
                rect.x + index as u32 % rect.width,
                rect.y + index as u32 / rect.width,
                color,
            );
        }
        let ranges = changed_ranges(self.as_bytes(), frame.as_bytes())?;
        Ok(Patch {
            bw_safe: !self.red_in_window(window) && !frame.red_in_window(window),
            frame,
            window,
            ranges,
        })
    }
}

fn location(x: u32, y: u32) -> Option<(usize, u8)> {
    if x >= WIDTH || y >= HEIGHT {
        return None;
    }
    Some((
        (WIDTH - 1 - x) as usize * ROW_BYTES + y as usize / 8,
        0x80 >> (y & 7),
    ))
}

#[derive(Debug, Clone)]
pub struct Patch {
    frame: Framebuffer,
    window: Window,
    ranges: Vec<Range<usize>>,
    bw_safe: bool,
}
impl Patch {
    pub fn frame(&self) -> &Framebuffer {
        &self.frame
    }
    pub fn window(&self) -> Window {
        self.window
    }
    pub fn ranges(&self) -> &[Range<usize>] {
        &self.ranges
    }
    pub fn validate_bw(&self) -> Result<()> {
        if !self.bw_safe {
            return Err(invalid(
                "B/W update overlaps red pixels in the byte-aligned window",
            ));
        }
        Ok(())
    }
}

pub fn changed_ranges(before: &[u8], after: &[u8]) -> Result<Vec<Range<usize>>> {
    if before.len() != after.len() {
        return Err(invalid("compared byte buffers must have equal lengths"));
    }
    let mut ranges = Vec::<Range<usize>>::new();
    for (index, (a, b)) in before.iter().zip(after).enumerate() {
        if a == b {
            continue;
        }
        match ranges.last_mut() {
            Some(range)
                if index - range.start < crate::sws::SWS_CHUNK && index + 1 - range.end <= 6 =>
            {
                range.end = index + 1
            }
            _ => ranges.push(index..index + 1),
        }
    }
    Ok(ranges)
}

#[derive(Clone)]
pub enum TextFont {
    Outline(FontArc),
    Bitmap,
}
impl Default for TextFont {
    fn default() -> Self {
        static FONT: OnceLock<TextFont> = OnceLock::new();
        FONT.get_or_init(|| {
            let fonts = std::env::var_os("WINDIR")
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| std::path::PathBuf::from("C:/Windows"))
                .join("Fonts");
            ["arialbd.ttf", "segoeuib.ttf", "arial.ttf", "segoeui.ttf"]
                .into_iter()
                .map(|file| fonts.join(file))
                .chain(
                    [
                        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
                        "/usr/share/fonts/dejavu/DejaVuSans-Bold.ttf",
                        "/usr/share/fonts/truetype/liberation2/LiberationSans-Bold.ttf",
                        "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
                        "/System/Library/Fonts/Supplemental/Arial Bold.ttf",
                        "/System/Library/Fonts/Supplemental/Arial.ttf",
                        "/Library/Fonts/Arial.ttf",
                    ]
                    .map(std::path::PathBuf::from),
                )
                .find_map(|file| Self::load(file).ok())
                .unwrap_or(Self::Bitmap)
        })
        .clone()
    }
}
impl TextFont {
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        FontArc::try_from_vec(std::fs::read(path)?)
            .map(Self::Outline)
            .map_err(|_| invalid(format!("invalid font {}", path.display())))
    }

    fn measure_line(&self, text: &str, size: f32) -> (f32, f32) {
        match self {
            Self::Bitmap => {
                let glyph_height = (size / 8.0).max(1.0).floor() * 8.0;
                (text.chars().count() as f32 * glyph_height, glyph_height)
            }
            Self::Outline(font) => {
                let scaled = font.as_scaled(size);
                let width = text
                    .chars()
                    .fold((None, 0.0), |(previous, x), ch| {
                        let id = font.glyph_id(ch);
                        (
                            Some(id),
                            x + previous.map_or(0.0, |prev| scaled.kern(prev, id))
                                + scaled.h_advance(id),
                        )
                    })
                    .1;
                (width, scaled.height() + scaled.line_gap())
            }
        }
    }
}

#[derive(Clone)]
pub struct Canvas {
    pixels: RgbImage,
}
impl Default for Canvas {
    fn default() -> Self {
        Self::new(WIDTH, HEIGHT)
    }
}

impl Canvas {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            pixels: RgbImage::from_pixel(width, height, Rgb(Color::White.rgb())),
        }
    }

    pub fn dimensions(&self) -> (u32, u32) {
        self.pixels.dimensions()
    }
    pub fn as_rgb(&self) -> &RgbImage {
        &self.pixels
    }

    pub fn load(
        path: impl AsRef<Path>,
        width: u32,
        height: u32,
        fit: FitMode,
        rotation: Rotation,
    ) -> Result<Self> {
        let mut decoder = ImageReader::open(path)?
            .with_guessed_format()?
            .into_decoder()?;
        let orientation = decoder.orientation()?;
        let mut source = DynamicImage::from_decoder(decoder)?;
        source.apply_orientation(orientation);
        Self::from_image(&source, width, height, fit, rotation)
    }

    pub fn from_image(
        image: &DynamicImage,
        width: u32,
        height: u32,
        fit: FitMode,
        rotation: Rotation,
    ) -> Result<Self> {
        let rgba = image.to_rgba8();
        if width == 0 || height == 0 || rgba.width() == 0 || rgba.height() == 0 {
            return Err(invalid("image and canvas dimensions must be nonzero"));
        }
        let rgb = RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
            let [r, g, b, alpha] = rgba.get_pixel(x, y).0;
            Rgb([r, g, b].map(|value| blend(255, value, alpha)))
        });
        let rgb = match rotation {
            Rotation::Deg0 => rgb,
            Rotation::Deg90 => imageops::rotate90(&rgb),
            Rotation::Deg180 => imageops::rotate180(&rgb),
            Rotation::Deg270 => imageops::rotate270(&rgb),
        };
        let (source_w, source_h) = rgb.dimensions();
        let source = match fit {
            FitMode::Stretch => imageops::resize(&rgb, width, height, FilterType::Lanczos3),
            FitMode::Center => rgb,
            FitMode::Cover => {
                let crop_w = (u64::from(source_h) * u64::from(width))
                    .div_ceil(u64::from(height))
                    .min(u64::from(source_w)) as u32;
                let crop_h = (u64::from(source_w) * u64::from(height))
                    .div_ceil(u64::from(width))
                    .min(u64::from(source_h)) as u32;
                // Round both crop edges outward to preserve the center for tiny images.
                let x = (source_w - crop_w) / 2;
                let y = (source_h - crop_h) / 2;
                let cropped = imageops::crop_imm(&rgb, x, y, source_w - 2 * x, source_h - 2 * y);
                imageops::resize(&cropped.to_image(), width, height, FilterType::Lanczos3)
            }
            FitMode::Contain => {
                let sx = width as f64 / source_w as f64;
                let sy = height as f64 / source_h as f64;
                let scale = sx.min(sy);
                let scaled = |size| (f64::from(size) * scale).round().max(1.0) as u32;
                imageops::resize(
                    &rgb,
                    scaled(source_w),
                    scaled(source_h),
                    FilterType::Lanczos3,
                )
            }
        };
        let mut canvas = Self::new(width, height);
        let offset_x = (i64::from(width) - i64::from(source.width())).div_euclid(2);
        let offset_y = (i64::from(height) - i64::from(source.height())).div_euclid(2);
        imageops::overlay(&mut canvas.pixels, &source, offset_x, offset_y);
        Ok(canvas)
    }

    pub fn clear(&mut self, color: Color) {
        self.pixels
            .pixels_mut()
            .for_each(|pixel| *pixel = Rgb(color.rgb()));
    }

    pub fn set_pixel(&mut self, x: i32, y: i32, color: Color) {
        self.blend_pixel(x, y, color, 255);
    }

    fn blend_pixel(&mut self, x: i32, y: i32, color: Color, alpha: u8) {
        if let Some(value) = self.pixels.get_pixel_mut_checked(x as u32, y as u32) {
            for (channel, source) in value.0.iter_mut().zip(color.rgb()) {
                *channel = blend(*channel, source, alpha);
            }
        }
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, width: u32, height: u32, color: Color) {
        let (w, h) = self.dimensions();
        let right = (i64::from(x) + i64::from(width)).clamp(0, i64::from(w)) as i32;
        let bottom = (i64::from(y) + i64::from(height)).clamp(0, i64::from(h)) as i32;
        for row in y.max(0)..bottom {
            for column in x.max(0)..right {
                self.set_pixel(column, row, color);
            }
        }
    }

    pub fn draw_rect(&mut self, x: i32, y: i32, width: u32, height: u32, color: Color) {
        if width == 0 || height == 0 {
            return;
        }
        let right = (i64::from(x) + i64::from(width) - 1).min(i64::from(i32::MAX)) as i32;
        let bottom = (i64::from(y) + i64::from(height) - 1).min(i64::from(i32::MAX)) as i32;
        self.fill_rect(x, y, width, 1, color);
        self.fill_rect(x, bottom, width, 1, color);
        self.fill_rect(x, y, 1, height, color);
        self.fill_rect(right, y, 1, height, color);
    }

    pub fn draw_line(&mut self, x: i32, y: i32, end_x: i32, end_y: i32, color: Color) {
        let Some([mut x, mut y, end_x, end_y]) = clip_line([x, y, end_x, end_y], self.dimensions())
        else {
            return;
        };
        let dx = (end_x - x).abs();
        let dy = -(end_y - y).abs();
        let sx = if x < end_x { 1 } else { -1 };
        let sy = if y < end_y { 1 } else { -1 };
        let mut error = dx + dy;
        loop {
            self.set_pixel(x, y, color);
            if x == end_x && y == end_y {
                break;
            }
            let twice = 2 * error;
            if twice >= dy {
                error += dy;
                x += sx;
            }
            if twice <= dx {
                error += dx;
                y += sy;
            }
        }
    }

    pub fn draw_circle(&mut self, cx: i32, cy: i32, radius: u32, color: Color) {
        let radius = i64::from(radius);
        let radius_sq = (radius as f64).powi(2);
        let (w, h) = self.dimensions();
        // Scan both axes so shallow arcs stay connected even on a clipped circle.
        for x in 0..w as i32 {
            let dx = i64::from(x) - i64::from(cx);
            if dx.abs() > radius {
                continue;
            }
            let dy = (radius_sq - (dx as f64).powi(2)).sqrt().round() as i64;
            for y in [i64::from(cy) - dy, i64::from(cy) + dy] {
                if (0..i64::from(h)).contains(&y) {
                    self.set_pixel(x, y as i32, color);
                }
            }
        }
        for y in 0..h as i32 {
            let dy = i64::from(y) - i64::from(cy);
            if dy.abs() > radius {
                continue;
            }
            let dx = (radius_sq - (dy as f64).powi(2)).sqrt().round() as i64;
            for x in [i64::from(cx) - dx, i64::from(cx) + dx] {
                if (0..i64::from(w)).contains(&x) {
                    self.set_pixel(x as i32, y, color);
                }
            }
        }
    }

    pub fn draw_text(
        &mut self,
        x: i32,
        y: i32,
        text: &str,
        size: f32,
        color: Color,
        font: &TextFont,
    ) {
        if !size.is_finite() || size <= 0.0 {
            return;
        }
        let size = size.min(4.0 * self.pixels.height().max(8) as f32);
        let mut top = y as f32;
        for line in text.lines() {
            match font {
                TextFont::Outline(font) => {
                    let scaled = font.as_scaled(size);
                    let mut cursor = x as f32;
                    let mut previous = None;
                    for ch in line.chars() {
                        let id = font.glyph_id(ch);
                        if let Some(prev) = previous {
                            cursor += scaled.kern(prev, id);
                        }
                        let glyph =
                            id.with_scale_and_position(size, point(cursor, top + scaled.ascent()));
                        if let Some(outline) = font.outline_glyph(glyph) {
                            let bounds = outline.px_bounds();
                            outline.draw(|gx, gy, coverage| {
                                self.blend_pixel(
                                    (bounds.min.x as i32).saturating_add(gx as i32),
                                    (bounds.min.y as i32).saturating_add(gy as i32),
                                    color,
                                    (255.0 * coverage) as u8,
                                );
                            });
                        }
                        cursor += scaled.h_advance(id);
                        previous = Some(id);
                    }
                    top += scaled.height() + scaled.line_gap();
                }
                TextFont::Bitmap => {
                    let scale = (size / 8.0).floor().max(1.0) as u32;
                    let mut cursor = x;
                    for ch in line.chars() {
                        let glyph = font8x8::BASIC_FONTS
                            .get(ch)
                            .or_else(|| font8x8::BASIC_FONTS.get('?'))
                            .unwrap();
                        for (row, bits) in glyph.into_iter().enumerate() {
                            for col in 0..8_u32 {
                                if bits & (1 << col) != 0 {
                                    self.fill_rect(
                                        cursor.saturating_add((col * scale) as i32),
                                        (top as i32).saturating_add((row as u32 * scale) as i32),
                                        scale,
                                        scale,
                                        color,
                                    );
                                }
                            }
                        }
                        cursor = cursor.saturating_add((8 * scale) as i32);
                    }
                    top += (8 * scale) as f32;
                }
            }
        }
    }

    pub fn centered_text(&mut self, text: &str, color: Color, font: &TextFont) {
        let (w, h) = self.dimensions();
        if w == 0 || h == 0 || text.is_empty() {
            return;
        }
        let lines: Vec<_> = text.lines().collect();
        if lines.is_empty() {
            return;
        }
        let mut size = h.min(56) as f32;
        let line_size = |size| {
            lines
                .iter()
                .map(|line| font.measure_line(line, size))
                .fold((0.0_f32, 0.0_f32), |(width, height), (w, h)| {
                    (width.max(w), height.max(h))
                })
        };
        while size > 1.0 {
            let (width, height) = line_size(size);
            let padding = if w >= 12 { 4 } else { 0 };
            if width <= (w - padding) as f32 && height * lines.len() as f32 <= h as f32 {
                break;
            }
            size -= 1.0;
        }
        let (_, line_height) = line_size(size);
        let mut top = (h as f32 - line_height * lines.len() as f32) / 2.0;
        for line in lines {
            let (width, _) = font.measure_line(line, size);
            self.draw_text(
                ((w as f32 - width) / 2.0).round() as i32,
                top.round() as i32,
                line,
                size,
                color,
                font,
            );
            top += line_height;
        }
    }

    pub fn test_card(text: &str) -> Self {
        Self::test_card_with_font(text, &TextFont::default())
    }

    pub fn test_card_with_font(text: &str, font: &TextFont) -> Self {
        let mut canvas = Self::default();
        for inset in 0..3 {
            canvas.draw_rect(
                inset,
                inset,
                WIDTH - 2 * inset as u32,
                HEIGHT - 2 * inset as u32,
                Color::Black,
            );
        }
        let mut title = Self::new(354, 64);
        title.centered_text(text, Color::Black, font);
        imageops::overlay(&mut canvas.pixels, &title.pixels, 15, 13);
        canvas.draw_text(
            15,
            80,
            "NEBULAR 350R-N / 384 x 184",
            20.0,
            Color::Black,
            font,
        );
        canvas.fill_rect(15, 119, 161, 49, Color::Black);
        canvas.fill_rect(191, 119, 178, 49, Color::Red);
        canvas.draw_text(22, 132, "BLACK", 20.0, Color::White, font);
        canvas.draw_text(200, 132, "RED", 20.0, Color::White, font);
        canvas
    }
}

fn clip_line([x, y, end_x, end_y]: [i32; 4], (w, h): (u32, u32)) -> Option<[i32; 4]> {
    if w == 0 || h == 0 {
        return None;
    }
    let (x, y, ex, ey) = (
        f64::from(x),
        f64::from(y),
        f64::from(end_x),
        f64::from(end_y),
    );
    let (dx, dy) = (ex - x, ey - y);
    let (mut start, mut end) = (0.0_f64, 1.0_f64);
    for (p, q) in [
        (-dx, x),
        (dx, f64::from(w - 1) - x),
        (-dy, y),
        (dy, f64::from(h - 1) - y),
    ] {
        if p < 0.0 {
            start = start.max(q / p);
        } else if p > 0.0 {
            end = end.min(q / p);
        } else if q < 0.0 {
            return None;
        }
        if start > end {
            return None;
        }
    }
    Some([x + dx * start, y + dy * start, x + dx * end, y + dy * end].map(|v| v.round() as i32))
}

fn blend(background: u8, source: u8, alpha: u8) -> u8 {
    let alpha = u32::from(alpha);
    ((u32::from(source) * alpha + u32::from(background) * (255 - alpha) + 127) / 255) as u8
}

fn luminance([r, g, b]: [f32; 3]) -> f32 {
    0.299 * r + 0.587 * g + 0.114 * b
}

fn threshold([r, g, b]: [u8; 3]) -> Color {
    let [r, g, b] = [r, g, b].map(u32::from);
    if r > 100 && 100 * r > 145 * g && 100 * r > 145 * b {
        Color::Red
    } else if 299 * r + 587 * g + 114 * b < 128_000 {
        Color::Black
    } else {
        Color::White
    }
}

fn palette(pixel: [f32; 3], red_candidate: bool) -> Color {
    let bw = if luminance(pixel) < 127.5 {
        Color::Black
    } else {
        Color::White
    };
    let distance = |color: Color| {
        pixel
            .into_iter()
            .zip(color.rgb())
            .map(|(v, reference)| (v - f32::from(reference)).powi(2))
            .sum::<f32>()
    };
    if red_candidate && distance(Color::Red) < distance(bw) {
        Color::Red
    } else {
        bw
    }
}

fn quantize(image: &RgbImage, mode: DitherMode) -> Vec<Color> {
    use DitherMode::*;
    const BAYER: [[u8; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];
    const FLOYD: &[(i32, i32, f32)] = &[
        (1, 0, 7.0 / 16.0),
        (-1, 1, 3.0 / 16.0),
        (0, 1, 5.0 / 16.0),
        (1, 1, 1.0 / 16.0),
    ];
    const ATKINSON: &[(i32, i32, f32)] = &[
        (1, 0, 0.125),
        (2, 0, 0.125),
        (-1, 1, 0.125),
        (0, 1, 0.125),
        (1, 1, 0.125),
        (0, 2, 0.125),
    ];
    if mode == Threshold {
        return image.pixels().map(|p| threshold(p.0)).collect();
    }
    let bwr = matches!(mode, FloydSteinbergBwr | AtkinsonBwr | OrderedBayer4x4Bwr);
    let kernel = match mode {
        FloydSteinbergBw | FloydSteinbergBwr => FLOYD,
        AtkinsonBw | AtkinsonBwr => ATKINSON,
        _ => &[],
    };
    let (width, height) = (image.width() as i32, image.height() as i32);
    let mut working: Vec<_> = image
        .pixels()
        .map(|p| {
            let rgb = p.0.map(f32::from);
            if bwr { rgb } else { [luminance(rgb); 3] }
        })
        .collect();
    let mut output = Vec::with_capacity(working.len());
    for y in 0..height {
        for x in 0..width {
            let index = (y * width + x) as usize;
            let [r, g, b] = image.get_pixel(x as u32, y as u32).0;
            let red_candidate = bwr && r.saturating_sub(g.max(b)) >= 16;
            let mut pixel = working[index].map(|value| value.clamp(0.0, 255.0));
            if kernel.is_empty() {
                let shift = (f32::from(BAYER[y as usize & 3][x as usize & 3]) - 7.5) * 16.0;
                pixel = pixel.map(|value| (value + shift).clamp(0.0, 255.0));
            }
            let color = palette(pixel, red_candidate);
            output.push(color);
            let reference = color.rgb().map(f32::from);
            for &(dx, dy, weight) in kernel {
                let (nx, ny) = (x + dx, y + dy);
                if !(0..width).contains(&nx) || !(0..height).contains(&ny) {
                    continue;
                }
                let neighbour = &mut working[(ny * width + nx) as usize];
                for ch in 0..3 {
                    neighbour[ch] += (pixel[ch] - reference[ch]) * weight;
                }
            }
        }
    }
    output
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrameMirror {
    pub port: String,
    pub token: u32,
    pub partial_count: u16,
    pub frame_hex: String,
}

impl FrameMirror {
    pub fn new(port: String, token: u32, partial_count: u16, frame: &Framebuffer) -> Self {
        Self {
            port,
            token,
            partial_count,
            frame_hex: hex::encode(frame.as_bytes()),
        }
    }

    pub fn frame(&self) -> Result<Framebuffer> {
        let data = hex::decode(&self.frame_hex)
            .map_err(|_| invalid("framebuffer cache contains invalid hex"))?;
        Framebuffer::from_bytes(&data)
    }
}
