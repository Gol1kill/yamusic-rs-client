type Rgb = [u8; 3];

pub fn parse(input: &str) -> Option<Rgb> {
    let input = input.trim();
    let hex = input.strip_prefix('#').unwrap_or(input);
    if !matches!(hex.len(), 3 | 6) || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let value = u32::from_str_radix(hex, 16).ok()?;
    if hex.len() == 3 {
        return Some([8, 4, 0].map(|shift| (((value >> shift) & 15) as u8) * 17));
    }
    let [_, red, green, blue] = value.to_be_bytes();
    Some([red, green, blue])
}

pub fn normalize(input: &str) -> Option<String> {
    if input.is_empty() {
        return Some(String::new());
    }
    let [red, green, blue] = parse(input)?;
    Some(format!("#{red:02X}{green:02X}{blue:02X}"))
}

pub fn tones(accent: Rgb, dark: bool) -> [Rgb; 10] {
    let tint = |gray: u16, amount: u16| {
        accent.map(|channel| ((gray * (100 - amount) + u16::from(channel) * amount + 50) / 100) as u8)
    };
    if dark {
        [
            tint(255, 38), tint(0, 23), tint(27, 24), tint(246, 12), tint(22, 6),
            tint(32, 9), tint(43, 13), tint(238, 4), tint(204, 12), tint(153, 19),
        ]
    } else {
        [
            tint(0, 43), [255; 3], tint(255, 20), tint(0, 22), tint(255, 2),
            tint(247, 6), tint(239, 10), tint(24, 4), tint(69, 13), tint(117, 18),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: Rgb) -> f64 {
        let [red, green, blue] = color.map(|value| {
            let normalized = f64::from(value) / 255.0;
            if normalized <= 0.04045 { normalized / 12.92 } else { ((normalized + 0.055) / 1.055).powf(2.4) }
        });
        0.2126 * red + 0.7152 * green + 0.0722 * blue
    }

    fn contrast(first: Rgb, second: Rgb) -> f64 {
        let first = luminance(first);
        let second = luminance(second);
        (first.max(second) + 0.05) / (first.min(second) + 0.05)
    }

    #[test]
    fn accepts_the_same_hex_input_as_windows() {
        assert_eq!(normalize("  #3aF ").as_deref(), Some("#33AAFF"));
        assert_eq!(normalize("25976c").as_deref(), Some("#25976C"));
        assert_eq!(normalize("").as_deref(), Some(""));
        for invalid in [" ", "#", "#12", "ACCE55ff", "#１２３"] {
            assert_eq!(normalize(invalid), None);
        }
    }

    #[test]
    fn extreme_and_saturated_seeds_keep_text_readable_in_both_modes() {
        for seed in [[0; 3], [255; 3], [255, 0, 0], [0, 255, 0], [0, 0, 255]] {
            for dark in [false, true] {
                let [primary, on_primary, selected, on_selected, surface, container, elevated, text, muted, _] =
                    tones(seed, dark);
                for (foreground, background) in [(on_primary, primary), (on_selected, selected), (primary, surface),
                    (text, surface), (muted, container), (muted, elevated)] {
                    assert!(contrast(foreground, background) >= 4.5, "seed={seed:?} dark={dark}: {foreground:?} on {background:?}");
                }
            }
        }
    }
}
