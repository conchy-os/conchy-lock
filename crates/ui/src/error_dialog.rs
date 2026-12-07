//! Pure-CPU Wayland/PNG error dialog renderer for reporting GPU/Vulkan startup failures.

use std::path::Path;

use anyhow::{bail, Result};
use cosmic_text::{
    Attrs, Buffer, Color as CtColor, Family, FontSystem, Metrics, Shaping, SwashCache, Weight, Wrap,
};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};

use crate::theme::{Palette, Rgb};

/// Renders a standalone error dialog into an RGBA [`Pixmap`].
pub fn render_error_pixmap(
    width: u32,
    height: u32,
    scale: u32,
    title: &str,
    message: &str,
    pal: &Palette,
) -> Result<Pixmap> {
    if width == 0 || height == 0 || scale == 0 {
        bail!("invalid dialog size {width}x{height}@{scale}");
    }
    let mut pix = Pixmap::new(width, height)
        .ok_or_else(|| anyhow::anyhow!("failed to allocate {width}x{height} pixmap"))?;

    let s = scale as f32;
    pix.fill(Color::from_rgba8(pal.base.0, pal.base.1, pal.base.2, 255));

    let pad = 28.0 * s;
    let card_x = pad;
    let card_y = pad;
    let card_w = (width as f32 - pad * 2.0).max(120.0);
    let card_h = (height as f32 - pad * 2.0).max(120.0);

    fill_rounded_rect(
        &mut pix,
        card_x,
        card_y,
        card_w,
        card_h,
        16.0 * s,
        pal.surface,
    );
    stroke_rounded_rect(
        &mut pix,
        card_x,
        card_y,
        card_w,
        card_h,
        16.0 * s,
        1.5 * s,
        pal.danger,
    );

    // Top danger indicator bar inside card.
    fill_rounded_rect(
        &mut pix,
        card_x + 20.0 * s,
        card_y + 18.0 * s,
        44.0 * s,
        5.0 * s,
        2.5 * s,
        pal.danger,
    );

    let mut fs = FontSystem::new();
    let mut swash = SwashCache::new();
    let text_w = (card_w - 48.0 * s).max(80.0);

    draw_wrapped_text(
        &mut pix,
        &mut fs,
        &mut swash,
        title,
        card_x + 24.0 * s,
        card_y + 34.0 * s,
        text_w,
        20.0 * s,
        700,
        pal.text,
    );

    draw_wrapped_text(
        &mut pix,
        &mut fs,
        &mut swash,
        message,
        card_x + 24.0 * s,
        card_y + 76.0 * s,
        text_w,
        14.0 * s,
        400,
        pal.subtext,
    );

    draw_wrapped_text(
        &mut pix,
        &mut fs,
        &mut swash,
        "Press Enter or Escape to close",
        card_x + 24.0 * s,
        card_y + card_h - 36.0 * s,
        text_w,
        12.0 * s,
        500,
        pal.warn,
    );

    Ok(pix)
}

/// Renders the error dialog directly into an `wl_shm` XRGB8888 buffer.
pub fn render_error_xrgb(
    buf: &mut [u8],
    width: u32,
    height: u32,
    scale: u32,
    title: &str,
    message: &str,
    pal: &Palette,
) -> Result<()> {
    let pix = render_error_pixmap(width, height, scale, title, message, pal)?;
    let src = pix.data();
    let pixels = (width as usize).saturating_mul(height as usize);
    if buf.len() < pixels * 4 {
        bail!("shm buffer too small");
    }
    for (dst_px, rgba) in buf[..pixels * 4]
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(src.as_chunks::<4>().0.iter())
    {
        dst_px[0] = rgba[2];
        dst_px[1] = rgba[1];
        dst_px[2] = rgba[0];
        dst_px[3] = 0xff;
    }
    Ok(())
}

/// Renders an error dialog preview PNG to `out` without a display server.
pub fn render_error_png(
    out: &Path,
    width: u32,
    height: u32,
    scale: u32,
    title: &str,
    message: &str,
) -> Result<()> {
    let pal = Palette::load();
    let pix = render_error_pixmap(width, height, scale, title, message, &pal)?;
    pix.save_png(out)?;
    Ok(())
}

fn fill_rounded_rect(pix: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, c: Rgb) {
    if let Some(path) = rounded_rect_path(x, y, w, h, r) {
        let mut paint = Paint::default();
        paint.set_color_rgba8(c.0, c.1, c.2, 255);
        paint.anti_alias = true;
        pix.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_rounded_rect(
    pix: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    stroke_w: f32,
    c: Rgb,
) {
    if let Some(path) = rounded_rect_path(x, y, w, h, r) {
        let mut paint = Paint::default();
        paint.set_color_rgba8(c.0, c.1, c.2, 200);
        paint.anti_alias = true;
        let stroke = Stroke {
            width: stroke_w,
            ..Default::default()
        };
        pix.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    let r = r.min(w / 2.0).min(h / 2.0);
    let k = r * 0.552_284_8;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

#[allow(clippy::too_many_arguments)]
fn draw_wrapped_text(
    pix: &mut Pixmap,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    text: &str,
    dx: f32,
    dy: f32,
    max_w: f32,
    px: f32,
    weight: u16,
    color: Rgb,
) {
    let mut buf = Buffer::new(fs, Metrics::new(px, (px * 1.38).ceil()));
    buf.set_wrap(fs, Wrap::WordOrGlyph);
    buf.set_size(fs, Some(max_w), None);
    let attrs = Attrs::new()
        .family(Family::SansSerif)
        .weight(Weight(weight));
    buf.set_text(fs, text, &attrs, Shaping::Advanced);
    buf.shape_until_scroll(fs, false);

    let pw = pix.width() as i32;
    let ph = pix.height() as i32;
    let dst = pix.data_mut();
    let ox = dx.round() as i32;
    let oy = dy.round() as i32;

    buf.draw(
        fs,
        swash,
        CtColor::rgb(color.0, color.1, color.2),
        |x, y, _, _, c| {
            let tx = ox + x;
            let ty = oy + y;
            let a = c.a();
            if a == 0 || tx < 0 || ty < 0 || tx >= pw || ty >= ph {
                return;
            }
            let idx = ((ty * pw + tx) * 4) as usize;
            let alpha = a as u32;
            let inv = 255 - alpha;
            dst[idx] = ((c.r() as u32 * alpha + dst[idx] as u32 * inv) / 255) as u8;
            dst[idx + 1] = ((c.g() as u32 * alpha + dst[idx + 1] as u32 * inv) / 255) as u8;
            dst[idx + 2] = ((c.b() as u32 * alpha + dst[idx + 2] as u32 * inv) / 255) as u8;
            dst[idx + 3] = 255;
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_error_dialog_png() {
        let dir = std::env::temp_dir().join(format!(
            "conchy-lock-err-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("err.png");
        render_error_png(
            &out,
            640,
            360,
            1,
            "Graphics Initialization Failed",
            "Vulkan adapter not found. Install mesa-vulkan-lavapipe for software rendering.",
        )
        .unwrap();
        let bytes = std::fs::read(&out).unwrap();
        assert!(bytes.starts_with(b"\x89PNG"));
        assert!(bytes.len() > 1000);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
