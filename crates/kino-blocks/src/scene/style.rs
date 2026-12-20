//! Looks, motion timing and the style a recipe draws with.
//!
//! A look sets a type scale, the color roles, the motion feel and the background treatment. A
//! brand can replace the colors, the fonts and the feel; the look fills in the rest. Type sizes
//! are pixels in a frame whose short side is 1080.
use super::values::{round, round_to, whole};
use crate::BlocksError;
use crate::formats::{frame_scale, is_portrait_frame};
use serde_json::Value;

/// The frame a scene is drawn in, in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub width: f64,
    pub height: f64,
}

impl Frame {
    pub fn portrait(self) -> bool {
        is_portrait_frame(self.width, self.height)
    }
    pub fn scale(self) -> f64 {
        frame_scale(self.width, self.height)
    }
}

/// The steps of a type scale, largest first.
pub const TYPE_STEPS: [&str; 6] = ["display", "h1", "h2", "body", "label", "caption"];
/// The color roles a look or a brand fills.
pub const COLOR_ROLES: [&str; 5] = ["bg", "surface", "text", "accent", "accent2"];

/// One ready-made style.
pub struct Look {
    pub name: &'static str,
    /// (family, weight) of headlines.
    display: (&'static str, f64),
    /// (family, weight) of everything else.
    body: (&'static str, f64),
    /// Sizes in the order of `TYPE_STEPS`, for wide and square frames.
    sizes: [f64; 6],
    /// The same for tall frames.
    portrait: [f64; 6],
    /// Colors in the order of `COLOR_ROLES`.
    colors: [&'static str; 5],
    feel: &'static str,
    /// How sharp its motion is, when not its feel's own.
    intensity: Option<f64>,
    background: &'static str,
    tracking: f64,
}

pub const LOOKS: [Look; 5] = [
    Look {
        name: "crisp",
        display: ("Inter", 700.0),
        body: ("Inter", 500.0),
        sizes: [136.0, 96.0, 72.0, 40.0, 32.0, 30.0],
        portrait: [150.0, 112.0, 96.0, 44.0, 36.0, 34.0],
        colors: ["#0E0F11", "#1B1D21", "#F4F2EE", "#FF6B4A", "#F2C14E"],
        feel: "snappy",
        intensity: None,
        background: "solid",
        tracking: -0.02,
    },
    Look {
        name: "editorial",
        display: ("Noto Serif", 700.0),
        body: ("Inter", 400.0),
        sizes: [128.0, 92.0, 70.0, 38.0, 30.0, 30.0],
        portrait: [140.0, 108.0, 94.0, 42.0, 36.0, 34.0],
        colors: ["#17130F", "#262019", "#F1E9DC", "#E8A25C", "#B9C9B0"],
        feel: "smooth",
        intensity: None,
        background: "rule",
        tracking: -0.01,
    },
    Look {
        name: "bold",
        display: ("Montserrat", 700.0),
        body: ("Montserrat", 500.0),
        sizes: [156.0, 112.0, 80.0, 42.0, 34.0, 30.0],
        portrait: [164.0, 124.0, 100.0, 46.0, 38.0, 34.0],
        colors: ["#141414", "#232323", "#FAFAF7", "#FFD23F", "#FF6B4A"],
        feel: "snappy",
        intensity: Some(0.9),
        background: "block",
        tracking: -0.03,
    },
    Look {
        name: "calm",
        display: ("Noto Serif", 400.0),
        body: ("Inter", 400.0),
        sizes: [120.0, 88.0, 68.0, 38.0, 30.0, 30.0],
        portrait: [132.0, 104.0, 92.0, 42.0, 36.0, 34.0],
        colors: ["#13201F", "#1D2E2C", "#E7EFEC", "#8FD3C1", "#F0C9A0"],
        feel: "calm",
        intensity: None,
        background: "glow",
        tracking: 0.0,
    },
    Look {
        name: "data",
        display: ("Inter", 700.0),
        body: ("Inter", 400.0),
        sizes: [128.0, 88.0, 68.0, 38.0, 30.0, 30.0],
        portrait: [140.0, 104.0, 92.0, 42.0, 36.0, 34.0],
        colors: ["#0F1720", "#1A2531", "#E6EDF3", "#4FB0FF", "#FFB547"],
        feel: "smooth",
        intensity: None,
        background: "band",
        tracking: -0.01,
    },
];

/// Expanded light, warm paper, tinted editorial, and high-contrast looks paired with curated
/// bundled font combinations (`Inter`, `Montserrat`, `Noto Serif`).
pub const EXPANDED_LOOKS: [Look; 7] = [
    Look {
        name: "paper",
        display: ("Noto Serif", 700.0),
        body: ("Inter", 400.0),
        sizes: [128.0, 92.0, 70.0, 38.0, 30.0, 30.0],
        portrait: [140.0, 108.0, 94.0, 42.0, 36.0, 34.0],
        colors: ["#F6F1E7", "#EAE2D3", "#1C1915", "#C44D34", "#2E6151"],
        feel: "smooth",
        intensity: None,
        background: "rule",
        tracking: -0.015,
    },
    Look {
        name: "daylight",
        display: ("Inter", 700.0),
        body: ("Inter", 400.0),
        sizes: [136.0, 96.0, 72.0, 40.0, 32.0, 30.0],
        portrait: [150.0, 112.0, 96.0, 44.0, 36.0, 34.0],
        colors: ["#F7F8FA", "#EAEEF4", "#11151E", "#175CD3", "#D94832"],
        feel: "snappy",
        intensity: None,
        background: "solid",
        tracking: -0.025,
    },
    Look {
        name: "linen",
        display: ("Noto Serif", 400.0),
        body: ("Inter", 400.0),
        sizes: [120.0, 88.0, 68.0, 38.0, 30.0, 30.0],
        portrait: [132.0, 104.0, 92.0, 42.0, 36.0, 34.0],
        colors: ["#F1ECE3", "#E5DDD0", "#231F1A", "#3D6B62", "#A85E44"],
        feel: "calm",
        intensity: None,
        background: "glow",
        tracking: 0.0,
    },
    Look {
        name: "sage",
        display: ("Montserrat", 600.0),
        body: ("Noto Serif", 400.0),
        sizes: [128.0, 92.0, 70.0, 38.0, 30.0, 30.0],
        portrait: [140.0, 108.0, 94.0, 42.0, 36.0, 34.0],
        colors: ["#E8EEE9", "#DAE3DC", "#16231C", "#225546", "#BA563B"],
        feel: "smooth",
        intensity: None,
        background: "rule",
        tracking: -0.015,
    },
    Look {
        name: "cobalt",
        display: ("Inter", 700.0),
        body: ("Inter", 500.0),
        sizes: [132.0, 92.0, 70.0, 38.0, 30.0, 30.0],
        portrait: [144.0, 108.0, 94.0, 42.0, 36.0, 34.0],
        colors: ["#ECF1F8", "#DFE7F2", "#10203A", "#1D4ED8", "#C2410C"],
        feel: "snappy",
        intensity: None,
        background: "band",
        tracking: -0.02,
    },
    Look {
        name: "contrast",
        display: ("Montserrat", 700.0),
        body: ("Inter", 500.0),
        sizes: [152.0, 108.0, 78.0, 42.0, 34.0, 30.0],
        portrait: [162.0, 120.0, 98.0, 46.0, 38.0, 34.0],
        colors: ["#0B0B0C", "#18181B", "#FFFFFF", "#FF4A2B", "#14B8A6"],
        feel: "snappy",
        intensity: Some(0.9),
        background: "block",
        tracking: -0.03,
    },
    Look {
        name: "poster",
        display: ("Montserrat", 700.0),
        body: ("Inter", 500.0),
        sizes: [148.0, 106.0, 76.0, 40.0, 32.0, 30.0],
        portrait: [158.0, 118.0, 96.0, 44.0, 38.0, 34.0],
        colors: ["#FFFDF7", "#F0EBE0", "#111111", "#C82333", "#0F4C5C"],
        feel: "snappy",
        intensity: Some(0.85),
        background: "block",
        tracking: -0.025,
    },
];

/// Every built-in look name (5 classic dark + 7 expanded light, paper, tinted, high-contrast).
pub const ALL_LOOK_NAMES: [&str; 12] = [
    "crisp",
    "editorial",
    "bold",
    "calm",
    "data",
    "paper",
    "daylight",
    "linen",
    "sage",
    "cobalt",
    "contrast",
    "poster",
];

impl Look {
    /// The families of its fonts, headline then body (`look.fonts`).
    pub fn families(&self) -> [&'static str; 2] {
        [self.display.0, self.body.0]
    }

    /// A palette color role (`bg`, `surface`, `text`, `accent`, `accent2`).
    pub fn palette_color(&self, role: &str) -> &'static str {
        COLOR_ROLES
            .iter()
            .position(|known| *known == role)
            .map_or(self.colors[0], |index| self.colors[index])
    }
}

/// The look a project gets when nothing names one: its seed picks across the full light/dark pool.
pub fn look_for_seed(seed: f64) -> &'static str {
    let seed = if seed.is_finite() {
        seed.trunc() as i64 as u32
    } else {
        0
    };
    let mut hash = (seed ^ 0x9e37_79b9).wrapping_mul(0x85eb_ca6b);
    hash = (hash ^ (hash >> 15)).wrapping_mul(0xc2b2_ae35);
    ALL_LOOK_NAMES[((hash ^ (hash >> 13)) as usize) % ALL_LOOK_NAMES.len()]
}

/// A deterministic motion feel chosen from `seed`.
pub fn feel_for_seed(seed: f64) -> &'static str {
    let seed = if seed.is_finite() {
        seed.trunc() as i64 as u32
    } else {
        0
    };
    let mut hash = (seed ^ 0x517c_c1b7).wrapping_mul(0x27d4_eb2d);
    hash = (hash ^ (hash >> 15)).wrapping_mul(0x1656_67b1);
    FEELS[((hash ^ (hash >> 13)) as usize) % FEELS.len()]
}

/// A look by name (searches both classic `LOOKS` and `EXPANDED_LOOKS`).
pub fn look_named(name: &str) -> Result<&'static Look, BlocksError> {
    LOOKS
        .iter()
        .chain(EXPANDED_LOOKS.iter())
        .find(|look| look.name == name)
        .ok_or_else(|| {
            BlocksError::Recipe(format!(
                "Unknown look \"{name}\". Looks: {}.",
                ALL_LOOK_NAMES.join(", ")
            ))
        })
}

/// The smallest headline and body sizes the recipes draw at in this frame.
#[derive(Debug, Clone, Copy)]
pub struct TypeFloor {
    pub headline: f64,
    pub body: f64,
}

pub fn type_floor(frame: Frame) -> TypeFloor {
    let (headline, body) = if frame.portrait() {
        (90.0, 32.0)
    } else {
        (64.0, 36.0)
    };
    TypeFloor {
        headline: (headline * frame.scale()).ceil(),
        body: (body * frame.scale()).ceil(),
    }
}

/// A font a recipe writes with.
#[derive(Debug, Clone, PartialEq)]
pub struct Face {
    pub family: String,
    pub source: String,
    pub weight: f64,
    pub style: String,
}

/// The headline font and the font of everything else.
#[derive(Debug, Clone, PartialEq)]
pub struct Faces {
    pub display: Face,
    pub body: Face,
}

/// Where in each duration band a style sits (0 shortest, 1 longest) and how strong its easing is.
#[derive(Debug, Clone, PartialEq)]
pub struct Feel {
    pub name: String,
    pub position: f64,
    pub intensity: f64,
}

/// The motion feels a composition may name.
pub const FEELS: [&str; 3] = ["snappy", "smooth", "calm"];

fn feel_named(name: &str) -> Feel {
    let (position, intensity) = match name {
        "snappy" => (0.25, 0.75),
        "calm" => (0.6, 0.35),
        _ => (0.5, 0.5),
    };
    Feel {
        name: name.to_string(),
        position,
        intensity,
    }
}

/// What a recipe draws with: the look with the brand on top, sized for the frame.
#[derive(Debug, Clone)]
pub struct Style {
    pub look: &'static str,
    pub brand: Option<String>,
    pub frame: Frame,
    pub scale: f64,
    sizes: [f64; 6],
    colors: [String; 5],
    pub faces: Faces,
    pub feel: Feel,
    pub background: &'static str,
    pub tracking: f64,
}

impl Style {
    /// The size of a type step, in pixels.
    pub fn size(&self, step: &str) -> f64 {
        let index = TYPE_STEPS.iter().position(|name| *name == step);
        self.sizes[index.unwrap_or(3)]
    }

    /// A color role as hex, or the hex itself.
    pub fn paint<'a>(&'a self, color: &'a str) -> &'a str {
        match COLOR_ROLES.iter().position(|role| *role == color) {
            Some(index) => &self.colors[index],
            None => color,
        }
    }

    /// True when the background color is light (relative luminance > 0.4).
    pub fn is_light_world(&self) -> bool {
        hex_luminance(self.paint("bg")).is_some_and(|l| l > 0.4)
    }
}

/// Parse `#RRGGBB` (or `#RRGGBBAA`) into normalized sRGB `[0, 1]` channels.
pub fn parse_hex_rgb(hex: &str) -> Option<[f64; 3]> {
    let raw = hex.trim().strip_prefix('#')?;
    if raw.len() != 6 && raw.len() != 8 {
        return None;
    }
    let r = u8::from_str_radix(&raw[0..2], 16).ok()?;
    let g = u8::from_str_radix(&raw[2..4], 16).ok()?;
    let b = u8::from_str_radix(&raw[4..6], 16).ok()?;
    Some([
        f64::from(r) / 255.0,
        f64::from(g) / 255.0,
        f64::from(b) / 255.0,
    ])
}

/// WCAG 2.1 relative luminance in `[0, 1]` for a hex color.
pub fn hex_luminance(hex: &str) -> Option<f64> {
    let [r, g, b] = parse_hex_rgb(hex)?;
    let linear = |c: f64| {
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    Some(0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b))
}

/// WCAG 2.1 contrast ratio (`1.0..=21.0`) between two hex colors.
pub fn contrast_ratio(a: &str, b: &str) -> Option<f64> {
    let la = hex_luminance(a)?;
    let lb = hex_luminance(b)?;
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    Some((hi + 0.05) / (lo + 0.05))
}

/// High-contrast ink color (`#11151E` on light backgrounds, `#F5F3EE` on dark backgrounds).
pub fn high_contrast_text_for(bg: &str) -> &'static str {
    if hex_luminance(bg).is_some_and(|l| l > 0.38) {
        "#11151E"
    } else {
        "#F5F3EE"
    }
}

/// The style for `look`. `brand` is a brand of the document; `faces` are the fonts prepared for
/// it; `feel` replaces the motion feel.
pub fn style_with(
    look: &str,
    brand: Option<&Value>,
    frame: Frame,
    faces: Option<Faces>,
    feel: Option<&str>,
) -> Result<Style, BlocksError> {
    let base = look_named(look)?;
    let floor = type_floor(frame);
    let steps = if frame.portrait() {
        base.portrait
    } else {
        base.sizes
    };
    let mut sizes = [0.0; 6];
    for (index, size) in sizes.iter_mut().enumerate() {
        let least = if index < 3 {
            floor.headline
        } else {
            floor.body
        };
        *size = whole(steps[index] * frame.scale()).max(least);
    }
    let of_brand = |path: &str| {
        brand
            .and_then(|brand| brand.pointer(path))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    };
    let mut colors: [String; 5] = std::array::from_fn(|index| {
        of_brand(&format!("/colors/{}", COLOR_ROLES[index]))
            .unwrap_or(base.colors[index])
            .to_string()
    });
    // Guarantee readable text and matching surface polarity whenever a brand overrides `bg`
    // across light/dark worlds without supplying explicit `text` or `surface`.
    if of_brand("/colors/bg").is_some() {
        if of_brand("/colors/text").is_none()
            && contrast_ratio(&colors[0], &colors[2]).is_some_and(|ratio| ratio < 4.5)
        {
            colors[2] = high_contrast_text_for(&colors[0]).to_string();
        }
        if of_brand("/colors/surface").is_none() {
            let bg_light = hex_luminance(&colors[0]).is_some_and(|l| l > 0.38);
            let base_light = hex_luminance(base.colors[0]).is_some_and(|l| l > 0.38);
            if bg_light != base_light {
                colors[1] = if bg_light {
                    "#EAE6DE".to_string()
                } else {
                    "#1A1C21".to_string()
                };
            }
        }
    }
    let face = |(family, weight): (&str, f64)| Face {
        family: family.to_string(),
        source: String::new(),
        weight,
        style: "normal".to_string(),
    };
    let brand_feel = of_brand("/motion");
    let mut motion = feel_named(feel.or(brand_feel).unwrap_or(base.feel));
    if let (Some(intensity), None, None) = (base.intensity, feel, brand_feel) {
        motion.intensity = intensity;
    }
    Ok(Style {
        look: base.name,
        brand: of_brand("/name").map(str::to_string),
        frame,
        scale: frame.scale(),
        sizes,
        colors,
        faces: faces.unwrap_or_else(|| Faces {
            display: face(base.display),
            body: face(base.body),
        }),
        feel: motion,
        background: base.background,
        tracking: base.tracking,
    })
}

/// Seconds for a named duration band; `position` from 0 to 1 picks a point in it.
pub fn duration_of(band: &str, position: f64) -> f64 {
    let (low, high) = match band {
        "micro" => (0.15, 0.3),
        "emphasis" => (0.7, 1.0),
        "hero" => (1.0, 2.0),
        _ => (0.5, 0.9),
    };
    round_to(low + (high - low) * position.clamp(0.0, 1.0), 2)
}

/// The curve of an easing name (enter, exit, move, hero) at a strength from 0 to 1.
pub fn easing_of(name: &str, intensity: f64) -> [f64; 4] {
    let curve = match name {
        "exit" => [0.3, 0.0, 0.8, 0.15],
        "hero" => [0.4, 0.14, 0.3, 1.0],
        _ => [0.5, 0.0, 0.0, 1.0],
    };
    let level = intensity.clamp(0.0, 1.0);
    if level == 0.5 {
        return curve;
    }
    let strength = 0.4 + 1.2 * level;
    let bend = |x: f64, y: f64| round((x + strength * (y - x)).clamp(0.0, 1.0));
    let [x1, y1, x2, y2] = curve;
    [x1, bend(x1, y1), x2, bend(x2, y2)]
}
