//! Reusable GPUI UI primitives enforcing kino's exact shared geometry and color tokens.
//!
//! Screen modules should compose these helpers instead of inventing ad-hoc pixel heights,
//! border weights, or theme-dependent ink colors.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, BorderStyle, Bounds, BoxShadow, Corners, Div, Edges, ElementId, FontWeight, Hsla,
    MouseButton, PaintQuad, PathBuilder, Pixels, Point, SharedString, Stateful, Window, canvas,
    div, hsla, linear_color_stop, linear_gradient, point, prelude::*, px, size, transparent_black,
};

use crate::motion::{HoverWash, MotionSpec, Tween, WashTone, hover_wash, mix, tween_on};
use crate::state::{DockLayout, VoiceState};
use crate::theme::{BundledFonts, Geometry, KinoTheme, ThemeMode, hex, hexa};

/// Optical glass backlight tone used on crystal buttons, AuroFlow surfaces, and floating pods.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrystalTone {
    Neutral,
    Sapphire,
    SeaGlass,
    Amber,
    Crimson,
}

/// Four physical optical materials rendered by `optical_surface_backdrop` and `paint_optical_surface`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpticalMaterial {
    /// Smoked frosted Tahoe Liquid Glass (`sheet`: elevated sheet/dock shadow, `over_stage`:
    /// dark-backdrop-aware smoked crystal for floating controls over dark stage footage).
    LiquidGlass { sheet: bool, over_stage: bool },
    /// Deep obsidian-tinted backlit luminous crystal with internal glow pool and diagonal cool sheen.
    AuroFlow(CrystalTone),
    /// Recessed anodized brushed metal with anisotropic sheen at `x = 0.35 * w` and micro-striations.
    BrushedMetal,
    /// Domed convex crystal lens (`sapphire = false`: white jewel, `sapphire = true`: sapphire jewel).
    SoftCapLens { sapphire: bool },
}

fn auro_palette(tone: CrystalTone, theme: &KinoTheme) -> (Hsla, Hsla, Hsla, Hsla, Hsla, Hsla) {
    match tone {
        CrystalTone::Sapphire => (
            theme.auro_sapphire_top,
            theme.auro_sapphire_bottom,
            theme.auro_sapphire_pool,
            theme.auro_sapphire_sheen,
            theme.auro_sapphire_rim,
            theme.auro_sapphire_shadow,
        ),
        CrystalTone::SeaGlass => (
            theme.auro_seaglass_top,
            theme.auro_seaglass_bottom,
            theme.auro_seaglass_pool,
            theme.auro_seaglass_sheen,
            theme.auro_seaglass_rim,
            theme.auro_seaglass_shadow,
        ),
        CrystalTone::Amber => (
            theme.auro_tungsten_top,
            theme.auro_tungsten_bottom,
            theme.auro_tungsten_pool,
            theme.auro_tungsten_sheen,
            theme.auro_tungsten_rim,
            theme.auro_tungsten_shadow,
        ),
        CrystalTone::Crimson => match theme.mode {
            ThemeMode::Dark => (
                hex(0x380c10),
                hex(0x200709),
                hexa(0xff5b4f99),
                hexa(0xffc8c45c),
                hexa(0xff8a8099),
                hexa(0x280508b8),
            ),
            ThemeMode::Light => (
                hex(0xc9251c),
                hex(0x991812),
                hexa(0xff6e6394),
                hexa(0xffdad666),
                hexa(0xff9e96aa),
                hexa(0x6e120d44),
            ),
        },
        CrystalTone::Neutral => (
            theme.glass_top,
            theme.glass_bottom,
            theme.glass_specular,
            theme.glass_specular,
            theme.glass_rim,
            theme.glass_shadow,
        ),
    }
}

/// Multi-stop cast drop shadows matching each physical `OpticalMaterial`.
/// Attach to an outer `Div` (with `.shadow(...)`) when the container uses `.overflow_hidden()`,
/// or let `optical_surface_backdrop` paint them directly on non-clipped containers.
pub fn optical_drop_shadows(
    material: OpticalMaterial,
    tall: bool,
    theme: &KinoTheme,
) -> Vec<BoxShadow> {
    if crate::theme::matte_look() {
        // Only floating sheets (menus, popovers) cast a shadow.
        return match material {
            OpticalMaterial::LiquidGlass { sheet: true, .. } => vec![BoxShadow {
                color: gpui::hsla(0.0, 0.0, 0.0, 0.45),
                offset: point(px(0.0), px(12.0)),
                blur_radius: px(32.0),
                spread_radius: px(-6.0),
                inset: false,
            }],
            _ => Vec::new(),
        };
    }
    if theme.reduce_transparency {
        return match material {
            OpticalMaterial::BrushedMetal => Vec::new(),
            OpticalMaterial::LiquidGlass { sheet: true, .. } => vec![BoxShadow {
                color: theme.glass_shadow,
                offset: point(px(0.0), px(8.0)),
                blur_radius: px(18.0),
                spread_radius: px(-3.0),
                inset: false,
            }],
            _ => vec![BoxShadow {
                color: theme.glass_shadow,
                offset: point(px(0.0), px(3.0)),
                blur_radius: px(8.0),
                spread_radius: px(-2.0),
                inset: false,
            }],
        };
    }

    match material {
        OpticalMaterial::LiquidGlass { sheet, over_stage } => {
            let dark_style = theme.mode == ThemeMode::Dark || over_stage;
            if sheet {
                vec![
                    BoxShadow {
                        color: if dark_style {
                            hexa(0x000000c4)
                        } else {
                            hexa(0x12161f2e)
                        },
                        offset: point(px(0.0), px(22.0)),
                        blur_radius: px(44.0),
                        spread_radius: px(-8.0),
                        inset: false,
                    },
                    BoxShadow {
                        color: if dark_style {
                            hexa(0x00000070)
                        } else {
                            hexa(0x12161f1a)
                        },
                        offset: point(px(0.0), px(4.0)),
                        blur_radius: px(10.0),
                        spread_radius: px(0.0),
                        inset: false,
                    },
                ]
            } else {
                vec![
                    BoxShadow {
                        color: if dark_style {
                            hexa(0x000000b0)
                        } else {
                            hexa(0x12161f2a)
                        },
                        offset: point(px(0.0), px(12.0)),
                        blur_radius: px(26.0),
                        spread_radius: px(-4.0),
                        inset: false,
                    },
                    BoxShadow {
                        color: if dark_style {
                            hexa(0x00000066)
                        } else {
                            hexa(0x12161f18)
                        },
                        offset: point(px(0.0), px(2.0)),
                        blur_radius: px(6.0),
                        spread_radius: px(0.0),
                        inset: false,
                    },
                ]
            }
        }
        OpticalMaterial::AuroFlow(tone) => {
            if matches!(tone, CrystalTone::Neutral) {
                return optical_drop_shadows(
                    OpticalMaterial::LiquidGlass {
                        sheet: false,
                        over_stage: false,
                    },
                    tall,
                    theme,
                );
            }
            let (_, _, _, _, _, shadow_color) = auro_palette(tone, theme);
            if tall {
                vec![
                    BoxShadow {
                        color: shadow_color,
                        offset: point(px(0.0), px(14.0)),
                        blur_radius: px(28.0),
                        spread_radius: px(-4.0),
                        inset: false,
                    },
                    BoxShadow {
                        color: if theme.mode == ThemeMode::Dark {
                            hexa(0x00000066)
                        } else {
                            hexa(0x12161f1c)
                        },
                        offset: point(px(0.0), px(2.0)),
                        blur_radius: px(6.0),
                        spread_radius: px(0.0),
                        inset: false,
                    },
                ]
            } else {
                vec![BoxShadow {
                    color: if theme.mode == ThemeMode::Dark {
                        hexa(0x00000088)
                    } else {
                        hexa(0x12161f28)
                    },
                    offset: point(px(0.0), px(6.0)),
                    blur_radius: px(16.0),
                    spread_radius: px(-2.0),
                    inset: false,
                }]
            }
        }
        OpticalMaterial::BrushedMetal => Vec::new(),
        OpticalMaterial::SoftCapLens { .. } => vec![
            BoxShadow {
                color: theme.lens_shadow,
                offset: point(px(0.0), px(6.0)),
                blur_radius: px(14.0),
                spread_radius: px(-2.0),
                inset: false,
            },
            BoxShadow {
                color: if theme.mode == ThemeMode::Dark {
                    hexa(0x00000055)
                } else {
                    hexa(0x12161f1e)
                },
                offset: point(px(0.0), px(1.5)),
                blur_radius: px(3.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ],
    }
}

/// Paints a single rounded outline quad using `window.paint_quad`.
#[inline]
fn paint_rounded_rim(
    bounds: Bounds<Pixels>,
    corners: Corners<Pixels>,
    color: Hsla,
    window: &mut Window,
) {
    window.paint_quad(PaintQuad {
        bounds,
        corner_radii: corners,
        background: transparent_black().into(),
        border_widths: Edges::all(px(1.0)),
        border_color: color,
        border_style: BorderStyle::Solid,
    });
}

/// Slow, unhurried studio-lighting orbital period for luminous anodized keycaps.
pub const MAX_BEZEL_PERIOD_SECS: f32 = 7.0;
/// Precision outer bezel thickness (px) framing the recessed anodized obsidian cap.
pub const MAX_BEZEL_WIDTH: f32 = 1.5;

/// Computed parameters for `paint_luminous_bezel_surface`, exposed for unit tests.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LuminousBezelParams {
    pub angle_deg: f32,
    pub theta: f32,
    pub outer_alpha: f32,
    pub bezel_width: f32,
}

/// Computes calm orbital lighting and restrained outer spill for a luminous bezel surface.
pub fn luminous_bezel_params(
    age: Option<f32>,
    still: bool,
    strength: f32,
    dark_mode: bool,
) -> LuminousBezelParams {
    let s = strength.clamp(0.0, 1.0);
    let base_theta = 135.0_f32.to_radians();
    let (theta, breathe) = if still {
        (base_theta, 0.5)
    } else {
        let elapsed = age.unwrap_or(0.0).max(0.0);
        let t = (elapsed / MAX_BEZEL_PERIOD_SECS) * std::f32::consts::TAU + base_theta;
        (t, 0.5 + 0.5 * (t * 0.5).sin())
    };
    let angle_deg = theta.to_degrees().rem_euclid(360.0);
    let outer_alpha = if dark_mode {
        (0.20 + 0.06 * breathe) * s
    } else {
        (0.13 + 0.05 * breathe) * s
    };
    LuminousBezelParams {
        angle_deg,
        theta,
        outer_alpha,
        bezel_width: MAX_BEZEL_WIDTH,
    }
}

/// Paints a hardware-grade anodized obsidian keycap framed by a precision 1.5px multi-tone
/// illuminated bezel (champagne gold, burnished amber, deep ember, smoked bronze) and
/// GPU-blurred subsurface glow. Zero radar sweeps, zero neon orange haze, zero purple.
pub fn paint_luminous_bezel_surface(
    bounds: Bounds<Pixels>,
    radius: f32,
    age: Option<f32>,
    still: bool,
    strength: f32,
    dark_mode: bool,
    window: &mut Window,
) {
    if age.is_none() {
        return;
    }
    let s = strength.clamp(0.0, 1.0);
    if s <= 0.005 {
        return;
    }
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    if w <= 4.0 || h <= 4.0 {
        return;
    }

    let p = luminous_bezel_params(age, still, s, dark_mode);
    let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
    let corners = Corners::all(px(r));
    let dx = p.theta.cos();
    let dy = p.theta.sin();

    // Warm studio metal palette (no purple).
    let champagne = hex(0xf6d279);
    let amber = hex(0xe37b2c);
    let ember = hex(0xb84323);
    let smoked_bronze = hex(0x3d2418);

    // 1. Restrained outer ambient aura (tight warm spill, never neon fog).
    let outer_shadows = [
        BoxShadow {
            color: amber.opacity(p.outer_alpha),
            offset: point(px(dx * 2.0), px(dy * 2.0)),
            blur_radius: px(10.0),
            spread_radius: px(0.0),
            inset: false,
        },
        BoxShadow {
            color: ember.opacity(p.outer_alpha * 0.72),
            offset: point(px(-dx * 1.5), px(-dy * 1.5)),
            blur_radius: px(12.0),
            spread_radius: px(0.0),
            inset: false,
        },
    ];
    window.paint_drop_shadows(bounds, corners, &outer_shadows);

    // 2. Precision 1.5px 4-tone illuminated bezel (three layered directional passes).
    let bezel_passes = [
        (p.angle_deg, champagne.opacity(s), smoked_bronze.opacity(s)),
        (
            (p.angle_deg + 75.0).rem_euclid(360.0),
            amber.opacity(0.72 * s),
            amber.opacity(0.0),
        ),
        (
            (p.angle_deg + 195.0).rem_euclid(360.0),
            ember.opacity(0.42 * s),
            ember.opacity(0.0),
        ),
    ];
    for (angle, c0, c1) in bezel_passes {
        window.paint_quad(PaintQuad {
            bounds,
            corner_radii: corners,
            background: linear_gradient(
                angle,
                linear_color_stop(c0, 0.0),
                linear_color_stop(c1, 1.0),
            ),
            border_widths: Edges::all(px(0.0)),
            border_color: transparent_black(),
            border_style: BorderStyle::Solid,
        });
    }

    // 3. Recessed deep anodized obsidian cap.
    let bezel = p.bezel_width;
    let inner = Bounds::new(
        point(bounds.origin.x + px(bezel), bounds.origin.y + px(bezel)),
        size(
            px((w - bezel * 2.0).max(0.0)),
            px((h - bezel * 2.0).max(0.0)),
        ),
    );
    let inner_corners = Corners::all(px((r - bezel).max(0.0)));
    let (cap_top, cap_bottom) = if dark_mode {
        (hex(0x1b1816).opacity(s), hex(0x110f0e).opacity(s))
    } else {
        (hex(0x1f1b19).opacity(s), hex(0x131110).opacity(s))
    };
    window.paint_quad(PaintQuad {
        bounds: inner,
        corner_radii: inner_corners,
        background: linear_gradient(
            180.0,
            linear_color_stop(cap_top, 0.0),
            linear_color_stop(cap_bottom, 1.0),
        ),
        border_widths: Edges::all(px(0.0)),
        border_color: transparent_black(),
        border_style: BorderStyle::Solid,
    });

    // 4. Subsurface GPU-blurred internal glow + crisp 1px top inner bevel catchlight.
    let insets = [
        BoxShadow {
            color: hex(0xf5a623).opacity(0.26 * s),
            offset: point(px(dx * 4.5), px(dy * 3.5)),
            blur_radius: px(14.0),
            spread_radius: px(0.0),
            inset: true,
        },
        BoxShadow {
            color: hex(0xc84b24).opacity(0.18 * s),
            offset: point(px(-dx * 3.5), px(-dy * 3.0)),
            blur_radius: px(16.0),
            spread_radius: px(0.0),
            inset: true,
        },
        BoxShadow {
            color: hex(0xfff8eb).opacity(0.11 * s),
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(1.5),
            spread_radius: px(0.0),
            inset: true,
        },
    ];
    window.paint_inset_shadows(inner, inner_corners, &insets);
}

/// Companion to `paint_luminous_bezel_surface` for large hero panels (such as the Director's
/// Slate): keeps the same calm 7s warm multi-tone optical rim (champagne, amber, ember, bronze)
/// while filling the interior with the panel's own dark obsidian or light gallery-paper surface
/// so headline typography stays high-contrast in both themes.
#[allow(clippy::too_many_arguments)]
pub fn paint_luminous_bezel_frame(
    bounds: Bounds<Pixels>,
    radius: f32,
    age: Option<f32>,
    still: bool,
    strength: f32,
    dark_mode: bool,
    surface_top: Hsla,
    surface_bottom: Hsla,
    window: &mut Window,
) {
    if age.is_none() {
        return;
    }
    let s = strength.clamp(0.0, 1.0);
    if s <= 0.005 {
        return;
    }
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    if w <= 8.0 || h <= 8.0 {
        return;
    }

    let p = luminous_bezel_params(age, still, s, dark_mode);
    let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
    let corners = Corners::all(px(r));
    let dx = p.theta.cos();
    let dy = p.theta.sin();

    let champagne = if dark_mode {
        hex(0xf6d279)
    } else {
        hex(0xd49635)
    };
    let amber = hex(0xe37b2c);
    let ember = hex(0xb84323);
    let rim_tail = if dark_mode {
        hex(0x2a1d17)
    } else {
        hex(0xeadfd3)
    };

    // 1. Delicate perimeter bezel passes (thin 1.5px warm light orbit).
    let bezel_passes = [
        (
            p.angle_deg,
            champagne.opacity(0.95 * s),
            rim_tail.opacity(0.85 * s),
        ),
        (
            (p.angle_deg + 80.0).rem_euclid(360.0),
            amber.opacity(0.62 * s),
            amber.opacity(0.0),
        ),
        (
            (p.angle_deg + 200.0).rem_euclid(360.0),
            ember.opacity(0.35 * s),
            ember.opacity(0.0),
        ),
    ];
    for (angle, c0, c1) in bezel_passes {
        window.paint_quad(PaintQuad {
            bounds,
            corner_radii: corners,
            background: linear_gradient(
                angle,
                linear_color_stop(c0, 0.0),
                linear_color_stop(c1, 1.0),
            ),
            border_widths: Edges::all(px(0.0)),
            border_color: transparent_black(),
            border_style: BorderStyle::Solid,
        });
    }

    // 2. Clean panel interior matching the active theme so text contrast stays high.
    let bezel = p.bezel_width;
    let inner = Bounds::new(
        point(bounds.origin.x + px(bezel), bounds.origin.y + px(bezel)),
        size(
            px((w - bezel * 2.0).max(0.0)),
            px((h - bezel * 2.0).max(0.0)),
        ),
    );
    let inner_corners = Corners::all(px((r - bezel).max(0.0)));
    window.paint_quad(PaintQuad {
        bounds: inner,
        corner_radii: inner_corners,
        background: linear_gradient(
            180.0,
            linear_color_stop(surface_top, 0.0),
            linear_color_stop(surface_bottom, 1.0),
        ),
        border_widths: Edges::all(px(0.0)),
        border_color: transparent_black(),
        border_style: BorderStyle::Solid,
    });

    // 3. Restrained edge subsurface warmth (keeps the center crisp and legible).
    let inset_scale = if dark_mode { 1.0 } else { 0.55 };
    let insets = [
        BoxShadow {
            color: hex(0xf5a623).opacity(0.11 * s * inset_scale),
            offset: point(px(dx * 5.0), px(dy * 4.0)),
            blur_radius: px(22.0),
            spread_radius: px(0.0),
            inset: true,
        },
        BoxShadow {
            color: hex(0xc84b24).opacity(0.08 * s * inset_scale),
            offset: point(px(-dx * 4.0), px(-dy * 3.5)),
            blur_radius: px(24.0),
            spread_radius: px(0.0),
            inset: true,
        },
    ];
    window.paint_inset_shadows(inner, inner_corners, &insets);
}

/// Paints the full multi-layer optical material stack directly into `window` at `bounds`.
/// Reusable both via `optical_surface_backdrop` and inside custom canvas primitives (sliders,
/// timeline clips, playhead pills).
pub fn paint_optical_surface(
    bounds: Bounds<Pixels>,
    radius: f32,
    material: OpticalMaterial,
    paint_drop_shadow: bool,
    theme: &KinoTheme,
    window: &mut Window,
) {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    if w <= 0.5 || h <= 0.5 {
        return;
    }

    let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
    let corners = Corners::all(px(r));
    let tall = h >= 36.0;

    if paint_drop_shadow {
        let drops = optical_drop_shadows(material, tall, theme);
        if !drops.is_empty() {
            window.paint_drop_shadows(bounds, corners, &drops);
        }
    }

    // Matte look: one flat fill at most. Plain controls paint nothing at rest; their hover
    // wash is the only shape. Tone lives in the text color, not in a filled pill.
    if crate::theme::matte_look() {
        let clear = gpui::hsla(0.0, 0.0, 0.0, 0.0);
        let circle = (w - h).abs() < 1.0 && r >= h * 0.5 - 0.5;
        let (fill, rim) = match material {
            // Surfaces over the stage photo are dark in both themes: their ink is light.
            OpticalMaterial::LiquidGlass {
                sheet: true,
                over_stage: true,
            } => (hex(0x1b1b1d), gpui::hsla(0.0, 0.0, 1.0, 0.10)),
            OpticalMaterial::LiquidGlass { sheet: true, .. } => (theme.bg2, theme.line),
            OpticalMaterial::LiquidGlass {
                over_stage: true, ..
            } => (hexa(0x111112e6), gpui::hsla(0.0, 0.0, 1.0, 0.10)),
            OpticalMaterial::LiquidGlass { .. } => (clear, clear),
            OpticalMaterial::AuroFlow(CrystalTone::Sapphire) => (theme.fg0.opacity(0.10), clear),
            OpticalMaterial::AuroFlow(_) => (clear, clear),
            OpticalMaterial::BrushedMetal => (theme.fg0.opacity(0.045), clear),
            OpticalMaterial::SoftCapLens { .. } => (theme.fg0, clear),
        };
        if fill.a <= 0.0 && rim.a <= 0.0 {
            return;
        }
        let cap = if circle {
            r
        } else {
            crate::theme::matte_radius(r, h)
        };
        window.paint_quad(PaintQuad {
            bounds,
            corner_radii: Corners::all(px(cap)),
            background: fill.into(),
            border_widths: Edges::all(px(if rim.a > 0.0 { 1.0 } else { 0.0 })),
            border_color: rim,
            border_style: BorderStyle::Solid,
        });
        return;
    }

    // Reduce Transparency mode renders clean opaque surfaces with crisp 1px borders.
    if theme.reduce_transparency {
        let (top, bottom, rim) = match material {
            OpticalMaterial::LiquidGlass { over_stage, .. } => {
                if over_stage {
                    (
                        theme.stage_glass_top,
                        theme.stage_glass_bottom,
                        theme.stage_glass_rim,
                    )
                } else {
                    (theme.glass_top, theme.glass_bottom, theme.glass_rim)
                }
            }
            OpticalMaterial::AuroFlow(tone) => {
                let (top, bottom, _, _, rim, _) = auro_palette(tone, theme);
                (top, bottom, rim)
            }
            OpticalMaterial::BrushedMetal => (theme.metal_top, theme.metal_bottom, theme.metal_rim),
            OpticalMaterial::SoftCapLens { sapphire } => {
                if sapphire {
                    (
                        theme.sapphire_top,
                        theme.sapphire_bottom,
                        theme.sapphire_rim,
                    )
                } else {
                    (hex(0xf4f7fc), hex(0xdce4f0), hex(0xb8c4d6))
                }
            }
        };
        window.paint_quad(PaintQuad {
            bounds,
            corner_radii: corners,
            background: linear_gradient(
                180.0,
                linear_color_stop(top, 0.0),
                linear_color_stop(bottom, 1.0),
            ),
            border_widths: Edges::all(px(1.0)),
            border_color: rim,
            border_style: BorderStyle::Solid,
        });
        return;
    }

    match material {
        OpticalMaterial::LiquidGlass { sheet, over_stage } => {
            let dark_style = theme.mode == ThemeMode::Dark || over_stage;
            let (base_top, base_bottom) = if over_stage {
                (theme.stage_glass_top, theme.stage_glass_bottom)
            } else {
                (theme.glass_top, theme.glass_bottom)
            };

            // 1. Base vertical smoked/frosted body
            window.paint_quad(PaintQuad {
                bounds,
                corner_radii: corners,
                background: linear_gradient(
                    180.0,
                    linear_color_stop(base_top, 0.0),
                    linear_color_stop(base_bottom, 1.0),
                ),
                border_widths: Edges::all(px(0.0)),
                border_color: transparent_black(),
                border_style: BorderStyle::Solid,
            });

            // 2. Top specular shoulder (top 44%, capped at 20px)
            if w > 4.0 && h > 4.0 {
                let shoulder_h = (h * 0.44).clamp(1.0, 20.0);
                let top_r = ((r - 1.0).max(0.0)).min(shoulder_h);
                let shoulder_bounds = Bounds::new(
                    point(bounds.origin.x + px(1.0), bounds.origin.y + px(1.0)),
                    size(px((w - 2.0).max(1.0)), px(shoulder_h)),
                );
                let shoulder_hi = if dark_style {
                    hexa(0xffffff26)
                } else {
                    hexa(0xffffffb8)
                };
                window.paint_quad(PaintQuad {
                    bounds: shoulder_bounds,
                    corner_radii: Corners {
                        top_left: px(top_r),
                        top_right: px(top_r),
                        bottom_left: px(0.0),
                        bottom_right: px(0.0),
                    },
                    background: linear_gradient(
                        180.0,
                        linear_color_stop(shoulder_hi, 0.0),
                        linear_color_stop(hexa(0xffffff00), 1.0),
                    ),
                    border_widths: Edges::all(px(0.0)),
                    border_color: transparent_black(),
                    border_style: BorderStyle::Solid,
                });

                // 3. Bottom internal refraction bounce (bottom 30%, capped at 12px)
                let bounce_h = (h * 0.30).clamp(1.0, 12.0);
                let bot_r = ((r - 1.0).max(0.0)).min(bounce_h);
                let bounce_bounds = Bounds::new(
                    point(
                        bounds.origin.x + px(1.0),
                        bounds.origin.y + px((h - bounce_h - 1.0).max(1.0)),
                    ),
                    size(px((w - 2.0).max(1.0)), px(bounce_h)),
                );
                let bounce_hi = if dark_style {
                    hexa(0xffffff14)
                } else {
                    hexa(0xffffff4c)
                };
                window.paint_quad(PaintQuad {
                    bounds: bounce_bounds,
                    corner_radii: Corners {
                        top_left: px(0.0),
                        top_right: px(0.0),
                        bottom_left: px(bot_r),
                        bottom_right: px(bot_r),
                    },
                    background: linear_gradient(
                        0.0,
                        linear_color_stop(bounce_hi, 0.0),
                        linear_color_stop(hexa(0xffffff00), 1.0),
                    ),
                    border_widths: Edges::all(px(0.0)),
                    border_color: transparent_black(),
                    border_style: BorderStyle::Solid,
                });
            }

            // 4. Multi-stop inset specular & refraction shadows
            let insets = if dark_style {
                [
                    BoxShadow {
                        color: hexa(0xffffff5e),
                        offset: point(px(0.0), px(1.2)),
                        blur_radius: px(1.8),
                        spread_radius: px(0.0),
                        inset: true,
                    },
                    BoxShadow {
                        color: hexa(0xffffff14),
                        offset: point(px(0.0), px(4.0)),
                        blur_radius: px(10.0),
                        spread_radius: px(0.0),
                        inset: true,
                    },
                    BoxShadow {
                        color: hexa(0x00000055),
                        offset: point(px(0.0), px(-1.0)),
                        blur_radius: px(2.0),
                        spread_radius: px(0.0),
                        inset: true,
                    },
                ]
            } else {
                [
                    BoxShadow {
                        color: hexa(0xfffffff2),
                        offset: point(px(0.0), px(1.2)),
                        blur_radius: px(1.8),
                        spread_radius: px(0.0),
                        inset: true,
                    },
                    BoxShadow {
                        color: hexa(0xffffff55),
                        offset: point(px(0.0), px(4.0)),
                        blur_radius: px(10.0),
                        spread_radius: px(0.0),
                        inset: true,
                    },
                    BoxShadow {
                        color: hexa(0x12161f18),
                        offset: point(px(0.0), px(-1.0)),
                        blur_radius: px(2.0),
                        spread_radius: px(0.0),
                        inset: true,
                    },
                ]
            };
            window.paint_inset_shadows(bounds, corners, &insets);

            // 5. Crisp 1px outer rim (+ inner light catchlight rim in Light mode)
            if dark_style {
                let rim = if sheet {
                    hexa(0xffffff42)
                } else {
                    hexa(0xffffff38)
                };
                paint_rounded_rim(bounds, corners, rim, window);
            } else {
                if w > 4.0 && h > 4.0 {
                    let inner_bounds = Bounds::new(
                        point(bounds.origin.x + px(1.0), bounds.origin.y + px(1.0)),
                        size(px(w - 2.0), px(h - 2.0)),
                    );
                    paint_rounded_rim(
                        inner_bounds,
                        Corners::all(px((r - 1.0).max(0.0))),
                        hexa(0xffffffcc),
                        window,
                    );
                }
                paint_rounded_rim(bounds, corners, hexa(0x12161f22), window);
            }
        }
        OpticalMaterial::AuroFlow(tone) => {
            if matches!(tone, CrystalTone::Neutral) {
                paint_optical_surface(
                    bounds,
                    radius,
                    OpticalMaterial::LiquidGlass {
                        sheet: false,
                        over_stage: false,
                    },
                    false,
                    theme,
                    window,
                );
                return;
            }
            let (top, bottom, pool, sheen, rim, _) = auro_palette(tone, theme);
            // Dark theme: a dark body lit from its edges (the tone reads from the rim and a thin
            // inner glow, never from a flat saturated fill). Light theme keeps a fuller body.
            let dark = theme.mode == ThemeMode::Dark;
            let pool_mix = if dark { 0.16 } else { 0.42 };
            let sheen = if dark { sheen.opacity(0.38) } else { sheen };
            let bloom_blur = if dark {
                (h * 0.26).clamp(4.0, 13.0)
            } else {
                16.0
            };
            let bloom_offset = if dark { -1.5 } else { -6.0 };
            let bloom = if dark { pool.opacity(0.42) } else { pool };
            let catch = if dark {
                hexa(0xffffff3d)
            } else {
                hexa(0xffffff85)
            };

            // 1. Deep obsidian-tinted vertical base gradient
            window.paint_quad(PaintQuad {
                bounds,
                corner_radii: corners,
                background: linear_gradient(
                    180.0,
                    linear_color_stop(top, 0.0),
                    linear_color_stop(bottom, 1.0),
                ),
                border_widths: Edges::all(px(0.0)),
                border_color: transparent_black(),
                border_style: BorderStyle::Solid,
            });

            // 2. Internal diagonal luminous pool (135 deg)
            let pool_transparent = Hsla { a: 0.0, ..pool };
            window.paint_quad(PaintQuad {
                bounds,
                corner_radii: corners,
                background: linear_gradient(
                    135.0,
                    linear_color_stop(pool.opacity(pool_mix), 0.0),
                    linear_color_stop(pool_transparent, 0.62),
                ),
                border_widths: Edges::all(px(0.0)),
                border_color: transparent_black(),
                border_style: BorderStyle::Solid,
            });

            // 3. Upper-right diagonal cool specular sheen (215 deg, upper-right to lower-left)
            let sheen_transparent = Hsla { a: 0.0, ..sheen };
            window.paint_quad(PaintQuad {
                bounds,
                corner_radii: corners,
                background: linear_gradient(
                    215.0,
                    linear_color_stop(sheen, 0.0),
                    linear_color_stop(sheen_transparent, 0.72),
                ),
                border_widths: Edges::all(px(0.0)),
                border_color: transparent_black(),
                border_style: BorderStyle::Solid,
            });

            // 4. Bottom luminous internal bloom + top 1px specular catchlight
            let insets = [
                BoxShadow {
                    color: bloom,
                    offset: point(px(0.0), px(bloom_offset)),
                    blur_radius: px(bloom_blur),
                    spread_radius: px(if dark { 0.0 } else { 1.0 }),
                    inset: true,
                },
                BoxShadow {
                    color: catch,
                    offset: point(px(0.0), px(1.2)),
                    blur_radius: px(1.5),
                    spread_radius: px(0.0),
                    inset: true,
                },
            ];
            window.paint_inset_shadows(bounds, corners, &insets);

            // 5. Crisp 1px luminous outer rim
            paint_rounded_rim(bounds, corners, rim, window);
        }
        OpticalMaterial::BrushedMetal => {
            // 1. Base anodized vertical gradient
            window.paint_quad(PaintQuad {
                bounds,
                corner_radii: corners,
                background: linear_gradient(
                    180.0,
                    linear_color_stop(theme.metal_top, 0.0),
                    linear_color_stop(theme.metal_bottom, 1.0),
                ),
                border_widths: Edges::all(px(0.0)),
                border_color: transparent_black(),
                border_style: BorderStyle::Solid,
            });

            // 2. Anisotropic sheen band peaking at x = 0.35 * w
            let split_w = (w * 0.35).clamp(1.0, (w - 1.0).max(1.0));
            let right_w = (w - split_w).max(1.0);
            let peak = if theme.mode == ThemeMode::Dark {
                hexa(0xffffff16)
            } else {
                hexa(0xffffff66)
            };
            let clear = hexa(0xffffff00);
            let left_r = r.min(split_w);
            let right_r = r.min(right_w);

            window.paint_quad(PaintQuad {
                bounds: Bounds::new(bounds.origin, size(px(split_w), bounds.size.height)),
                corner_radii: Corners {
                    top_left: px(left_r),
                    bottom_left: px(left_r),
                    top_right: px(0.0),
                    bottom_right: px(0.0),
                },
                background: linear_gradient(
                    90.0,
                    linear_color_stop(clear, 0.0),
                    linear_color_stop(peak, 1.0),
                ),
                border_widths: Edges::all(px(0.0)),
                border_color: transparent_black(),
                border_style: BorderStyle::Solid,
            });
            window.paint_quad(PaintQuad {
                bounds: Bounds::new(
                    point(bounds.origin.x + px(split_w), bounds.origin.y),
                    size(px(right_w), bounds.size.height),
                ),
                corner_radii: Corners {
                    top_left: px(0.0),
                    bottom_left: px(0.0),
                    top_right: px(right_r),
                    bottom_right: px(right_r),
                },
                background: linear_gradient(
                    90.0,
                    linear_color_stop(peak, 0.0),
                    linear_color_stop(clear, 1.0),
                ),
                border_widths: Edges::all(px(0.0)),
                border_color: transparent_black(),
                border_style: BorderStyle::Solid,
            });

            // 3. Subtle 1px horizontal micro-striations (<= 18 lines, clipped inside rounded corners)
            if h >= 8.0 && w >= 12.0 {
                let count = ((h / 4.5).floor() as usize).clamp(2, 18);
                let striation_color = if theme.mode == ThemeMode::Dark {
                    hexa(0xffffff06)
                } else {
                    hexa(0x12161f08)
                };
                let mut pb = PathBuilder::stroke(px(1.0));
                let usable_h = (h - 4.0).max(1.0);
                let step = usable_h / count as f32;
                let mut any_line = false;
                for idx in 0..count {
                    let ly = 2.0 + (idx as f32 + 0.5) * step;
                    let dist_edge = ly.min(h - ly);
                    let corner_inset = if dist_edge < r {
                        let dy = r - dist_edge;
                        (r - (r * r - dy * dy).max(0.0).sqrt()) + 1.5
                    } else {
                        1.5
                    };
                    let x0 = corner_inset;
                    let x1 = w - corner_inset;
                    if x1 - x0 > 3.0 {
                        pb.move_to(point(bounds.origin.x + px(x0), bounds.origin.y + px(ly)));
                        pb.line_to(point(bounds.origin.x + px(x1), bounds.origin.y + px(ly)));
                        any_line = true;
                    }
                }
                if any_line && let Ok(path) = pb.build() {
                    window.paint_path(path, striation_color);
                }
            }

            // 4. Deep top inset carve + crisp bottom catchlight
            let insets = if theme.mode == ThemeMode::Dark {
                [
                    BoxShadow {
                        color: hexa(0x000000cc),
                        offset: point(px(0.0), px(2.5)),
                        blur_radius: px(7.0),
                        spread_radius: px(0.0),
                        inset: true,
                    },
                    BoxShadow {
                        color: hexa(0xffffff24),
                        offset: point(px(0.0), px(-1.0)),
                        blur_radius: px(0.8),
                        spread_radius: px(0.0),
                        inset: true,
                    },
                ]
            } else {
                [
                    BoxShadow {
                        color: hexa(0x12161f28),
                        offset: point(px(0.0), px(2.0)),
                        blur_radius: px(5.0),
                        spread_radius: px(0.0),
                        inset: true,
                    },
                    BoxShadow {
                        color: hexa(0xffffffcc),
                        offset: point(px(0.0), px(-1.0)),
                        blur_radius: px(0.8),
                        spread_radius: px(0.0),
                        inset: true,
                    },
                ]
            };
            window.paint_inset_shadows(bounds, corners, &insets);

            // 5. Outer rim
            paint_rounded_rim(bounds, corners, theme.metal_rim, window);
        }
        OpticalMaterial::SoftCapLens { sapphire } => {
            let (base_top, base_bottom, caustic, rim, crescent_hi) = if sapphire {
                (
                    theme.lens_sapphire_top,
                    theme.lens_sapphire_bottom,
                    theme.lens_sapphire_caustic,
                    theme.lens_sapphire_rim,
                    hexa(0xffffffa8),
                )
            } else {
                (
                    theme.lens_white_top,
                    theme.lens_white_bottom,
                    theme.lens_white_caustic,
                    theme.lens_white_rim,
                    hexa(0xffffffb8),
                )
            };

            // 1. Convex lens base gradient
            window.paint_quad(PaintQuad {
                bounds,
                corner_radii: corners,
                background: linear_gradient(
                    180.0,
                    linear_color_stop(base_top, 0.0),
                    linear_color_stop(base_bottom, 1.0),
                ),
                border_widths: Edges::all(px(0.0)),
                border_color: transparent_black(),
                border_style: BorderStyle::Solid,
            });

            // 2. Upper-left specular crescent (inset 1.5px, top 46% height)
            if w > 5.0 && h > 5.0 {
                let cap_h = ((h - 3.0) * 0.46).max(2.0);
                let cap_w = (w - 3.0).max(2.0);
                let cap_top_r = ((r - 1.5).max(0.0)).min(cap_h).min(cap_w * 0.5);
                let cap_bot_r = (r * 0.35).min(cap_h * 0.5).min(cap_w * 0.5);
                let cap_bounds = Bounds::new(
                    point(bounds.origin.x + px(1.5), bounds.origin.y + px(1.5)),
                    size(px(cap_w), px(cap_h)),
                );
                window.paint_quad(PaintQuad {
                    bounds: cap_bounds,
                    corner_radii: Corners {
                        top_left: px(cap_top_r),
                        top_right: px(cap_top_r),
                        bottom_left: px(cap_bot_r),
                        bottom_right: px(cap_bot_r),
                    },
                    background: linear_gradient(
                        170.0,
                        linear_color_stop(crescent_hi, 0.0),
                        linear_color_stop(hexa(0xffffff00), 1.0),
                    ),
                    border_widths: Edges::all(px(0.0)),
                    border_color: transparent_black(),
                    border_style: BorderStyle::Solid,
                });
            }

            // 3. Lower-right caustic inset bounce + top catchlight
            let insets = [
                BoxShadow {
                    color: caustic,
                    offset: point(px(-1.5), px(-2.5)),
                    blur_radius: px(5.0),
                    spread_radius: px(0.0),
                    inset: true,
                },
                BoxShadow {
                    color: if sapphire {
                        hexa(0xffffff99)
                    } else {
                        hexa(0xffffffcc)
                    },
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(1.5),
                    spread_radius: px(0.0),
                    inset: true,
                },
            ];
            window.paint_inset_shadows(bounds, corners, &insets);

            // 4. Crisp lens rim
            paint_rounded_rim(bounds, corners, rim, window);
        }
    }
}

/// Reusable `.absolute().inset_0()` canvas backdrop implementing all 4 Tahoe optical materials
/// (`LiquidGlass`, `AuroFlow`, `BrushedMetal`, `SoftCapLens`), respecting `theme.reduce_transparency`.
///
/// Place as the first child of a `.relative()` container so foreground content renders cleanly on top.
pub fn optical_surface_backdrop(
    material: OpticalMaterial,
    radius: f32,
    theme: &KinoTheme,
) -> AnyElement {
    let theme_copy = *theme;
    canvas(
        |_bounds, _window, _cx| (),
        move |bounds, (), window, _cx| {
            paint_optical_surface(bounds, radius, material, true, &theme_copy, window);
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

/// Internal variant that skips outer drop shadows because the wrapping `Div` applies
/// `optical_drop_shadows(...)` directly (so shadows survive `.overflow_hidden()` on the outer `Div`).
fn optical_surface_backdrop_inner(
    material: OpticalMaterial,
    radius: f32,
    theme: &KinoTheme,
) -> AnyElement {
    let theme_copy = *theme;
    canvas(
        |_bounds, _window, _cx| (),
        move |bounds, (), window, _cx| {
            paint_optical_surface(bounds, radius, material, false, &theme_copy, window);
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

/// Builds a multi-layer Tahoe Liquid Glass shadow stack:
/// 1. Inner top specular catchlight rim (`1px` bright edge)
/// 2. Optional inner bottom refraction glow (sapphire / sea-glass / amber)
/// 3. Deep soft floating cast shadow underneath
pub fn glass_shadows(glow: Option<Hsla>, deep: bool, theme: &KinoTheme) -> Vec<BoxShadow> {
    if crate::theme::matte_look() {
        return optical_drop_shadows(
            OpticalMaterial::LiquidGlass {
                sheet: deep,
                over_stage: false,
            },
            deep,
            theme,
        );
    }
    if theme.reduce_transparency {
        return vec![BoxShadow {
            color: theme.glass_shadow,
            offset: point(px(0.0), px(if deep { 6.0 } else { 3.0 })),
            blur_radius: px(if deep { 14.0 } else { 8.0 }),
            spread_radius: px(-2.0),
            inset: false,
        }];
    }
    let mut shadows = optical_drop_shadows(
        OpticalMaterial::LiquidGlass {
            sheet: deep,
            over_stage: false,
        },
        deep,
        theme,
    );
    shadows.push(BoxShadow {
        color: theme.glass_specular,
        offset: point(px(0.0), px(1.2)),
        blur_radius: px(1.8),
        spread_radius: px(0.0),
        inset: true,
    });
    if let Some(glow_color) = glow {
        shadows.push(BoxShadow {
            color: glow_color,
            offset: point(px(0.0), px(-5.0)),
            blur_radius: px(14.0),
            spread_radius: px(0.5),
            inset: true,
        });
    }
    shadows
}

/// Floating smoked Tahoe Liquid Glass pod (partitioned topbar capsules, floating bars).
pub fn liquid_glass_pod(theme: &KinoTheme, radius: f32) -> Div {
    let mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: false,
    };
    div()
        .h(px(Geometry::BTN_H))
        .rounded(px(radius))
        .relative()
        .shadow(optical_drop_shadows(mat, false, theme))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .px(px(6.0))
        // Matte look: the same rounded box as over the Home photo, in the page's own colors,
        // so top bar groups keep their boxes on every screen.
        .when(crate::theme::matte_look(), |d| {
            d.child(page_shelter(theme, radius))
        })
        .when(!crate::theme::matte_look(), |d| {
            d.child(optical_surface_backdrop_inner(mat, radius, theme))
        })
}

/// Floating smoked Tahoe Liquid Glass pod tailored for dark stage backdrops (Home over dark video
/// stays smoked translucent crystal in both Dark and Light modes).
pub fn liquid_glass_stage_pod(theme: &KinoTheme, radius: f32) -> Div {
    let mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: true,
    };
    let matte = crate::theme::matte_look();
    div()
        .h(px(Geometry::BTN_H))
        .rounded(px(radius))
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .px(px(6.0))
        // Matte look: a dark smoked shelter with a faint light edge holds the controls, so they
        // read as one group over any photo instead of loose words on it.
        .when(matte, |d| d.child(stage_shelter(radius)))
        .when(!matte, |d| {
            d.shadow(optical_drop_shadows(mat, false, theme))
                .child(optical_surface_backdrop_inner(mat, radius, theme))
        })
}

/// The matte look's shelter behind top bar controls over the stage photo: a smoked dark fill,
/// a faint light edge and a soft shadow, rounded to `radius` (capped so it is never a pill).
pub fn stage_shelter(radius: f32) -> Div {
    let radius = radius.min(13.0);
    div()
        .absolute()
        .inset_0()
        .rounded(px(radius))
        .bg(hsla(225.0 / 360.0, 0.10, 0.07, 0.62))
        .border_1()
        .border_color(hsla(0.0, 0.0, 1.0, 0.085))
        .shadow(vec![BoxShadow {
            color: hsla(0.0, 0.0, 0.0, 0.28),
            offset: point(px(0.0), px(6.0)),
            blur_radius: px(18.0),
            spread_radius: px(0.0),
            inset: false,
        }])
}

/// Fill and edge of [`page_shelter`]: the raised panel color and the theme's hairline.
fn page_shelter_colors(theme: &KinoTheme) -> (Hsla, Hsla) {
    (theme.bg2, theme.line)
}

/// The matte look's shelter behind top bar controls off the stage photo: the same rounded box
/// as [`stage_shelter`], flat, in the theme's raised panel color with its hairline edge.
pub fn page_shelter(theme: &KinoTheme, radius: f32) -> Div {
    let (fill, edge) = page_shelter_colors(theme);
    div()
        .absolute()
        .inset_0()
        .rounded(px(radius.min(13.0)))
        .bg(fill)
        .border_1()
        .border_color(edge)
}

/// A card that is part of a page (a choice, a shot tray, a reference). Matte look: a faint
/// flat block with no outline, so the page reads as text and space instead of boxes.
pub fn page_card(theme: &KinoTheme, radius: f32) -> Div {
    if crate::theme::matte_look() {
        div()
            .rounded(px(radius.min(10.0)))
            .relative()
            .bg(theme.fg0.opacity(0.045))
    } else {
        liquid_glass_sheet(theme, radius)
    }
}

/// Elevated Tahoe Liquid Glass sheet (Pull-Up Videos Vault, Redo Popover, Inspector surfaces).
pub fn liquid_glass_sheet(theme: &KinoTheme, radius: f32) -> Div {
    let mat = OpticalMaterial::LiquidGlass {
        sheet: true,
        over_stage: false,
    };
    div()
        .rounded(px(radius))
        .relative()
        .shadow(optical_drop_shadows(mat, true, theme))
        .child(optical_surface_backdrop_inner(mat, radius, theme))
}

/// Brushed obsidian/anodized metal recessed well (segmented tracks, machined composers, timeline tray).
pub fn machined_well(theme: &KinoTheme, radius: f32) -> Div {
    let mat = OpticalMaterial::BrushedMetal;
    div()
        .rounded(px(radius))
        .relative()
        .child(optical_surface_backdrop_inner(mat, radius, theme))
}

/// Animated hover and press layer for a button or chip. Add it as a child of the clickable
/// element, after its backdrop and before its label. `tinted` is for filled colored controls.
pub fn control_wash(radius: f32, tinted: bool, theme: &KinoTheme) -> HoverWash {
    let tone = if tinted {
        WashTone::tinted()
    } else {
        WashTone::neutral(theme.mode == ThemeMode::Dark)
    };
    hover_wash("wash", radius, tone)
}

/// The backdrop of a two-state control: the `off` and `on` materials cross-fade over
/// `STATE_TONE` when `active` changes. At rest only one material is drawn.
pub fn state_backdrop(
    off: OpticalMaterial,
    on: OpticalMaterial,
    active: bool,
    radius: f32,
    theme: &KinoTheme,
) -> Tween {
    let theme = *theme;
    tween_on("state-wash", active, move |t| {
        let mut wash = div().absolute().inset_0();
        if t < 0.999 {
            wash = wash.child(optical_surface_backdrop_inner(off, radius, &theme));
        }
        if t > 0.001 {
            wash = wash.child(
                div()
                    .absolute()
                    .inset_0()
                    .opacity(t)
                    .child(optical_surface_backdrop_inner(on, radius, &theme)),
            );
        }
        wash
    })
}

/// A two-state control's words: while `active` changes, the ink mixes from `off_ink` to
/// `on_ink` and the weight switches halfway, without changing the words' width. At rest the
/// words take the control's own ink.
pub fn state_label(
    label: SharedString,
    active: bool,
    ink: (Hsla, Hsla),
    weight: (FontWeight, FontWeight),
) -> Tween {
    tween_on("state-ink", active, move |t| {
        let mut words = steady_words(label, picked_weight(t, weight), weight.1);
        if t > 0.001 && t < 0.999 {
            words = words.text_color(mix(ink.0, ink.1, t));
        }
        words
    })
}

/// The weight of words `t` of the way to picked: the light one until halfway, then the heavy.
pub fn picked_weight(t: f32, (light, heavy): (FontWeight, FontWeight)) -> FontWeight {
    if t >= 0.5 { heavy } else { light }
}

/// Content whose weight changes (picked words turn bold) without its box changing width: an
/// invisible copy built in the heaviest weight holds the room, and the shown copy sits over it,
/// held to its left edge. `build` makes the content and is called twice. Every menu option,
/// chip and tab whose weight follows a state uses this (checked by `ui_rules`).
pub fn steady_weight<E: IntoElement>(
    weight: FontWeight,
    heaviest: FontWeight,
    build: impl Fn() -> E,
) -> Div {
    // Each copy gets its own id, so stateful content (a text swap) keeps one state per copy.
    div()
        .relative()
        .child(
            div()
                .id("steady-room")
                .font_weight(heaviest)
                .opacity(0.0)
                .child(build()),
        )
        .child(
            div()
                .id("steady-shown")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .font_weight(weight)
                .child(build()),
        )
}

/// Words in `weight` that take the room they would in `heaviest` (see `steady_weight`).
pub fn steady_words(
    text: impl Into<SharedString>,
    weight: FontWeight,
    heaviest: FontWeight,
) -> Div {
    let text: SharedString = text.into();
    steady_weight(weight, heaviest, move || {
        div().whitespace_nowrap().child(text.clone())
    })
}

/// An outline over its parent that fades in when `on` and out when not. It takes no room, so a
/// selected card or a focused field never shifts by the border's width. The parent must be
/// `relative()`; `id` keeps the fade apart from other rims in the same parent.
pub fn steady_rim(id: impl Into<ElementId>, on: bool, radius: f32, color: Hsla) -> Tween {
    tween_on(id, on, move |t| {
        div()
            .absolute()
            .inset_0()
            .rounded(px(radius))
            .border_1()
            .border_color(color.opacity(color.a * t))
    })
}

/// Quieter animated hover layer for a card or a list row.
pub fn surface_wash(radius: f32, theme: &KinoTheme) -> HoverWash {
    hover_wash(
        "wash",
        radius,
        WashTone::surface(theme.mode == ThemeMode::Dark),
    )
}

/// Dimensional optical crystal button rendered with `AuroFlow` (or `LiquidGlass` for `Neutral`).
pub fn crystal_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    tone: CrystalTone,
    height: f32,
    theme: &KinoTheme,
) -> Stateful<Div> {
    // New words cross-fade and the button eases to their width, so a count or a status that
    // changes never makes the button (or its neighbors) jump.
    let label: SharedString = label.into();
    crystal_button_words(
        id,
        crate::motion::text_swap("state-label", label),
        tone,
        height,
        theme,
    )
}

/// `crystal_button` with its words built by the caller (for words that change often, such as a
/// running clock, which must hold their room instead of cross-fading).
pub fn crystal_button_words(
    id: impl Into<ElementId>,
    words: impl IntoElement,
    tone: CrystalTone,
    height: f32,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let (mat, fg) = crystal_look(tone, theme);
    let tall = height >= Geometry::BTN_PRIMARY_H;
    let words = words.into_any_element();
    let look_theme = *theme;

    div()
        .id(id)
        .h(px(height))
        .px(px(14.0))
        .rounded(px(999.0))
        .relative()
        .shadow(optical_drop_shadows(mat, tall, theme))
        .text_color(fg)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(7.0))
        .cursor_pointer()
        .child(crate::motion::key_fade(
            "state-wash",
            tone,
            move |old, tone, t| {
                let mut wash = div().absolute().inset_0();
                if let Some(old) = old {
                    let old_mat = crystal_look(old, &look_theme).0;
                    wash = wash.child(optical_surface_backdrop_inner(old_mat, 999.0, &look_theme));
                }
                let new_mat = crystal_look(tone, &look_theme).0;
                wash.child(
                    div()
                        .absolute()
                        .inset_0()
                        .opacity(t)
                        .child(optical_surface_backdrop_inner(new_mat, 999.0, &look_theme)),
                )
            },
        ))
        .child(control_wash(999.0, tone != CrystalTone::Neutral, theme))
        .child(crate::motion::key_fade(
            "state-ink",
            tone,
            move |old, tone, t| {
                let mut ink = div().child(words);
                if let Some(old) = old {
                    let from = crystal_look(old, &look_theme).1;
                    let to = crystal_look(tone, &look_theme).1;
                    ink = ink.text_color(mix(from, to, t));
                }
                ink
            },
        ))
}

/// The material and ink of a crystal button in `tone`.
fn crystal_look(tone: CrystalTone, theme: &KinoTheme) -> (OpticalMaterial, Hsla) {
    match tone {
        CrystalTone::Neutral => (
            OpticalMaterial::LiquidGlass {
                sheet: false,
                over_stage: false,
            },
            theme.fg0,
        ),
        CrystalTone::Sapphire => (OpticalMaterial::AuroFlow(tone), theme.sapphire_ink),
        CrystalTone::SeaGlass => (OpticalMaterial::AuroFlow(tone), theme.lock_ink),
        CrystalTone::Amber => (OpticalMaterial::AuroFlow(tone), theme.redo_ink),
        CrystalTone::Crimson => (OpticalMaterial::AuroFlow(tone), theme.on_rec),
    }
}

/// Morphing Liquid Glass control button:
/// At rest (`morph_t = 0.0`) shows a quiet bespoke geometric symbol; as `morph_t` glides
/// smoothly toward `1.0` on hover, the pill expands smoothly to reveal the plain-English label
/// directly inside the button (zero static tooltip bloat).
#[allow(clippy::too_many_arguments)]
pub fn morphing_glass_control(
    id: impl Into<ElementId>,
    icon: AnyElement,
    label: impl Into<SharedString>,
    morph_t: f32,
    active: bool,
    tone: CrystalTone,
    expanded_label_w: f32,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let t = morph_t.clamp(0.0, 1.0);
    let label_str: SharedString = label.into();
    let label_w = (expanded_label_w * t).max(0.0);
    let show_label = t > 0.04;

    let idle_mat = OpticalMaterial::LiquidGlass {
        sheet: false,
        over_stage: false,
    };
    let idle_fg = if t > 0.05 { theme.fg0 } else { theme.fg_mid };
    let (backdrop_mat, fg) = if active {
        match tone {
            CrystalTone::Sapphire => (
                Some(OpticalMaterial::AuroFlow(CrystalTone::Sapphire)),
                theme.sapphire_ink,
            ),
            CrystalTone::SeaGlass => (
                Some(OpticalMaterial::AuroFlow(CrystalTone::SeaGlass)),
                theme.lock_ink,
            ),
            CrystalTone::Amber => (
                Some(OpticalMaterial::AuroFlow(CrystalTone::Amber)),
                theme.redo_ink,
            ),
            CrystalTone::Crimson => (
                Some(OpticalMaterial::AuroFlow(CrystalTone::Crimson)),
                theme.on_rec,
            ),
            // A neutral toggle that is on stays dark glass with bright ink: only tinted tones
            // light their rim, so the pod never becomes a row of blue buttons.
            CrystalTone::Neutral => (
                Some(OpticalMaterial::LiquidGlass {
                    sheet: false,
                    over_stage: false,
                }),
                theme.fg0,
            ),
        }
    } else {
        (
            Some(OpticalMaterial::LiquidGlass {
                sheet: false,
                over_stage: false,
            }),
            idle_fg,
        )
    };

    let mut btn = div()
        .id(id)
        .h(px(28.0))
        .px(px(8.0 + 4.0 * t))
        .rounded(px(999.0))
        .relative()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(if show_label { 6.0 * t } else { 0.0 }))
        .text_color(fg)
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer();

    if let Some(mat) = backdrop_mat {
        let on_mat = crystal_look(tone, theme).0;
        btn = btn
            .shadow(optical_drop_shadows(mat, false, theme))
            .child(state_backdrop(idle_mat, on_mat, active, 999.0, theme));
    }

    btn = btn.child(control_wash(999.0, false, theme)).child(icon);

    if show_label {
        let on_fg = crystal_look(tone, theme).1;
        btn = btn.child(
            div()
                .w(px(label_w))
                .overflow_hidden()
                .whitespace_nowrap()
                .opacity(((t - 0.12) / 0.88).clamp(0.0, 1.0))
                .child(state_label(
                    label_str,
                    active,
                    (idle_fg, on_fg),
                    (FontWeight::MEDIUM, FontWeight::SEMIBOLD),
                )),
        );
    }

    btn
}

/// Optical Liquid Glass switch (`Pen S1`: `56x30`, `r=999`, `pad=3`, ON = `AuroFlow(SeaGlass)`,
/// OFF = `BrushedMetal`, thumb = `24x24` `SoftCapLens` white crystal lens).
pub fn optical_glass_switch(
    id: impl Into<ElementId>,
    checked: bool,
    slide_t: f32,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let t = slide_t.clamp(0.0, 1.0);
    let track_mat = if checked {
        OpticalMaterial::AuroFlow(CrystalTone::SeaGlass)
    } else {
        OpticalMaterial::BrushedMetal
    };
    let thumb_mat = OpticalMaterial::SoftCapLens { sapphire: false };
    let knob_left = 3.0 + 26.0 * t;

    div()
        .id(id)
        .w(px(56.0))
        .h(px(30.0))
        .rounded(px(999.0))
        .relative()
        .shadow(optical_drop_shadows(track_mat, false, theme))
        .cursor_pointer()
        .child(switch_track(t, theme))
        .child(control_wash(999.0, checked, theme))
        .child(
            div()
                .absolute()
                .top(px(3.0))
                .left(px(knob_left))
                .w(px(24.0))
                .h(px(24.0))
                .rounded(px(999.0))
                .shadow(optical_drop_shadows(thumb_mat, false, theme))
                .child(optical_surface_backdrop_inner(thumb_mat, 999.0, theme)),
        )
}

/// A switch's track: brushed metal when off and sea glass when on, cross-faded by how far the
/// knob has slid (`t`), so the color follows the knob.
fn switch_track(t: f32, theme: &KinoTheme) -> Div {
    let mut track = div().absolute().inset_0();
    // Matte look: the flat materials leave no track to see, so on and off would look alike.
    if crate::theme::matte_look() {
        return track
            .rounded(px(999.0))
            .bg(theme.fg0.opacity(crate::motion::lerp(0.12, 0.42, t)));
    }
    if t < 0.999 {
        track = track.child(optical_surface_backdrop_inner(
            OpticalMaterial::BrushedMetal,
            999.0,
            theme,
        ));
    }
    if t > 0.001 {
        track = track.child(div().absolute().inset_0().opacity(t).child(
            optical_surface_backdrop_inner(
                OpticalMaterial::AuroFlow(CrystalTone::SeaGlass),
                999.0,
                theme,
            ),
        ));
    }
    track
}

/// Paints Pen S2 continuous recessed brushed-metal slider groove (`10px`), luminous sapphire rail
/// (`0.0` width when `frac == 0.0`), and `34x24` domed `SoftCapLens` crystal thumb.
fn paint_optical_slider_track(
    bounds: Bounds<Pixels>,
    frac: f32,
    theme: &KinoTheme,
    window: &mut Window,
) {
    let w = f32::from(bounds.size.width);
    let h = f32::from(bounds.size.height);
    if w <= 12.0 || h <= 4.0 {
        return;
    }

    let frac = frac.clamp(0.0, 1.0);
    let groove_h = 10.0_f32;
    let groove_y = (h - groove_h) * 0.5;
    let groove_bounds = Bounds::new(
        point(bounds.origin.x, bounds.origin.y + px(groove_y)),
        size(px(w), px(groove_h)),
    );

    // 1. 10px BrushedMetal recessed groove
    paint_optical_surface(
        groove_bounds,
        999.0,
        OpticalMaterial::BrushedMetal,
        false,
        theme,
        window,
    );

    // 2. Luminous sapphire continuous rail (exact 0.0 width when frac == 0, zero phantom fill)
    if frac > 0.001 {
        let thumb_w = 34.0_f32.min(w * 0.45);
        let travel = (w - thumb_w).max(0.0);
        let thumb_center_x = thumb_w * 0.5 + travel * frac;
        let fill_w = (thumb_center_x - 1.0).clamp(4.0, (w - 2.0).max(4.0));
        let rail_h = 8.0_f32;
        let rail_bounds = Bounds::new(
            point(
                bounds.origin.x + px(1.0),
                bounds.origin.y + px(groove_y + 1.0),
            ),
            size(px(fill_w), px(rail_h)),
        );
        let rail_bg = if crate::theme::matte_look() {
            linear_gradient(
                90.0,
                linear_color_stop(theme.fg0.opacity(0.9), 0.0),
                linear_color_stop(theme.fg0.opacity(0.9), 1.0),
            )
        } else if theme.reduce_transparency {
            linear_gradient(
                90.0,
                linear_color_stop(theme.sapphire_top, 0.0),
                linear_color_stop(theme.accent, 1.0),
            )
        } else {
            linear_gradient(
                90.0,
                linear_color_stop(hex(0x286ce0), 0.0),
                linear_color_stop(hex(0x76c8ff), 1.0),
            )
        };
        window.paint_quad(PaintQuad {
            bounds: rail_bounds,
            corner_radii: Corners::all(px(rail_h * 0.5)),
            background: rail_bg,
            border_widths: Edges::all(px(0.0)),
            border_color: transparent_black(),
            border_style: BorderStyle::Solid,
        });
    }

    // 3. 34x24 domed SoftCapLens crystal thumb
    let thumb_w = 34.0_f32.min(w * 0.45);
    let thumb_h = 24.0_f32.min(h);
    let thumb_left = (w - thumb_w).max(0.0) * frac;
    let thumb_top = (h - thumb_h) * 0.5;
    let thumb_bounds = Bounds::new(
        point(
            bounds.origin.x + px(thumb_left),
            bounds.origin.y + px(thumb_top),
        ),
        size(px(thumb_w), px(thumb_h)),
    );
    paint_optical_surface(
        thumb_bounds,
        999.0,
        OpticalMaterial::SoftCapLens { sapphire: false },
        true,
        theme,
        window,
    );
}

/// Computes normalized `[0.0, 1.0]` slider fraction from a pointer x coordinate inside `bounds`.
#[inline]
fn slider_fraction_for_pointer(bounds: Bounds<Pixels>, pointer_x: Pixels) -> f32 {
    let w = f32::from(bounds.size.width);
    let thumb_w = 34.0_f32.min(w * 0.45);
    let travel = (w - thumb_w).max(1.0);
    let rel_x = f32::from(pointer_x) - f32::from(bounds.origin.x) - thumb_w * 0.5;
    (rel_x / travel).clamp(0.0, 1.0)
}

/// Optical recessed brushed-metal slider (`Pen S2`: `h=28`, `10px` `BrushedMetal` groove,
/// sapphire gradient rail with `0.0` width at `0%`, and `34x24` `SoftCapLens` crystal thumb).
pub fn optical_glass_slider(value_fraction: f32, width: f32, theme: &KinoTheme) -> Div {
    let frac = value_fraction.clamp(0.0, 1.0);
    let track_w = width.max(72.0);
    let theme_copy = *theme;

    div().w(px(track_w)).h(px(28.0)).relative().child(
        canvas(
            |_bounds, _window, _cx| (),
            move |bounds, (), window, _cx| {
                paint_optical_slider_track(bounds, frac, &theme_copy, window);
            },
        )
        .size_full(),
    )
}

/// What is being dragged while a slider's thumb is held: the slider's id, so only that slider
/// follows the pointer.
struct SliderDrag(ElementId);

/// Interactive `Pen S2` optical glass slider supporting both instant click-to-seek and smooth
/// pointer drag scrubbing. A drag that starts on the slider keeps following the pointer until the
/// button is released, also when the pointer leaves the track. Pass `width: None` to stretch
/// responsively to `w_full()`.
pub fn optical_glass_slider_interactive(
    id: impl Into<ElementId>,
    value_fraction: f32,
    width: Option<f32>,
    theme: &KinoTheme,
    on_change: impl Fn(f32, &mut Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let id: ElementId = id.into();
    let drag_id = id.clone();
    let frac = value_fraction.clamp(0.0, 1.0);
    let theme_copy = *theme;
    let last_bounds: Rc<Cell<Option<Bounds<Pixels>>>> = Rc::new(Cell::new(None));
    let on_change = Rc::new(on_change);

    let paint_bounds = Rc::clone(&last_bounds);
    let down_bounds = Rc::clone(&last_bounds);
    let down_cb = Rc::clone(&on_change);
    let move_cb = Rc::clone(&on_change);

    let mut container = div()
        .id(id.clone())
        .h(px(28.0))
        .relative()
        .cursor_pointer()
        .child(crate::components::control_wash(8.0, false, theme))
        .on_mouse_down(MouseButton::Left, move |event, window, cx| {
            if let Some(bounds) = down_bounds.get() {
                let next = slider_fraction_for_pointer(bounds, event.position.x);
                down_cb(next, window, cx);
            }
        })
        .on_drag(SliderDrag(id), |_, _, _, cx| cx.new(|_| gpui::Empty))
        .on_drag_move::<SliderDrag>(move |drag, window, cx| {
            if drag.drag(cx).0 == drag_id {
                let next = slider_fraction_for_pointer(drag.bounds, drag.event.position.x);
                move_cb(next, window, cx);
            }
        })
        .child(
            canvas(
                move |bounds, _window, _cx| {
                    paint_bounds.set(Some(bounds));
                },
                move |bounds, (), window, _cx| {
                    paint_optical_slider_track(bounds, frac, &theme_copy, window);
                },
            )
            .size_full(),
        );

    container = match width {
        Some(w) => container.w(px(w.max(72.0))),
        None => container.w_full().min_w(px(96.0)),
    };

    container
}

/// Semantic chip tone for `badge_chip`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChipTone {
    Neutral,
    /// Brand `#f7d417` yellow fill paired with fixed `#121212` ink (`theme.on_yellow`).
    Yellow,
    Ok,
    Error,
    /// Active screen recording pill (`#f0281c` fill + `#ffffff` ink).
    Rec,
    /// Multi-agent identity badge paired with fixed `#121212` ink (`theme.on_who`).
    Agent(usize),
}

/// Standard topbar / toolbar worded pill button (`BTN_H = 34px`, Tahoe Liquid Glass).
pub fn top_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let tone = if active {
        CrystalTone::Sapphire
    } else {
        CrystalTone::Neutral
    };
    crystal_button(id, label, tone, Geometry::BTN_H, theme)
}

/// Compact worded button for inline actions (`BTN_COMPACT_H = 32px`, Liquid Glass / AuroFlow pill).
pub fn compact_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let mat = if active {
        OpticalMaterial::AuroFlow(CrystalTone::Sapphire)
    } else {
        OpticalMaterial::LiquidGlass {
            sheet: false,
            over_stage: false,
        }
    };
    let fg = if active {
        theme.sapphire_ink
    } else {
        theme.fg0
    };

    div()
        .id(id)
        .h(px(Geometry::BTN_COMPACT_H))
        .px(px(12.0))
        .rounded(px(999.0))
        .relative()
        .shadow(optical_drop_shadows(mat, false, theme))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(Geometry::GAP))
        .text_color(fg)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer()
        .child(state_backdrop(
            OpticalMaterial::LiquidGlass {
                sheet: false,
                over_stage: false,
            },
            OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
            active,
            999.0,
            theme,
        ))
        .child(control_wash(999.0, active, theme))
        .child(state_label(
            label.into(),
            active,
            (theme.fg0, theme.sapphire_ink),
            (FontWeight::MEDIUM, FontWeight::SEMIBOLD),
        ))
}

/// Optical sapphire crystal primary action button (`Export`, `New video`, `Send`, `Create link`).
/// Never uses flat stark white fills.
pub fn solid_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    primary: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let height = if primary {
        Geometry::BTN_PRIMARY_H
    } else {
        Geometry::BTN_H
    };
    primary_button(id, label, height, theme)
}

/// Flat filled primary action (matte look): the one filled control on a screen.
pub fn primary_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    height: f32,
    theme: &KinoTheme,
) -> Stateful<Div> {
    if !crate::theme::matte_look() {
        return crystal_button(id, label, CrystalTone::Sapphire, height, theme);
    }
    div()
        .id(id)
        .h(px(height))
        .px(px(14.0))
        .rounded(px(7.0))
        .relative()
        .bg(theme.fg0)
        .text_color(theme.bg0)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(7.0))
        .cursor_pointer()
        .child(control_wash(7.0, true, theme))
        .child(label.into())
}

/// Highlighted primary action crystal pill (`Pick 1`, `Pick 2`, decision confirm).
/// Uses `AuroFlow(CrystalTone::Sapphire)` rounded crystal pill instead of flat yellow rectangles.
pub fn yellow_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    primary: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let height = if primary {
        Geometry::BTN_PRIMARY_H
    } else {
        Geometry::BTN_H
    };
    primary_button(id, label, height, theme)
        .px(px(16.0))
        .text_size(px(Geometry::TEXT_BODY))
}

/// Topbar icon-only glass button (`ICON_BTN_W` responsive width x `BTN_H = 34px`).
pub fn icon_button(
    id: impl Into<ElementId>,
    glyph: impl Into<SharedString>,
    active: bool,
    window_w: f32,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let border = if active {
        theme.cta_sapphire_border
    } else {
        theme.tahoe_glass_border
    };
    let bg = if active {
        theme.dock_pill_active
    } else {
        theme.tahoe_glass_bg
    };
    let hover_bg = if active {
        theme.dock_pill_active
    } else {
        theme.tahoe_glass_hover
    };
    let matte = crate::theme::matte_look();
    let clear = gpui::hsla(0.0, 0.0, 0.0, 0.0);
    let (border, bg, hover_bg) = if matte {
        let on = if active {
            theme.fg0.opacity(0.10)
        } else {
            clear
        };
        (clear, on, on)
    } else {
        (border, bg, hover_bg)
    };
    let icon_radius = if matte { 7.0 } else { Geometry::RADIUS_PILL };

    div()
        .id(id)
        .w(px(Geometry::icon_btn_w_for_width(window_w)))
        .h(px(Geometry::BTN_H))
        .rounded(px(icon_radius))
        .flex()
        .items_center()
        .justify_center()
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_color(theme.fg0)
        .text_size(px(Geometry::TEXT_BODY))
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .child(control_wash(icon_radius, false, theme))
        .child(glyph.into())
}

/// Single option inside `segmented_control`. Active segment uses `AuroFlow(Sapphire)` with crisp
/// white bold text in both Dark and Light modes.
pub fn segment_item(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    // Matte look: the chosen item sits on a quiet fill, so its text is the normal ink.
    let on_fg = if crate::theme::matte_look() {
        theme.fg0
    } else {
        hex(0xffffff)
    };
    let fg = if active { on_fg } else { theme.fg1 };
    let off_fg = theme.fg1;

    let mut el = div()
        .id(id)
        .h_full()
        .px(px(12.0))
        .rounded(px(999.0))
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .text_color(fg)
        .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .cursor_pointer();

    if active {
        // Inside `segmented_control` the control's sliding pill is drawn instead of this one.
        el = el.child(crate::motion::slide_probe(
            selection_pill(999.0, theme).absolute().inset_0(),
        ));
    } else {
        let hover_fg = theme.fg0;
        el = el
            .hover(move |s| s.text_color(hover_fg))
            .child(control_wash(999.0, false, theme));
    }

    // The words change ink and weight along with the sliding pill.
    el.child(
        state_label(
            label.into(),
            active,
            (off_fg, on_fg),
            (FontWeight::MEDIUM, FontWeight::BOLD),
        )
        .duration(MotionSpec::SELECT_SLIDE),
    )
}

/// Recessed brushed-obsidian metal segmented switcher (`Mine | Tests | Trash`, `Library | References`).
/// Zero 1px internal dividers.
pub fn segmented_control(items: Vec<Stateful<Div>>, theme: &KinoTheme) -> Div {
    // Matte look: no track around the choices; only the chosen one has a quiet fill.
    let track = if crate::theme::matte_look() {
        div().relative()
    } else {
        machined_well(theme, 999.0)
    };
    let mut container = track
        .h(px(Geometry::BTN_H))
        .p(px(3.0))
        .gap(px(2.0))
        .flex()
        .flex_row()
        .items_center();

    let (thumb, collector) = sliding_selection(999.0, theme);
    container = container.child(thumb);
    for item in items {
        container = container.child(item);
    }

    container.child(collector)
}

/// The two ends of a sliding selection pill for a hand-built group of `segment_item`s: add the
/// first as the group's first child (after its backdrop) and the second as its last child.
pub fn sliding_selection(
    radius: f32,
    theme: &KinoTheme,
) -> (crate::motion::SlideThumb, crate::motion::SlideCollector) {
    let pill_theme = *theme;
    crate::motion::sliding_thumb("selection-thumb", move |size| {
        selection_pill(radius, &pill_theme)
            .w(size.width)
            .h(size.height)
            .into_any_element()
    })
}

/// The sapphire pill behind the picked option of a segmented control or a sidebar list.
pub fn selection_pill(radius: f32, theme: &KinoTheme) -> Div {
    let mat = OpticalMaterial::AuroFlow(CrystalTone::Sapphire);
    div()
        .relative()
        .rounded(px(radius))
        .shadow(optical_drop_shadows(mat, false, theme))
        .child(optical_surface_backdrop_inner(mat, radius, theme))
}

/// Standard open Settings row (`SETTINGS_ROW_MIN_H = 48px`, label left, control right, zero 1px divider).
///
/// Never stacks an eyebrow label above the title; avoids noisy subtitles and stacked boxes.
pub fn setting_row(
    label: impl Into<SharedString>,
    description: Option<SharedString>,
    control: impl IntoElement,
    theme: &KinoTheme,
) -> Div {
    let mut left = div().flex().flex_col().justify_center().gap(px(2.0)).child(
        div()
            .text_size(px(Geometry::TEXT_ROW_TITLE))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.fg0)
            .child(label.into()),
    );

    if let Some(desc) = description
        && !desc.is_empty()
    {
        left = left.child(
            div()
                .text_size(px(Geometry::TEXT_CONTROL_COMPACT))
                .text_color(theme.fg1)
                .child(desc),
        );
    }

    div()
        .w_full()
        .min_h(px(Geometry::SETTINGS_ROW_MIN_H))
        .py(px(8.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(24.0))
        .child(left)
        .child(div().flex_shrink_0().child(control))
}

/// Compact status chip using `DM Mono` (`11px`). Styled as refined frosted crystal pills.
pub fn badge_chip(
    label: impl Into<SharedString>,
    tone: ChipTone,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let (bg, fg, border, agent_bar) = match tone {
        ChipTone::Neutral => (theme.bg1, theme.fg1, theme.line_soft, None),
        ChipTone::Yellow => {
            if theme.mode == ThemeMode::Dark {
                (
                    theme.auro_tungsten_pool.opacity(0.26),
                    theme.redo_ink,
                    theme.auro_tungsten_rim.opacity(0.65),
                    None,
                )
            } else {
                (hexa(0xbd64181f), hex(0x9a4b0b), hexa(0xbd641866), None)
            }
        }
        ChipTone::Ok => (
            theme.lock_glow.opacity(0.45),
            theme.ok,
            theme.lock_rim,
            None,
        ),
        ChipTone::Error => (theme.bg1, theme.err, theme.err, None),
        ChipTone::Rec => (theme.rec, theme.on_rec, theme.rec, None),
        ChipTone::Agent(idx) => (
            theme.glass_top,
            theme.fg0,
            theme.glass_rim,
            Some(theme.agent_color(idx)),
        ),
    };

    let matte = crate::theme::matte_look();
    let clear = gpui::hsla(0.0, 0.0, 0.0, 0.0);
    let (bg, fg, border) = if matte {
        match tone {
            ChipTone::Rec => (bg, fg, border),
            ChipTone::Yellow => (clear, theme.needs_orange, clear),
            ChipTone::Agent(_) => (clear, theme.fg0, clear),
            _ => (clear, fg, clear),
        }
    } else {
        (bg, fg, border)
    };
    let pad_x = if matte && !matches!(tone, ChipTone::Rec) {
        0.0
    } else {
        8.0
    };

    let mut chip = div()
        .px(px(pad_x))
        .py(px(2.5))
        .rounded(px(if matte { 5.0 } else { Geometry::RADIUS_PILL }))
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .font_family(fonts.display.clone())
        .text_size(px(Geometry::TEXT_MONO_CHIP))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(fg)
        .whitespace_nowrap();

    if let Some(bar_color) = agent_bar {
        chip = chip.child(div().w(px(2.5)).h(px(9.0)).rounded(px(999.0)).bg(bar_color));
    }

    chip.child(label.into())
}

/// 1px hairline rule (horizontal or vertical) using `theme.line` or `theme.line_soft`.
pub fn hairline_divider(vertical: bool, soft: bool, theme: &KinoTheme) -> Div {
    let color = if soft { theme.line_soft } else { theme.line };
    if vertical {
        div().w(px(1.0)).h_full().flex_shrink_0().bg(color)
    } else {
        div().h(px(1.0)).w_full().flex_shrink_0().bg(color)
    }
}

/// Unified Tahoe glass / obsidian card panel (with Reduce Transparency fallback).
pub fn card_panel(theme: &KinoTheme, glass: bool) -> Div {
    if crate::theme::matte_look() {
        return div()
            .bg(theme.fg0.opacity(0.035))
            .rounded(px(10.0))
            .p(px(Geometry::INSET));
    }
    if glass {
        div()
            .bg(theme.glass_surface)
            .border_1()
            .border_color(theme.glass_border)
            .rounded(px(Geometry::RADIUS_GLASS))
            .p(px(Geometry::INSET))
    } else {
        div()
            .bg(theme.bg1)
            .border_1()
            .border_color(theme.line)
            .rounded(px(Geometry::RADIUS_CARD))
            .p(px(Geometry::INSET))
    }
}

/// Under-stage agent voice line locked strictly to the video frame's left and right edges.
///
/// Working state: clearer responsive headline (`15-17px` semibold/bold via `window_w`) with a
/// sapphire accent bar.
/// Idle state: quiet and smaller (`13px`) `fg1` text with no highlight bar.
pub fn voice_banner(
    voice: &VoiceState,
    window_w: f32,
    compact: bool,
    trailing: Option<AnyElement>,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let min_h = if compact {
        Geometry::VOICE_MIN_H_COMPACT
    } else {
        Geometry::VOICE_MIN_H
    };

    let active_text = if let Some(render) = &voice.active_render {
        format!("Rendering {} {}%", render.format_label, render.progress_pct)
    } else if let Some(confirm) = &voice.inline_confirm_prompt {
        confirm.clone()
    } else {
        voice.headline.clone()
    };

    let is_highlighted =
        voice.working || voice.active_render.is_some() || voice.inline_confirm_prompt.is_some();

    let message_el = if is_highlighted {
        let base_size = Geometry::voice_working_size_for_width(window_w);
        let working_size = if compact {
            (base_size - 1.0).max(15.0)
        } else {
            base_size
        };
        div()
            .max_w_full()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(9.0))
            .overflow_hidden()
            .child(
                div()
                    .w(px(3.0))
                    .h(px(working_size))
                    .flex_shrink_0()
                    .rounded(px(999.0))
                    .bg(theme.accent),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .font_family(fonts.display.clone())
                    .text_size(px(working_size))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.fg0)
                    .child(active_text),
            )
    } else {
        div()
            .max_w_full()
            .overflow_hidden()
            .text_ellipsis()
            .whitespace_nowrap()
            .font_family(fonts.display.clone())
            .text_size(px(Geometry::TEXT_VOICE_IDLE))
            .font_weight(FontWeight::NORMAL)
            .text_color(theme.fg1)
            .child(active_text)
    };

    let mut row = div()
        .w_full()
        .min_h(px(min_h))
        .pt(px(8.0))
        .pb(px(4.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_row()
                .items_center()
                .child(message_el),
        );

    if let Some(right) = trailing {
        row = row.child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(Geometry::GAP))
                .child(right),
        );
    }

    row
}

/// Exact `18px` timeline layer row shell with sticky left name column and single hairline divider.
pub fn timeline_row_shell(
    label: impl Into<SharedString>,
    label_w: f32,
    selected: bool,
    track_content: impl IntoElement,
    theme: &KinoTheme,
    fonts: &BundledFonts,
) -> Div {
    let name_bg = if selected { theme.bg2 } else { theme.well };
    let name_fg = if selected { theme.fg0 } else { theme.fg_mid };
    let lane_bg = if selected { theme.bg1 } else { theme.well };

    div()
        .w_full()
        .h(px(Geometry::TIMELINE_ROW_H))
        .flex()
        .flex_row()
        .items_center()
        .border_b_1()
        .border_color(theme.line_soft)
        .child(
            div()
                .w(px(label_w))
                .h_full()
                .flex_shrink_0()
                .px(px(8.0))
                .flex()
                .items_center()
                .bg(name_bg)
                .border_r_1()
                .border_color(theme.line)
                .font_family(fonts.display.clone())
                .text_size(px(Geometry::TEXT_MONO_CHIP))
                .text_color(name_fg)
                .overflow_hidden()
                .child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .child(label.into()),
                ),
        )
        .child(
            div()
                .flex_1()
                .h_full()
                .relative()
                .bg(lane_bg)
                .overflow_hidden()
                .child(track_content),
        )
}

/// Horizontal `7px` duration bar placed inside `timeline_row_shell`'s track lane.
pub fn timeline_bar(
    left_px: f32,
    width_px: f32,
    active: bool,
    agent_index: Option<usize>,
    theme: &KinoTheme,
) -> Div {
    let color = if let Some(idx) = agent_index {
        theme.agent_color(idx)
    } else if active {
        theme.bar_active
    } else {
        theme.bar
    };

    div()
        .absolute()
        .top(px(Geometry::TIMELINE_BAR_TOP))
        .left(px(left_px.max(0.0)))
        .w(px(width_px.max(4.0)))
        .h(px(Geometry::TIMELINE_BAR_H))
        .rounded(px(3.0))
        .bg(color)
}

/// Frosted Tahoe Liquid Glass pill capsule used in partitioned Topbar (`34px` tall, `999px` radius).
pub fn tahoe_glass_capsule(theme: &KinoTheme) -> Div {
    liquid_glass_pod(theme, 999.0)
}

/// One `14x14` mark per agent app in the New Video agent menu, so each row shows what it
/// starts: a four-point spark for Auto (kino picks), a ray burst for Claude Code, a terminal
/// prompt for Codex and a lifting arch for Antigravity.
pub fn agent_app_mark(app: &str, color: Hsla) -> Div {
    let app = app.to_ascii_lowercase();
    vector_mark(14.0, 14.0, move |origin, window| {
        let at = |x: f32, y: f32| point(origin.x + px(x), origin.y + px(y));
        match app.as_str() {
            "claude code" => {
                // Ten rays of uneven length around an open middle.
                let mut rays = PathBuilder::stroke(px(1.3));
                for i in 0..10 {
                    let angle = (i as f32 * 36.0 - 78.0).to_radians();
                    let reach = if i % 2 == 0 { 6.0 } else { 5.0 };
                    let (dx, dy) = (angle.cos(), angle.sin());
                    rays.move_to(at(7.0 + dx * 1.5, 7.0 + dy * 1.5));
                    rays.line_to(at(7.0 + dx * reach, 7.0 + dy * reach));
                }
                if let Ok(path) = rays.build() {
                    window.paint_path(path, color);
                }
            }
            "codex" => {
                let mut prompt = PathBuilder::stroke(px(1.5));
                prompt.move_to(at(2.2, 3.4));
                prompt.line_to(at(6.2, 7.0));
                prompt.line_to(at(2.2, 10.6));
                prompt.move_to(at(7.6, 10.9));
                prompt.line_to(at(12.2, 10.9));
                if let Ok(path) = prompt.build() {
                    window.paint_path(path, color);
                }
            }
            "antigravity" => {
                let mut arch = PathBuilder::stroke(px(1.7));
                arch.move_to(at(1.6, 12.2));
                arch.cubic_bezier_to(at(7.0, 2.0), at(4.6, 11.4), at(4.9, 2.0));
                arch.cubic_bezier_to(at(12.4, 12.2), at(9.1, 2.0), at(9.4, 11.4));
                if let Ok(path) = arch.build() {
                    window.paint_path(path, color);
                }
            }
            _ => {
                // Four points with hollowed sides: each side bends in toward the middle.
                let mut spark = PathBuilder::fill();
                spark.move_to(at(7.0, 0.8));
                spark.cubic_bezier_to(at(13.2, 7.0), at(7.0, 4.9), at(9.1, 7.0));
                spark.cubic_bezier_to(at(7.0, 13.2), at(9.1, 7.0), at(7.0, 9.1));
                spark.cubic_bezier_to(at(0.8, 7.0), at(7.0, 9.1), at(4.9, 7.0));
                spark.cubic_bezier_to(at(7.0, 0.8), at(4.9, 7.0), at(7.0, 4.9));
                spark.close();
                if let Ok(path) = spark.build() {
                    window.paint_path(path, color);
                }
            }
        }
    })
}

/// Custom minimal stage-frame geometric mark for the Topbar Stage Edition pill.
pub fn stage_edition_mark(color: Hsla) -> Div {
    div()
        .w(px(12.0))
        .h(px(10.0))
        .rounded(px(2.5))
        .border_1()
        .border_color(color)
        .flex()
        .items_end()
        .justify_end()
        .p(px(1.5))
        .child(div().w(px(4.0)).h(px(2.0)).rounded(px(1.0)).bg(color))
}

/// Custom minimal aspect-ratio frame mark for the New Video format picker.
pub fn aspect_icon_mark(aspect: &str, color: Hsla) -> Div {
    let (w, h) = match aspect {
        "9:16" => (8.0, 12.0),
        "1:1" => (10.0, 10.0),
        "4:5" => (9.0, 11.0),
        _ => (13.0, 9.0),
    };
    div()
        .w(px(14.0))
        .h(px(14.0))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .w(px(w))
                .h(px(h))
                .rounded(px(2.0))
                .border_1()
                .border_color(color),
        )
}

/// Custom crisp geometric starter glyph (no Lucide/Phosphor stock icons).
pub fn starter_icon_mark(index: usize, color: Hsla) -> Div {
    let shell = div()
        .w(px(12.0))
        .h(px(12.0))
        .flex()
        .items_center()
        .justify_center();
    match index {
        // 3D scene: nested architectural cube
        0 => shell.child(
            div()
                .w(px(9.0))
                .h(px(9.0))
                .rounded(px(2.0))
                .border_1()
                .border_color(color)
                .flex()
                .items_center()
                .justify_center()
                .child(div().w(px(3.5)).h(px(3.5)).bg(color)),
        ),
        // Hand-drawn: twin diagonal ink strokes
        1 => shell.child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(div().w(px(9.0)).h(px(1.5)).rounded(px(1.0)).bg(color))
                .child(div().w(px(6.0)).h(px(1.5)).rounded(px(1.0)).bg(color)),
        ),
        // Screen recording: nested display frame
        2 => shell.child(
            div()
                .w(px(10.0))
                .h(px(7.5))
                .rounded(px(1.5))
                .border_1()
                .border_color(color)
                .flex()
                .items_center()
                .justify_center()
                .child(div().w(px(3.0)).h(px(3.0)).rounded(px(1.5)).bg(color)),
        ),
        // Cut-out: silhouetted foreground slab
        3 => shell.child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(1.5))
                .child(div().w(px(4.0)).h(px(4.0)).rounded(px(2.0)).bg(color))
                .child(div().w(px(8.0)).h(px(3.5)).rounded(px(1.5)).bg(color)),
        ),
        // Vector animation: three keyframe diamonds on a precision rail
        _ => shell.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(1.5))
                .child(div().w(px(2.5)).h(px(2.5)).rounded(px(1.0)).bg(color))
                .child(div().w(px(3.5)).h(px(1.5)).bg(color))
                .child(div().w(px(3.0)).h(px(3.0)).rounded(px(1.0)).bg(color)),
        ),
    }
}

/// Helper to draw crisp GPUI vector strokes inside a fixed box via `PathBuilder`.
fn vector_mark(w: f32, h: f32, draw: impl Fn(Point<Pixels>, &mut gpui::Window) + 'static) -> Div {
    div().w(px(w)).h(px(h)).relative().child(
        canvas(
            |_bounds, _window, _cx| (),
            move |bounds, (), window, _cx| {
                draw(bounds.origin, window);
            },
        )
        .size_full(),
    )
}

/// Crisp wide `9x5` geometric downward chevron drawn via `PathBuilder` (never stretched `V`).
pub fn chevron_down_mark(color: Hsla) -> Div {
    vector_mark(10.0, 6.0, move |origin, window| {
        let mut pb = PathBuilder::stroke(px(1.5));
        pb.move_to(point(origin.x + px(1.2), origin.y + px(1.2)));
        pb.line_to(point(origin.x + px(5.0), origin.y + px(4.8)));
        pb.line_to(point(origin.x + px(8.8), origin.y + px(1.2)));
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
    })
}

/// A `10x10` cross for close buttons.
pub fn close_cross_mark(color: Hsla) -> Div {
    vector_mark(10.0, 10.0, move |origin, window| {
        let mut pb = PathBuilder::stroke(px(1.5));
        pb.move_to(point(origin.x + px(1.0), origin.y + px(1.0)));
        pb.line_to(point(origin.x + px(9.0), origin.y + px(9.0)));
        pb.move_to(point(origin.x + px(9.0), origin.y + px(1.0)));
        pb.line_to(point(origin.x + px(1.0), origin.y + px(9.0)));
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
    })
}

/// Crisp wide `9x5` upward chevron for the Pull-Up Videos Vault pill.
pub fn chevron_up_mark(color: Hsla) -> Div {
    vector_mark(10.0, 6.0, move |origin, window| {
        let mut pb = PathBuilder::stroke(px(1.5));
        pb.move_to(point(origin.x + px(1.2), origin.y + px(4.8)));
        pb.line_to(point(origin.x + px(5.0), origin.y + px(1.2)));
        pb.line_to(point(origin.x + px(8.8), origin.y + px(4.8)));
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
    })
}

/// Bespoke hollow double-diamond shutter aperture for Start / Roll triggers (zero arrows).
pub fn start_shutter_mark(color: Hsla) -> Div {
    vector_mark(14.0, 14.0, move |origin, window| {
        let mut outer = PathBuilder::stroke(px(1.5));
        outer.move_to(point(origin.x + px(7.0), origin.y + px(1.3)));
        outer.line_to(point(origin.x + px(12.7), origin.y + px(7.0)));
        outer.line_to(point(origin.x + px(7.0), origin.y + px(12.7)));
        outer.line_to(point(origin.x + px(1.3), origin.y + px(7.0)));
        outer.close();
        if let Ok(path) = outer.build() {
            window.paint_path(path, color);
        }

        let mut inner = PathBuilder::stroke(px(1.2));
        inner.move_to(point(origin.x + px(7.0), origin.y + px(4.3)));
        inner.line_to(point(origin.x + px(9.7), origin.y + px(7.0)));
        inner.line_to(point(origin.x + px(7.0), origin.y + px(9.7)));
        inner.line_to(point(origin.x + px(4.3), origin.y + px(7.0)));
        inner.close();
        if let Ok(path) = inner.build() {
            window.paint_path(path, color.opacity(0.88));
        }
    })
}

/// Bespoke twin chamfered pause blades (or resume prism when paused).
pub fn pause_blades_mark(color: Hsla, paused: bool) -> Div {
    vector_mark(14.0, 14.0, move |origin, window| {
        if paused {
            let mut pb = PathBuilder::fill();
            pb.move_to(point(origin.x + px(4.0), origin.y + px(2.5)));
            pb.line_to(point(origin.x + px(11.5), origin.y + px(7.0)));
            pb.line_to(point(origin.x + px(4.0), origin.y + px(11.5)));
            pb.close();
            if let Ok(path) = pb.build() {
                window.paint_path(path, color);
            }
        } else {
            let mut left = PathBuilder::fill();
            left.move_to(point(origin.x + px(3.5), origin.y + px(2.5)));
            left.line_to(point(origin.x + px(5.8), origin.y + px(2.5)));
            left.line_to(point(origin.x + px(5.8), origin.y + px(11.5)));
            left.line_to(point(origin.x + px(3.5), origin.y + px(11.5)));
            left.close();
            if let Ok(path) = left.build() {
                window.paint_path(path, color);
            }
            let mut right = PathBuilder::fill();
            right.move_to(point(origin.x + px(8.2), origin.y + px(2.5)));
            right.line_to(point(origin.x + px(10.5), origin.y + px(2.5)));
            right.line_to(point(origin.x + px(10.5), origin.y + px(11.5)));
            right.line_to(point(origin.x + px(8.2), origin.y + px(11.5)));
            right.close();
            if let Ok(path) = right.build() {
                window.paint_path(path, color);
            }
        }
    })
}

/// An eye for `Follow edits`: the pupil fills in while the view follows the agent.
pub fn follow_reticle_mark(color: Hsla, active: bool) -> Div {
    vector_mark(14.0, 14.0, move |origin, window| {
        let at = |x: f32, y: f32| point(origin.x + px(x), origin.y + px(y));
        let mut eye = PathBuilder::stroke(px(1.4));
        eye.move_to(at(1.2, 7.0));
        eye.cubic_bezier_to(at(12.8, 7.0), at(4.0, 2.4), at(10.0, 2.4));
        eye.cubic_bezier_to(at(1.2, 7.0), at(10.0, 11.6), at(4.0, 11.6));
        eye.close();
        if let Ok(path) = eye.build() {
            window.paint_path(path, color);
        }
        let pupil = if active {
            PathBuilder::fill()
        } else {
            PathBuilder::stroke(px(1.3))
        };
        if let Ok(path) = circle_path(pupil, at(7.0, 7.0), 2.0).build() {
            window.paint_path(path, color);
        }
    })
}

/// A circle of radius `r` around `center`, from four curves.
fn circle_path(mut pb: PathBuilder, center: Point<Pixels>, r: f32) -> PathBuilder {
    let k = r * 0.552_284_8;
    let at = |x: f32, y: f32| point(center.x + px(x), center.y + px(y));
    pb.move_to(at(r, 0.0));
    pb.cubic_bezier_to(at(0.0, r), at(r, k), at(k, r));
    pb.cubic_bezier_to(at(-r, 0.0), at(-k, r), at(-r, k));
    pb.cubic_bezier_to(at(0.0, -r), at(-r, -k), at(-k, -r));
    pb.cubic_bezier_to(at(r, 0.0), at(k, -r), at(r, -k));
    pb.close();
    pb
}

/// Bespoke precision timeline tracks + playhead needle mark for `Open timeline`.
pub fn timeline_tracks_mark(color: Hsla) -> Div {
    vector_mark(14.0, 14.0, move |origin, window| {
        let mut pb = PathBuilder::stroke(px(1.5));
        pb.move_to(point(origin.x + px(1.5), origin.y + px(3.5)));
        pb.line_to(point(origin.x + px(9.5), origin.y + px(3.5)));
        pb.move_to(point(origin.x + px(4.5), origin.y + px(7.0)));
        pb.line_to(point(origin.x + px(12.5), origin.y + px(7.0)));
        pb.move_to(point(origin.x + px(2.5), origin.y + px(10.5)));
        pb.line_to(point(origin.x + px(11.0), origin.y + px(10.5)));
        if let Ok(path) = pb.build() {
            window.paint_path(path, color);
        }
        let mut needle = PathBuilder::stroke(px(1.4));
        needle.move_to(point(origin.x + px(6.5), origin.y + px(1.5)));
        needle.line_to(point(origin.x + px(6.5), origin.y + px(12.5)));
        if let Ok(path) = needle.build() {
            window.paint_path(path, color);
        }
    })
}

/// Bespoke director slate mark for `Show notes` drawer toggle.
pub fn director_notes_mark(color: Hsla) -> Div {
    vector_mark(14.0, 14.0, move |origin, window| {
        let mut frame = PathBuilder::stroke(px(1.4));
        frame.move_to(point(origin.x + px(2.0), origin.y + px(2.5)));
        frame.line_to(point(origin.x + px(12.0), origin.y + px(2.5)));
        frame.line_to(point(origin.x + px(12.0), origin.y + px(11.5)));
        frame.line_to(point(origin.x + px(2.0), origin.y + px(11.5)));
        frame.close();
        if let Ok(path) = frame.build() {
            window.paint_path(path, color);
        }
        let mut bar = PathBuilder::stroke(px(1.4));
        bar.move_to(point(origin.x + px(8.2), origin.y + px(2.5)));
        bar.line_to(point(origin.x + px(8.2), origin.y + px(11.5)));
        if let Ok(path) = bar.build() {
            window.paint_path(path, color);
        }
    })
}

/// Compact edit-history mark: three horizontal edit tracks with a crisp vertical cut notch.
pub fn edits_history_mark(color: Hsla) -> Div {
    vector_mark(12.0, 12.0, move |origin, window| {
        let mut bars = PathBuilder::stroke(px(1.35));
        bars.move_to(point(origin.x + px(1.5), origin.y + px(2.75)));
        bars.line_to(point(origin.x + px(9.0), origin.y + px(2.75)));
        bars.move_to(point(origin.x + px(1.5), origin.y + px(6.0)));
        bars.line_to(point(origin.x + px(10.5), origin.y + px(6.0)));
        bars.move_to(point(origin.x + px(1.5), origin.y + px(9.25)));
        bars.line_to(point(origin.x + px(6.5), origin.y + px(9.25)));
        if let Ok(path) = bars.build() {
            window.paint_path(path, color);
        }
        let mut notch = PathBuilder::stroke(px(1.35));
        notch.move_to(point(origin.x + px(9.5), origin.y + px(7.6)));
        notch.line_to(point(origin.x + px(9.5), origin.y + px(10.9)));
        if let Ok(path) = notch.build() {
            window.paint_path(path, color);
        }
    })
}

/// A padlock for `Lock <time>`: closed and filled when `locked`, open when not.
pub fn lock_clamp_mark(color: Hsla, locked: bool) -> Div {
    vector_mark(14.0, 14.0, move |origin, window| {
        paint_padlock(origin, if locked { 1.0 } else { 0.0 }, color, window);
    })
}

/// `lock_clamp_mark` whose shackle drops shut (and lifts open), whose body fills in, and
/// whose ink mixes from `off` to `on` over `STATE_TONE` when `locked` changes.
pub fn lock_clamp_mark_glide(id: impl Into<ElementId>, off: Hsla, on: Hsla, locked: bool) -> Div {
    div()
        .w(px(14.0))
        .h(px(14.0))
        .relative()
        .child(crate::motion::glide_canvas(
            id,
            if locked { 1.0 } else { 0.0 },
            MotionSpec::STATE_TONE,
            move |bounds, t, window| {
                paint_padlock(bounds.origin, t, mix(off, on, t), window);
            },
        ))
}

/// A 14 px padlock; `shut` runs from 0 (shackle lifted, one leg free, body outlined) to 1
/// (shackle down in the body, body filled).
fn paint_padlock(origin: Point<Pixels>, shut: f32, color: Hsla, window: &mut Window) {
    let shut = shut.clamp(0.0, 1.0);
    let at = |x: f32, y: f32| point(origin.x + px(x), origin.y + px(y));
    let lift = (1.0 - shut) * 1.6;
    let shoulder = 4.6 - lift;
    let free_leg = shoulder + 0.4 + shut * (6.6 - shoulder - 0.4);
    let mut shackle = PathBuilder::stroke(px(1.4));
    shackle.move_to(at(4.6, 6.6));
    shackle.line_to(at(4.6, shoulder));
    shackle.cubic_bezier_to(
        at(9.4, shoulder),
        at(4.6, shoulder - 3.1),
        at(9.4, shoulder - 3.1),
    );
    shackle.line_to(at(9.4, free_leg));
    if let Ok(path) = shackle.build() {
        window.paint_path(path, color);
    }
    let body = |mut pb: PathBuilder| {
        pb.move_to(at(4.0, 6.6));
        pb.line_to(at(10.0, 6.6));
        pb.cubic_bezier_to(at(11.4, 8.0), at(10.8, 6.6), at(11.4, 7.2));
        pb.line_to(at(11.4, 11.4));
        pb.cubic_bezier_to(at(10.0, 12.8), at(11.4, 12.2), at(10.8, 12.8));
        pb.line_to(at(4.0, 12.8));
        pb.cubic_bezier_to(at(2.6, 11.4), at(3.2, 12.8), at(2.6, 12.2));
        pb.line_to(at(2.6, 8.0));
        pb.cubic_bezier_to(at(4.0, 6.6), at(2.6, 7.2), at(3.2, 6.6));
        pb.close();
        pb.build()
    };
    if let Ok(path) = body(PathBuilder::stroke(px(1.4))) {
        window.paint_path(path, color);
    }
    if shut > 0.001
        && let Ok(path) = body(PathBuilder::fill())
    {
        window.paint_path(path, color.opacity(shut));
    }
}

/// A clockwise circular arrow for `Redo beat`.
pub fn redo_prism_mark(color: Hsla) -> Div {
    circle_arrow_mark(color, false)
}

/// The same arrow turning the other way, for `Undo` beside it.
pub fn undo_prism_mark(color: Hsla) -> Div {
    circle_arrow_mark(color, true)
}

fn circle_arrow_mark(color: Hsla, mirrored: bool) -> Div {
    vector_mark(14.0, 14.0, move |origin, window| {
        let (cx, cy, r) = (7.0_f32, 7.2_f32, 4.6_f32);
        let on_ring = |degrees: f32| {
            let a = degrees.to_radians();
            (cx + r * a.cos(), cy + r * a.sin())
        };
        let at = |(x, y): (f32, f32)| {
            let x = if mirrored { 14.0 - x } else { x };
            point(origin.x + px(x), origin.y + px(y))
        };
        let mut ring = PathBuilder::stroke(px(1.5));
        ring.move_to(at(on_ring(20.0)));
        let mut degrees = 20.0;
        while degrees < 292.0 {
            degrees = (degrees + 12.0_f32).min(292.0);
            ring.line_to(at(on_ring(degrees)));
        }
        if let Ok(path) = ring.build() {
            window.paint_path(path, color);
        }
        // The head points along the ring, clockwise, at its open end.
        let end = on_ring(292.0);
        let a = 292.0_f32.to_radians();
        let (tx, ty) = (-a.sin(), a.cos());
        let (nx, ny) = (-ty, tx);
        let mut head = PathBuilder::fill();
        head.move_to(at((end.0 + tx * 2.6, end.1 + ty * 2.6)));
        head.line_to(at((
            end.0 - tx * 0.6 + nx * 2.4,
            end.1 - ty * 0.6 + ny * 2.4,
        )));
        head.line_to(at((
            end.0 - tx * 0.6 - nx * 2.4,
            end.1 - ty * 0.6 - ny * 2.4,
        )));
        head.close();
        if let Ok(path) = head.build() {
            window.paint_path(path, color);
        }
    })
}

/// Bespoke sculpted play jewel / pause blades for the C2 stage transport button.
pub fn play_prism_mark(color: Hsla, playing: bool) -> Div {
    pause_blades_mark(color, !playing)
}

/// Play triangle that folds into two pause bars (and back) when `playing` changes.
pub fn play_morph_mark(id: impl Into<ElementId>, color: Hsla, playing: bool, size: f32) -> Div {
    let target = if playing { 1.0 } else { 0.0 };
    div()
        .w(px(size))
        .h(px(size))
        .relative()
        .child(crate::motion::glide_canvas(
            id,
            target,
            std::time::Duration::from_millis(200),
            move |bounds, t, window| {
                let w = size * 0.80;
                let h = size * 0.92;
                let bar = w * 0.34;
                // The triangle's visual center sits left of its box: nudge it right at rest.
                let ox = f32::from(bounds.origin.x) + (size - w) * 0.5 + (1.0 - t) * size * 0.07;
                let oy = f32::from(bounds.origin.y) + (size - h) * 0.5;
                let mix = |a: (f32, f32), b: (f32, f32)| {
                    point(
                        px(ox + a.0 + (b.0 - a.0) * t),
                        px(oy + a.1 + (b.1 - a.1) * t),
                    )
                };
                let mid = w * 0.5;
                let halves = [
                    [
                        mix((0.0, 0.0), (0.0, 0.0)),
                        // At rest the halves overlap a little so no seam shows in the triangle.
                        mix((mid + 0.8, h * 0.25), (bar, 0.0)),
                        mix((mid + 0.8, h * 0.75), (bar, h)),
                        mix((0.0, h), (0.0, h)),
                    ],
                    [
                        mix((mid, h * 0.25), (w - bar, 0.0)),
                        mix((w, h * 0.5), (w, 0.0)),
                        mix((w, h * 0.5), (w, h)),
                        mix((mid, h * 0.75), (w - bar, h)),
                    ],
                ];
                for quad in halves {
                    let mut pb = PathBuilder::fill();
                    pb.move_to(quad[0]);
                    pb.line_to(quad[1]);
                    pb.line_to(quad[2]);
                    pb.line_to(quad[3]);
                    pb.close();
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, color);
                    }
                }
            },
        ))
}

/// What the status meter shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MeterMode {
    /// Bars step up and down while the agent works.
    Working,
    /// Two tall bars: a pause sign.
    Paused,
    /// A flat line: nothing running.
    Ready,
}

/// Height of bar `index` at meter step `step`, from 0.2 to 1.0. Same step, same heights.
pub fn meter_bar_level(step: u64, index: usize) -> f32 {
    let mut x = step
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .wrapping_add((index as u64 + 1).wrapping_mul(0xbf58_476d_1ce4_e5b9));
    x ^= x >> 29;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^= x >> 32;
    0.2 + (x % 1000) as f32 / 1000.0 * 0.8
}

/// Smoothly interpolated bar height for `status_meter` at continuous time `t_secs`.
fn smooth_meter_level(t_secs: f32, index: usize) -> f32 {
    let step_secs = METER_STEP_MS as f32 / 1000.0;
    let pos = (t_secs / step_secs).max(0.0);
    let step = pos.floor() as u64;
    let frac = pos - pos.floor();
    // Smoothstep interpolation between deterministic steps for silky motion with zero snapping.
    let s = frac * frac * (3.0 - 2.0 * frac);
    let a = meter_bar_level(step, index);
    let b = meter_bar_level(step.wrapping_add(1), index);
    a + (b - a) * s
}

/// The agent's state as a shape instead of a colored dot in a pill: four small bars that glide
/// smoothly while it works, stand as a pause sign while held, and lie flat when ready.
pub fn status_meter(mode: MeterMode, color: Hsla) -> Div {
    const BARS: usize = 4;
    const BAR_W: f32 = 2.0;
    const GAP: f32 = 2.0;
    const H: f32 = 11.0;
    let w = BARS as f32 * BAR_W + (BARS as f32 - 1.0) * GAP;
    vector_mark(w, H, move |origin, window| {
        let t_secs = animation_clock_secs();
        for i in 0..BARS {
            let level = match mode {
                MeterMode::Working => smooth_meter_level(t_secs, i),
                MeterMode::Paused => {
                    if i == 1 || i == 2 {
                        1.0
                    } else {
                        0.0
                    }
                }
                MeterMode::Ready => 0.18,
            };
            if level <= 0.0 {
                continue;
            }
            let bar_h = (H * level).max(2.0);
            window.paint_quad(PaintQuad {
                bounds: Bounds::new(
                    point(
                        origin.x + px(i as f32 * (BAR_W + GAP)),
                        origin.y + px(H - bar_h),
                    ),
                    size(px(BAR_W), px(bar_h)),
                ),
                corner_radii: Corners::all(px(1.0)),
                background: color.into(),
                border_widths: Edges::all(px(0.0)),
                border_color: transparent_black(),
                border_style: BorderStyle::Solid,
            });
        }
    })
}

/// How long one step of the working meter lasts.
pub const METER_STEP_MS: u64 = 180;

/// Smooth frame tick interval (~30 fps) used strictly while the agent is working and visible.
pub const WORKING_ANIM_TICK_MS: u64 = 33;

/// Continuous elapsed seconds for live working animations (status meter, startup stage sheen,
/// active progress shimmer). Zero allocation; driven only while the workspace schedules ticks.
pub fn animation_clock_secs() -> f32 {
    meter_clock().elapsed().as_secs_f32()
}

fn meter_clock() -> std::time::Instant {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    *START.get_or_init(std::time::Instant::now)
}

/// Bespoke cinema frame + upward beam export gate mark (zero generic download arrows).
pub fn export_gate_mark(color: Hsla) -> Div {
    vector_mark(14.0, 14.0, move |origin, window| {
        // Cinema frame gate
        let mut gate = PathBuilder::stroke(px(1.4));
        gate.move_to(point(origin.x + px(2.0), origin.y + px(7.2)));
        gate.line_to(point(origin.x + px(2.0), origin.y + px(11.6)));
        gate.line_to(point(origin.x + px(12.0), origin.y + px(11.6)));
        gate.line_to(point(origin.x + px(12.0), origin.y + px(7.2)));
        // Top frame corner lips
        gate.move_to(point(origin.x + px(2.0), origin.y + px(4.6)));
        gate.line_to(point(origin.x + px(2.0), origin.y + px(2.6)));
        gate.line_to(point(origin.x + px(4.2), origin.y + px(2.6)));
        gate.move_to(point(origin.x + px(9.8), origin.y + px(2.6)));
        gate.line_to(point(origin.x + px(12.0), origin.y + px(2.6)));
        gate.line_to(point(origin.x + px(12.0), origin.y + px(4.6)));
        if let Ok(path) = gate.build() {
            window.paint_path(path, color);
        }

        // Cinema projector upward beam prism
        let mut beam = PathBuilder::fill();
        beam.move_to(point(origin.x + px(7.0), origin.y + px(1.8)));
        beam.line_to(point(origin.x + px(10.0), origin.y + px(6.4)));
        beam.line_to(point(origin.x + px(8.0), origin.y + px(6.4)));
        beam.line_to(point(origin.x + px(8.0), origin.y + px(9.2)));
        beam.line_to(point(origin.x + px(6.0), origin.y + px(9.2)));
        beam.line_to(point(origin.x + px(6.0), origin.y + px(6.4)));
        beam.line_to(point(origin.x + px(4.0), origin.y + px(6.4)));
        beam.close();
        if let Ok(path) = beam.build() {
            window.paint_path(path, color);
        }
    })
}

/// The theme mark: a ring with one half filled. Drawn as paths so the filled half stays round
/// (a clipped `div` keeps square corners). `turn` goes 0 to 1 and turns the filled half from
/// the left (dark) to the right (light) through half a circle.
pub fn theme_half_mark(color: Hsla, turn: f32) -> Div {
    const C: f32 = 7.0;
    const R: f32 = 5.25;
    const STEPS: usize = 16;
    vector_mark(14.0, 14.0, move |origin, window| {
        let at = |angle: f32, radius: f32| {
            point(
                origin.x + px(C + radius * angle.cos()),
                origin.y + px(C + radius * angle.sin()),
            )
        };
        let mut ring = PathBuilder::stroke(px(1.35));
        ring.move_to(at(0.0, R));
        for step in 1..=32 {
            ring.line_to(at(step as f32 / 32.0 * std::f32::consts::TAU, R));
        }
        ring.close();
        if let Ok(path) = ring.build() {
            window.paint_path(path, color);
        }
        // The filled half starts as the left half (from the top, through the left, to the bottom).
        let start = -std::f32::consts::FRAC_PI_2 - turn.clamp(0.0, 1.0) * std::f32::consts::PI;
        let mut half = PathBuilder::fill();
        half.move_to(at(start, R));
        for step in 1..=STEPS {
            half.line_to(at(
                start - step as f32 / STEPS as f32 * std::f32::consts::PI,
                R,
            ));
        }
        half.close();
        if let Ok(path) = half.build() {
            window.paint_path(path, color);
        }
    })
}

/// Custom two-track settings sliders mark with vertically centered `3.5px` thumb dots.
pub fn settings_sliders_mark(color: Hsla) -> Div {
    div()
        .w(px(13.0))
        .h(px(12.0))
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(2.5))
        .child(
            div()
                .w_full()
                .h(px(4.0))
                .relative()
                .flex()
                .items_center()
                .child(
                    div()
                        .w_full()
                        .h(px(1.2))
                        .rounded(px(999.0))
                        .bg(color)
                        .opacity(0.6),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(0.25))
                        .left(px(2.5))
                        .w(px(3.5))
                        .h(px(3.5))
                        .rounded(px(999.0))
                        .bg(color),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(4.0))
                .relative()
                .flex()
                .items_center()
                .child(
                    div()
                        .w_full()
                        .h(px(1.2))
                        .rounded(px(999.0))
                        .bg(color)
                        .opacity(0.6),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(0.25))
                        .right(px(2.5))
                        .w(px(3.5))
                        .h(px(3.5))
                        .rounded(px(999.0))
                        .bg(color),
                ),
        )
}

/// Paints a layout-specific optical crystal surface for non-TahoeGlass dock CTAs
/// (`SplitIslands` mercury, `TwoTierConsole` cobalt, `SculptedCradle` obsidian, `WhisperRail` slate).
fn custom_cta_optical_backdrop(
    top: Hsla,
    bottom: Hsla,
    border: Hsla,
    glow: Hsla,
    radius: f32,
    theme: &KinoTheme,
) -> AnyElement {
    let reduce = theme.reduce_transparency;
    canvas(
        |_bounds, _window, _cx| (),
        move |bounds, (), window, _cx| {
            let w = f32::from(bounds.size.width);
            let h = f32::from(bounds.size.height);
            if w <= 0.5 || h <= 0.5 {
                return;
            }
            let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
            if crate::theme::matte_look() {
                // Flat fill.
                window.paint_quad(PaintQuad {
                    bounds,
                    corner_radii: Corners::all(px(r.min(9.0))),
                    background: top.into(),
                    border_widths: Edges::all(px(0.0)),
                    border_color: transparent_black(),
                    border_style: BorderStyle::Solid,
                });
                return;
            }
            let corners = Corners::all(px(r));

            // Base layout-matched vertical gradient
            window.paint_quad(PaintQuad {
                bounds,
                corner_radii: corners,
                background: linear_gradient(
                    180.0,
                    linear_color_stop(top, 0.0),
                    linear_color_stop(bottom, 1.0),
                ),
                border_widths: Edges::all(px(0.0)),
                border_color: transparent_black(),
                border_style: BorderStyle::Solid,
            });

            if !reduce {
                // Top specular shoulder
                if w > 4.0 && h > 4.0 {
                    let sh_h = (h * 0.44).clamp(1.0, 18.0);
                    let top_r = ((r - 1.0).max(0.0)).min(sh_h);
                    window.paint_quad(PaintQuad {
                        bounds: Bounds::new(
                            point(bounds.origin.x + px(1.0), bounds.origin.y + px(1.0)),
                            size(px((w - 2.0).max(1.0)), px(sh_h)),
                        ),
                        corner_radii: Corners {
                            top_left: px(top_r),
                            top_right: px(top_r),
                            bottom_left: px(0.0),
                            bottom_right: px(0.0),
                        },
                        background: linear_gradient(
                            180.0,
                            linear_color_stop(hexa(0xffffff30), 0.0),
                            linear_color_stop(hexa(0xffffff00), 1.0),
                        ),
                        border_widths: Edges::all(px(0.0)),
                        border_color: transparent_black(),
                        border_style: BorderStyle::Solid,
                    });
                }

                // Bottom layout-matched luminescence + top catchlight
                let insets = [
                    BoxShadow {
                        color: glow,
                        offset: point(px(0.0), px(-5.0)),
                        blur_radius: px(14.0),
                        spread_radius: px(0.5),
                        inset: true,
                    },
                    BoxShadow {
                        color: hexa(0xffffff7a),
                        offset: point(px(0.0), px(1.2)),
                        blur_radius: px(1.5),
                        spread_radius: px(0.0),
                        inset: true,
                    },
                ];
                window.paint_inset_shadows(bounds, corners, &insets);
            }

            paint_rounded_rim(bounds, corners, border, window);
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

/// Five distinct dimensional optical launch CTA buttons for New Video docks.
/// Zero yellow (`#f7d417`), zero flat white, zero arrows/triangles/sparkles.
pub fn optical_cta_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    layout: DockLayout,
    enabled: bool,
    theme: &KinoTheme,
) -> Stateful<Div> {
    let (top, bottom, border, glow, fg, radius, show_slit, show_keycap, use_auro_sapphire) =
        match layout {
            DockLayout::TahoeGlass => (
                theme.cta_sapphire_bg,
                theme.cta_sapphire_bottom,
                theme.cta_sapphire_border,
                theme.auro_sapphire_pool,
                theme.cta_sapphire_fg,
                999.0,
                false,
                false,
                true,
            ),
            DockLayout::SplitIslands => (
                theme.cta_mercury_bg,
                theme.cta_mercury_bottom,
                theme.cta_mercury_border,
                hexa(0xd2dce866),
                theme.cta_mercury_fg,
                999.0,
                true,
                false,
                false,
            ),
            DockLayout::TwoTierConsole => (
                theme.cta_cobalt_bg,
                theme.cta_cobalt_bottom,
                theme.cta_cobalt_border,
                hexa(0x6ea8f078),
                theme.cta_cobalt_fg,
                12.0,
                false,
                false,
                false,
            ),
            DockLayout::SculptedCradle => (
                theme.cta_obsidian_bg,
                theme.cta_obsidian_bottom,
                theme.cta_obsidian_border,
                hexa(0xffffff38),
                theme.cta_obsidian_fg,
                12.0,
                false,
                true,
                false,
            ),
            DockLayout::WhisperRail => (
                theme.cta_slate_bg,
                theme.cta_slate_bottom,
                theme.cta_slate_border,
                hexa(0x9ab4d45c),
                theme.cta_slate_fg,
                999.0,
                false,
                true,
                false,
            ),
        };

    let shadows = if use_auro_sapphire {
        optical_drop_shadows(
            OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
            true,
            theme,
        )
    } else {
        optical_drop_shadows(
            OpticalMaterial::LiquidGlass {
                sheet: false,
                over_stage: false,
            },
            true,
            theme,
        )
    };

    let backdrop = if use_auro_sapphire && !crate::theme::matte_look() {
        optical_surface_backdrop_inner(
            OpticalMaterial::AuroFlow(CrystalTone::Sapphire),
            radius,
            theme,
        )
    } else {
        custom_cta_optical_backdrop(top, bottom, border, glow, radius, theme)
    };

    let mut btn = div()
        .id(id)
        .h(px(Geometry::BTN_PRIMARY_H))
        .px(px(18.0))
        .rounded(px(radius))
        .relative()
        .shadow(shadows)
        .text_color(fg)
        .text_size(px(Geometry::TEXT_BODY))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(8.0))
        .child(backdrop);

    if enabled {
        btn = btn
            .cursor_pointer()
            .child(control_wash(radius, true, theme));
    } else {
        btn = btn.cursor_default().opacity(0.62);
    }

    btn = btn.child(start_shutter_mark(fg));

    if show_slit {
        btn = btn.child(
            div()
                .w(px(1.5))
                .h(px(13.0))
                .rounded(px(999.0))
                .bg(fg.opacity(0.42)),
        );
    }

    btn = btn.child(label.into());

    if show_keycap {
        btn = btn.child(
            div()
                .px(px(5.0))
                .py(px(1.5))
                .rounded(px(5.0))
                .bg(hsla(0.0, 0.0, 1.0, 0.12))
                .border_1()
                .border_color(hsla(0.0, 0.0, 1.0, 0.16))
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .child("⌘↩"),
        );
    }

    btn
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_shelter_is_visible_and_stands_off_the_page_in_both_themes() {
        for theme in [KinoTheme::dark(), KinoTheme::light()] {
            let (fill, edge) = page_shelter_colors(&theme);
            assert!(fill.a > 0.9 && edge.a > 0.05);
            assert!((fill.l - theme.bg0.l).abs() > 0.03);
        }
    }

    #[test]
    fn slider_fraction_clamps_cleanly_at_endpoints() {
        let b = Bounds::new(point(px(100.0), px(20.0)), size(px(234.0), px(28.0)));
        assert_eq!(slider_fraction_for_pointer(b, px(0.0)), 0.0);
        assert_eq!(slider_fraction_for_pointer(b, px(117.0)), 0.0);
        assert!((slider_fraction_for_pointer(b, px(217.0)) - 0.5).abs() < 1e-4);
        assert_eq!(slider_fraction_for_pointer(b, px(317.0)), 1.0);
        assert_eq!(slider_fraction_for_pointer(b, px(500.0)), 1.0);
    }

    #[gpui::test]
    fn slider_drag_follows_the_pointer_off_the_track(cx: &mut gpui::TestAppContext) {
        struct Host(Rc<Cell<f32>>);
        impl gpui::Render for Host {
            fn render(
                &mut self,
                _window: &mut Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let value = Rc::clone(&self.0);
                let host = cx.entity();
                // Track: x 100..334, y 100..128. Thumb 34 wide, so 200px of travel from x=117.
                div()
                    .size_full()
                    .p(px(100.0))
                    .child(optical_glass_slider_interactive(
                        "test-slider",
                        self.0.get(),
                        Some(234.0),
                        &KinoTheme::dark(),
                        move |frac, _window, cx| {
                            value.set(frac);
                            host.update(cx, |_, cx| cx.notify());
                        },
                    ))
            }
        }

        let value = Rc::new(Cell::new(0.0_f32));
        let held = Rc::clone(&value);
        let (_host, cx) = cx.add_window_view(|_, _| Host(held));
        let none = gpui::Modifiers::default();
        let left = MouseButton::Left;

        cx.simulate_mouse_down(point(px(167.0), px(114.0)), left, none);
        assert!((value.get() - 0.25).abs() < 1e-3, "a press seeks");
        cx.simulate_mouse_move(point(px(187.0), px(114.0)), left, none);
        cx.simulate_mouse_move(point(px(217.0), px(300.0)), left, none);
        assert!(
            (value.get() - 0.5).abs() < 1e-3,
            "the drag goes on below the track"
        );
        cx.simulate_mouse_up(point(px(217.0), px(300.0)), left, none);
        cx.simulate_mouse_move(point(px(317.0), px(114.0)), None, none);
        assert!(
            (value.get() - 0.5).abs() < 1e-3,
            "a released pointer moves nothing"
        );
    }

    #[test]
    fn only_floating_sheets_cast_a_shadow() {
        let dark = KinoTheme::dark();
        let dark_rt = KinoTheme::for_mode(ThemeMode::Dark, true);
        let sheet = OpticalMaterial::LiquidGlass {
            sheet: true,
            over_stage: false,
        };
        let pod = OpticalMaterial::LiquidGlass {
            sheet: false,
            over_stage: false,
        };
        assert!(optical_drop_shadows(OpticalMaterial::BrushedMetal, false, &dark).is_empty());
        assert!(optical_drop_shadows(pod, false, &dark).is_empty());
        assert_eq!(optical_drop_shadows(sheet, true, &dark).len(), 1);
        assert_eq!(optical_drop_shadows(sheet, true, &dark_rt).len(), 1);
    }

    #[test]
    fn status_meter_bars_stay_in_range_and_change_with_the_step() {
        let levels: Vec<f32> = (0..4).map(|i| meter_bar_level(7, i)).collect();
        assert!(levels.iter().all(|l| (0.2..=1.0).contains(l)));
        assert_ne!(
            levels,
            (0..4).map(|i| meter_bar_level(8, i)).collect::<Vec<_>>()
        );
    }

    #[test]
    fn luminous_bezel_stays_calm_and_restrained() {
        let period = MAX_BEZEL_PERIOD_SECS;
        assert!(period >= 5.0, "bezel period must stay calm: {period}");

        let dark = luminous_bezel_params(Some(1.5), false, 1.0, true);
        let light = luminous_bezel_params(Some(1.5), false, 1.0, false);
        assert!(
            dark.bezel_width <= 2.0,
            "bezel must stay crisp and thin: {}",
            dark.bezel_width
        );
        assert!(
            dark.outer_alpha <= 0.30,
            "dark halo too loud: {}",
            dark.outer_alpha
        );
        assert!(
            light.outer_alpha <= 0.22,
            "light halo too loud: {}",
            light.outer_alpha
        );

        let still_a = luminous_bezel_params(Some(0.0), true, 1.0, true);
        let still_b = luminous_bezel_params(Some(3.7), true, 1.0, true);
        assert_eq!(still_a.angle_deg, 135.0);
        assert_eq!(still_a.angle_deg, still_b.angle_deg);
    }
}
