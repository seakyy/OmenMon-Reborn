use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use anyhow::{Context, Result};

/// Default square RGBA icon resolution for Windows system tray badges.
pub const DEFAULT_ICON_SIZE: u32 = 32;

const IOMON_FONT_BYTES: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../Resources/IoMon.ttf"
));
const ICON_TRAY_ICO_BYTES: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../Resources/IconTray.ico"
));
const ICON_TRAY_OUTLINE_ICO_BYTES: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../Resources/IconTrayOutline.ico"
));

/// Raw 32-bit RGBA bitmap buffer suitable for `tray_icon::Icon::from_rgba` and headless tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaIconData {
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

impl RgbaIconData {
    /// Returns the number of pixels with non-zero alpha.
    pub fn non_transparent_pixels(&self) -> usize {
        self.rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[3] > 0)
            .count()
    }
}

/// Converts Celsius to rounded Fahrenheit.
pub fn celsius_to_fahrenheit(temp_c: u8) -> u16 {
    ((temp_c as f32) * 9.0 / 5.0 + 32.0).round().max(0.0) as u16
}

/// Formats the short 2-3 character temperature string displayed in the tray badge.
pub fn format_badge_text(temp_c: u8, use_fahrenheit: bool) -> String {
    if temp_c == 0 {
        "--".to_string()
    } else if use_fahrenheit {
        format!("{}", celsius_to_fahrenheit(temp_c))
    } else {
        format!("{}", temp_c)
    }
}

/// Selects the thermal accent color `[R, G, B]` for the given Celsius reading.
pub const fn thermal_color(temp_c: u8) -> [u8; 3] {
    if temp_c == 0 {
        [156, 163, 175] // Neutral slate gray when unobserved
    } else if temp_c < 60 {
        [16, 185, 129] // Cool emerald
    } else if temp_c < 80 {
        [245, 158, 11] // Warm amber
    } else {
        [239, 68, 68] // Hot crimson
    }
}

/// Rasterizes a crisp dynamic temperature badge RGBA bitmap using the embedded `IoMon.ttf` font.
pub fn render_temperature_badge(
    temp_c: u8,
    use_fahrenheit: bool,
    has_background: bool,
    size: u32,
) -> Result<RgbaIconData> {
    let size = size.max(16);
    let font = FontRef::try_from_slice(IOMON_FONT_BYTES)
        .context("Failed to parse embedded IoMon.ttf font")?;

    let text = format_badge_text(temp_c, use_fahrenheit);
    let accent = thermal_color(temp_c);

    let mut rgba = vec![0u8; (size * size * 4) as usize];

    if has_background {
        draw_rounded_badge_bg(
            &mut rgba,
            size,
            [21, 24, 34, 245],
            [accent[0], accent[1], accent[2], 255],
        );
    }

    let fg = if has_background {
        [255, 255, 255]
    } else {
        accent
    };

    // Scale font to fit 2-char or 3-char strings cleanly inside `size x size`.
    let scale_factor = if text.len() >= 3 { 0.62 } else { 0.86 };
    let scale = PxScale::from(size as f32 * scale_factor);
    let scaled_font = font.as_scaled(scale);

    // Lay out glyphs along baseline and measure bounding box.
    let mut glyph_specs = Vec::with_capacity(text.len());
    let mut caret_x = 0.0f32;
    let mut prev_id = None;
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;

    for ch in text.chars() {
        let gid = font.glyph_id(ch);
        if let Some(prev) = prev_id {
            caret_x += scaled_font.kern(prev, gid);
        }
        let glyph = gid.with_scale_and_position(scale, ab_glyph::point(caret_x, 0.0));
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bb = outlined.px_bounds();
            min_x = min_x.min(bb.min.x);
            max_x = max_x.max(bb.max.x);
            min_y = min_y.min(bb.min.y);
            max_y = max_y.max(bb.max.y);
            glyph_specs.push(outlined);
        }
        caret_x += scaled_font.h_advance(gid);
        prev_id = Some(gid);
    }

    if !glyph_specs.is_empty() && min_x.is_finite() && min_y.is_finite() {
        let text_w = (max_x - min_x).max(1.0);
        let text_h = (max_y - min_y).max(1.0);
        let offset_x = ((size as f32 - text_w) * 0.5 - min_x).round() as i32;
        let offset_y = ((size as f32 - text_h) * 0.5 - min_y).round() as i32;

        // When transparent background is selected, render a 1px dark shadow halo first so
        // numbers stay legible over both dark and light Windows taskbars.
        if !has_background {
            for outlined in &glyph_specs {
                let bb = outlined.px_bounds();
                let gx0 = bb.min.x.floor() as i32 + offset_x;
                let gy0 = bb.min.y.floor() as i32 + offset_y;
                outlined.draw(|rx, ry, cov| {
                    if cov < 0.25 {
                        return;
                    }
                    let base_x = gx0 + rx as i32;
                    let base_y = gy0 + ry as i32;
                    let shadow_a = (cov * 170.0).min(255.0) as u8;
                    for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                        blend_pixel(
                            &mut rgba,
                            size,
                            base_x + dx,
                            base_y + dy,
                            [10, 12, 18],
                            shadow_a,
                        );
                    }
                });
            }
        }

        for outlined in &glyph_specs {
            let bb = outlined.px_bounds();
            let gx0 = bb.min.x.floor() as i32 + offset_x;
            let gy0 = bb.min.y.floor() as i32 + offset_y;
            outlined.draw(|rx, ry, cov| {
                let alpha = (cov.clamp(0.0, 1.0) * 255.0).round() as u8;
                if alpha == 0 {
                    return;
                }
                blend_pixel(&mut rgba, size, gx0 + rx as i32, gy0 + ry as i32, fg, alpha);
            });
        }
    }

    Ok(RgbaIconData {
        rgba,
        width: size,
        height: size,
    })
}

/// Loads the embedded static fallback tray icon (`Resources/IconTray.ico` for dark taskbar,
/// `Resources/IconTrayOutline.ico` for light taskbar) as RGBA bytes.
pub fn load_static_tray_icon_rgba_for_theme(light_taskbar: bool) -> Result<RgbaIconData> {
    let bytes = if light_taskbar {
        ICON_TRAY_OUTLINE_ICO_BYTES
    } else {
        ICON_TRAY_ICO_BYTES
    };
    let label = if light_taskbar {
        "Resources/IconTrayOutline.ico"
    } else {
        "Resources/IconTray.ico"
    };
    let img = image::load_from_memory(bytes)
        .with_context(|| format!("Failed to decode embedded {}", label))?
        .to_rgba8();
    let (width, height) = img.dimensions();
    Ok(RgbaIconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

/// Loads the embedded static fallback tray icon (`Resources/IconTray.ico`) as RGBA bytes.
pub fn load_static_tray_icon_rgba() -> Result<RgbaIconData> {
    load_static_tray_icon_rgba_for_theme(false)
}

/// Produces the `tray_icon::Icon` honoring `IconDyn` / `IconDynBg`, DPI icon size, and
/// Windows taskbar light/dark theme, falling back to the embedded static `.ico` on failure.
pub fn build_tray_icon_with_options(
    temp_c: u8,
    use_fahrenheit: bool,
    dynamic_enabled: bool,
    has_background: bool,
    icon_size: u32,
    light_taskbar: bool,
) -> Result<tray_icon::Icon> {
    let data = if dynamic_enabled {
        match render_temperature_badge(temp_c, use_fahrenheit, has_background, icon_size) {
            Ok(badge) if badge.non_transparent_pixels() > 0 => badge,
            Ok(_) | Err(_) => load_static_tray_icon_rgba_for_theme(light_taskbar)?,
        }
    } else {
        load_static_tray_icon_rgba_for_theme(light_taskbar)?
    };

    tray_icon::Icon::from_rgba(data.rgba, data.width, data.height)
        .context("Failed to construct tray_icon::Icon from RGBA buffer")
}

/// Produces the `tray_icon::Icon` honoring `IconDyn` / `IconDynBg`, automatically falling back
/// to the embedded `IconTray.ico` if dynamic icon rendering is disabled or fails.
pub fn build_tray_icon(
    temp_c: u8,
    use_fahrenheit: bool,
    dynamic_enabled: bool,
    has_background: bool,
) -> Result<tray_icon::Icon> {
    build_tray_icon_with_options(
        temp_c,
        use_fahrenheit,
        dynamic_enabled,
        has_background,
        DEFAULT_ICON_SIZE,
        false,
    )
}

fn draw_rounded_badge_bg(rgba: &mut [u8], size: u32, fill: [u8; 4], border: [u8; 4]) {
    let s = size as i32;
    let r = (size as f32 * 0.2).max(3.0);
    let max_coord = (size - 1) as f32;

    for y in 0..s {
        for x in 0..s {
            let fx = x as f32;
            let fy = y as f32;

            let dx = if fx < r {
                r - fx
            } else if fx > max_coord - r {
                fx - (max_coord - r)
            } else {
                0.0
            };
            let dy = if fy < r {
                r - fy
            } else if fy > max_coord - r {
                fy - (max_coord - r)
            } else {
                0.0
            };

            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= r + 0.35 {
                let on_border = x <= 1 || y <= 1 || x >= s - 2 || y >= s - 2 || dist >= r - 1.2;
                let px = if on_border { border } else { fill };
                let idx = ((y as u32 * size + x as u32) * 4) as usize;
                rgba[idx..idx + 4].copy_from_slice(&px);
            }
        }
    }
}

fn blend_pixel(rgba: &mut [u8], size: u32, x: i32, y: i32, fg: [u8; 3], fg_a: u8) {
    if x < 0 || y < 0 || x >= size as i32 || y >= size as i32 {
        return;
    }
    let idx = ((y as u32 * size + x as u32) * 4) as usize;
    let sa = fg_a as f32 / 255.0;
    let da = rgba[idx + 3] as f32 / 255.0;
    let out_a = sa + da * (1.0 - sa);
    if out_a <= 0.0 {
        return;
    }

    for c in 0..3 {
        let sc = fg[c] as f32;
        let dc = rgba[idx + c] as f32;
        let out_c = (sc * sa + dc * da * (1.0 - sa)) / out_a;
        rgba[idx + c] = out_c.clamp(0.0, 255.0).round() as u8;
    }
    rgba[idx + 3] = (out_a * 255.0).clamp(0.0, 255.0).round() as u8;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_iomon_ttf_rgba_rasterization_smoke() {
        // Test transparent badge and background badge in both C and F
        for (temp, use_f, bg) in [
            (48u8, false, false),
            (72u8, false, true),
            (105u8, false, true),
            (88u8, true, true),
            (0u8, false, false),
        ] {
            let icon = render_temperature_badge(temp, use_f, bg, DEFAULT_ICON_SIZE)
                .expect("IoMon.ttf badge rasterization should succeed");
            assert_eq!(icon.width, DEFAULT_ICON_SIZE);
            assert_eq!(icon.height, DEFAULT_ICON_SIZE);
            assert_eq!(
                icon.rgba.len(),
                (DEFAULT_ICON_SIZE * DEFAULT_ICON_SIZE * 4) as usize
            );
            assert!(
                icon.non_transparent_pixels() > 10,
                "Expected rendered glyph pixels for temp={temp}, use_f={use_f}, bg={bg}"
            );
        }
    }

    #[test]
    fn test_static_tray_icon_fallback_loads_valid_rgba() {
        for light in [false, true] {
            let icon =
                load_static_tray_icon_rgba_for_theme(light).expect("Tray icon .ico should decode");
            assert!(icon.width >= 16);
            assert!(icon.height >= 16);
            assert_eq!(icon.rgba.len(), (icon.width * icon.height * 4) as usize);
            assert!(icon.non_transparent_pixels() > 0);
        }
    }

    #[test]
    fn test_fahrenheit_and_badge_text_formatting() {
        assert_eq!(celsius_to_fahrenheit(0), 32);
        assert_eq!(celsius_to_fahrenheit(50), 122);
        assert_eq!(celsius_to_fahrenheit(100), 212);
        assert_eq!(format_badge_text(0, false), "--");
        assert_eq!(format_badge_text(65, false), "65");
        assert_eq!(format_badge_text(105, false), "105");
        assert_eq!(format_badge_text(50, true), "122");
    }
}
