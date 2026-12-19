//! APCA perceptual contrast math and deterministic seeded style palette generation.

use crate::parse_css_color;

/// APCA-W3 0.0.98G-4g constants (sRGB luminance and polarity scaling).
const MAIN_TRC: f64 = 2.4;
const S_RCO: f64 = 0.2126729;
const S_GCO: f64 = 0.7151522;
const S_BCO: f64 = 0.0721750;
const BLK_THRS: f64 = 0.022;
const BLK_CLMP: f64 = 1.414;
const SCALE_BOW: f64 = 1.14;
const SCALE_WOB: f64 = 1.14;
const NORM_BG: f64 = 0.56;
const NORM_TXT: f64 = 0.57;
const REV_TXT: f64 = 0.62;
const REV_BG: f64 = 0.65;
const LO_BO_W_OFFSET: f64 = 0.027;
const LO_WO_B_OFFSET: f64 = 0.027;
const LO_CLIP: f64 = 0.1;
const DELTA_Y_MIN: f64 = 0.0005;

fn apca_luminance(rgb: [u8; 3]) -> f64 {
    let r = (rgb[0] as f64 / 255.0).powf(MAIN_TRC);
    let g = (rgb[1] as f64 / 255.0).powf(MAIN_TRC);
    let b = (rgb[2] as f64 / 255.0).powf(MAIN_TRC);
    let y = S_RCO * r + S_GCO * g + S_BCO * b;
    if y < BLK_THRS {
        y + (BLK_THRS - y).powf(BLK_CLMP)
    } else {
        y
    }
}

/// Compute APCA perceptual lightness contrast (`Lc`, approximately `-108..=106`).
///
/// Positive values mean dark text on a light background; negative values mean light
/// text on a dark background. Values with `|Lc| >= 60` are comfortable for large text
/// and `|Lc| >= 75` for body copy.
pub fn apca_contrast(text_rgb: [u8; 3], bg_rgb: [u8; 3]) -> f64 {
    let y_txt = apca_luminance(text_rgb);
    let y_bg = apca_luminance(bg_rgb);
    if (y_bg - y_txt).abs() < DELTA_Y_MIN {
        return 0.0;
    }
    if y_bg > y_txt {
        let sapc = (y_bg.powf(NORM_BG) - y_txt.powf(NORM_TXT)) * SCALE_BOW;
        if sapc < LO_CLIP {
            0.0
        } else {
            (sapc - LO_BO_W_OFFSET) * 100.0
        }
    } else {
        let sapc = (y_bg.powf(REV_BG) - y_txt.powf(REV_TXT)) * SCALE_WOB;
        if sapc > -LO_CLIP {
            0.0
        } else {
            (sapc + LO_WO_B_OFFSET) * 100.0
        }
    }
}

fn parse_rgb(hex_or_css: &str) -> Option<[u8; 3]> {
    parse_css_color(hex_or_css).map(|c| [c.r, c.g, c.b])
}

/// Pick the fill color from `palette` with the highest APCA perceptual contrast
/// against `bg_hex`. Falls back to `#111113` or `#F6F6F4` when the palette is empty
/// or no candidate reaches `|Lc| >= 45`.
pub fn best_contrast_fill(bg_hex: &str, palette: &[&str]) -> String {
    let Some(bg_rgb) = parse_rgb(bg_hex) else {
        return "#F6F6F4".to_string();
    };
    let mut best: Option<(&str, f64)> = None;
    for &cand in palette {
        let Some(rgb) = parse_rgb(cand) else {
            continue;
        };
        let mag = apca_contrast(rgb, bg_rgb).abs();
        if best.is_none_or(|(_, bm)| mag > bm) {
            best = Some((cand, mag));
        }
    }
    if let Some((color, mag)) = best
        && mag >= 45.0
    {
        return color.to_string();
    }
    let dark = "#111113";
    let light = "#F6F6F4";
    let dark_mag = apca_contrast([0x11, 0x11, 0x13], bg_rgb).abs();
    let light_mag = apca_contrast([0xF6, 0xF6, 0xF4], bg_rgb).abs();
    if dark_mag >= light_mag {
        dark.to_string()
    } else {
        light.to_string()
    }
}

/// Return `fg_hex` unchanged when it already meets `min_lc` APCA contrast against `bg_hex`,
/// otherwise pick the best-contrasting fill from `palette` (or dark/light fallback).
pub fn ensure_apca_contrast(fg_hex: &str, bg_hex: &str, min_lc: f64, palette: &[&str]) -> String {
    if let (Some(fg), Some(bg)) = (parse_rgb(fg_hex), parse_rgb(bg_hex))
        && apca_contrast(fg, bg).abs() >= min_lc
    {
        return fg_hex.to_string();
    }
    best_contrast_fill(bg_hex, palette)
}

/// Deterministic 64-bit FNV-1a project seed with final avalanche mixing.
pub fn project_seed(id: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in id.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    // SplitMix64 finalizer so close strings (e.g. "proj-1" vs "proj-2") spread uniformly.
    h ^= h >> 30;
    h = h.wrapping_mul(0xbf58476d1ce4e5b9);
    h ^= h >> 27;
    h = h.wrapping_mul(0x94d049bb133111eb);
    h ^= h >> 31;
    h
}

/// Broad tonal family for seeded palettes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StyleTone {
    Dark,
    Light,
    WarmPaper,
    TintedEditorial,
    HighContrast,
}

/// Curated local/bundled font pairing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontPair {
    pub display_family: &'static str,
    pub display_weight: u16,
    pub body_family: &'static str,
    pub body_weight: u16,
    pub mono_family: &'static str,
}

/// Seeded visual style palette covering dark, light, warm paper, tinted editorial, and high-contrast looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StylePalette {
    pub key: &'static str,
    pub tone: StyleTone,
    pub bg: &'static str,
    pub surface: &'static str,
    pub text: &'static str,
    pub muted: &'static str,
    pub accent: &'static str,
    pub accent2: &'static str,
    pub border: &'static str,
    pub fonts: FontPair,
}

/// Built-in deterministic style palette pool spanning 5 tonal families and curated font pairs.
pub const STYLE_PALETTES: [StylePalette; 12] = [
    // Dark palettes (3)
    StylePalette {
        key: "obsidian-coral",
        tone: StyleTone::Dark,
        bg: "#0E0F11",
        surface: "#1B1D21",
        text: "#F4F2EE",
        muted: "#A6A5A2",
        accent: "#FF6B4A",
        accent2: "#F2C14E",
        border: "#2E3138",
        fonts: FontPair {
            display_family: "Inter",
            display_weight: 700,
            body_family: "Inter",
            body_weight: 500,
            mono_family: "JetBrains Mono",
        },
    },
    StylePalette {
        key: "midnight-cobalt",
        tone: StyleTone::Dark,
        bg: "#0F1720",
        surface: "#1A2531",
        text: "#E6EDF3",
        muted: "#95A4B4",
        accent: "#4FB0FF",
        accent2: "#FFB547",
        border: "#263647",
        fonts: FontPair {
            display_family: "Inter",
            display_weight: 700,
            body_family: "Inter",
            body_weight: 400,
            mono_family: "JetBrains Mono",
        },
    },
    StylePalette {
        key: "slate-mint",
        tone: StyleTone::Dark,
        bg: "#13201F",
        surface: "#1D2E2C",
        text: "#E7EFEC",
        muted: "#9DB2AC",
        accent: "#8FD3C1",
        accent2: "#F0C9A0",
        border: "#2B403E",
        fonts: FontPair {
            display_family: "Noto Serif",
            display_weight: 400,
            body_family: "Inter",
            body_weight: 400,
            mono_family: "IBM Plex Mono",
        },
    },
    // Light palettes (2)
    StylePalette {
        key: "studio-chalk",
        tone: StyleTone::Light,
        bg: "#F6F5F1",
        surface: "#FFFFFF",
        text: "#141518",
        muted: "#5A5D64",
        accent: "#D9482B",
        accent2: "#1E5AA8",
        border: "#DDDBD3",
        fonts: FontPair {
            display_family: "Inter",
            display_weight: 700,
            body_family: "Inter",
            body_weight: 400,
            mono_family: "IBM Plex Mono",
        },
    },
    StylePalette {
        key: "porcelain-indigo",
        tone: StyleTone::Light,
        bg: "#F4F6FA",
        surface: "#FFFFFF",
        text: "#101828",
        muted: "#475467",
        accent: "#2952CC",
        accent2: "#E06D2A",
        border: "#D5DCE6",
        fonts: FontPair {
            display_family: "Montserrat",
            display_weight: 700,
            body_family: "Inter",
            body_weight: 400,
            mono_family: "JetBrains Mono",
        },
    },
    // Warm paper palettes (2)
    StylePalette {
        key: "linen-press",
        tone: StyleTone::WarmPaper,
        bg: "#F2EAE0",
        surface: "#FBF7F2",
        text: "#1E1915",
        muted: "#61564B",
        accent: "#B84A27",
        accent2: "#2E6258",
        border: "#D9CEBF",
        fonts: FontPair {
            display_family: "Noto Serif",
            display_weight: 700,
            body_family: "Inter",
            body_weight: 400,
            mono_family: "IBM Plex Mono",
        },
    },
    StylePalette {
        key: "newsprint-amber",
        tone: StyleTone::WarmPaper,
        bg: "#EFE7D6",
        surface: "#F8F3E8",
        text: "#1B1712",
        muted: "#5B5144",
        accent: "#9C3D18",
        accent2: "#335C67",
        border: "#D5C8B0",
        fonts: FontPair {
            display_family: "Noto Serif",
            display_weight: 700,
            body_family: "Noto Serif",
            body_weight: 400,
            mono_family: "IBM Plex Mono",
        },
    },
    // Tinted editorial palettes (3)
    StylePalette {
        key: "editorial-umber",
        tone: StyleTone::TintedEditorial,
        bg: "#17130F",
        surface: "#262019",
        text: "#F1E9DC",
        muted: "#B2A797",
        accent: "#E8A25C",
        accent2: "#B9C9B0",
        border: "#3B3228",
        fonts: FontPair {
            display_family: "Noto Serif",
            display_weight: 700,
            body_family: "Inter",
            body_weight: 400,
            mono_family: "IBM Plex Mono",
        },
    },
    StylePalette {
        key: "sage-atelier",
        tone: StyleTone::TintedEditorial,
        bg: "#E6ECE7",
        surface: "#F3F6F3",
        text: "#14211A",
        muted: "#485B50",
        accent: "#21614C",
        accent2: "#C25934",
        border: "#C7D4C9",
        fonts: FontPair {
            display_family: "Noto Serif",
            display_weight: 600,
            body_family: "Inter",
            body_weight: 400,
            mono_family: "JetBrains Mono",
        },
    },
    StylePalette {
        key: "dusk-plum",
        tone: StyleTone::TintedEditorial,
        bg: "#1D1622",
        surface: "#2C2233",
        text: "#F4EEF7",
        muted: "#B7A9C2",
        accent: "#F08C7D",
        accent2: "#8FD3C1",
        border: "#42344D",
        fonts: FontPair {
            display_family: "Montserrat",
            display_weight: 700,
            body_family: "Inter",
            body_weight: 400,
            mono_family: "JetBrains Mono",
        },
    },
    // High-contrast palettes (2)
    StylePalette {
        key: "signal-charcoal",
        tone: StyleTone::HighContrast,
        bg: "#111111",
        surface: "#202020",
        text: "#FFFFFF",
        muted: "#C4C4C0",
        accent: "#FFD23F",
        accent2: "#FF5E3A",
        border: "#3A3A3A",
        fonts: FontPair {
            display_family: "Montserrat",
            display_weight: 700,
            body_family: "Montserrat",
            body_weight: 500,
            mono_family: "JetBrains Mono",
        },
    },
    StylePalette {
        key: "ink-poster",
        tone: StyleTone::HighContrast,
        bg: "#FFFFFF",
        surface: "#F2F2EE",
        text: "#09090B",
        muted: "#44444A",
        accent: "#E03131",
        accent2: "#0B57D0",
        border: "#D4D4CE",
        fonts: FontPair {
            display_family: "Montserrat",
            display_weight: 800,
            body_family: "Inter",
            body_weight: 500,
            mono_family: "IBM Plex Mono",
        },
    },
];

/// Deterministically choose a `StylePalette` from `seed`, avoiding recently used palette keys
/// and display font families when alternatives exist.
pub fn seeded_style_palette(
    seed: u64,
    exclude_palettes: &[&str],
    exclude_fonts: &[&str],
) -> &'static StylePalette {
    let matches_key = |p: &StylePalette| {
        exclude_palettes
            .iter()
            .any(|k| k.eq_ignore_ascii_case(p.key))
    };
    let matches_font = |p: &StylePalette| {
        exclude_fonts
            .iter()
            .any(|f| f.eq_ignore_ascii_case(p.fonts.display_family))
    };

    let mut pool: Vec<&'static StylePalette> = STYLE_PALETTES
        .iter()
        .filter(|p| !matches_key(p) && !matches_font(p))
        .collect();
    if pool.is_empty() {
        pool = STYLE_PALETTES.iter().filter(|p| !matches_key(p)).collect();
    }
    if pool.is_empty() {
        pool = STYLE_PALETTES.iter().filter(|p| !matches_font(p)).collect();
    }
    if pool.is_empty() {
        pool = STYLE_PALETTES.iter().collect();
    }
    let idx = (seed as usize) % pool.len();
    pool[idx]
}

/// Deterministically choose a `StylePalette` for a project ID while excluding recent selections.
pub fn seeded_style_for_project(
    project_id: &str,
    exclude_palettes: &[&str],
    exclude_fonts: &[&str],
) -> &'static StylePalette {
    seeded_style_palette(project_seed(project_id), exclude_palettes, exclude_fonts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apca_contrast_polarity_and_magnitude() {
        let dark_on_light = apca_contrast([0x14, 0x15, 0x18], [0xF6, 0xF5, 0xF1]);
        let light_on_dark = apca_contrast([0xF4, 0xF2, 0xEE], [0x0E, 0x0F, 0x11]);
        assert!(dark_on_light > 90.0, "got {dark_on_light}");
        assert!(light_on_dark < -90.0, "got {light_on_dark}");
        assert_eq!(apca_contrast([128, 128, 128], [128, 128, 128]), 0.0);

        let on_white = best_contrast_fill("#FFFFFF", &["#F0F0F0", "#18181B"]);
        assert_eq!(on_white, "#18181B");
        let on_black = best_contrast_fill("#0E0F11", &["#1A1B1E", "#F4F2EE"]);
        assert_eq!(on_black, "#F4F2EE");
        // Empty/low-contrast palette falls back safely.
        assert_eq!(best_contrast_fill("#101010", &["#181818"]), "#F6F6F4");
        assert_eq!(best_contrast_fill("#F8F8F8", &["#EFEFEF"]), "#111113");
    }

    #[test]
    fn all_seeded_palettes_pass_apca_body_contrast() {
        let mut tones = std::collections::HashSet::new();
        for p in &STYLE_PALETTES {
            let fg = parse_rgb(p.text).unwrap();
            let bg = parse_rgb(p.bg).unwrap();
            let lc = apca_contrast(fg, bg).abs();
            assert!(lc >= 80.0, "palette {} text/bg |Lc|={lc:.1} < 80", p.key);
            tones.insert(format!("{:?}", p.tone));
        }
        assert_eq!(tones.len(), 5);
    }

    #[test]
    fn seeded_style_respects_exclusions_and_determinism() {
        let a = seeded_style_for_project("proj-alpha", &[], &[]);
        let b = seeded_style_for_project("proj-alpha", &[], &[]);
        assert_eq!(a.key, b.key);

        let avoided = seeded_style_for_project("proj-alpha", &[a.key], &[a.fonts.display_family]);
        assert_ne!(avoided.key, a.key);
        assert_ne!(avoided.fonts.display_family, a.fonts.display_family);

        let mut distinct = std::collections::HashSet::new();
        for i in 0..40 {
            let p = seeded_style_for_project(&format!("project-{i}"), &[], &[]);
            distinct.insert(p.key);
        }
        assert!(
            distinct.len() >= 8,
            "expected variety, got {}",
            distinct.len()
        );
    }
}
