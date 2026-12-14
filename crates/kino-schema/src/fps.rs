//! Exact rational frame rates supporting integer rates (1..=120) and broadcast NTSC rationals
//! (`24000/1001`, `30000/1001`, `60000/1001`), ported 1:1 from `engine/frameRate.js`.

use std::fmt;
use std::str::FromStr;

use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

pub const NTSC_NUMERATORS: [u32; 3] = [24_000, 30_000, 60_000];
pub const NTSC_DEN: u32 = 1_001;
/// Tolerance for rounded NTSC decimal spellings such as `23.976`, `29.97`, and `59.94`.
pub const NTSC_TOLERANCE: f64 = 0.0005;

pub const FPS_HELP: &str =
    "fps is a whole number from 1 to 120, or 23.976, 29.97 or 59.94 (also \"30000/1001\" or {num:30000, den:1001})";

/// Exact rational frame rate (`num / den` frames per second).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FrameRate {
    pub num: u32,
    pub den: u32,
}

impl FrameRate {
    pub const FPS_23_976: Self = Self {
        num: 24_000,
        den: 1_001,
    };
    pub const FPS_24: Self = Self { num: 24, den: 1 };
    pub const FPS_25: Self = Self { num: 25, den: 1 };
    pub const FPS_29_97: Self = Self {
        num: 30_000,
        den: 1_001,
    };
    pub const FPS_30: Self = Self { num: 30, den: 1 };
    pub const FPS_50: Self = Self { num: 50, den: 1 };
    pub const FPS_59_94: Self = Self {
        num: 60_000,
        den: 1_001,
    };
    pub const FPS_60: Self = Self { num: 60, den: 1 };

    pub const DEFAULT_PROJECT: Self = Self::FPS_30;

    /// Standard rates offered by kino's export settings (`STANDARD_FPS`).
    pub const STANDARD: [Self; 7] = [
        Self::FPS_23_976,
        Self::FPS_24,
        Self::FPS_25,
        Self::FPS_29_97,
        Self::FPS_30,
        Self::FPS_50,
        Self::FPS_60,
    ];

    /// Construct a validated rational frame rate from `num / den`.
    pub fn from_fraction(num: u32, den: u32) -> Option<Self> {
        if den == 1 {
            return (1..=120).contains(&num).then_some(Self { num, den: 1 });
        }
        if den == NTSC_DEN && NTSC_NUMERATORS.contains(&num) {
            return Some(Self { num, den: NTSC_DEN });
        }
        None
    }

    /// Construct a validated integer frame rate (`1..=120`).
    pub fn from_integer(fps: u32) -> Option<Self> {
        Self::from_fraction(fps, 1)
    }

    /// Parse a floating-point frames-per-second value (e.g., `30.0`, `23.976`, `23.98`, `29.97`, `59.94`).
    pub fn from_f64(value: f64) -> Option<Self> {
        if !value.is_finite() || value <= 0.0 {
            return None;
        }
        if value.fract() == 0.0 && (1.0..=120.0).contains(&value) {
            return Some(Self {
                num: value as u32,
                den: 1,
            });
        }
        // Many apps and people write 23.976 as "23.98".
        if (value - 23.98).abs() < f64::EPSILON {
            return Some(Self::FPS_23_976);
        }
        for &num in &NTSC_NUMERATORS {
            let exact = f64::from(num) / f64::from(NTSC_DEN);
            if (value - exact).abs() <= NTSC_TOLERANCE {
                return Some(Self { num, den: NTSC_DEN });
            }
        }
        None
    }

    /// Parse from a `serde_json::Value` accepting numbers, numeric/fraction strings, or `{num, den}` objects.
    pub fn from_value(value: &Value) -> Option<Self> {
        match value {
            Value::Number(n) => {
                if let Some(u) = n.as_u64() {
                    return u32::try_from(u).ok().and_then(Self::from_integer);
                }
                n.as_f64().and_then(Self::from_f64)
            }
            Value::String(s) => s.parse().ok(),
            Value::Object(map) => {
                let num = map.get("num")?.as_u64()?;
                let den = map.get("den")?.as_u64()?;
                let num = u32::try_from(num).ok()?;
                let den = u32::try_from(den).ok()?;
                Self::from_fraction(num, den)
            }
            _ => None,
        }
    }

    /// Convert to frames per second as `f64`.
    pub fn as_f64(self) -> f64 {
        f64::from(self.num) / f64::from(self.den)
    }

    /// Returns true if this is an integer rate (`den == 1`).
    pub fn is_integer(self) -> bool {
        self.den == 1
    }

    /// Returns true if this rate is in `STANDARD`.
    pub fn is_standard(self) -> bool {
        Self::STANDARD.contains(&self)
    }

    /// FFmpeg rate spelling: `"30"` or `"30000/1001"`.
    pub fn ffmpeg_rate(self) -> String {
        if self.den == 1 {
            self.num.to_string()
        } else {
            format!("{}/{}", self.num, self.den)
        }
    }

    /// Human-readable label: `"30"`, `"29.97"`, `"23.976"`, `"59.94"`.
    pub fn label(self) -> String {
        if self.den == 1 {
            self.num.to_string()
        } else {
            let rounded = (self.as_f64() * 1000.0).round() / 1000.0;
            format!("{rounded}")
        }
    }

    /// Exact start time in seconds for frame `frame` (`frame * den / num`).
    pub fn frame_to_time(self, frame: u64) -> f64 {
        (frame as f64 * f64::from(self.den)) / f64::from(self.num)
    }

    /// Nearest non-negative frame index for `time` seconds.
    pub fn nearest_frame(self, time: f64) -> u64 {
        let raw = (time * f64::from(self.num)) / f64::from(self.den);
        if !raw.is_finite() || raw <= 0.0 {
            0
        } else {
            raw.round() as u64
        }
    }

    /// Snap `time` seconds onto the nearest exact frame boundary.
    pub fn snap_time(self, time: f64) -> f64 {
        self.frame_to_time(self.nearest_frame(time))
    }

    /// True if `time` sits within a fiftieth of a frame of a grid point.
    pub fn on_frame(self, time: f64) -> bool {
        let frames = (time * f64::from(self.num)) / f64::from(self.den);
        (frames - frames.round()).abs() < 0.02
    }

    /// Serialize explicitly as `{ "num": num, "den": den }` JSON object.
    pub fn to_rational_json(self) -> Value {
        serde_json::json!({ "num": self.num, "den": self.den })
    }
}

impl Default for FrameRate {
    fn default() -> Self {
        Self::DEFAULT_PROJECT
    }
}

impl fmt::Display for FrameRate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label())
    }
}

impl FromStr for FrameRate {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let text = s.trim();
        if let Some((lhs, rhs)) = text.split_once('/') {
            let num: u32 = lhs
                .trim()
                .parse()
                .map_err(|_| FPS_HELP.to_string())?;
            let den: u32 = rhs
                .trim()
                .parse()
                .map_err(|_| FPS_HELP.to_string())?;
            return Self::from_fraction(num, den).ok_or_else(|| FPS_HELP.to_string());
        }
        // Only plain unsigned decimal strings are accepted (matching /^\d+(\.\d+)?$/).
        if text.is_empty()
            || !text
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b'.')
            || text.starts_with('.')
            || text.ends_with('.')
            || text.bytes().filter(|&b| b == b'.').count() > 1
        {
            return Err(FPS_HELP.to_string());
        }
        let value: f64 = text.parse().map_err(|_| FPS_HELP.to_string())?;
        Self::from_f64(value).ok_or_else(|| FPS_HELP.to_string())
    }
}

impl Serialize for FrameRate {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Matches kino's persisted JSON format: integer rates serialize as JSON integers (e.g. 30),
        // while NTSC rationals serialize as their exact f64 value (e.g. 30000/1001 = 29.97002997002997),
        // which both Node (`parseFps`) and Rust (`FrameRate::deserialize`) recover identically.
        if self.den == 1 {
            serializer.serialize_u32(self.num)
        } else {
            serializer.serialize_f64(self.as_f64())
        }
    }
}

impl<'de> Deserialize<'de> for FrameRate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct FrameRateVisitor;

        impl<'de> Visitor<'de> for FrameRateVisitor {
            type Value = FrameRate;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str(FPS_HELP)
            }

            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                u32::try_from(v)
                    .ok()
                    .and_then(FrameRate::from_integer)
                    .ok_or_else(|| E::custom(FPS_HELP))
            }

            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                u32::try_from(v)
                    .ok()
                    .and_then(FrameRate::from_integer)
                    .ok_or_else(|| E::custom(FPS_HELP))
            }

            fn visit_f64<E: de::Error>(self, v: f64) -> Result<Self::Value, E> {
                FrameRate::from_f64(v).ok_or_else(|| E::custom(FPS_HELP))
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Self::Value, E> {
                v.parse().map_err(E::custom)
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut num: Option<u32> = None;
                let mut den: Option<u32> = None;
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "num" => num = Some(map.next_value()?),
                        "den" => den = Some(map.next_value()?),
                        _ => {
                            let _: de::IgnoredAny = map.next_value()?;
                        }
                    }
                }
                let num = num.ok_or_else(|| de::Error::missing_field("num"))?;
                let den = den.ok_or_else(|| de::Error::missing_field("den"))?;
                FrameRate::from_fraction(num, den).ok_or_else(|| de::Error::custom(FPS_HELP))
            }
        }

        deserializer.deserialize_any(FrameRateVisitor)
    }
}
