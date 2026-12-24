//! The words people say for an effect ("old tape", "dreamy", "boom"), so that a search finds it by
//! what it looks like and not only by its name, and the effects kino has no ready one for.

/// What each effect looks like and is asked for by: its key and those words.
pub(super) const WORDS: &[(&str, &str)] = &[
    ("bulge", "swell, fisheye, magnify, big head, bubble"),
    (
        "displacement",
        "wave, wobble in stripes, heat haze, earthquake wobble",
    ),
    (
        "fluid-warp",
        "liquid, underwater, melting, trippy, dreamlike, heat haze",
    ),
    ("fluted-glass", "ribbed glass, reeded glass, frosted window"),
    ("noise-warp", "warp, melt, distort, unstable, trippy"),
    (
        "ripple",
        "water ripple, underwater, drop in a pond, shockwave rings, teleport",
    ),
    ("twirl", "swirl, whirlpool, vortex, spiral, portal swirl"),
    (
        "dithering",
        "retro computer, game console, few colors, newspaper print",
    ),
    ("dot-grid", "halftone, comic print, led wall, dots"),
    ("duotone", "two colors, poster color"),
    ("luma-highlight", "highlights stand out, shiny parts"),
    (
        "noise-mask",
        "dissolve, burn away, disintegrate, vanish, crumble into bits, teleport",
    ),
    (
        "pixelate",
        "pixels, censor, hide a face, 8-bit, retro game, low resolution",
    ),
    (
        "threshold-color",
        "stencil, high contrast, photocopy, black and white shapes",
    ),
    (
        "tritone",
        "three colors, poster color, night vision, thermal camera, heat vision",
    ),
    (
        "rgb-shift",
        "chromatic aberration, color fringe, glitch, vhs, old tape, 3d glasses, broken signal, security camera",
    ),
    (
        "edge-lines",
        "outline, sketch, drawn lines, neon outline, scan, x-ray, blueprint",
    ),
    (
        "grain",
        "film grain, noise, old film, vhs, old tape, analog, vintage, texture, security camera",
    ),
    (
        "vignette",
        "dark corners, dark edges, focus on the middle, old film",
    ),
    ("speed-lines", "fast, rush, comic lines, action, zoom lines"),
    ("impact-lines", "hit, punch, burst, comic impact, shock"),
    (
        "film-burn",
        "old film, burning film, orange flare, vintage, projector",
    ),
    ("invert", "negative, x-ray, inverted colors"),
    (
        "lightning",
        "electricity, thunder, bolt, storm, electric, zap, magic power, laser",
    ),
    ("3d-orbit", "turn in 3d, spin around, tilt"),
    ("card-flip", "flip over, turn a card"),
    (
        "color-grade",
        "grade, mood, cinematic color, contrast, brightness, saturation",
    ),
    (
        "color-remover",
        "green screen, blue screen, chroma key: take one color out, make a color see-through",
    ),
    ("grid-scroll-x", "tiles that slide sideways, repeat"),
    ("grid-scroll-y", "tiles that slide up, repeat"),
    (
        "inward-echoes",
        "picture in picture forever, tunnel, droste, infinite",
    ),
    ("noise-tile", "crumpled, repeated texture"),
    (
        "radial-repeat-blur",
        "radial blur, burst, pulse, drunk, dizzy",
    ),
    (
        "wiggle",
        "shake, handheld camera, earthquake, jitter, nervous",
    ),
    ("deblock", "clean up a low quality clip, compression blocks"),
    ("sharpen", "crisp, clearer, less soft"),
    ("deband", "smooth steps in a sky or gradient, banding"),
    (
        "echo",
        "ghost trail, motion trail, afterimage, drunk, dreamlike",
    ),
    (
        "embers",
        "glowing bits that rise from a fire, ash, burning, bonfire, sparkles, magic dust, fireflies",
    ),
    (
        "sparks",
        "welding, grinder, metal hit, shower of sparks, firework, sparkles",
    ),
    ("snow", "winter, snowflakes, blizzard, cold"),
    (
        "dust",
        "dust in the light, floating particles, pollen, sparkles, old room, magic dust",
    ),
    ("rain", "rainy, storm, drizzle, wet, bad weather"),
    (
        "streaks",
        "falling lines, fast particles, warp speed, hyperspace, stars rush by",
    ),
    (
        "bokeh",
        "soft light circles, city lights, dreamy, romantic, blurry lights",
    ),
    ("fog", "mist, haze, smoke, steam, clouds, spooky, dry ice"),
    (
        "light-leaks",
        "vintage, warm flare, old film, summer, retro",
    ),
    (
        "curves",
        "contrast, tone, brighter, darker, fade the blacks",
    ),
    ("lut", "film look, cube file, cinematic color"),
    (
        "hue-saturation",
        "change the color, more colorful, gray, black and white",
    ),
    ("white-balance", "warmer, colder, too yellow, too blue"),
    (
        "color-wheels",
        "shadows and highlights color, teal and orange, cinematic color",
    ),
    (
        "keep-color",
        "one color stays, the rest black and white, color pop",
    ),
    ("color-ranges", "change one color, bluer sky, greener grass"),
    (
        "color-look",
        "filter, preset, film look, cinematic color, mood, dreamy, cold, warm",
    ),
    ("directional-blur", "motion blur, fast sideways, whip"),
    (
        "zoom-blur",
        "rush in, warp speed, focus on the middle, punch in",
    ),
    ("spin-blur", "spinning, wheel, dizzy"),
    (
        "focus-band",
        "tilt shift, miniature, toy town, depth of field",
    ),
    ("edge-fill", "fill empty edges, bars at the sides"),
    ("mirror", "reflection, symmetry, twin"),
    ("kaleidoscope", "mandala, trippy, repeat in a circle"),
    ("field", "own math, custom shader, any shape"),
    (
        "glow",
        "bloom, neon, neon sign, halo, dreamy, light bulb, shine, magic, hologram light, laser beam",
    ),
    (
        "light-rays",
        "god rays, sunbeams, light through trees, heaven",
    ),
    (
        "lens-flare",
        "sun flare, anamorphic, bright light in the lens",
    ),
    (
        "rim-light",
        "light on the edge, back light, outline of light, halo",
    ),
    ("mosaic", "tiles, squares, stained glass, blocks"),
];

/// An effect people ask for that kino has no ready one for: its name, the words for it (each phrase
/// counts when all its words are asked), the closest thing it has (topic, name), and how to get
/// near. Take a row out when its effect is made.
pub(super) struct Missing {
    pub name: &'static str,
    pub words: &'static [&'static str],
    pub closest: (&'static str, &'static str),
    pub how: &'static str,
}

const fn missing(
    name: &'static str,
    words: &'static [&'static str],
    closest: (&'static str, &'static str),
    how: &'static str,
) -> Missing {
    Missing {
        name,
        words,
        closest,
        how,
    }
}

pub(super) const MISSING: &[Missing] = &[
    missing(
        "explosion",
        &[
            "explosion",
            "explode",
            "boom",
            "blast",
            "bomb",
            "detonate",
            "blow up",
        ],
        ("moves", "impact-accent"),
        "a flash, a shake and particles on the hit; add effects sparks and fog on layers over it",
    ),
    missing(
        "fire",
        &["fire", "flame", "burning", "on fire", "torch"],
        ("effects", "embers"),
        "embers over the place that burns, with glow; moves energy-aura draws flames around a person",
    ),
    missing(
        "smoke",
        &["smoke", "smoking", "steam"],
        ("effects", "fog"),
        "fog, smaller and darker, with direction 0 so that it rises",
    ),
    missing(
        "muzzle flash",
        &["muzzle flash", "gunshot", "gun", "gunfire"],
        ("moves", "flash"),
        "a flash of 1 or 2 frames and effects sparks at the barrel, pinned with track and pin",
    ),
    missing(
        "blood",
        &["blood", "gore", "bleed"],
        ("effects", "sparks"),
        "sparks in a dark red with more gravity and less speed",
    ),
    missing(
        "portal",
        &["portal", "wormhole", "vortex"],
        ("effects", "twirl"),
        "a second clip in a round mask with twirl and glow, behind a cut-out of the person",
    ),
    missing(
        "laser",
        &["laser", "laser beam", "light sword", "blaster"],
        ("effects", "glow"),
        "a thin bright line with glow, placed with pin",
    ),
    missing(
        "hologram",
        &["hologram", "holographic"],
        ("effects", "edge-lines"),
        "edge-lines in cyan on a cut-out, with glow, opacity 0.6 and rgb-shift",
    ),
    missing(
        "VHS tape",
        &["vhs", "old tape", "tape", "camcorder", "cassette"],
        ("effects", "rgb-shift"),
        "rgb-shift with grain and a soft displacement; fade the color with color-look matte",
    ),
    missing(
        "water splash",
        &["splash", "water"],
        ("effects", "ripple"),
        "ripple bends a picture like water; there are no drops yet",
    ),
    missing(
        "shockwave",
        &["shockwave", "shock wave", "force push"],
        ("effects", "ripple"),
        "ripple from the hit's center with frequency 1 and strength falling to 0",
    ),
    missing(
        "confetti",
        &["confetti", "party", "celebration"],
        ("effects", "embers"),
        "embers in two bright colors with direction 180 so that they fall",
    ),
    missing(
        "magic",
        &["magic", "spell", "fairy dust", "pixie dust", "wizard"],
        ("effects", "embers"),
        "embers in the spell's color with glow; lightning for a stronger one",
    ),
    missing(
        "night vision",
        &["night vision", "thermal", "heat vision", "infrared"],
        ("effects", "tritone"),
        "tritone in black, green and pale green with grain and vignette",
    ),
    missing(
        "security camera",
        &["security camera", "cctv", "surveillance"],
        ("effects", "grain"),
        "grain, hue-saturation to gray, vignette and a small timestamp text",
    ),
    missing(
        "matrix code",
        &["matrix", "code rain", "falling code"],
        ("effects", "rain"),
        "rain in green shows falling lines; letters need a script layer (guide script-layers)",
    ),
];
