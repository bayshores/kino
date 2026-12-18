//! A JSON value that keeps its keys in the order they were set, as a JS object does, so a plan
//! line that prints an object (`JSON.stringify`) reads the same as the original's.

use super::js_num;
use serde_json::{Map, Number, Value};

#[derive(Debug, Clone, PartialEq)]
pub enum J {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

impl J {
    /// An object from `(key, value)` pairs, in that order.
    pub fn obj<const N: usize>(pairs: [(&str, J); N]) -> J {
        J::Obj(
            pairs
                .into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect(),
        )
    }

    /// Sets `key` (in place when present, else at the end), as `object.key = value` does.
    pub fn set(&mut self, key: &str, value: J) {
        if let J::Obj(pairs) = self {
            if let Some(entry) = pairs.iter_mut().find(|(name, _)| name == key) {
                entry.1 = value;
            } else {
                pairs.push((key.to_string(), value));
            }
        }
    }

    pub fn get(&self, key: &str) -> Option<&J> {
        match self {
            J::Obj(pairs) => pairs
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            J::Null => Value::Null,
            J::Bool(flag) => Value::Bool(*flag),
            J::Num(number) => Number::from_f64(if *number == 0.0 { 0.0 } else { *number })
                .map_or(Value::Null, Value::Number),
            J::Str(text) => Value::String(text.clone()),
            J::Arr(list) => Value::Array(list.iter().map(J::to_value).collect()),
            J::Obj(pairs) => {
                let mut map = Map::new();
                for (key, value) in pairs {
                    map.insert(key.clone(), value.to_value());
                }
                Value::Object(map)
            }
        }
    }

    /// `JSON.stringify(value)`.
    pub fn stringify(&self) -> String {
        match self {
            J::Null => "null".into(),
            J::Bool(flag) => flag.to_string(),
            J::Num(number) => {
                if number.is_finite() {
                    js_num(*number)
                } else {
                    "null".into()
                }
            }
            J::Str(text) => serde_json::to_string(text).unwrap_or_default(),
            J::Arr(list) => format!(
                "[{}]",
                list.iter().map(J::stringify).collect::<Vec<_>>().join(",")
            ),
            J::Obj(pairs) => format!(
                "{{{}}}",
                pairs
                    .iter()
                    .map(|(key, value)| format!(
                        "{}:{}",
                        serde_json::to_string(key).unwrap_or_default(),
                        value.stringify()
                    ))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        }
    }
}

impl From<&Value> for J {
    fn from(value: &Value) -> J {
        match value {
            Value::Null => J::Null,
            Value::Bool(flag) => J::Bool(*flag),
            Value::Number(number) => J::Num(number.as_f64().unwrap_or(f64::NAN)),
            Value::String(text) => J::Str(text.clone()),
            Value::Array(list) => J::Arr(list.iter().map(J::from).collect()),
            Value::Object(map) => J::Obj(
                map.iter()
                    .map(|(key, value)| (key.clone(), J::from(value)))
                    .collect(),
            ),
        }
    }
}

impl From<f64> for J {
    fn from(value: f64) -> J {
        J::Num(value)
    }
}

impl From<i64> for J {
    fn from(value: i64) -> J {
        J::Num(value as f64)
    }
}

impl From<usize> for J {
    fn from(value: usize) -> J {
        J::Num(value as f64)
    }
}

impl From<bool> for J {
    fn from(value: bool) -> J {
        J::Bool(value)
    }
}

impl From<&str> for J {
    fn from(value: &str) -> J {
        J::Str(value.to_string())
    }
}

impl From<String> for J {
    fn from(value: String) -> J {
        J::Str(value)
    }
}

impl<T: Into<J>> From<Option<T>> for J {
    fn from(value: Option<T>) -> J {
        value.map_or(J::Null, Into::into)
    }
}

impl<T: Into<J>> From<Vec<T>> for J {
    fn from(value: Vec<T>) -> J {
        J::Arr(value.into_iter().map(Into::into).collect())
    }
}
