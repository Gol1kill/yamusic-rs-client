
use super::{accent, sys, App, MaterialPalette, Prof, T};
use slint::{Color, ComponentHandle};

const LIGHT: [&str; 10] = [
    "system_accent1_600",
    "system_accent1_0",
    "system_accent2_100",
    "system_accent2_900",
    "system_neutral1_10",
    "system_neutral1_50",
    "system_neutral2_100",
    "system_neutral1_900",
    "system_neutral2_700",
    "system_neutral2_500",
];
const DARK: [&str; 10] = [
    "system_accent1_200",
    "system_accent1_800",
    "system_accent2_700",
    "system_accent2_100",
    "system_neutral1_900",
    "system_neutral1_800",
    "system_neutral2_800",
    "system_neutral1_100",
    "system_neutral2_200",
    "system_neutral2_400",
];

const LAVENDER_LIGHT: [u32; 10] = [
    0x654993, 0xffffff, 0xe9dff5, 0x221932, 0xfaf7fc, 0xf0ebf4, 0xeae4ef, 0x211b25, 0x514a58,
    0x807586,
];
const LAVENDER_DARK: [u32; 10] = [
    0xd4bbff, 0x362053, 0x483d57, 0xeee1fa, 0x17141c, 0x231e2a, 0x2d2735, 0xece4f1, 0xccc1d3,
    0x95889e,
];

pub fn apply(ui: &App) {
    let profile = ui.global::<Prof>();
    let dark = match profile.get_theme() {
        1 => false,
        2 => true,
        _ => sys::night_mode(),
    };
    let system = sys::system_colors(if dark { DARK } else { LIGHT });
    let theme = ui.global::<T>();
    theme.set_dark(dark);
    theme.set_dynamic_supported(system.is_some());
    theme.set_haptics(profile.get_haptics());
    theme.set_motion_scale(sys::animator_duration_scale());
    let colors = system
        .filter(|_| profile.get_dynamic_colors())
        .or_else(|| accent::parse(profile.get_accent_hex().as_str()).map(|rgb| {
            accent::tones(rgb, dark).map(|[red, green, blue]| Color::from_rgb_u8(red, green, blue))
        }))
        .unwrap_or_else(|| {
            (if dark { LAVENDER_DARK } else { LAVENDER_LIGHT }).map(|rgb| {
                let [_, r, g, b] = rgb.to_be_bytes();
                Color::from_rgb_u8(r, g, b)
            })
        });
    let [primary, on_primary, secondary_container, on_secondary_container, surface, container, elevated, on_surface, on_variant, outline] =
        colors;
    theme.set_palette(MaterialPalette {
        primary,
        on_primary,
        secondary_container,
        on_secondary_container,
        surface,
        container,
        elevated,
        on_surface,
        on_variant,
        outline,
    });
    sys::system_bars(container, !dark);
}
