
use slint::{Color, Image, Rgba8Pixel, SharedPixelBuffer, SharedString};

use super::Theme;

fn parse_hex_color(input: &str) -> Option<[u8; 3]> {
    let input = input.trim();
    let hex = input.strip_prefix('#').unwrap_or(input);
    if !matches!(hex.len(), 3 | 6) || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    if hex.len() == 3 {
        return Some([
            ((value >> 8) as u8) * 17,
            (((value >> 4) & 0xF) as u8) * 17,
            ((value & 0xF) as u8) * 17,
        ]);
    }
    let [_, r, g, b] = value.to_be_bytes();
    Some([r, g, b])
}

fn accent_logo(accent: Color) -> Image {
    let background = accent.mix(&Color::from_rgb_u8(24, 24, 24), 0.34);
    let foreground = accent.mix(&Color::from_rgb_u8(255, 255, 255), 0.16);
    material_logo(background, foreground, 128)
}

fn material_logo(background: Color, foreground: Color, size: u32) -> Image {
    fn hex(color: Color) -> String {
        format!("#{:02x}{:02x}{:02x}", color.red(), color.green(), color.blue())
    }

    let ring = foreground.mix(&background, 0.65);
    let highlight = foreground.mix(&background, 0.90);
    let svg = include_str!("../../icons/app.svg")
        .replace("width=\"128\" height=\"128\"", &format!("width=\"{size}\" height=\"{size}\""))
        .replace("#513876", &hex(background))
        .replace("#ad95ce", &hex(ring))
        .replace("#eddcff", &hex(foreground))
        .replace("#ffd8ec", &hex(highlight));
    Image::load_from_svg_data(svg.as_bytes()).unwrap_or_default()
}

#[cfg(windows)]
pub(super) fn sync_tray(theme: &Theme) {
    crate::tray::set_menu_palette(crate::tray::MenuPalette::new(
        theme.get_surface_container_high(), theme.get_on_surface(), theme.get_state_hover(),
        theme.get_on_surface_variant(), theme.get_outline_variant(),
    ));
    crate::tray::set_icon(|size| {
        material_logo(theme.get_primary(), theme.get_on_primary(), size).to_rgba8_premultiplied()
    });
}

pub(super) fn player_cover_blur(cover: &Image) -> Image {
    let Some(pixels) = cover.to_rgba8() else { return Image::default() };
    let Some(rgba) = image::RgbaImage::from_raw(pixels.width(), pixels.height(), pixels.as_bytes().to_vec()) else {
        return Image::default();
    };
    let small = image::imageops::resize(&rgba, 40, 40, image::imageops::FilterType::Triangle);
    let mut blurred = image::imageops::blur(&small, 4.4);
    for pixel in blurred.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        let tone = ((54 * u16::from(r) + 183 * u16::from(g) + 19 * u16::from(b)) / 256) as u8;
        let density = 88 + u16::from(tone) * 144 / 255;
        pixel.0 = [255, 255, 255, (density * u16::from(a) / 255) as u8];
    }
    Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(blurred.as_raw(), 40, 40))
}

pub(super) fn wave_backdrop(snapshot: SharedPixelBuffer<Rgba8Pixel>) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let (width, height) = (snapshot.width(), snapshot.height());
    if width == 0 || height == 0 { return None; }
    let rgba = image::RgbaImage::from_raw(width, height, snapshot.as_bytes().to_vec())?;
    let factor = (480.0 / width.max(height) as f32).min(1.0);
    let w = (width as f32 * factor).round().max(1.0) as u32;
    let h = (height as f32 * factor).round().max(1.0) as u32;
    let small = image::imageops::resize(&rgba, w, h, image::imageops::FilterType::Triangle);
    let blurred = image::imageops::blur(&small, 9.0);
    Some(SharedPixelBuffer::clone_from_slice(blurred.as_raw(), w, h))
}

pub(super) fn apply_accent(theme: &Theme, input: &str) -> Option<String> {
    if input.is_empty() {
        theme.set_accent_hex(SharedString::new());
        return Some(String::new());
    }

    let [r, g, b] = parse_hex_color(input)?;
    let hex = format!("#{r:02X}{g:02X}{b:02X}");
    if theme.get_accent_hex().as_str() != hex {
        let accent = Color::from_rgb_u8(r, g, b);
        theme.set_accent(accent);
        theme.set_accent_logo(accent_logo(accent));
        theme.set_accent_hex(hex.as_str().into());
    }
    Some(hex)
}

#[cfg(test)]
mod tests {
    use super::parse_hex_color;

    #[test]
    fn accepts_hex_colors_and_rejects_partial_or_alpha_values() {
        assert_eq!(parse_hex_color("  #0c9  "), Some([0, 204, 153]));
        assert_eq!(parse_hex_color("92B455"), Some([146, 180, 85]));
        for invalid in ["", "#", "#00", "12FE", "#1000ffff", "+12345", "#１２３"] {
            assert_eq!(parse_hex_color(invalid), None);
        }
    }
}
