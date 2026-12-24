//! The skill's guides that `library {topic:"guide", name}` answers as they are written.

macro_rules! guides {
    ($($name:literal),* $(,)?) => {
        &[
            // A skill of its own, for agents that have none of kino's skills.
            ("launch-video", include_str!("../../../../skills/launch-video/SKILL.md")),
            $(($name, include_str!(concat!("../../../../skills/kino/references/", $name, ".md")))),*
        ]
    };
}

/// Name and text.
pub(super) const GUIDES: &[(&str, &str)] = guides![
    "behaviors",
    "blur",
    "building-blocks",
    "captions-beats-sequences",
    "check-and-look",
    "clips",
    "color",
    "controls",
    "critique",
    "cutout",
    "dashboard",
    "drawing",
    "edits",
    "footage",
    "ideas",
    "inspire",
    "lettering",
    "light",
    "lines",
    "match-cuts",
    "media",
    "motion",
    "moves",
    "needs",
    "particles",
    "render",
    "rive",
    "screens",
    "script-3d",
    "script-layers",
    "sound",
    "sound-library",
    "soundtrack",
    "spine",
    "stops",
    "storyboard",
    "taste",
    "techniques",
    "tilt",
    "viewer",
    "workspace",
];

pub(super) fn guide_names() -> Vec<&'static str> {
    GUIDES.iter().map(|guide| guide.0).collect()
}
