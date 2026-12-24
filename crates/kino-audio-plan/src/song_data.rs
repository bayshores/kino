//! What `song_shape` measures of a song, as kept beside its file (`.song`) and read by the plans.

use serde::{Deserialize, Serialize};

use crate::beats::SongSection;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongLastBar {
    #[serde(default)]
    pub bar: Option<usize>,
    #[serde(default)]
    pub end: Option<f64>,
    #[serde(default)]
    pub ends: Option<String>,
    /// When the last chord is struck, for a song that lets it ring out alone.
    #[serde(default)]
    pub chord: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongBars {
    #[serde(default)]
    pub lines: Vec<f64>,
    #[serde(default)]
    pub out: Vec<usize>,
    #[serde(default)]
    pub hits: Vec<Option<f64>>,
    #[serde(default)]
    pub all: Vec<f64>,
    #[serde(default)]
    pub last: Option<SongLastBar>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongSeam {
    pub at: f64,
    pub kind: String,
    #[serde(default)]
    pub weight: Option<f64>,
}

/// Song shape data produced by song-shape analysis (`.song`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SongShape {
    #[serde(default)]
    pub sections: Vec<SongSection>,
    #[serde(default)]
    pub seams: Vec<SongSeam>,
    #[serde(default)]
    pub seconds: Option<f64>,
    #[serde(default = "default_true")]
    pub whole: bool,
    #[serde(default)]
    pub bars: Option<SongBars>,
    #[serde(default)]
    pub voice: Vec<[f64; 2]>,
    #[serde(default)]
    pub vocals: Option<String>,
    #[serde(default)]
    pub chroma: Option<Vec<[f64; 12]>>,
    #[serde(default)]
    pub marks: Vec<f64>,
}

fn default_true() -> bool {
    true
}
