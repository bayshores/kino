//! The measured clips, song and voice a plan reads, from the same JSON the original reads. A
//! missing number reads as NaN where the original would do arithmetic on `undefined`.

use serde_json::Value;

/// A number field, or None when it is missing, null or not a number.
pub fn num(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(Value::as_f64)
}

/// A number field, NaN when missing (`undefined` in arithmetic).
pub fn nan(value: &Value, key: &str) -> f64 {
    num(value, key).unwrap_or(f64::NAN)
}

/// JS truthiness of a JSON value.
pub fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

/// `String(value)` for a text field.
pub fn text_of(value: Option<&Value>) -> String {
    match value {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => super::js_num(number.as_f64().unwrap_or(f64::NAN)),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(other) => other.to_string(),
    }
}

/// One transcript word: its text, times, and the object as given (a moment keeps it).
#[derive(Debug, Clone)]
pub struct Word {
    pub text: String,
    pub start: f64,
    pub end: f64,
    pub unclear: bool,
    pub cut: Option<f64>,
    pub p: Option<f64>,
    pub raw: Value,
}

impl Word {
    pub fn read(value: &Value) -> Word {
        Word {
            text: text_of(value.get("text")),
            start: nan(value, "start"),
            end: nan(value, "end"),
            unclear: truthy(value.get("unclear")),
            cut: num(value, "cut"),
            p: num(value, "p"),
            raw: value.clone(),
        }
    }
}

pub fn words_of(value: Option<&Value>) -> Option<Vec<Word>> {
    value
        .and_then(Value::as_array)
        .map(|list| list.iter().map(Word::read).collect())
}

/// One measured sample of a clip (twice a second).
#[derive(Debug, Clone)]
pub struct Sample {
    pub t: f64,
    pub luma: f64,
    pub motion: Option<f64>,
    pub change: f64,
    pub dx: f64,
    /// `faces` when it is an array: [x, y, w, h] fractions each.
    pub faces: Option<Vec<[f64; 4]>>,
    /// The number of text lines when `text` is an array.
    pub text: Option<usize>,
}

impl Sample {
    pub fn read(value: &Value) -> Sample {
        let faces = value.get("faces").and_then(Value::as_array).map(|list| {
            list.iter()
                .map(|face| {
                    let at =
                        |index: usize| face.get(index).and_then(Value::as_f64).unwrap_or(f64::NAN);
                    [at(0), at(1), at(2), at(3)]
                })
                .collect()
        });
        Sample {
            t: nan(value, "t"),
            luma: nan(value, "luma"),
            motion: num(value, "motion"),
            change: nan(value, "change"),
            dx: nan(value, "dx"),
            faces,
            text: value.get("text").and_then(Value::as_array).map(Vec::len),
        }
    }

    /// `sample[field]` for the fields a plan averages.
    pub fn field(&self, field: &str) -> f64 {
        match field {
            "luma" => self.luma,
            "dx" => self.dx,
            "change" => self.change,
            "t" => self.t,
            "motion" => self.motion.unwrap_or(f64::NAN),
            _ => f64::NAN,
        }
    }
}

/// A subject an agent marked: at a file second, a box in percent.
#[derive(Debug, Clone)]
pub struct Mark {
    pub at: f64,
    pub bx: [f64; 4],
}

/// One clip of the footage.
#[derive(Debug, Clone)]
pub struct Clip {
    pub key: String,
    pub name: Option<String>,
    pub kind: String,
    pub width: f64,
    pub height: f64,
    pub duration: f64,
    pub in_: Option<f64>,
    pub out: Option<f64>,
    pub words: Option<Vec<Word>>,
    pub samples: Vec<Sample>,
    pub shots: Vec<(f64, f64)>,
    /// `sound.loud` when the clip is heard (`Some(None)`: heard, loudness unknown).
    pub sound: Option<Option<f64>>,
    pub subject_samples: Value,
    pub subjects: Vec<Mark>,
    pub events: Vec<Value>,
    pub rate: f64,
    pub frames_per_drawing: Option<f64>,
    /// `drawing: {sure, frames}`.
    pub drawing: Option<(f64, Option<f64>)>,
}

impl Clip {
    pub fn read(value: &Value) -> Clip {
        let list = |key: &str| {
            value
                .get(key)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
        };
        Clip {
            key: text_of(value.get("key")),
            name: value
                .get("name")
                .and_then(Value::as_str)
                .map(str::to_string),
            kind: value
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            width: nan(value, "width"),
            height: nan(value, "height"),
            duration: nan(value, "duration"),
            in_: num(value, "in"),
            out: num(value, "out"),
            words: words_of(value.get("words")),
            samples: list("samples").iter().map(Sample::read).collect(),
            shots: list("shots")
                .iter()
                .map(|shot| (nan(shot, "start"), nan(shot, "end")))
                .collect(),
            sound: value
                .get("sound")
                .filter(|sound| sound.is_object())
                .map(|sound| num(sound, "loud")),
            subject_samples: value.get("subjectSamples").cloned().unwrap_or(Value::Null),
            subjects: list("subjects")
                .iter()
                .map(|entry| {
                    let at = |index: usize| {
                        entry
                            .get("box")
                            .and_then(|bx| bx.get(index))
                            .and_then(Value::as_f64)
                            .unwrap_or(f64::NAN)
                    };
                    Mark {
                        at: nan(entry, "at"),
                        bx: [at(0), at(1), at(2), at(3)],
                    }
                })
                .collect(),
            events: list("events"),
            rate: nan(value, "rate"),
            frames_per_drawing: num(value, "framesPerDrawing"),
            drawing: value
                .get("drawing")
                .filter(|d| d.is_object())
                .map(|d| (nan(d, "sure"), num(d, "frames"))),
        }
    }

    /// `Math.min(clip.out ?? clip.duration, clip.duration)`.
    pub fn end(&self) -> f64 {
        super::jmin(self.out.unwrap_or(self.duration), self.duration)
    }
}
