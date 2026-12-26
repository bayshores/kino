//! The second look at a film with more pictures a second than the check samples.

use kino_schema::{Document, Scene};

use crate::check_view::{CheckView, CheckViewOptions, DEFAULT_FPS, create_check_view};
use crate::types::{CheckContext, CheckOptions, QualityError};

/// The rule that needs every picture of the film.
pub(crate) const FLASHING: &str = "flashing";

/// The samples the rules read.
pub(crate) struct Views<'a> {
    pub(crate) view: &'a CheckView,
    /// Every picture of a film with more than the check looks at, for [`FLASHING`].
    pub(crate) every_picture: Option<&'a CheckView>,
}

/// The scene at the film's own rate, when that has more pictures a second than the check looks at:
/// what flashes on every second picture shows only there. `None` when the call names a rate, or
/// when nothing asks for flashing.
pub(crate) fn every_picture_view(
    document: &Document,
    scene: &Scene,
    options: &CheckOptions,
    ctx: &CheckContext<'_>,
    looked_at: f64,
) -> Result<Option<CheckView>, QualityError> {
    let asked = (options.codes.as_ref()).is_none_or(|codes| codes.iter().any(|c| c == FLASHING));
    let drawn = options.pixels && ctx.frame_provider.is_some();
    // A scene so large that it is looked at more slowly than others stays that way.
    let faster = looked_at >= DEFAULT_FPS && ctx.output_fps > looked_at + 0.5;
    if !asked || !drawn || options.sample_fps.is_some() || !faster {
        return Ok(None);
    }
    let every = CheckViewOptions {
        fps: Some(ctx.output_fps),
        reuse: options.reuse_still,
        fonts: ctx.fonts,
    };
    create_check_view(document, &scene.id, &every).map(Some)
}
