//! What a program shows when a scene is made for reduced motion.
//!
//! The answer is another program text, so everything that runs, checks or caches programs by their
//! text needs to know nothing about it.

/// Marks the reduced motion version. It goes last, so an error still names the right line.
pub(crate) const ONLY_STILL: &str = "\n//! only still\n";
pub(crate) const STILL_SHAPE: &str = "fn still(uv: vec2f) -> vec4f";

/// The reduced motion version of `code`: only its `fn still` when it has one, and never the music.
pub fn still_code(code: &str) -> String {
    format!("{code}{ONLY_STILL}")
}

/// The change a transition without a `fn still` makes instead: the two shots cross-fade in the
/// middle of its time, over half a second at most (as kino's own transitions do).
pub const DISSOLVE: &str = "//! transition
fn paint(uv: vec2f) -> vec4f {
    let long = min(duration, 0.5);
    let p = clamp((time - (duration - long) * 0.5) / max(long, 0.001), 0.0, 1.0);
    let a = from_shot(uv);
    let b = to_shot(uv);
    let c = mix(vec4f(a.rgb * a.a, a.a), vec4f(b.rgb * b.a, b.a), p);
    return vec4f(c.rgb / max(c.a, 0.0001), c.a);
}
";
