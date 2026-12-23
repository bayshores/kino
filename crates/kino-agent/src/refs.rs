//! Short-code reference table (`s1` scenes, `L1` layers, `A1` animations/assets, `N1` notes,
//! `T1` tracks) and multi-strategy resolver.

use std::collections::{BTreeMap, HashMap, HashSet};

use kino_anim::animation_tree_entries;
use kino_schema::{Animation, Document, Layer, LayerType, Scene};
use kino_store::AgentCodes;
use serde::{Deserialize, Serialize};
use strsim::osa_distance;

const GONE_KEPT: usize = 200;

/// Kind of referenceable kino entity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RefKind {
    Scene,
    Layer,
    Animation,
    Asset,
    Note,
    Track,
}

impl RefKind {
    /// Canonical short-code prefix for this kind.
    pub const fn prefix(self) -> &'static str {
        match self {
            Self::Scene => "s",
            Self::Layer => "L",
            Self::Animation => "A",
            Self::Asset => "M",
            Self::Note => "N",
            Self::Track => "T",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Scene => "scene",
            Self::Layer => "layer",
            Self::Animation => "animation",
            Self::Asset => "asset",
            Self::Note => "note",
            Self::Track => "track",
        }
    }
}

/// Error returned when a scene, layer, animation, asset, note, or track reference fails to resolve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefError {
    pub message: String,
    pub reference: String,
    pub kind: RefKind,
    pub suggestions: Vec<String>,
    pub ambiguous: bool,
}

impl std::fmt::Display for RefError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RefError {}

impl RefError {
    /// The one item that was surely meant, safe to fill into a retry.
    pub fn meant(&self) -> Option<&String> {
        match &self.suggestions[..] {
            [one] if !self.ambiguous && looks_like(&self.reference, one) => Some(one),
            _ => None,
        }
    }
}

/// The layers an op can work on, so a wrong name is answered with one that would do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WorksOn {
    #[default]
    Any,
    Seen,
    Heard,
}

impl WorksOn {
    pub fn of(op: &str) -> Self {
        match op {
            "fly_to" | "focus_on" | "stand" | "add_side" | "align" | "align_layers" | "snap"
            | "distribute" | "stack" | "fit" | "place" | "create_mask" | "apply_text_effect"
            | "track" | "pin" | "stabilize" | "cut_out" | "depth" | "pose" | "frame_shot"
            | "match_color" | "match_cut" | "lift_dark" | "splatter" | "hatch" | "doodle" => {
                Self::Seen
            }
            "fit_music" | "song_move" | "duck_audio" | "detect_beats" | "keep_line"
            | "cut_speech" | "sync_clips" | "isolate_voice" => Self::Heard,
            _ => Self::Any,
        }
    }

    fn fits(self, kind: Option<LayerType>) -> bool {
        match (self, kind) {
            (Self::Any, _) | (_, None) => true,
            (Self::Seen, Some(kind)) => kind != LayerType::Audio,
            (Self::Heard, Some(kind)) => matches!(
                kind,
                LayerType::Audio | LayerType::Video | LayerType::Component
            ),
        }
    }
}

/// Whether one word is probably the other misspelled: most letters are the same.
pub(crate) fn looks_like(bad: &str, good: &str) -> bool {
    let (bad, good) = (bad.to_lowercase(), good.to_lowercase());
    let (longest, shortest) = (bad.len().max(good.len()), bad.len().min(good.len()));
    let within = (bad.contains(&good) || good.contains(&bad)) && shortest * 3 >= longest;
    within || osa_distance(&bad, &good) * 3 <= longest
}

/// How far a name is from what was written, when it is like it at all: nearly the same letters, or
/// a whole word in common.
fn likeness(written: &str, name: &str) -> Option<usize> {
    let words = |text: &str| -> HashSet<String> {
        let words = text.split(|c: char| !c.is_alphanumeric());
        words
            .filter(|w| w.chars().count() > 3)
            .map(str::to_lowercase)
            .collect()
    };
    let alike = looks_like(written, name) || !words(written).is_disjoint(&words(name));
    alike.then(|| osa_distance(&written.to_lowercase(), &name.to_lowercase()))
}

/// Return a freshly initialized short-code counter map (`s: 1`, `L: 1`, `A: 1`, `N: 1`, `T: 1`).
pub fn empty_codes() -> AgentCodes {
    let mut next = BTreeMap::new();
    next.insert("s".to_string(), 1);
    next.insert("L".to_string(), 1);
    next.insert("A".to_string(), 1);
    next.insert("N".to_string(), 1);
    next.insert("T".to_string(), 1);
    AgentCodes {
        next,
        by_id: BTreeMap::new(),
        gone: None,
    }
}

/// Return the compact display reference for an entity ID: its short code if the ID was generated,
/// or the readable ID itself.
pub fn ref_name(id: &str, codes: &AgentCodes) -> String {
    if is_uuid_like(id) || is_generated(id) {
        if let Some(code) = codes.by_id.get(id) {
            return code.clone();
        }
        if let Some(gone) = &codes.gone
            && let Some(code) = gone.get(id)
        {
            return code.clone();
        }
    }
    id.to_string()
}

/// Return the short code for an entity ID, if assigned.
pub fn code_of<'a>(id: &str, codes: &'a AgentCodes) -> Option<&'a str> {
    codes
        .by_id
        .get(id)
        .or_else(|| codes.gone.as_ref().and_then(|g| g.get(id)))
        .map(String::as_str)
}

/// Check whether a string looks like a hyphenated UUID (`xxxxxxxx-xxxx-...`).
pub fn is_uuid_like(id: &str) -> bool {
    let bytes = id.as_bytes();
    bytes.len() >= 14
        && bytes[8] == b'-'
        && bytes[13] == b'-'
        && bytes[..8].iter().all(|b| b.is_ascii_hexdigit())
}

/// Check whether an ID is one an edit made up: `layer-53b04e31` or `anim-41bb1968`.
fn is_generated(id: &str) -> bool {
    ["layer-", "anim-"]
        .iter()
        .find_map(|kind| id.strip_prefix(kind))
        .is_some_and(|rest| rest.len() == 8 && rest.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Return the closest candidate strings by optimal string alignment (Damerau-Levenshtein) distance.
pub fn closest(word: &str, choices: &[String], count: usize) -> Vec<String> {
    let lower = word.trim().to_ascii_lowercase();
    let mut seen = HashSet::new();
    let mut scored: Vec<(usize, String)> = Vec::new();
    for choice in choices {
        if seen.insert(choice.clone()) {
            let d = osa_distance(&lower, &choice.to_ascii_lowercase());
            scored.push((d, choice.clone()));
        }
    }
    scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().take(count).map(|(_, c)| c).collect()
}

/// Return the single near-miss match if unambiguous (edit distance 1, or 2 for 8+ char words).
pub fn near_miss(word: &str, choices: &[String]) -> Option<String> {
    let lower = word.trim().to_ascii_lowercase();
    if lower.len() < 4 {
        return choices
            .iter()
            .find(|c| c.to_ascii_lowercase() == lower)
            .cloned();
    }
    let max_dist = if lower.len() >= 8 { 2 } else { 1 };
    let mut unique = HashSet::new();
    let mut matches = Vec::new();
    for choice in choices {
        if unique.insert(choice.clone())
            && osa_distance(&lower, &choice.to_ascii_lowercase()) <= max_dist
        {
            matches.push(choice.clone());
        }
    }
    if matches.len() == 1 {
        matches.into_iter().next()
    } else {
        None
    }
}

/// Collected animation entry with its owning scene, optional layer, parent group IDs, and offset.
pub type DocumentAnimationEntry<'a> = (&'a Scene, Option<&'a Layer>, Animation, Vec<String>, f64);

/// Collected document objects in stable document order.
pub struct DocumentObjects<'a> {
    pub scenes: Vec<&'a Scene>,
    pub layers: Vec<(&'a Scene, &'a Layer)>,
    pub animations: Vec<DocumentAnimationEntry<'a>>,
    pub tracks: Vec<(&'a Scene, String)>,
}

/// Collect every scene, layer, animation (including composed groups), and scene track in order.
pub fn document_objects(doc: &Document) -> DocumentObjects<'_> {
    let mut scenes = Vec::new();
    let mut layers = Vec::new();
    let mut animations = Vec::new();
    let mut tracks = Vec::new();

    for scene in &doc.scenes {
        scenes.push(scene);
        if let Ok(bg_entries) = animation_tree_entries(&scene.background_animations, false, true) {
            for entry in bg_entries {
                if !entry.stored.id().is_empty() {
                    animations.push((scene, None, entry.stored, entry.parents, entry.offset));
                }
            }
        }
        for layer in &scene.layers {
            layers.push((scene, layer));
            if let Ok(entries) = animation_tree_entries(&layer.animations, false, true) {
                for entry in entries {
                    if !entry.stored.id().is_empty() {
                        animations.push((
                            scene,
                            Some(layer),
                            entry.stored,
                            entry.parents,
                            entry.offset,
                        ));
                    }
                }
            }
        }
        if let Some(scene_tracks) = &scene.tracks {
            for track in scene_tracks {
                if !track.name.is_empty() {
                    tracks.push((scene, track.name.clone()));
                }
            }
        }
    }

    DocumentObjects {
        scenes,
        layers,
        animations,
        tracks,
    }
}

/// Assign stable, monotonically increasing short codes (`s1`, `L1`, `A1`, `T1`) to all objects in
/// `doc`. Removed objects are moved to `gone` (bounded to the last 200 entries).
pub fn assign_codes(
    existing: &AgentCodes,
    doc: &Document,
    reserved: &BTreeMap<String, String>,
) -> AgentCodes {
    let mut next = empty_codes().next;
    for (k, v) in &existing.next {
        next.insert(k.clone(), *v);
    }

    let objects = document_objects(doc);
    // A layer that is gone leaves its code free for the one rebuilt under its name.
    let there: HashSet<&str> = objects.layers.iter().map(|(_, l)| l.id.as_str()).collect();
    let in_use: HashSet<&str> = existing
        .by_id
        .iter()
        .filter(|(id, code)| !code.starts_with('L') || there.contains(id.as_str()))
        .map(|(_, code)| code.as_str())
        .collect();

    let promised = |id: &str, prefix: &str| -> Option<String> {
        if existing.by_id.contains_key(id) {
            return None;
        }
        let code = reserved.get(id)?;
        if code.starts_with(prefix) && !in_use.contains(code.as_str()) {
            Some(code.clone())
        } else {
            None
        }
    };

    let bump_for = |next: &mut BTreeMap<String, u64>, prefix: &str, code: &str| {
        if let Ok(num) = code[prefix.len()..].parse::<u64>() {
            let entry = next.entry(prefix.to_string()).or_insert(1);
            if num + 1 > *entry {
                *entry = num + 1;
            }
        }
    };

    // First pass: honor promised codes before auto-numbering.
    for scene in &objects.scenes {
        if let Some(code) = promised(&scene.id, "s") {
            bump_for(&mut next, "s", &code);
        }
    }
    for (_, layer) in &objects.layers {
        if let Some(code) = promised(&layer.id, "L") {
            bump_for(&mut next, "L", &code);
        }
    }
    for (_, _, anim, _, _) in &objects.animations {
        if let Some(code) = promised(anim.id(), "A") {
            bump_for(&mut next, "A", &code);
        }
    }
    for (_, track_id) in &objects.tracks {
        if let Some(code) = promised(track_id, "T") {
            bump_for(&mut next, "T", &code);
        }
    }

    let mut by_id = BTreeMap::new();
    let mut assign_one = |id: &str, prefix: &str| {
        if let Some(known) = existing.by_id.get(id)
            && known.starts_with(prefix)
        {
            by_id.insert(id.to_string(), known.clone());
            return;
        }
        if let Some(code) = promised(id, prefix) {
            by_id.insert(id.to_string(), code);
            return;
        }
        let counter = next.entry(prefix.to_string()).or_insert(1);
        let code = format!("{prefix}{counter}");
        *counter += 1;
        by_id.insert(id.to_string(), code);
    };

    for scene in &objects.scenes {
        assign_one(&scene.id, "s");
    }
    for (_, layer) in &objects.layers {
        assign_one(&layer.id, "L");
    }
    for (_, _, anim, _, _) in &objects.animations {
        assign_one(anim.id(), "A");
    }
    for (_, track_id) in &objects.tracks {
        assign_one(track_id, "T");
    }

    // Preserve note/asset codes already stored in `existing.by_id`.
    for (id, code) in &existing.by_id {
        if (code.starts_with('N') || code.starts_with('M')) && !by_id.contains_key(id) {
            by_id.insert(id.clone(), code.clone());
        }
    }

    let mut gone_map: BTreeMap<String, String> = existing.gone.clone().unwrap_or_default();
    let taken: HashSet<&String> = by_id.values().collect();
    for (id, code) in &existing.by_id {
        if !by_id.contains_key(id) && !taken.contains(code) {
            gone_map.insert(id.clone(), code.clone());
        }
    }
    for id in by_id.keys() {
        gone_map.remove(id);
    }
    while gone_map.len() > GONE_KEPT {
        if let Some(first_key) = gone_map.keys().next().cloned() {
            gone_map.remove(&first_key);
        } else {
            break;
        }
    }

    AgentCodes {
        next,
        by_id,
        gone: if gone_map.is_empty() {
            None
        } else {
            Some(gone_map)
        },
    }
}

/// Metadata for an animation entry stored inside `RefResolver`.
#[derive(Debug, Clone)]
struct AnimInfo {
    id: String,
    scene_id: String,
    layer_id: Option<String>,
    kind: String,
    name: String,
    effect: Option<String>,
    top_level: bool,
}

/// Stateful reference resolver for one document and edit batch.
///
/// Tracks existing entities, batch-declared new entities (so later ops in the same batch can
/// reference an object created earlier by ID, name, or promised short code), and batch-removed
/// entities.
pub struct RefResolver {
    scenes: HashMap<String, String>,             // id -> name
    layers: HashMap<String, (String, String)>,   // id -> (scene_id, name)
    kinds: HashMap<String, LayerType>,           // layer id -> what it is, when known
    works_on: WorksOn,                           // the layers the op being read can use
    animations: HashMap<String, AnimInfo>,       // id -> info
    assets: HashMap<String, String>,             // id -> name/src
    notes: HashMap<String, String>,              // id -> text
    tracks: HashMap<String, (String, String)>,   // id -> (scene_id, name)
    by_code: HashMap<String, (RefKind, String)>, // lowercase code -> (kind, id)
    codes_by_id: HashMap<String, String>,        // id -> code
    next_counters: BTreeMap<String, u64>,        // prefix -> next counter
    reserved: BTreeMap<String, String>,          // newly promised id -> code
    removed: HashMap<RefKind, HashSet<String>>,  // removed IDs in current batch
    scene_order: Vec<String>,
    layer_order: Vec<String>,
    move_ids: HashSet<String>,             // move ids taken in this batch
    layer_prefixes: Vec<(String, String)>, // <move id>- -> scene_id
    new_layers: HashSet<String>,           // layers made earlier in this batch
    parents: HashMap<String, String>,      // layer id -> the group it is in
    gone_with: HashSet<String>,            // layers that went with a deleted group
    scope: Option<String>,                 // the scene the op being read names
}

impl RefResolver {
    /// Build a resolver from `doc` and persisted `codes`.
    pub fn new(doc: &Document, codes: &AgentCodes) -> Self {
        let mut scenes = HashMap::new();
        let mut layers = HashMap::new();
        let mut kinds = HashMap::new();
        let mut animations = HashMap::new();
        let mut tracks = HashMap::new();
        let mut scene_order = Vec::new();
        let mut layer_order = Vec::new();

        let objects = document_objects(doc);
        for scene in &objects.scenes {
            scenes.insert(scene.id.clone(), scene.name.clone());
            scene_order.push(scene.id.clone());
        }
        let mut parents = HashMap::new();
        for (scene, layer) in &objects.layers {
            if let Some(parent) = &layer.parent_id {
                parents.insert(layer.id.clone(), parent.clone());
            }
            layers.insert(layer.id.clone(), (scene.id.clone(), layer.name.clone()));
            kinds.insert(layer.id.clone(), layer.layer_type);
            layer_order.push(layer.id.clone());
        }
        for (scene, layer_opt, anim, parents, _) in &objects.animations {
            let effect = match anim {
                Animation::Effect(e) => Some(e.effect.clone()),
                _ => None,
            };
            animations.insert(
                anim.id().to_string(),
                AnimInfo {
                    id: anim.id().to_string(),
                    scene_id: scene.id.clone(),
                    layer_id: layer_opt.map(|l| l.id.clone()),
                    kind: anim.kind_str().to_string(),
                    name: anim.name().to_string(),
                    effect,
                    top_level: parents.is_empty(),
                },
            );
        }
        for (scene, track_name) in &objects.tracks {
            tracks.insert(track_name.clone(), (scene.id.clone(), track_name.clone()));
        }

        let mut by_code = HashMap::new();
        let mut codes_by_id = HashMap::new();
        for (id, code) in &codes.by_id {
            let kind = match code.chars().next() {
                Some('s') | Some('S') => RefKind::Scene,
                Some('L') | Some('l') => RefKind::Layer,
                Some('A') | Some('a') => RefKind::Animation,
                Some('M') | Some('m') => RefKind::Asset,
                Some('N') | Some('n') => RefKind::Note,
                Some('T') | Some('t') => RefKind::Track,
                _ => continue,
            };
            by_code.insert(code.to_ascii_lowercase(), (kind, id.clone()));
            codes_by_id.insert(id.clone(), code.clone());
        }

        let mut next_counters = empty_codes().next;
        for (k, v) in &codes.next {
            next_counters.insert(k.clone(), *v);
        }

        Self {
            scenes,
            layers,
            kinds,
            works_on: WorksOn::Any,
            animations,
            assets: HashMap::new(),
            notes: HashMap::new(),
            tracks,
            by_code,
            codes_by_id,
            next_counters,
            reserved: BTreeMap::new(),
            removed: HashMap::new(),
            scene_order,
            layer_order,
            move_ids: HashSet::new(),
            layer_prefixes: Vec::new(),
            new_layers: HashSet::new(),
            parents,
            gone_with: HashSet::new(),
            scope: None,
        }
    }

    /// Looks names up in this scene first, and elsewhere only when it has none of that name.
    /// An op that gives a scene sets it before its other names are read.
    pub fn look_in(&mut self, scene: Option<String>) {
        self.scope = scene;
    }

    /// The scene `look_in` set.
    pub fn looked_in(&self) -> Option<&str> {
        self.scope.as_deref()
    }

    /// Says which layers the op being read can use.
    pub fn works_on(&mut self, layers: WorksOn) {
        self.works_on = layers;
    }

    /// What a layer is, when that is known.
    pub fn kind_of(&self, layer_id: &str) -> Option<LayerType> {
        self.kinds.get(layer_id).copied()
    }

    /// Notes what a layer made in this batch is.
    pub fn set_kind(&mut self, layer_id: &str, kind: LayerType) {
        self.kinds.insert(layer_id.to_string(), kind);
    }

    /// `resolve` for one name, with this scene looked in first.
    pub fn resolve_near(&self, scene: &str, raw: &str, kind: RefKind) -> Result<String, RefError> {
        self.resolve_in(scene, raw.trim(), kind)
            .unwrap_or_else(|| self.resolve(raw, kind))
    }

    /// Notes the group a layer is in now (none: it is in no group), so it goes when that does.
    pub fn put_in_group(&mut self, id: &str, group: Option<&str>) {
        match group {
            Some(group) => self.parents.insert(id.to_string(), group.to_string()),
            None => self.parents.remove(id),
        };
    }

    /// The layers a group holds, and those inside them.
    pub fn layers_inside(&self, group: &str) -> Vec<String> {
        let mut found: Vec<String> = vec![group.to_string()];
        let mut at = 0;
        while at < found.len() {
            for id in &self.layer_order {
                if self.parents.get(id) == Some(&found[at]) && !found.contains(id) {
                    found.push(id.clone());
                }
            }
            at += 1;
        }
        found.remove(0);
        found
    }

    // The deleted layer of this batch that a new layer of the same name and scene stands for.
    fn rebuilt(&self, scene_id: &str, name: &str) -> Option<&str> {
        let removed = self.removed.get(&RefKind::Layer);
        let gone =
            |id: &str| removed.is_some_and(|r| r.contains(id)) || self.gone_with.contains(id);
        self.layer_order
            .iter()
            .filter(|id| gone(id) && self.codes_by_id.contains_key(*id))
            .find(|id| {
                self.layers
                    .get(*id)
                    .is_some_and(|(scene, n)| scene == scene_id && n == name && !n.is_empty())
            })
            .map(String::as_str)
    }

    /// Mark a move id as taken in the current batch.
    pub fn take_move(&mut self, id: &str) {
        self.move_ids.insert(id.to_string());
    }

    /// Whether an earlier op of this batch took the move id.
    pub fn move_taken(&self, id: &str) -> bool {
        self.move_ids.contains(id)
    }

    /// A move of this batch makes its layers as `<prefix><part>`; later ops may name them.
    pub fn declare_layer_prefix(&mut self, prefix: String, scene_id: String) {
        self.layer_prefixes
            .retain(|(known, _)| !known.eq_ignore_ascii_case(&prefix));
        self.layer_prefixes.push((prefix, scene_id));
    }

    /// Register media/asset entries so `A<n>` / `M<n>` or filename lookups work.
    pub fn register_asset(
        &mut self,
        id: impl Into<String>,
        label: impl Into<String>,
        code: Option<String>,
    ) {
        let id = id.into();
        self.assets.insert(id.clone(), label.into());
        if let Some(c) = code {
            self.by_code
                .insert(c.to_ascii_lowercase(), (RefKind::Asset, id.clone()));
            self.codes_by_id.insert(id, c);
        }
    }

    /// Register note entries so `N<n>` lookups work.
    pub fn register_note(
        &mut self,
        id: impl Into<String>,
        text: impl Into<String>,
        code: Option<String>,
    ) {
        let id = id.into();
        self.notes.insert(id.clone(), text.into());
        if let Some(c) = code {
            self.by_code
                .insert(c.to_ascii_lowercase(), (RefKind::Note, id.clone()));
            self.codes_by_id.insert(id, c);
        }
    }

    /// Declare a newly created scene in the current batch, returning its promised short code.
    pub fn declare_scene(&mut self, id: impl Into<String>, name: impl Into<String>) -> String {
        let id = id.into();
        self.removed_mut(RefKind::Scene).remove(&id);
        self.scenes.insert(id.clone(), name.into());
        if !self.scene_order.contains(&id) {
            self.scene_order.push(id.clone());
        }
        self.reserve_code(RefKind::Scene, &id)
    }

    /// Declare a newly created layer in the current batch, returning its promised short code.
    pub fn declare_layer(
        &mut self,
        id: impl Into<String>,
        scene_id: impl Into<String>,
        name: impl Into<String>,
    ) -> String {
        let id = id.into();
        let (scene_id, name) = (scene_id.into(), name.into());
        // Made again under the name of one deleted in this batch, it takes that one's code, so a
        // note or a waiver that says L3 still means it.
        if !self.codes_by_id.contains_key(&id)
            && let Some(old) = self.rebuilt(&scene_id, &name).map(str::to_string)
            && let Some(code) = self.codes_by_id.remove(&old)
        {
            self.by_code
                .insert(code.to_ascii_lowercase(), (RefKind::Layer, id.clone()));
            self.reserved.insert(id.clone(), code.clone());
            self.codes_by_id.insert(id.clone(), code);
        }
        self.removed_mut(RefKind::Layer).remove(&id);
        self.new_layers.insert(id.clone());
        self.layers.insert(id.clone(), (scene_id, name));
        if !self.layer_order.contains(&id) {
            self.layer_order.push(id.clone());
        }
        self.reserve_code(RefKind::Layer, &id)
    }

    /// Declare a newly created animation in the current batch, returning its promised short code.
    pub fn declare_animation(
        &mut self,
        id: impl Into<String>,
        scene_id: impl Into<String>,
        layer_id: Option<String>,
        kind: impl Into<String>,
        name: impl Into<String>,
        effect: Option<String>,
    ) -> String {
        let id = id.into();
        self.removed_mut(RefKind::Animation).remove(&id);
        self.animations.insert(
            id.clone(),
            AnimInfo {
                id: id.clone(),
                scene_id: scene_id.into(),
                layer_id,
                kind: kind.into(),
                name: name.into(),
                effect,
                top_level: true,
            },
        );
        self.reserve_code(RefKind::Animation, &id)
    }

    /// Record a rename during a batch so subsequent ops can match the updated name.
    pub fn rename(&mut self, kind: RefKind, id: &str, new_name: impl Into<String>) {
        match kind {
            RefKind::Scene => {
                if let Some(entry) = self.scenes.get_mut(id) {
                    *entry = new_name.into();
                }
            }
            RefKind::Layer => {
                if let Some((_, name)) = self.layers.get_mut(id) {
                    *name = new_name.into();
                }
            }
            RefKind::Animation => {
                if let Some(info) = self.animations.get_mut(id) {
                    info.name = new_name.into();
                }
            }
            _ => {}
        }
    }

    /// Mark an entity as deleted in the current batch.
    pub fn mark_removed(&mut self, kind: RefKind, id: &str) {
        if kind == RefKind::Layer {
            let inside = self.layers_inside(id);
            self.gone_with.extend(inside);
        }
        self.removed_mut(kind).insert(id.to_string());
    }

    /// Return all newly reserved `{id -> code}` mappings from this batch.
    pub fn reserved_codes(&self) -> &BTreeMap<String, String> {
        &self.reserved
    }

    /// A layer's name, if the layer is known and not removed in this batch.
    pub fn layer_name(&self, id: &str) -> Option<&str> {
        self.layers
            .get(id)
            .filter(|_| !self.is_removed(RefKind::Layer, id))
            .map(|(_, name)| name.as_str())
    }

    /// The scenes still there, in order, with their names.
    pub fn scenes(&self) -> Vec<(&str, &str)> {
        self.scene_order
            .iter()
            .filter(|id| !self.is_removed(RefKind::Scene, id))
            .filter_map(|id| Some((id.as_str(), self.scenes.get(id)?.as_str())))
            .collect()
    }

    /// The layers whose name or ID a wildcard names (`named`), in order: those still there, the
    /// ones made earlier in this batch among them.
    pub fn layers_named(&self, named: impl Fn(&str) -> bool) -> Vec<String> {
        self.all_ids(RefKind::Layer)
            .into_iter()
            .filter(|id| !self.gone_with.contains(id))
            .filter(|id| named(id) || self.layer_name(id).is_some_and(&named))
            .collect()
    }

    /// Whether a layer that is still there has this exact name.
    pub fn layer_name_taken(&self, name: &str) -> bool {
        self.layers
            .iter()
            .any(|(id, (_, n))| n == name && !self.is_removed(RefKind::Layer, id))
    }

    /// Return the owning scene ID of a layer, if known.
    pub fn scene_of_layer(&self, layer_id: &str) -> Option<&str> {
        self.layers
            .get(layer_id)
            .map(|(sid, _)| sid.as_str())
            .or_else(|| self.part_prefix(layer_id).map(|(_, scene)| scene.as_str()))
    }

    // The move-of-this-batch prefix a layer id is a part of (<move id>-<part>).
    fn part_prefix(&self, raw: &str) -> Option<&(String, String)> {
        let lower = raw.to_ascii_lowercase();
        self.layer_prefixes.iter().find(|(prefix, _)| {
            let key = prefix.to_ascii_lowercase();
            lower.strip_prefix(&key).is_some_and(|part| {
                let mut chars = part.chars();
                chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
                    && part.len() <= 41
                    && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            })
        })
    }

    /// Return the owning `(scene_id, layer_id)` of an animation, if known.
    pub fn owner_of_animation(&self, anim_id: &str) -> Option<(&str, Option<&str>)> {
        self.animations
            .get(anim_id)
            .map(|info| (info.scene_id.as_str(), info.layer_id.as_deref()))
    }

    /// Return whether a given ID currently exists (and has not been deleted in this batch).
    pub fn exists(&self, kind: RefKind, id: &str) -> bool {
        if self.is_removed(kind, id) {
            return false;
        }
        match kind {
            RefKind::Scene => self.scenes.contains_key(id),
            RefKind::Layer => self.layers.contains_key(id),
            RefKind::Animation => self.animations.contains_key(id),
            RefKind::Asset => self.assets.contains_key(id),
            RefKind::Note => self.notes.contains_key(id),
            RefKind::Track => self.tracks.contains_key(id),
        }
    }

    /// Resolve a user/agent reference string into the canonical entity ID of `kind`.
    pub fn resolve(&self, raw: &str, kind: RefKind) -> Result<String, RefError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(self.missing_error(raw, kind));
        }

        // 0. The op's own scene comes first: its ids and names, before those of other scenes.
        if let Some(scene) = &self.scope
            && let Some(found) = self.resolve_in(scene, trimmed, kind)
        {
            return found;
        }

        // 1. Exact ID match.
        if self.exists(kind, trimmed) {
            return Ok(trimmed.to_string());
        }

        // 2. Short-code match (case-insensitive, e.g., s1, L2, A3, N1, T1).
        let lower = trimmed.to_ascii_lowercase();
        if let Some((code_kind, id)) = self.by_code.get(&lower)
            && *code_kind == kind
            && self.exists(kind, id)
        {
            return Ok(id.clone());
        }

        // 3. For animations, support `layerRef.kind` / `layerRef.effect` / `layerRef.name`.
        if kind == RefKind::Animation
            && let Some(dot) = trimmed.rfind('.')
            && dot > 0
            && dot + 1 < trimmed.len()
        {
            let layer_ref = &trimmed[..dot];
            let job = trimmed[dot + 1..].to_ascii_lowercase();
            if let Ok(layer_id) = self.resolve(layer_ref, RefKind::Layer)
                && let Some(found) = self.own_animation(&layer_id, &job, trimmed)
            {
                return found;
            }
        }

        // 4. Case-insensitive ID match.
        let id_ci = self
            .all_ids(kind)
            .into_iter()
            .find(|id| id.eq_ignore_ascii_case(trimmed));
        if let Some(id) = id_ci {
            return Ok(id);
        }

        // 5. Case-insensitive human name/label match.
        if let Some(found) = self.one_named(self.match_by_name(kind, &lower), kind, trimmed) {
            return found;
        }

        // 6. A layer a move of this edit makes (<move id>-<part>): its parts are known only
        // when the move runs, so any part name is taken and checked then.
        if kind == RefKind::Layer
            && let Some((prefix, _)) = self.part_prefix(trimmed)
        {
            return Ok(format!("{prefix}{}", &lower[prefix.len()..]));
        }

        Err(self.missing_error(trimmed, kind))
    }

    // What one scene has by this id or name: `None` when it has nothing, so the search goes on.
    fn resolve_in(
        &self,
        scene: &str,
        trimmed: &str,
        kind: RefKind,
    ) -> Option<Result<String, RefError>> {
        if trimmed.is_empty() || kind == RefKind::Scene {
            return None;
        }
        let here = |id: &str| match kind {
            RefKind::Layer => self.layers.get(id).is_some_and(|(s, _)| s == scene),
            RefKind::Animation => self.animations.get(id).is_some_and(|a| a.scene_id == scene),
            RefKind::Track => self.tracks.get(id).is_some_and(|(s, _)| s == scene),
            _ => false,
        };
        if self.exists(kind, trimmed) && here(trimmed) {
            return Some(Ok(trimmed.to_string()));
        }
        let lower = trimmed.to_ascii_lowercase();
        // A short code means one thing in the whole project.
        if (self.by_code.get(&lower)).is_some_and(|(k, id)| *k == kind && self.exists(kind, id)) {
            return None;
        }
        if kind == RefKind::Animation
            && let Some((layer, job)) = lower.rsplit_once('.')
            && let Some(Ok(layer)) = self.resolve_in(scene, layer, RefKind::Layer)
            && let Some(found) = self.own_animation(&layer, job, trimmed)
        {
            return Some(found);
        }
        let mut named = self.match_by_name(kind, &lower);
        named.retain(|id| here(id));
        self.one_named(named, kind, trimmed)
    }

    // The one these ids of one name mean. A name this edit has just given means the new layer,
    // not an older one that shares it.
    fn one_named(
        &self,
        named: Vec<String>,
        kind: RefKind,
        trimmed: &str,
    ) -> Option<Result<String, RefError>> {
        if named.len() < 2 {
            return named.into_iter().next().map(Ok);
        }
        let mut made = named.iter().filter(|id| self.new_layers.contains(*id));
        if let (Some(id), None) = (made.next(), made.next()) {
            return Some(Ok(id.clone()));
        }
        let codes: Vec<String> = named.iter().map(|id| self.display_id(id)).collect();
        Some(Err(RefError {
            message: format!(
                "{} name \"{trimmed}\" matches {} items ({}). Use a short code or ID.",
                kind.label(),
                named.len(),
                codes.join(", ")
            ),
            reference: trimmed.to_string(),
            kind,
            suggestions: codes,
            ambiguous: true,
        }))
    }

    /// Whether this animation (an id or a code) is an effect or a program.
    pub fn is_effect(&self, animation: &str) -> bool {
        self.resolve(animation, RefKind::Animation)
            .ok()
            .and_then(|id| self.animations.get(&id))
            .is_some_and(|info| info.effect.is_some())
    }

    /// An animation named by an op that also names its layer: the name, kind or effect is looked
    /// for on that layer first, so "program" there is that layer's program.
    pub fn resolve_animation(&self, raw: &str, layer_id: Option<&str>) -> Result<String, RefError> {
        let trimmed = raw.trim();
        let job = trimmed.to_ascii_lowercase();
        match layer_id.and_then(|layer| self.own_animation(layer, &job, trimmed)) {
            Some(found) => found,
            None => self.resolve(raw, RefKind::Animation),
        }
    }

    // The layer's one animation of this name, kind or effect.  when it has none.
    fn own_animation(
        &self,
        layer_id: &str,
        job: &str,
        shown: &str,
    ) -> Option<Result<String, RefError>> {
        let own: Vec<&AnimInfo> = self
            .animations
            .values()
            .filter(|a| {
                a.layer_id.as_deref() == Some(layer_id)
                    && a.top_level
                    && !self.is_removed(RefKind::Animation, &a.id)
            })
            .collect();
        let by_kind_or_name: Vec<&AnimInfo> = own
            .iter()
            .copied()
            .filter(|a| a.kind == job || a.name.to_ascii_lowercase() == job)
            .collect();
        let matches = if !by_kind_or_name.is_empty() {
            by_kind_or_name
        } else {
            own.into_iter()
                .filter(|a| {
                    a.effect
                        .as_deref()
                        .is_some_and(|e| e.to_ascii_lowercase() == job)
                })
                .collect()
        };
        match matches.as_slice() {
            [] => None,
            [one] => Some(Ok(one.id.clone())),
            many => {
                let mut codes: Vec<String> = many.iter().map(|a| self.display_id(&a.id)).collect();
                codes.sort();
                Some(Err(RefError {
                    message: format!(
                        "\"{shown}\" matches {} animations ({}). Use its short code instead.",
                        many.len(),
                        codes.join(", ")
                    ),
                    reference: shown.to_string(),
                    kind: RefKind::Animation,
                    suggestions: codes,
                    ambiguous: true,
                }))
            }
        }
    }

    /// Whether an animation of this scene that is still there has this name.
    pub fn animation_name_taken(&self, scene_id: &str, name: &str) -> bool {
        self.animations.values().any(|a| {
            a.scene_id == scene_id
                && a.name.eq_ignore_ascii_case(name)
                && !self.is_removed(RefKind::Animation, &a.id)
        })
    }

    fn removed_mut(&mut self, kind: RefKind) -> &mut HashSet<String> {
        self.removed.entry(kind).or_default()
    }

    fn is_removed(&self, kind: RefKind, id: &str) -> bool {
        self.removed.get(&kind).is_some_and(|set| set.contains(id))
    }

    fn reserve_code(&mut self, kind: RefKind, id: &str) -> String {
        if let Some(existing) = self.codes_by_id.get(id) {
            return existing.clone();
        }
        let prefix = kind.prefix();
        let counter = self.next_counters.entry(prefix.to_string()).or_insert(1);
        let code = format!("{prefix}{counter}");
        *counter += 1;
        self.reserved.insert(id.to_string(), code.clone());
        self.codes_by_id.insert(id.to_string(), code.clone());
        self.by_code
            .insert(code.to_ascii_lowercase(), (kind, id.to_string()));
        code
    }

    pub(crate) fn display_id(&self, id: &str) -> String {
        if is_uuid_like(id)
            && let Some(code) = self.codes_by_id.get(id)
        {
            return code.clone();
        }
        id.to_string()
    }

    fn all_ids(&self, kind: RefKind) -> Vec<String> {
        let ids: Vec<String> = match kind {
            RefKind::Scene => self.scene_order.clone(),
            RefKind::Layer => self.layer_order.clone(),
            RefKind::Animation => self.animations.keys().cloned().collect(),
            RefKind::Asset => self.assets.keys().cloned().collect(),
            RefKind::Note => self.notes.keys().cloned().collect(),
            RefKind::Track => self.tracks.keys().cloned().collect(),
        };
        ids.into_iter()
            .filter(|id| !self.is_removed(kind, id))
            .collect()
    }

    fn match_by_name(&self, kind: RefKind, lower: &str) -> Vec<String> {
        let mut out = Vec::new();
        match kind {
            RefKind::Scene => {
                for id in &self.scene_order {
                    if !self.is_removed(kind, id)
                        && self
                            .scenes
                            .get(id)
                            .is_some_and(|n| n.to_ascii_lowercase() == lower)
                    {
                        out.push(id.clone());
                    }
                }
            }
            RefKind::Layer => {
                for id in &self.layer_order {
                    if !self.is_removed(kind, id)
                        && self
                            .layers
                            .get(id)
                            .is_some_and(|(_, n)| n.to_ascii_lowercase() == lower)
                    {
                        out.push(id.clone());
                    }
                }
            }
            RefKind::Animation => {
                for info in self.animations.values() {
                    if !self.is_removed(kind, &info.id) && info.name.to_ascii_lowercase() == lower {
                        out.push(info.id.clone());
                    }
                }
            }
            RefKind::Asset => {
                for (id, label) in &self.assets {
                    if !self.is_removed(kind, id) && label.to_ascii_lowercase() == lower {
                        out.push(id.clone());
                    }
                }
            }
            RefKind::Note => {
                for (id, text) in &self.notes {
                    if !self.is_removed(kind, id) && text.to_ascii_lowercase() == lower {
                        out.push(id.clone());
                    }
                }
            }
            RefKind::Track => {
                for (id, (_, name)) in &self.tracks {
                    if !self.is_removed(kind, id) && name.to_ascii_lowercase() == lower {
                        out.push(id.clone());
                    }
                }
            }
        }
        out
    }

    /// What an item can be called: its own name first, then its id when somebody chose it.
    fn names_of(&self, kind: RefKind, id: &str) -> Vec<String> {
        let name = match kind {
            RefKind::Scene => self.scenes.get(id),
            RefKind::Layer => self.layers.get(id).map(|(_, name)| name),
            RefKind::Animation => self.animations.get(id).map(|info| &info.name),
            RefKind::Asset => self.assets.get(id),
            RefKind::Track => self.tracks.get(id).map(|(_, name)| name),
            RefKind::Note => None,
        };
        let mut names: Vec<String> = name
            .filter(|n| !n.is_empty())
            .cloned()
            .into_iter()
            .collect();
        if !is_uuid_like(id) && !is_generated(id) && !names.iter().any(|n| n == id) {
            names.push(id.to_string());
        }
        names
    }

    fn missing_error(&self, reference: &str, kind: RefKind) -> RefError {
        const SHOWN: usize = 6;
        let fits = |id: &String| kind != RefKind::Layer || self.works_on.fits(self.kind_of(id));
        let ids: Vec<String> = self.all_ids(kind).into_iter().filter(fits).collect();
        let mut near: Vec<(usize, String)> = Vec::new();
        for id in &ids {
            let names = self.names_of(kind, id);
            let like = |name: &String| Some((likeness(reference, name)?, name.clone()));
            if let Some((far, name)) = names.iter().filter_map(like).min() {
                // Two items of one name are told apart by their codes.
                let shared = self.match_by_name(kind, &name.to_ascii_lowercase()).len() > 1;
                near.push((far, if shared { self.display_id(id) } else { name }));
            }
        }
        near.sort();
        near.dedup();
        let suggestions: Vec<String> = near.into_iter().take(3).map(|(_, name)| name).collect();
        let hint = if !suggestions.is_empty() {
            format!(" Did you mean {}?", suggestions.join(", "))
        } else if matches!(kind, RefKind::Layer | RefKind::Scene) && !ids.is_empty() {
            // Nothing is like it, so a guess would point at the wrong one: say what is there.
            let shown: Vec<String> = ids
                .iter()
                .take(SHOWN)
                .map(|id| {
                    let code = self.codes_by_id.get(id).cloned().unwrap_or_default();
                    match self.names_of(kind, id).into_iter().next() {
                        Some(name) if code.is_empty() || name == code => name,
                        Some(name) => format!("{name} ({code})"),
                        None => self.display_id(id),
                    }
                })
                .collect();
            let more = match ids.len().saturating_sub(SHOWN) {
                0 => String::new(),
                more => format!(" and {more} more"),
            };
            let which = match (kind, self.works_on) {
                (RefKind::Layer, WorksOn::Any) => "The layers are",
                (RefKind::Layer, _) => "Layers this can use:",
                _ => "The scenes are",
            };
            format!(" {which} {}{more}.", shown.join(", "))
        } else {
            String::new()
        };
        RefError {
            message: format!("Unknown {} \"{reference}\".{hint}", kind.label()),
            reference: reference.to_string(),
            kind,
            suggestions,
            ambiguous: false,
        }
    }
}

#[cfg(test)]
mod call_tests;
