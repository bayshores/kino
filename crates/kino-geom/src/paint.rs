//! Colors (hex, RGB/RGBA, HSL/HSLA, named), gradients, paint interpolation, and drop-shadow interpolation.

use serde::{Deserialize, Serialize};

use crate::GeomError;
use crate::bounds::BoundingBox;
use crate::matrix::Point;

const SAME_OFFSET: f64 = 1e-9;
const GRAY_CHROMA: f64 = 0.2;
const VIVID_CHROMA: f64 = 0.5;
const MIN_CONTRAST: f64 = 1.5;
const LIGHTNESS_STEP: f64 = 0.35;
const MIN_VISIBLE_ALPHA: f64 = 64.0;

pub const SHADOW_LIMIT_OFFSET: f64 = 1_000_000.0;
pub const SHADOW_LIMIT_BLUR: f64 = 10_000.0;

#[inline]
fn js_round(v: f64) -> f64 {
    (v + 0.5).floor()
}

/// Parsed 8-bit sRGB color with alpha flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
    pub has_alpha: bool,
}

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8, has_alpha: bool) -> Self {
        Self {
            r,
            g,
            b,
            a,
            has_alpha,
        }
    }

    pub const fn to_f64_array(self) -> [f64; 4] {
        [self.r as f64, self.g as f64, self.b as f64, self.a as f64]
    }

    /// Formats as lowercase hex (`#rrggbb` or `#rrggbbaa` when `self.has_alpha`).
    pub fn to_hex(self) -> String {
        if self.has_alpha {
            format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, self.a)
        } else {
            format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
        }
    }

    /// Formats as `rgb(r, g, b)` or `rgba(r, g, b, a)`.
    pub fn to_rgb_string(self) -> String {
        if self.has_alpha && self.a < 255 {
            let alpha = ((self.a as f64 / 255.0) * 1000.0).round() / 1000.0;
            format!("rgba({}, {}, {}, {})", self.r, self.g, self.b, alpha)
        } else {
            format!("rgb({}, {}, {})", self.r, self.g, self.b)
        }
    }

    /// Formats as `hsl(h, s%, l%)` or `hsla(h, s%, l%, a)`.
    pub fn to_hsl_string(self) -> String {
        let [h, s, l] = rgb_to_hsl([self.r as f64, self.g as f64, self.b as f64]);
        let h_r = js_round(h);
        let s_r = js_round(s * 100.0);
        let l_r = js_round(l * 100.0);
        if self.has_alpha && self.a < 255 {
            let alpha = ((self.a as f64 / 255.0) * 1000.0).round() / 1000.0;
            format!("hsla({h_r}, {s_r}%, {l_r}%, {alpha})")
        } else {
            format!("hsl({h_r}, {s_r}%, {l_r}%)")
        }
    }
}

/// Looks up one of kino's supported CSS named colors (lowercase).
pub fn named_color(name: &str) -> Option<&'static str> {
    match name {
        "black" => Some("#000000"),
        "white" => Some("#ffffff"),
        "red" => Some("#ff0000"),
        "green" => Some("#008000"),
        "blue" => Some("#0000ff"),
        "yellow" => Some("#ffff00"),
        "cyan" | "aqua" => Some("#00ffff"),
        "magenta" | "fuchsia" => Some("#ff00ff"),
        "gray" | "grey" => Some("#808080"),
        "silver" => Some("#c0c0c0"),
        "maroon" => Some("#800000"),
        "olive" => Some("#808000"),
        "lime" => Some("#00ff00"),
        "teal" => Some("#008080"),
        "navy" => Some("#000080"),
        "purple" => Some("#800080"),
        "orange" => Some("#ffa500"),
        "pink" => Some("#ffc0cb"),
        "coral" => Some("#ff7f50"),
        "crimson" => Some("#dc143c"),
        "gold" => Some("#ffd700"),
        "khaki" => Some("#f0e68c"),
        "violet" => Some("#ee82ee"),
        "indigo" => Some("#4b0082"),
        "beige" => Some("#f5f5dc"),
        "tan" => Some("#d2b48c"),
        "salmon" => Some("#fa8072"),
        "tomato" => Some("#ff6347"),
        "turquoise" => Some("#40e0d0"),
        "orchid" => Some("#da70d6"),
        "plum" => Some("#dda0dd"),
        "skyblue" => Some("#87ceeb"),
        "darkblue" => Some("#00008b"),
        "darkgreen" => Some("#006400"),
        "darkgray" | "darkgrey" => Some("#a9a9a9"),
        "lightgray" | "lightgrey" => Some("#d3d3d3"),
        "slategray" => Some("#708090"),
        "slateblue" => Some("#6a5acd"),
        "rebeccapurple" => Some("#663399"),
        _ => None,
    }
}

/// True if `s` is a valid hex color string (`#rgb`, `#rgba`, `#rrggbb`, `#rrggbbaa`).
pub fn is_solid_paint(s: &str) -> bool {
    let Some(rest) = s.strip_prefix('#') else {
        return false;
    };
    matches!(rest.len(), 3 | 4 | 6 | 8) && rest.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Parses a hex color string (`#rgb`, `#rgba`, `#rrggbb`, or `#rrggbbaa`).
pub fn parse_hex_color(color: &str) -> Option<Rgba> {
    if !is_solid_paint(color) {
        return None;
    }
    let digits = &color[1..];
    let hex_byte = |hi: u8, lo: u8| -> u8 {
        let nibble = |b: u8| -> u8 {
            match b {
                b'0'..=b'9' => b - b'0',
                b'a'..=b'f' => b - b'a' + 10,
                b'A'..=b'F' => b - b'A' + 10,
                _ => 0,
            }
        };
        (nibble(hi) << 4) | nibble(lo)
    };
    let bytes = digits.as_bytes();
    match bytes.len() {
        3 => Some(Rgba::new(
            hex_byte(bytes[0], bytes[0]),
            hex_byte(bytes[1], bytes[1]),
            hex_byte(bytes[2], bytes[2]),
            255,
            false,
        )),
        4 => Some(Rgba::new(
            hex_byte(bytes[0], bytes[0]),
            hex_byte(bytes[1], bytes[1]),
            hex_byte(bytes[2], bytes[2]),
            hex_byte(bytes[3], bytes[3]),
            true,
        )),
        6 => Some(Rgba::new(
            hex_byte(bytes[0], bytes[1]),
            hex_byte(bytes[2], bytes[3]),
            hex_byte(bytes[4], bytes[5]),
            255,
            false,
        )),
        8 => Some(Rgba::new(
            hex_byte(bytes[0], bytes[1]),
            hex_byte(bytes[2], bytes[3]),
            hex_byte(bytes[4], bytes[5]),
            hex_byte(bytes[6], bytes[7]),
            true,
        )),
        _ => None,
    }
}

/// A hex color written with 6 or 8 digits: `#rgb` and `#rgba` are spelled out, longer ones stay
/// as they were written. `None` when it is not a hex color.
pub fn long_hex(color: &str) -> Option<String> {
    let parsed = parse_hex_color(color)?;
    Some(if color.len() < 7 {
        parsed.to_hex()
    } else {
        color.to_string()
    })
}

/// WCAG relative luminance of a hex color, 0 (black) to 1 (white). Alpha is not counted.
pub fn hex_luminance(color: &str) -> Option<f64> {
    let c = parse_hex_color(color)?;
    Some(relative_luminance([c.r as f64, c.g as f64, c.b as f64]))
}

/// Formats `[r, g, b, a]` (0..=255 floats, clamped and rounded) into lowercase hex.
pub fn format_hex_color(rgba: [f64; 4], has_alpha: bool) -> String {
    let ch = |v: f64| js_round(v).clamp(0.0, 255.0) as u8;
    let r = ch(rgba[0]);
    let g = ch(rgba[1]);
    let b = ch(rgba[2]);
    if has_alpha {
        let a = ch(rgba[3]);
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}")
    }
}

/// Parses hex, `rgb(...)`, `rgba(...)`, `hsl(...)`, `hsla(...)`, `transparent`, `none`, or named CSS colors.
pub fn parse_css_color(input: &str) -> Option<Rgba> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "transparent" || lower == "none" {
        return Some(Rgba::new(0, 0, 0, 0, true));
    }
    if let Some(hex) = named_color(&lower) {
        return parse_hex_color(hex);
    }
    if lower.starts_with('#') {
        return parse_hex_color(&lower);
    }
    if let Some(inner) = lower
        .strip_prefix("rgba(")
        .or_else(|| lower.strip_prefix("rgb("))
        .and_then(|s| s.strip_suffix(')'))
    {
        let normalized = inner.replace('/', ",");
        let parts: Vec<&str> = normalized
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|p| !p.is_empty())
            .collect();
        if parts.len() != 3 && parts.len() != 4 {
            return None;
        }
        let parse_rgb_chan = |s: &str| -> Option<u8> {
            if let Some(pct) = s.strip_suffix('%') {
                let v: f64 = pct.parse().ok()?;
                if !v.is_finite() {
                    return None;
                }
                Some(js_round(v.clamp(0.0, 100.0) * 2.55) as u8)
            } else {
                let v: f64 = s.parse().ok()?;
                if !v.is_finite() {
                    return None;
                }
                Some(js_round(v.clamp(0.0, 255.0)) as u8)
            }
        };
        let r = parse_rgb_chan(parts[0])?;
        let g = parse_rgb_chan(parts[1])?;
        let b = parse_rgb_chan(parts[2])?;
        let (a, has_alpha) = if parts.len() == 4 {
            let alpha_frac = parse_alpha_component(parts[3])?;
            (js_round(alpha_frac * 255.0).clamp(0.0, 255.0) as u8, true)
        } else {
            (255, false)
        };
        return Some(Rgba::new(r, g, b, a, has_alpha));
    }
    if let Some(inner) = lower
        .strip_prefix("hsla(")
        .or_else(|| lower.strip_prefix("hsl("))
        .and_then(|s| s.strip_suffix(')'))
    {
        let normalized = inner.replace('/', ",");
        let parts: Vec<&str> = normalized
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|p| !p.is_empty())
            .collect();
        if parts.len() != 3 && parts.len() != 4 {
            return None;
        }
        let h_raw = parts[0].strip_suffix("deg").unwrap_or(parts[0]);
        let h: f64 = h_raw.parse().ok()?;
        let s: f64 = parts[1].strip_suffix('%')?.parse().ok()?;
        let l: f64 = parts[2].strip_suffix('%')?.parse().ok()?;
        if !h.is_finite() || !s.is_finite() || !l.is_finite() {
            return None;
        }
        let rgb = hsl_to_rgb([h, (s / 100.0).clamp(0.0, 1.0), (l / 100.0).clamp(0.0, 1.0)]);
        let (a, has_alpha) = if parts.len() == 4 {
            let alpha_frac = parse_alpha_component(parts[3])?;
            (js_round(alpha_frac * 255.0).clamp(0.0, 255.0) as u8, true)
        } else {
            (255, false)
        };
        return Some(Rgba::new(
            js_round(rgb[0]).clamp(0.0, 255.0) as u8,
            js_round(rgb[1]).clamp(0.0, 255.0) as u8,
            js_round(rgb[2]).clamp(0.0, 255.0) as u8,
            a,
            has_alpha,
        ));
    }
    None
}

fn parse_alpha_component(s: &str) -> Option<f64> {
    if let Some(pct) = s.strip_suffix('%') {
        let v: f64 = pct.parse().ok()?;
        if !v.is_finite() {
            return None;
        }
        Some(v.clamp(0.0, 100.0) / 100.0)
    } else {
        let v: f64 = s.parse().ok()?;
        if !v.is_finite() {
            return None;
        }
        Some(v.clamp(0.0, 1.0))
    }
}

/// Converts `[r, g, b]` in `0..=255` to `[hue_deg, saturation_0_1, lightness_0_1]`.
pub fn rgb_to_hsl(rgb: [f64; 3]) -> [f64; 3] {
    let red = rgb[0] / 255.0;
    let green = rgb[1] / 255.0;
    let blue = rgb[2] / 255.0;
    let max = red.max(green).max(blue);
    let min = red.min(green).min(blue);
    let lightness = (max + min) / 2.0;
    if max == min {
        return [0.0, 0.0, lightness];
    }
    let delta = max - min;
    let saturation = if lightness > 0.5 {
        delta / (2.0 - max - min)
    } else {
        delta / (max + min)
    };
    let hue = if max == red {
        (green - blue) / delta + if green < blue { 6.0 } else { 0.0 }
    } else if max == green {
        (blue - red) / delta + 2.0
    } else {
        (red - green) / delta + 4.0
    };
    [hue * 60.0, saturation, lightness]
}

/// Converts `[hue_deg, saturation_0_1, lightness_0_1]` to `[r, g, b]` in `0..=255`.
pub fn hsl_to_rgb(hsl: [f64; 3]) -> [f64; 3] {
    let [hue, saturation, lightness] = hsl;
    let chroma = (1.0 - (2.0 * lightness - 1.0).abs()) * saturation;
    let section = (((hue % 360.0) + 360.0) % 360.0) / 60.0;
    let second = chroma * (1.0 - ((section % 2.0) - 1.0).abs());
    let (r, g, b) = if section < 1.0 {
        (chroma, second, 0.0)
    } else if section < 2.0 {
        (second, chroma, 0.0)
    } else if section < 3.0 {
        (0.0, chroma, second)
    } else if section < 4.0 {
        (0.0, second, chroma)
    } else if section < 5.0 {
        (second, 0.0, chroma)
    } else {
        (chroma, 0.0, second)
    };
    let m = lightness - chroma / 2.0;
    [(r + m) * 255.0, (g + m) * 255.0, (b + m) * 255.0]
}

/// Gradient geometry type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GradientKind {
    Linear,
    Radial,
}

/// Single color stop in a gradient (`offset` in `0..=1`, `color` hex string).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GradientStop {
    pub offset: f64,
    pub color: String,
}

/// Linear or radial gradient paint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GradientPaint {
    #[serde(rename = "type")]
    pub kind: GradientKind,
    pub angle: f64,
    pub stops: Vec<GradientStop>,
}

impl GradientPaint {
    pub fn is_valid(&self) -> bool {
        self.stops.len() >= 2
            && self
                .stops
                .iter()
                .all(|s| s.offset.is_finite() && is_solid_paint(&s.color))
    }
}

/// Paint value: solid hex color or linear/radial gradient.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Paint {
    Solid(String),
    Gradient(GradientPaint),
}

/// Absolute start/end points of a gradient in layer-space pixels.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GradientEndpoints {
    pub start: Point,
    pub end: Point,
}

#[inline]
fn finite_or_zero(value: f64) -> f64 {
    if value.is_finite() { value } else { 0.0 }
}

/// Uses the local box for collapsed centerline axes while retaining other path coordinates.
pub fn path_gradient_bounds(bounds: BoundingBox, local_box: BoundingBox) -> BoundingBox {
    BoundingBox::new(
        if bounds.width > 0.0 {
            bounds.x
        } else {
            finite_or_zero(local_box.x)
        },
        if bounds.height > 0.0 {
            bounds.y
        } else {
            finite_or_zero(local_box.y)
        },
        if bounds.width > 0.0 {
            bounds.width
        } else {
            finite_or_zero(local_box.width)
        },
        if bounds.height > 0.0 {
            bounds.height
        } else {
            finite_or_zero(local_box.height)
        },
    )
}

/// Computes absolute layer-space endpoints for a linear or radial gradient inside `bounds`.
pub fn gradient_coordinates(gradient: &GradientPaint, bounds: BoundingBox) -> GradientEndpoints {
    let x = finite_or_zero(bounds.x);
    let y = finite_or_zero(bounds.y);
    let width = finite_or_zero(bounds.width);
    let height = finite_or_zero(bounds.height);
    let center_x = x + width / 2.0;
    let center_y = y + height / 2.0;

    if gradient.kind == GradientKind::Radial {
        return GradientEndpoints {
            start: Point::new(center_x, center_y),
            end: Point::new(center_x, center_y - width / 2.0),
        };
    }

    let angle = finite_or_zero(gradient.angle) * std::f64::consts::PI / 180.0;
    let raw_cos = angle.cos();
    let raw_sin = angle.sin();
    let cos = if raw_cos.abs() < 1e-12 { 0.0 } else { raw_cos };
    let sin = if raw_sin.abs() < 1e-12 { 0.0 } else { raw_sin };
    let dist_x = if cos == 0.0 {
        f64::INFINITY
    } else {
        (width / (2.0 * cos)).abs()
    };
    let dist_y = if sin == 0.0 {
        f64::INFINITY
    } else {
        (height / (2.0 * sin)).abs()
    };
    let distance = dist_x.min(dist_y);
    let dx = cos * distance;
    let dy = sin * distance;
    GradientEndpoints {
        start: Point::new(center_x - dx, center_y - dy),
        end: Point::new(center_x + dx, center_y + dy),
    }
}

#[inline]
fn mix_number(from: f64, to: f64, progress: f64) -> f64 {
    from + (to - from) * progress
}

#[inline]
fn mix_rgba(from: [f64; 4], to: [f64; 4], progress: f64) -> [f64; 4] {
    [
        mix_number(from[0], to[0], progress),
        mix_number(from[1], to[1], progress),
        mix_number(from[2], to[2], progress),
        mix_number(from[3], to[3], progress),
    ]
}

/// Interpolates two hex colors in sRGB without premultiplied alpha.
pub fn mix_hex_color(from: &str, to: &str, progress: f64) -> Option<String> {
    let a = parse_hex_color(from)?;
    let b = parse_hex_color(to)?;
    Some(format_hex_color(
        mix_rgba(a.to_f64_array(), b.to_f64_array(), progress),
        a.has_alpha || b.has_alpha,
    ))
}

#[derive(Debug, Clone)]
struct NumericStop {
    offset: f64,
    rgba: [f64; 4],
    has_alpha: bool,
}

fn read_stops(gradient: &GradientPaint) -> Vec<NumericStop> {
    gradient
        .stops
        .iter()
        .map(|s| {
            let c = parse_hex_color(&s.color).unwrap_or(Rgba::new(0, 0, 0, 255, false));
            NumericStop {
                offset: s.offset.clamp(0.0, 1.0),
                rgba: c.to_f64_array(),
                has_alpha: c.has_alpha,
            }
        })
        .collect()
}

/// Merges two offset lists while preserving hard-edge multiplicity.
pub fn union_offsets(first: &[f64], second: &[f64]) -> Vec<f64> {
    let group_offsets = |offsets: &[f64]| -> Vec<(f64, usize)> {
        let mut sorted = offsets.to_vec();
        sorted.sort_by(|a, b| a.total_cmp(b));
        let mut result: Vec<(f64, usize)> = Vec::new();
        for offset in sorted {
            if let Some(last) = result.last_mut()
                && (last.0 - offset).abs() <= SAME_OFFSET
            {
                last.1 += 1;
                continue;
            }
            result.push((offset, 1));
        }
        result
    };
    let mut merged = group_offsets(first);
    merged.extend(group_offsets(second));
    merged.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut union: Vec<(f64, usize)> = Vec::new();
    for (offset, count) in merged {
        if let Some(last) = union.last_mut()
            && (last.0 - offset).abs() <= SAME_OFFSET
        {
            last.1 = last.1.max(count);
            continue;
        }
        union.push((offset, count));
    }
    let mut out = Vec::new();
    for (offset, count) in union {
        for _ in 0..count {
            out.push(offset);
        }
    }
    out
}

fn resample_stops(stops: &[NumericStop], offsets: &[f64]) -> Vec<NumericStop> {
    let mut result = Vec::with_capacity(offsets.len());
    let mut index = 0;
    while index < offsets.len() {
        let offset = offsets[index];
        let mut copies = 1;
        while index + copies < offsets.len()
            && (offsets[index + copies] - offset).abs() <= SAME_OFFSET
        {
            copies += 1;
        }
        let here: Vec<&NumericStop> = stops
            .iter()
            .filter(|s| (s.offset - offset).abs() <= SAME_OFFSET)
            .collect();
        for copy in 0..copies {
            if !here.is_empty() {
                let stop = here[copy.min(here.len() - 1)];
                result.push(NumericStop {
                    offset,
                    rgba: stop.rgba,
                    has_alpha: stop.has_alpha,
                });
                continue;
            }
            let after = stops.iter().position(|s| s.offset > offset);
            match after {
                Some(0) => {
                    let edge = &stops[0];
                    result.push(NumericStop {
                        offset,
                        rgba: edge.rgba,
                        has_alpha: edge.has_alpha,
                    });
                }
                None => {
                    let edge = stops.last().unwrap();
                    result.push(NumericStop {
                        offset,
                        rgba: edge.rgba,
                        has_alpha: edge.has_alpha,
                    });
                }
                Some(idx) => {
                    let left = &stops[idx - 1];
                    let right = &stops[idx];
                    let progress = (offset - left.offset) / (right.offset - left.offset);
                    result.push(NumericStop {
                        offset,
                        rgba: mix_rgba(left.rgba, right.rgba, progress),
                        has_alpha: left.has_alpha || right.has_alpha,
                    });
                }
            }
        }
        index += copies;
    }
    result
}

/// Resamples a gradient at `offsets`.
pub fn resample_gradient(
    gradient: &GradientPaint,
    offsets: &[f64],
) -> Result<GradientPaint, GeomError> {
    if !gradient.is_valid() {
        return Err(GeomError::InvalidColor(
            "resample_gradient needs a valid linear or radial gradient.".to_string(),
        ));
    }
    let clamped: Vec<f64> = offsets.iter().map(|o| o.clamp(0.0, 1.0)).collect();
    let stops = resample_stops(&read_stops(gradient), &clamped)
        .into_iter()
        .map(|s| GradientStop {
            offset: s.offset,
            color: format_hex_color(s.rgba, s.has_alpha),
        })
        .collect();
    Ok(GradientPaint {
        kind: gradient.kind,
        angle: finite_or_zero(gradient.angle),
        stops,
    })
}

/// Promotes a solid hex color into a gradient matching `geometry`'s type, angle, and stop offsets.
pub fn solid_as_gradient(
    color: &str,
    geometry: &GradientPaint,
) -> Result<GradientPaint, GeomError> {
    if !is_solid_paint(color) || !geometry.is_valid() {
        return Err(GeomError::InvalidColor(
            "solid_as_gradient needs a hex color and a valid gradient.".to_string(),
        ));
    }
    Ok(GradientPaint {
        kind: geometry.kind,
        angle: finite_or_zero(geometry.angle),
        stops: geometry
            .stops
            .iter()
            .map(|s| GradientStop {
                offset: s.offset.clamp(0.0, 1.0),
                color: color.to_string(),
            })
            .collect(),
    })
}

fn mix_gradients(from: &GradientPaint, to: &GradientPaint, progress: f64) -> GradientPaint {
    let from_stops = read_stops(from);
    let to_stops = read_stops(to);
    let pairs: Vec<(NumericStop, NumericStop)> = if from_stops.len() == to_stops.len() {
        from_stops.into_iter().zip(to_stops).collect()
    } else {
        let from_off: Vec<f64> = from_stops.iter().map(|s| s.offset).collect();
        let to_off: Vec<f64> = to_stops.iter().map(|s| s.offset).collect();
        let offsets = union_offsets(&from_off, &to_off);
        let a = resample_stops(&from_stops, &offsets);
        let b = resample_stops(&to_stops, &offsets);
        a.into_iter().zip(b).collect()
    };

    let mut previous = 0.0_f64;
    let stops: Vec<GradientStop> = pairs
        .into_iter()
        .map(|(a, b)| {
            previous = previous.max(mix_number(a.offset, b.offset, progress).clamp(0.0, 1.0));
            GradientStop {
                offset: previous,
                color: format_hex_color(
                    mix_rgba(a.rgba, b.rgba, progress),
                    a.has_alpha || b.has_alpha,
                ),
            }
        })
        .collect();

    let from_angle = finite_or_zero(from.angle);
    let to_angle = finite_or_zero(to.angle);
    if from.kind == to.kind {
        GradientPaint {
            kind: from.kind,
            angle: mix_number(from_angle, to_angle, progress),
            stops,
        }
    } else {
        let linear_angle = if from.kind == GradientKind::Linear {
            from_angle
        } else {
            to_angle
        };
        GradientPaint {
            kind: if progress < 0.5 { from.kind } else { to.kind },
            angle: linear_angle,
            stops,
        }
    }
}

/// Interpolates between two paints (solid <-> solid, solid <-> gradient, gradient <-> gradient).
pub fn interpolate_paint(from: &Paint, to: &Paint, progress: f64) -> Paint {
    match (from, to) {
        (Paint::Solid(a), Paint::Solid(b)) => {
            if let Some(mixed) = mix_hex_color(a, b, progress) {
                Paint::Solid(mixed)
            } else if progress >= 1.0 {
                to.clone()
            } else {
                from.clone()
            }
        }
        (Paint::Gradient(a), Paint::Gradient(b)) => {
            if !a.is_valid() || !b.is_valid() {
                return if progress >= 1.0 {
                    to.clone()
                } else {
                    from.clone()
                };
            }
            if progress == 0.0 {
                return from.clone();
            }
            if progress == 1.0 {
                return to.clone();
            }
            Paint::Gradient(mix_gradients(a, b, progress))
        }
        (Paint::Solid(a), Paint::Gradient(b)) => {
            if !is_solid_paint(a) || !b.is_valid() {
                return if progress >= 1.0 {
                    to.clone()
                } else {
                    from.clone()
                };
            }
            if progress == 0.0 {
                return from.clone();
            }
            if progress == 1.0 {
                return to.clone();
            }
            let ag = solid_as_gradient(a, b).unwrap();
            Paint::Gradient(mix_gradients(&ag, b, progress))
        }
        (Paint::Gradient(a), Paint::Solid(b)) => {
            if !a.is_valid() || !is_solid_paint(b) {
                return if progress >= 1.0 {
                    to.clone()
                } else {
                    from.clone()
                };
            }
            if progress == 0.0 {
                return from.clone();
            }
            if progress == 1.0 {
                return to.clone();
            }
            let bg = solid_as_gradient(b, a).unwrap();
            Paint::Gradient(mix_gradients(a, &bg, progress))
        }
    }
}

fn relative_luminance(rgb: [f64; 3]) -> f64 {
    let linear = |value: f64| -> f64 {
        let ch = value / 255.0;
        if ch <= 0.04045 {
            ch / 12.92
        } else {
            ((ch + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2])
}

fn luminance_contrast(a: [f64; 3], b: [f64; 3]) -> f64 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (light, dark) = if la >= lb { (la, lb) } else { (lb, la) };
    (light + 0.05) / (dark + 0.05)
}

/// WCAG contrast ratio between two hex colors (1 to 21).
pub fn contrast_ratio(a: &str, b: &str) -> Option<f64> {
    let fa = parse_hex_color(a)?;
    let fb = parse_hex_color(b)?;
    Some(luminance_contrast(
        [fa.r as f64, fa.g as f64, fa.b as f64],
        [fb.r as f64, fb.g as f64, fb.b as f64],
    ))
}

/// Returns a visibly contrasting hex color.
pub fn contrasting_color(color: &str) -> String {
    let Some(parsed) = parse_hex_color(color) else {
        return "#ff6b3d".to_string();
    };
    let rgb = [parsed.r as f64, parsed.g as f64, parsed.b as f64];
    let alpha = parsed.a as f64;
    let [hue, saturation, lightness] = rgb_to_hsl(rgb);
    let chroma = (rgb[0].max(rgb[1]).max(rgb[2]) - rgb[0].min(rgb[1]).min(rgb[2])) / 255.0;
    let moved_lightness = if lightness < 0.5 {
        lightness + LIGHTNESS_STEP
    } else {
        lightness - LIGHTNESS_STEP
    };
    let room = 1.0 - (2.0 * moved_lightness - 1.0).abs();
    let moved_saturation = if room > 0.0 {
        (chroma / room).min(1.0)
    } else {
        0.0
    };
    let next = if chroma < GRAY_CHROMA {
        hsl_to_rgb([hue, moved_saturation, moved_lightness])
    } else {
        let candidate = hsl_to_rgb([hue + 180.0, saturation, lightness]);
        if chroma < VIVID_CHROMA && luminance_contrast(candidate, rgb) < MIN_CONTRAST {
            hsl_to_rgb([hue + 180.0, moved_saturation, moved_lightness])
        } else {
            candidate
        }
    };
    let visible_alpha = if alpha < MIN_VISIBLE_ALPHA {
        255.0
    } else {
        alpha
    };
    format_hex_color(
        [next[0], next[1], next[2], visible_alpha],
        parsed.has_alpha && visible_alpha == alpha,
    )
}

/// Replaces every color in `paint` with `contrasting_color`.
pub fn contrasting_paint(paint: &Paint) -> Paint {
    match paint {
        Paint::Gradient(g) if g.is_valid() => Paint::Gradient(GradientPaint {
            kind: g.kind,
            angle: finite_or_zero(g.angle),
            stops: g
                .stops
                .iter()
                .map(|s| GradientStop {
                    offset: s.offset,
                    color: contrasting_color(&s.color),
                })
                .collect(),
        }),
        Paint::Solid(c) if is_solid_paint(c) => Paint::Solid(contrasting_color(c)),
        _ => Paint::Solid(contrasting_color("#000000")),
    }
}

// --- Drop Shadow Interpolation ---

/// Drop shadow parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Shadow {
    pub color: String,
    pub x: f64,
    pub y: f64,
    pub blur: f64,
}

impl Shadow {
    pub fn default_drop_shadow() -> Self {
        Self {
            color: "#000000".to_string(),
            x: 0.0,
            y: 4.0,
            blur: 12.0,
        }
    }

    pub fn sanitized(&self) -> Self {
        Self {
            color: self.color.clone(),
            x: finite_or_zero(self.x),
            y: finite_or_zero(self.y),
            blur: finite_or_zero(self.blur).max(0.0),
        }
    }
}

/// Same shadow with 0 alpha.
pub fn transparent_shadow(shadow: &Shadow) -> Shadow {
    let copy = shadow.sanitized();
    let parsed = parse_hex_color(&copy.color);
    let rgb = match parsed {
        Some(c) => [c.r as f64, c.g as f64, c.b as f64],
        None => [0.0, 0.0, 0.0],
    };
    Shadow {
        color: format_hex_color([rgb[0], rgb[1], rgb[2], 0.0], true),
        ..copy
    }
}

/// Interpolates between two optional drop shadows at `progress`.
pub fn interpolate_shadow(
    from: Option<&Shadow>,
    to: Option<&Shadow>,
    progress: f64,
) -> Option<Shadow> {
    let a = from.map(Shadow::sanitized);
    let b = to.map(Shadow::sanitized);
    if a.is_none() && b.is_none() {
        return None;
    }
    if progress == 0.0 {
        return a;
    }
    if progress == 1.0 {
        return b;
    }
    let start = match &a {
        Some(s) => s.clone(),
        None => transparent_shadow(b.as_ref().unwrap()),
    };
    let end = match &b {
        Some(s) => s.clone(),
        None => transparent_shadow(a.as_ref().unwrap()),
    };
    let color = mix_hex_color(&start.color, &end.color, progress).unwrap_or_else(|| {
        if progress >= 1.0 {
            end.color.clone()
        } else {
            start.color.clone()
        }
    });
    Some(Shadow {
        color,
        x: mix_number(start.x, end.x, progress),
        y: mix_number(start.y, end.y, progress),
        blur: mix_number(start.blur, end.blur, progress).max(0.0),
    })
}

/// Returns a shadow color's alpha in `0..=1` (1 for colors without alpha).
pub fn shadow_alpha(color: &str) -> f64 {
    parse_hex_color(color)
        .map(|c| c.a as f64 / 255.0)
        .unwrap_or(1.0)
}

/// Returns `color` with alpha replaced by `alpha` (`0..=1`); full alpha omits alpha hex digits.
pub fn with_shadow_alpha(color: &str, alpha: f64) -> String {
    let parsed = parse_hex_color(if is_solid_paint(color) {
        color
    } else {
        "#000000"
    })
    .unwrap();
    let value = if alpha.is_finite() {
        alpha.clamp(0.0, 1.0)
    } else {
        1.0
    };
    if value >= 1.0 {
        format_hex_color(parsed.to_f64_array(), false)
    } else {
        format_hex_color(
            [
                parsed.r as f64,
                parsed.g as f64,
                parsed.b as f64,
                value * 255.0,
            ],
            true,
        )
    }
}

/// Computes preset `(from, to)` shadow values for a new Shadow animation.
pub fn shadow_preset_values(layer_shadow: Option<&Shadow>) -> (Option<Shadow>, Shadow) {
    let Some(from) = layer_shadow.map(Shadow::sanitized) else {
        return (None, Shadow::default_drop_shadow());
    };
    let flat = from.x == 0.0 && from.y == 0.0 && from.blur == 0.0;
    let to = if flat {
        let def = Shadow::default_drop_shadow();
        Shadow {
            color: from.color.clone(),
            x: def.x,
            y: def.y,
            blur: def.blur,
        }
    } else {
        Shadow {
            color: from.color.clone(),
            x: (from.x * 2.0).clamp(-SHADOW_LIMIT_OFFSET, SHADOW_LIMIT_OFFSET),
            y: (from.y * 2.0).clamp(-SHADOW_LIMIT_OFFSET, SHADOW_LIMIT_OFFSET),
            blur: (from.blur * 2.0).clamp(0.0, SHADOW_LIMIT_BLUR),
        }
    };
    (Some(from), to)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_hex_rgb_rgba_hsl_and_format() {
        let h = parse_hex_color("#f0a").unwrap();
        assert_eq!(h, Rgba::new(255, 0, 170, 255, false));
        assert_eq!(h.to_hex(), "#ff00aa");
        assert_eq!(long_hex("#F0a8").as_deref(), Some("#ff00aa88"));
        assert_eq!(long_hex("#18181C").as_deref(), Some("#18181C"));
        assert_eq!(long_hex("#ff"), None);
        assert_eq!(hex_luminance("#fff"), hex_luminance("#ffffffff"));
        assert!((hex_luminance("#fff").unwrap() - 1.0).abs() < 1e-9);
        assert_eq!(
            (hex_luminance("#0000"), hex_luminance("white")),
            (Some(0.0), None)
        );

        let r = parse_css_color("rgba(255, 128, 0, 0.5)").unwrap();
        assert_eq!((r.r, r.g, r.b, r.a), (255, 128, 0, 128));
        assert!(r.has_alpha);

        let hsl = parse_css_color("hsl(120, 100%, 50%)").unwrap();
        assert_eq!((hsl.r, hsl.g, hsl.b), (0, 255, 0));
        assert_eq!(hsl.to_hsl_string(), "hsl(120, 100%, 50%)");
    }

    #[test]
    fn gradient_coordinates_45_deg_reaches_square_corners() {
        let grad = GradientPaint {
            kind: GradientKind::Linear,
            angle: 45.0,
            stops: vec![
                GradientStop {
                    offset: 0.0,
                    color: "#000000".to_string(),
                },
                GradientStop {
                    offset: 1.0,
                    color: "#ffffff".to_string(),
                },
            ],
        };
        let ep = gradient_coordinates(&grad, BoundingBox::new(0.0, 0.0, 100.0, 100.0));
        assert!((ep.start.x - 0.0).abs() < 1e-6);
        assert!((ep.start.y - 0.0).abs() < 1e-6);
        assert!((ep.end.x - 100.0).abs() < 1e-6);
        assert!((ep.end.y - 100.0).abs() < 1e-6);
    }

    #[test]
    fn interpolate_solid_to_gradient_and_mismatched_stops() {
        let grad3 = Paint::Gradient(GradientPaint {
            kind: GradientKind::Linear,
            angle: 90.0,
            stops: vec![
                GradientStop {
                    offset: 0.0,
                    color: "#000000".to_string(),
                },
                GradientStop {
                    offset: 0.5,
                    color: "#ff0000".to_string(),
                },
                GradientStop {
                    offset: 1.0,
                    color: "#ffffff".to_string(),
                },
            ],
        });
        let solid = Paint::Solid("#0000ff".to_string());
        let mid = interpolate_paint(&solid, &grad3, 0.5);
        match mid {
            Paint::Gradient(g) => {
                assert_eq!(g.stops.len(), 3);
                assert_eq!(g.stops[0].color, "#000080");
                assert_eq!(g.stops[1].color, "#800080");
                assert_eq!(g.stops[2].color, "#8080ff");
            }
            _ => panic!("expected gradient"),
        }
    }

    #[test]
    fn interpolate_shadow_fades_in_place_from_none() {
        let target = Shadow {
            color: "#112233".to_string(),
            x: 10.0,
            y: 20.0,
            blur: 8.0,
        };
        let mid = interpolate_shadow(None, Some(&target), 0.5).unwrap();
        assert_eq!(mid.x, 10.0);
        assert_eq!(mid.y, 20.0);
        assert_eq!(mid.blur, 8.0);
        assert_eq!(mid.color, "#11223380");
    }

    #[test]
    fn js_parity_gradients_contrast_and_shadows() {
        let ep = gradient_coordinates(
            &GradientPaint {
                kind: GradientKind::Linear,
                angle: 30.0,
                stops: Vec::new(),
            },
            BoundingBox::new(10.0, 20.0, 200.0, 100.0),
        );
        assert!((ep.start.x - 23.397459621556123).abs() < 1e-12);
        assert!((ep.start.y - 20.0).abs() < 1e-12);
        assert!((ep.end.x - 196.60254037844388).abs() < 1e-12);
        assert!((ep.end.y - 120.0).abs() < 1e-12);

        assert!((contrast_ratio("#112233", "#eeeeee").unwrap() - 13.918162630466938).abs() < 1e-12);
        assert_eq!(contrasting_color("#112233"), "#6a7b8c");
        assert_eq!(contrasting_color("#808080"), "#272727");

        let from = Paint::Gradient(GradientPaint {
            kind: GradientKind::Linear,
            angle: 0.0,
            stops: vec![
                GradientStop {
                    offset: 0.0,
                    color: "#ff0000".to_string(),
                },
                GradientStop {
                    offset: 1.0,
                    color: "#0000ff".to_string(),
                },
            ],
        });
        let to = Paint::Gradient(GradientPaint {
            kind: GradientKind::Radial,
            angle: 90.0,
            stops: vec![
                GradientStop {
                    offset: 0.0,
                    color: "#00ff00".to_string(),
                },
                GradientStop {
                    offset: 0.4,
                    color: "#ffff00".to_string(),
                },
                GradientStop {
                    offset: 1.0,
                    color: "#ffffff".to_string(),
                },
            ],
        });
        let mixed = interpolate_paint(&from, &to, 0.4);
        match mixed {
            Paint::Gradient(g) => {
                assert_eq!(g.kind, GradientKind::Linear);
                assert_eq!(g.angle, 0.0);
                assert_eq!(g.stops.len(), 3);
                assert_eq!(g.stops[0].color, "#996600");
                assert_eq!(g.stops[1].color, "#c2663d");
                assert_eq!(g.stops[2].color, "#6666ff");
            }
            _ => panic!("expected gradient"),
        }

        let sh = interpolate_shadow(
            Some(&Shadow {
                color: "#11223380".to_string(),
                x: 2.0,
                y: 4.0,
                blur: 6.0,
            }),
            Some(&Shadow {
                color: "#445566ff".to_string(),
                x: 10.0,
                y: 20.0,
                blur: 14.0,
            }),
            0.25,
        )
        .unwrap();
        assert_eq!(sh.color, "#1e2f40a0");
        assert_eq!(sh.x, 4.0);
        assert_eq!(sh.y, 8.0);
        assert_eq!(sh.blur, 8.0);
    }
}
