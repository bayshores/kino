//! The skill's guides that `library {topic:"guide", name}` answers as they are written.

macro_rules! guides {
    ($($name:literal),* $(,)?) => {
        &[$(($name, include_str!(concat!("../../../../skills/kino/references/", $name, ".md")))),*]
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
    "critique",
    "cutout",
    "drawing",
    "edits",
    "footage",
    "ideas",
    "inspire",
    "lettering",
    "light",
    "lines",
    "media",
    "motion",
    "moves",
    "needs",
    "particles",
    "render",
    "sound",
    "soundtrack",
    "spine",
    "stops",
    "storyboard",
    "taste",
    "techniques",
    "viewer",
];

pub(super) fn guide_names() -> Vec<&'static str> {
    GUIDES.iter().map(|guide| guide.0).collect()
}
