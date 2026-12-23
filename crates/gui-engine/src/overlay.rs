use crate::{GuiError, UiElement};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use image::{ImageFormat, Rgb, RgbImage, imageops::FilterType};
use std::io::Cursor;

/// Minimal 3x5 bitmap glyphs for rendering crisp Set-of-Mark element IDs without font dependencies.
fn digit_glyph(ch: char) -> [u8; 5] {
    match ch {
        '0' => [0b111, 0b101, 0b101, 0b101, 0b111],
        '1' => [0b010, 0b110, 0b010, 0b010, 0b111],
        '2' => [0b111, 0b001, 0b111, 0b100, 0b111],
        '3' => [0b111, 0b001, 0b111, 0b001, 0b111],
        '4' => [0b101, 0b101, 0b111, 0b001, 0b001],
        '5' => [0b111, 0b100, 0b111, 0b001, 0b111],
        '6' => [0b111, 0b100, 0b111, 0b101, 0b111],
        '7' => [0b111, 0b001, 0b001, 0b001, 0b001],
        '8' => [0b111, 0b101, 0b111, 0b101, 0b111],
        '9' => [0b111, 0b101, 0b111, 0b001, 0b111],
        _ => [0b000, 0b000, 0b000, 0b000, 0b000],
    }
}

fn fill_rect(img: &mut RgbImage, x0: u32, y0: u32, w: u32, h: u32, color: Rgb<u8>) {
    let (iw, ih) = img.dimensions();
    let x1 = x0.saturating_add(w).min(iw);
    let y1 = y0.saturating_add(h).min(ih);
    for y in y0.min(ih)..y1 {
        for x in x0.min(iw)..x1 {
            img.put_pixel(x, y, color);
        }
    }
}

fn stroke_rect(
    img: &mut RgbImage,
    x0: u32,
    y0: u32,
    w: u32,
    h: u32,
    thickness: u32,
    color: Rgb<u8>,
) {
    fill_rect(img, x0, y0, w, thickness, color);
    fill_rect(
        img,
        x0,
        y0.saturating_add(h).saturating_sub(thickness),
        w,
        thickness,
        color,
    );
    fill_rect(img, x0, y0, thickness, h, color);
    fill_rect(
        img,
        x0.saturating_add(w).saturating_sub(thickness),
        y0,
        thickness,
        h,
        color,
    );
}

fn draw_id_badge(img: &mut RgbImage, x: u32, y: u32, id: u32, bg: Rgb<u8>, fg: Rgb<u8>) {
    let label = id.to_string();
    let scale = 2u32;
    let char_w = 3 * scale;
    let gap = scale;
    let pad = 3u32;
    let total_w = (label.len() as u32) * (char_w + gap) - gap + pad * 2;
    let total_h = 5 * scale + pad * 2;

    fill_rect(img, x, y, total_w, total_h, bg);
    let mut cursor_x = x + pad;
    let cursor_y = y + pad;
    for ch in label.chars() {
        let rows = digit_glyph(ch);
        for (ry, bits) in rows.iter().enumerate() {
            for rx in 0..3 {
                if (bits >> (2 - rx)) & 1 == 1 {
                    fill_rect(
                        img,
                        cursor_x + (rx as u32) * scale,
                        cursor_y + (ry as u32) * scale,
                        scale,
                        scale,
                        fg,
                    );
                }
            }
        }
        cursor_x += char_w + gap;
    }
}

/// Draw high-contrast Set-of-Mark bounding boxes and numeric ID badges onto `img`.
pub fn draw_set_of_mark_overlay(img: &mut RgbImage, elements: &[UiElement]) {
    let (iw, ih) = img.dimensions();
    let palette = [
        Rgb([239, 68, 68]),  // red
        Rgb([59, 130, 246]), // blue
        Rgb([16, 185, 129]), // emerald
        Rgb([245, 158, 11]), // amber
        Rgb([168, 85, 247]), // violet
    ];
    let white = Rgb([255, 255, 255]);

    for (idx, elem) in elements.iter().enumerate() {
        if !elem.rect.is_valid() {
            continue;
        }
        let color = palette[idx % palette.len()];
        let x0 = (elem.rect.x * iw as f32).round().max(0.0) as u32;
        let y0 = (elem.rect.y * ih as f32).round().max(0.0) as u32;
        let w = (elem.rect.width * iw as f32).round().max(2.0) as u32;
        let h = (elem.rect.height * ih as f32).round().max(2.0) as u32;

        stroke_rect(img, x0, y0, w, h, 2, color);
        draw_id_badge(img, x0, y0, elem.id, color, white);
    }
}

/// Downscale a decoded image to at most `max_width` pixels, optionally draw Set-of-Mark overlays,
/// and return encoded PNG bytes.
pub fn downscale_and_encode_image(
    mut img: image::DynamicImage,
    max_width: Option<u32>,
    elements: Option<&[UiElement]>,
) -> Result<(u32, u32, Vec<u8>), GuiError> {
    if let Some(max_w) = max_width
        && max_w > 0
        && img.width() > max_w
    {
        let ratio = max_w as f32 / img.width() as f32;
        let new_h = ((img.height() as f32) * ratio).round().max(1.0) as u32;
        img = img.resize_exact(max_w, new_h, FilterType::Triangle);
    }

    let mut rgb = img.to_rgb8();
    if let Some(elems) = elements
        && !elems.is_empty()
    {
        draw_set_of_mark_overlay(&mut rgb, elems);
    }

    let (w, h) = rgb.dimensions();
    let mut out = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(rgb)
        .write_to(&mut out, ImageFormat::Png)
        .map_err(|err| GuiError::ActionFailed(format!("encode PNG: {err}")))?;
    Ok((w, h, out.into_inner()))
}

/// Downscale a PNG/JPEG image to at most `max_width` pixels and return encoded PNG bytes.
pub fn downscale_and_encode_png(
    raw_bytes: &[u8],
    max_width: Option<u32>,
    elements: Option<&[UiElement]>,
) -> Result<(u32, u32, Vec<u8>), GuiError> {
    let img = image::load_from_memory(raw_bytes)
        .map_err(|err| GuiError::ActionFailed(format!("decode screenshot: {err}")))?;
    downscale_and_encode_image(img, max_width, elements)
}

/// Base64-encode PNG bytes for transport inside `ScreenObservation`.
pub fn encode_base64_png(png_bytes: &[u8]) -> String {
    STANDARD.encode(png_bytes)
}
