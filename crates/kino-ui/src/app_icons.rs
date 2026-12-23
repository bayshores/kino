//! The pictures of kino's app icons, for the Settings tile and panel.

use std::sync::{Arc, OnceLock};

use gpui::{Div, RenderImage, div, img, prelude::*, px};
use kino_schema::AppIcon;

/// How much of a picture file's width the icon itself takes; the rest is the clear margin macOS
/// wants around an icon.
const ICON_SHARE: f32 = 824.0 / 1024.0;

/// An icon's picture. Each file is read once, when it is first shown.
fn load(icon: AppIcon) -> Option<Arc<RenderImage>> {
    static LOADED: [OnceLock<Option<Arc<RenderImage>>>; AppIcon::ALL.len()] =
        [const { OnceLock::new() }; AppIcon::ALL.len()];
    LOADED[icon as usize]
        .get_or_init(|| crate::new_video::decode_poster_image(&kino_platform::app_icon_file(icon)?))
        .clone()
}

/// The icon alone, `side` wide, without the margin of its file.
pub(crate) fn picture(icon: AppIcon, side: f32) -> Div {
    let file_side = side / ICON_SHARE;
    let margin = (side - file_side) / 2.0;
    div()
        .relative()
        .size(px(side))
        .children(load(icon).map(|picture| {
            img(picture)
                .absolute()
                .top(px(margin))
                .left(px(margin))
                .size(px(file_side))
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_app_icon_has_a_picture() {
        for icon in AppIcon::ALL {
            let picture = load(icon).unwrap_or_else(|| panic!("no picture for {}", icon.name()));
            assert_eq!(picture.size(0).width.0, 512);
        }
    }
}
