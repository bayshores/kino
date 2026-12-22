//! What a film is made of, read from its document: the GPU programs that draw it and the layers
//! they read, the sounds written in code, the footage, the pictures and the words. The stops and
//! the critic's packet say this instead of "no footage".

use std::collections::BTreeSet;

use kino_anim::{PROGRAM_EFFECT, animation_tree_entries, runs_on, shown_range};
use kino_schema::{Animation, BoardShot, EffectAnimation, Layer, LayerType, Scene};

use crate::board_look::plural;

/// Programs, layers read and sounds named before the rest are counted.
const NAMED: usize = 4;

/// One GPU program of a scene.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Program {
    /// Its own name when it has one, else its layer's.
    pub name: String,
    pub from: f64,
    pub to: f64,
    /// The names of the layers it reads.
    pub reads: Vec<String>,
    /// The words it prints from a text layer it reads.
    pub words: String,
}

/// The programs and the made sounds of one scene.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct DrawnFilm {
    pub programs: Vec<Program>,
    pub sounds: Vec<String>,
}

fn name_of(layer: &Layer) -> String {
    if layer.name.is_empty() {
        layer.id.clone()
    } else {
        layer.name.clone()
    }
}

/// The programs of a list of animations, those inside a group included.
pub(crate) fn programs_in(animations: &[Animation]) -> Vec<EffectAnimation> {
    (animation_tree_entries(animations, true, false).unwrap_or_default())
        .into_iter()
        .filter_map(|entry| match entry.animation {
            Animation::Effect(effect) if effect.effect == PROGRAM_EFFECT => Some(effect),
            _ => None,
        })
        .collect()
}

/// "a, b, c, d and 5 more".
fn named(list: &[String]) -> String {
    if list.len() <= NAMED + 1 {
        return list.join(", ");
    }
    format!(
        "{} and {} more",
        list[..NAMED].join(", "),
        list.len() - NAMED
    )
}

impl DrawnFilm {
    pub(crate) fn of(scene: &Scene) -> Self {
        let printed = kino_quality::printed_texts(scene);
        let words_of = |id: &str| {
            let texts = (scene.layers.iter()).filter(|layer| {
                printed
                    .iter()
                    .any(|(by, text)| by == id && *text == layer.id)
            });
            texts
                .map(|layer| layer.text.split_whitespace().collect::<Vec<_>>().join(" "))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let mut film = Self::default();
        let mut add = |effect: &EffectAnimation, on: String, (shown, gone): (f64, f64), words| {
            let own = effect.name.trim();
            let given = !own.is_empty()
                && !own.eq_ignore_ascii_case("program")
                && own != format!("{on} program");
            let end = if runs_on(effect) {
                gone
            } else {
                effect.start + effect.duration
            };
            let reads: BTreeSet<String> = (effect.inputs.values())
                .filter_map(|id| scene.layers.iter().find(|one| one.id == *id))
                .map(name_of)
                .collect();
            film.programs.push(Program {
                name: if given { own.to_string() } else { on },
                from: effect.start.max(shown),
                to: end.min(gone),
                reads: reads.into_iter().collect(),
                words,
            });
        };
        for effect in programs_in(&scene.background_animations) {
            let on = "background".to_string();
            add(&effect, on, (0.0, scene.duration), String::new());
        }
        for layer in scene.layers.iter().filter(|layer| layer.visible) {
            let Some(shown) = shown_range(layer, scene.duration) else {
                continue;
            };
            if layer.layer_type == LayerType::Audio {
                continue;
            }
            for effect in programs_in(&layer.animations) {
                add(&effect, name_of(layer), shown, words_of(&layer.id));
            }
        }
        film.sounds = (scene.layers.iter())
            .filter(|layer| layer.visible && crate::sound_code::is_made(layer))
            .map(name_of)
            .collect();
        film
    }

    /// The programs that draw a shot: on for half the shot, or half their own time in it.
    pub(crate) fn in_shot(&self, shot: &BoardShot) -> Vec<&Program> {
        let end = shot.cue + shot.dur;
        (self.programs.iter())
            .filter(|program| {
                let both = program.to.min(end) - program.from.max(shot.cue);
                both > 0.0 && both >= shot.dur.min(program.to - program.from) / 2.0 - 1e-6
            })
            .collect()
    }

    /// "Drawn by 9 programs: mosaic (reads title letters), track, cutter, rock and 5 more.", or "".
    pub(crate) fn programs_line(&self) -> String {
        if self.programs.is_empty() {
            return String::new();
        }
        let list: Vec<String> = (self.programs.iter())
            .map(|program| {
                if program.reads.is_empty() {
                    program.name.clone()
                } else {
                    format!("{} (reads {})", program.name, named(&program.reads))
                }
            })
            .collect();
        format!(
            "Drawn by {}: {}.",
            plural(list.len(), "program"),
            named(&list)
        )
    }

    /// "Sounds: 12 made in code (rounds, kitchen sound, blocks sound, pour sound and 8 more).",
    /// or "".
    pub(crate) fn sounds_line(&self) -> String {
        if self.sounds.is_empty() {
            return String::new();
        }
        format!(
            "Sounds: {} made in code ({}).",
            self.sounds.len(),
            named(&self.sounds)
        )
    }
}

/// What a scene is made of, counted from its layers, hidden ones a program reads included.
pub(crate) fn made_of(scene: &Scene) -> String {
    let film = DrawnFilm::of(scene);
    let read: BTreeSet<String> = (scene.layers.iter())
        .flat_map(|layer| programs_in(&layer.animations))
        .flat_map(|effect| effect.inputs.into_values())
        .collect();
    let files = |kind: LayerType| {
        (scene.layers.iter())
            .filter(|layer| layer.layer_type == kind && !layer.src.is_empty())
            .filter(|layer| layer.visible || read.contains(&layer.id))
            .filter(|layer| !crate::sound_code::is_made(layer))
            .map(|layer| layer.src.as_str())
            .collect::<BTreeSet<_>>()
            .len()
    };
    let (video, pictures, audio) = (
        files(LayerType::Video),
        files(LayerType::Image),
        files(LayerType::Audio),
    );
    let mut parts = Vec::new();
    if !film.programs.is_empty() {
        parts.push(format!(
            "{} that draw the picture",
            plural(film.programs.len(), "GPU program")
        ));
    }
    match (video, pictures) {
        (0, 0) => parts.push("no footage and no photos".to_string()),
        _ => {
            if video > 0 {
                parts.push(plural(video, "video file"));
            }
            if pictures > 0 {
                parts.push(plural(pictures, "picture file"));
            }
        }
    }
    if !film.sounds.is_empty() {
        parts.push(format!(
            "{} written in code",
            plural(film.sounds.len(), "sound")
        ));
    }
    if audio > 0 {
        parts.push(plural(audio, "sound file"));
    }
    if film.sounds.is_empty() && audio == 0 {
        parts.push("no sound layers".to_string());
    }
    parts.join(", ")
}
