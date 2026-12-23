//! Hand-run: makes `assets/sound-label-vectors.json` again after `SOUND_LABELS` or `label_prompt`
//! changed, or prints the labels nearest some sound files.
//!
//!   cargo run -p kino-ml --example sound_label_vectors -- <data dir> <CLAP folder> [sound files]
//!
//! `<data dir>` holds the ONNX Runtime kino fetched. The CLAP folder holds `tokenizer.json` and
//! `onnx/text_model.onnx` for the table, or `onnx/audio_model*.onnx` for sound files.

use std::path::Path;

use kino_audio_plan::label_prompt;
use kino_audio_plan::sfx::SOUND_LABELS;
use kino_ml::embeddings::{
    CLAP_MODEL, ClapEmbedder, ClapModelPaths, decode_vector, dot, encode_vector,
};
use kino_ml::onnx::{OnnxRuntimeManager, use_data_dir};
use serde_json::{Value, json};

const TABLE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/sound-label-vectors.json"
);
const RATE: u32 = 44_100;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [data_dir, clap, files @ ..] = args.as_slice() else {
        return Err("usage: sound_label_vectors <data dir> <CLAP folder> [sound files]".into());
    };
    use_data_dir(Path::new(data_dir));
    let paths = ClapModelPaths::from_dir(Path::new(clap));
    let mut clap = ClapEmbedder::new(OnnxRuntimeManager::new(), paths);
    if files.is_empty() {
        let prompts: Vec<String> = SOUND_LABELS.iter().map(|(l, _)| label_prompt(l)).collect();
        let prompts: Vec<&str> = prompts.iter().map(String::as_str).collect();
        let vectors = clap.embed_texts(&prompts)?;
        let labels: serde_json::Map<String, Value> = SOUND_LABELS
            .iter()
            .zip(&vectors)
            .map(|((label, _), vector)| (label.to_string(), json!(encode_vector(vector))))
            .collect();
        let about = "CLAP text vectors of SOUND_LABELS (base64 float16), made by crates/kino-ml/examples/sound_label_vectors.rs";
        let table = json!({"model": CLAP_MODEL, "about": about, "labels": labels});
        std::fs::write(TABLE, format!("{table}\n"))?;
        println!("{} labels written", vectors.len());
        return Ok(());
    }
    let table: Value = serde_json::from_slice(&std::fs::read(TABLE)?)?;
    let labels = table["labels"].as_object().ok_or("no labels")?;
    for file in files {
        let raw = std::process::Command::new(kino_schema::tools::media_tool("ffmpeg"))
            .args(["-v", "error", "-i", file, "-ac", "1", "-ar"])
            .args([&RATE.to_string(), "-f", "f32le", "-"])
            .output()?
            .stdout;
        let samples: Vec<f32> = raw
            .as_chunks::<4>()
            .0
            .iter()
            .map(|b| f32::from_le_bytes(*b))
            .collect();
        let heard = clap.embed_audio(&samples, RATE)?;
        let mut near = Vec::new();
        for (label, text) in labels {
            let own = decode_vector(text.as_str().unwrap_or_default())?;
            near.push((dot(&heard, &own), label));
        }
        near.sort_by(|a, b| b.0.total_cmp(&a.0));
        let near: Vec<String> = near[..5]
            .iter()
            .map(|(s, l)| format!("{l} {s:.2}"))
            .collect();
        println!("{file}: {}", near.join(", "));
    }
    Ok(())
}
