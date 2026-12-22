//! A reference's skeleton and borrow_rhythm's lend: the measured stretch
//! shot by shot, read only from the saved reference record (its cut times and length), then lent
//! onto a project's time as sections and length distributions. Timing and section shape only:
//! never fonts, colors or shot content.
//!
//! Sections: holds (a shot at least max(1 s, 2.5 x the median)), fast runs (4 or more shots in a
//! row under the median) and steady stretches between them. The records this app makes keep cut
//! times and length only, so the original's camera and song-change fields are left out; the text
//! facts come from the record's text fingerprint, for look versus's skeleton gap.

use std::iter::once;

const FAST_RUN: usize = 4;
const HOLD_TIMES_MEDIAN: f64 = 2.5;
const HOLD_MIN: f64 = 1.0;
const LEND_DRAWS: usize = 8;
/// A cut a program draws this close to the edge of a shot, in seconds, is that edge.
const CUT_APART: f64 = 0.25;
/// The shortest lent shot, in frames.
const LEND_MIN_FRAMES: f64 = 6.0;
/// A run of this many shot lengths in order is a copy (`reference_closeness` COPY_RUN).
pub(crate) const COPY_RUN: usize = 6;
const CHANCE: f64 = 0.01;

/// Rounds `value` to `places` decimal places with halves rounded toward +infinity.
pub(crate) fn round_to(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale + 0.5).floor() / scale
}

fn round3(value: f64) -> f64 {
    round_to(value, 3)
}

fn plural(count: usize, word: &str) -> String {
    format!("{count} {word}{}", if count == 1 { "" } else { "s" })
}

/// The middle value of a list (the higher of the two middle ones), 0 when empty.
fn median_of(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted.get(sorted.len() / 2).copied().unwrap_or(0.0)
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Shot {
    pub start: f64,
    pub len: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Hold,
    Steady,
    Fast,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Section {
    pub kind: Kind,
    pub from: f64,
    pub to: f64,
    pub shots: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Skeleton {
    pub title: Option<String>,
    pub seconds: f64,
    pub median: f64,
    pub hold_min: f64,
    pub shots: Vec<Shot>,
    pub sections: Vec<Section>,
}

/// The indexes of the cuts kept for lending: a cut under 6 frames after the one kept before it
/// is dropped (`lentCuts`; 24 fps when the record has none).
pub(crate) fn lent_cuts(cuts: &[f64], fps: Option<f64>) -> Vec<usize> {
    let fps = fps.filter(|f| *f > 0.0).unwrap_or(24.0);
    let shortest = LEND_MIN_FRAMES / fps - 1e-6;
    let mut last = 0.0;
    let mut kept = Vec::new();
    for (index, time) in cuts.iter().enumerate() {
        if time - last >= shortest {
            last = *time;
            kept.push(index);
        }
    }
    kept
}

/// The skeleton of a measured reference (`referenceSkeleton`), or `None` without a length.
pub(crate) fn reference_skeleton(
    title: Option<&str>,
    seconds: f64,
    cuts: &[f64],
    fps: Option<f64>,
) -> Option<Skeleton> {
    if seconds.is_nan() || seconds <= 0.0 {
        return None;
    }
    let starts: Vec<f64> = once(0.0)
        .chain(lent_cuts(cuts, fps).into_iter().map(|index| cuts[index]))
        .collect();
    let shots: Vec<Shot> = starts
        .iter()
        .enumerate()
        .map(|(index, start)| {
            let end = starts.get(index + 1).copied().unwrap_or(seconds);
            Shot {
                start: round3(*start),
                len: round3(end - start),
            }
        })
        .collect();
    let lens: Vec<f64> = shots.iter().map(|shot| shot.len).collect();
    let median = median_of(&lens);
    let hold_min = HOLD_MIN.max(HOLD_TIMES_MEDIAN * median);
    let mut kinds: Vec<Kind> = lens
        .iter()
        .map(|len| {
            if *len >= hold_min {
                Kind::Hold
            } else {
                Kind::Steady
            }
        })
        .collect();
    let mut index = 0;
    while index < shots.len() {
        let mut end = index;
        while end < shots.len() && kinds[end] != Kind::Hold && shots[end].len < median {
            end += 1;
        }
        if end - index >= FAST_RUN {
            for kind in &mut kinds[index..end] {
                *kind = Kind::Fast;
            }
        }
        index = end.max(index + 1);
    }
    let mut sections: Vec<Section> = Vec::new();
    for (index, shot) in shots.iter().enumerate() {
        let to = round3(shot.start + shot.len);
        match sections.last_mut() {
            Some(last) if last.kind == kinds[index] => {
                last.shots.push(index);
                last.to = to;
            }
            _ => sections.push(Section {
                kind: kinds[index],
                from: shot.start,
                to,
                shots: vec![index],
            }),
        }
    }
    Some(Skeleton {
        title: title.map(str::to_string),
        seconds: round3(seconds),
        median: round3(median),
        hold_min: round3(hold_min),
        shots,
        sections,
    })
}

/// A seed from a project id (`seedOf`): the same project, the same order; another, another one.
pub(crate) fn seed_of(text: &str) -> u64 {
    let mut hash: u32 = 2_166_136_261;
    for ch in text.chars() {
        let mut units = [0u16; 2];
        let code = u32::from(ch.encode_utf16(&mut units)[0]);
        hash = (hash ^ code).wrapping_mul(16_777_619);
    }
    u64::from(hash % 9000 + 1000)
}

/// The original's seeded random numbers (Park and Miller), so one seed draws the same order.
struct Seeded(u64);

impl Seeded {
    fn new(seed: u64) -> Self {
        Self(seed % 2_147_483_646 + 1)
    }

    fn next(&mut self) -> f64 {
        self.0 = self.0 * 48_271 % 2_147_483_647;
        self.0 as f64 / 2_147_483_647.0
    }
}

/// Where and how a skeleton is lent (`lendSkeleton`'s options).
pub(crate) struct LendOptions<'a> {
    /// The scene's length: marks at or past it are left out (0: none are).
    pub length: f64,
    pub at: f64,
    /// The seconds the measured stretch is scaled to, or `None` to keep its own.
    pub fit: Option<f64>,
    pub seed: u64,
    /// order:"exact": the reference's own order.
    pub exact: bool,
    pub beats: &'a [f64],
    pub seams: &'a [f64],
    pub fps: f64,
}

/// What a lend made: the mark times and the receipt's numbers.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Lent {
    pub cues: Vec<f64>,
    pub sections: usize,
    pub lengths: usize,
    pub shots: usize,
    pub seed: u64,
    pub scale: f64,
    pub len_scale: f64,
    pub snapped: usize,
    pub merged: usize,
    pub dropped: usize,
    pub exact: bool,
}

struct Placed {
    times: Vec<f64>,
    snapped: usize,
    merged: usize,
}

struct Lender<'a> {
    skeleton: &'a Skeleton,
    options: &'a LendOptions<'a>,
    scale: f64,
    len_scale: f64,
    span: f64,
    shortest: f64,
    ref_cuts: Vec<f64>,
}

impl Lender<'_> {
    fn shuffle(bag: &mut [f64], random: &mut Seeded) {
        for last in (1..bag.len()).rev() {
            let pick = (random.next() * (last + 1) as f64).floor() as usize;
            bag.swap(last, pick);
        }
    }

    /// Each section's lengths in a new order (drawn again when they run out) until it is full;
    /// the last shot takes what is left, so every section edge is a cut.
    fn draw(&self, random: &mut Seeded) -> Vec<f64> {
        let (scale, exact) = (self.scale, self.options.exact);
        let mut all = Vec::new();
        for section in &self.skeleton.sections {
            let target = (section.to - section.from) * scale;
            let pool: Vec<f64> = section
                .shots
                .iter()
                .map(|index| self.skeleton.shots[*index].len * self.len_scale)
                .collect();
            if exact && self.len_scale == scale {
                all.extend(pool);
                continue;
            }
            if section.kind == Kind::Hold && section.shots.len() == 1 {
                all.push(target);
                continue;
            }
            let (mut out, mut used, mut bag) = (Vec::new(), 0.0, Vec::<f64>::new());
            // A shot of no length would never fill the section: the cap ends such a draw.
            let mut guard = 0usize;
            while target - used > self.shortest && guard < 100_000 {
                guard += 1;
                if bag.is_empty() {
                    bag = if exact {
                        pool.iter().rev().copied().collect()
                    } else {
                        let mut fresh = pool.clone();
                        Self::shuffle(&mut fresh, random);
                        fresh
                    };
                }
                // A shot fits when it fills the section or leaves at least the shortest after it.
                let Some(pick) = bag.iter().rposition(|len| {
                    (target - used - len).abs() < 1e-6
                        || used + len <= target - self.shortest + 1e-6
                }) else {
                    break;
                };
                let len = bag.remove(pick);
                out.push(len);
                used += len;
            }
            match out.last_mut() {
                Some(last) => *last += target - used,
                None => out.push(target),
            }
            all.extend(out);
        }
        all
    }

    /// The cut times of `lengths` from `at`, snapped to beats and seams, with no shot under the
    /// shortest one.
    fn place(&self, lengths: &[f64]) -> Placed {
        let (at, span, shortest) = (self.options.at, self.span, self.shortest);
        let mut times = Vec::new();
        let mut time = at;
        for len in &lengths[..lengths.len().saturating_sub(1)] {
            time += len;
            times.push(time);
        }
        let mut snapped = 0;
        if !self.options.beats.is_empty() {
            for index in 0..times.len() {
                let now = times[index];
                let before = if index > 0 { times[index - 1] } else { at };
                let after = times.get(index + 1).copied().unwrap_or(at + span);
                let reach = (now - before).min(after - now) / 2.0;
                let beat = self
                    .options
                    .beats
                    .iter()
                    .fold(f64::INFINITY, |best, value| {
                        if (value - now).abs() < (best - now).abs() {
                            *value
                        } else {
                            best
                        }
                    });
                if (beat - now).abs() <= reach
                    && beat - before >= shortest
                    && after - beat >= shortest
                    && (beat - now).abs() > 1e-4
                {
                    times[index] = beat;
                    snapped += 1;
                }
            }
        }
        let inner: Vec<f64> = self
            .options
            .seams
            .iter()
            .copied()
            .filter(|seam| *seam > at + shortest && *seam < at + span - shortest)
            .collect();
        for seam in inner.iter().copied() {
            let mut nearest: Option<usize> = None;
            for (index, value) in times.iter().enumerate() {
                if nearest.is_none_or(|best| (value - seam).abs() < (times[best] - seam).abs()) {
                    nearest = Some(index);
                }
            }
            let fits = nearest.filter(|index| {
                let before = if *index > 0 { times[index - 1] } else { at };
                let after = times.get(index + 1).copied().unwrap_or(at + span);
                seam - before >= shortest && after - seam >= shortest
            });
            match fits {
                Some(index) => times[index] = seam,
                None => times.push(seam),
            }
        }
        // No lent shot under the shortest one: a section scaled under it, or a seam pushed in
        // beside a cut, merges into its neighbor; a seam keeps its cut over a plain one.
        let is_seam = |time: f64| inner.iter().any(|seam| (seam - time).abs() < 1e-3);
        let mut sorted: Vec<f64> = Vec::new();
        for value in times.iter().map(|value| round3(*value)) {
            if !sorted.contains(&value) {
                sorted.push(value);
            }
        }
        sorted.sort_by(f64::total_cmp);
        let mut kept: Vec<f64> = Vec::new();
        for time in sorted.iter().copied() {
            let before = kept.last().copied().unwrap_or(at);
            if time - before >= shortest - 1e-6 {
                kept.push(time);
                continue;
            }
            let earlier = if kept.len() >= 2 {
                kept[kept.len() - 2]
            } else {
                at
            };
            if is_seam(time)
                && !kept.is_empty()
                && !is_seam(before)
                && time - earlier >= shortest - 1e-6
                && let Some(last) = kept.last_mut()
            {
                *last = time;
            }
        }
        // The last cut (never a seam: those sit a shortest shot inside the span) leaves a shortest shot.
        while kept
            .last()
            .is_some_and(|last| at + span - last < shortest - 1e-6)
        {
            kept.pop();
        }
        Placed {
            merged: sorted.len() - kept.len(),
            times: kept,
            snapped,
        }
    }

    /// A run of the reference's shot lengths in order the draw copied, at 24, 30 or 60 fps.
    fn copies(&self, times: &[f64]) -> Option<Run> {
        if self.options.exact || self.ref_cuts.len() <= COPY_RUN {
            return None;
        }
        let at = self.options.at;
        let scene: Vec<f64> = once(at)
            .chain(times.iter().copied())
            .chain(once(at + self.span))
            .collect();
        let refs: Vec<f64> = once(0.0)
            .chain(self.ref_cuts.iter().copied())
            .chain(once(self.skeleton.seconds))
            .collect();
        [24.0, 30.0, 60.0]
            .iter()
            .find_map(|rate| copied_run(&scene, &refs, 1.0 / rate + 0.01, COPY_RUN))
    }
}

/// Lends a skeleton onto a project's time (`lendSkeleton`): each section's shot lengths, scaled,
/// in a new order drawn by the seed (order "exact" keeps the reference's order); cut times from
/// `at`; with beats each cut moves to the nearest beat within half the shorter shot beside it;
/// seams (song section edges) are cuts. A draw that copies COPY_RUN of the reference's shot
/// lengths in a row is drawn again, then broken by swapping two shots.
pub(crate) fn lend_skeleton(skeleton: &Skeleton, options: &LendOptions<'_>) -> Lent {
    let scale = match options.fit {
        Some(fit) if fit > 0.0 => fit / skeleton.seconds,
        _ => 1.0,
    };
    // Sections scale with the project; shot lengths only between 0.5x and 2x, so a long reference
    // lent to a short video keeps its pace and lends fewer shots per section.
    let len_scale = scale.clamp(0.5, 2.0);
    let lender = Lender {
        skeleton,
        options,
        scale,
        len_scale,
        span: skeleton.seconds * scale,
        shortest: LEND_MIN_FRAMES / options.fps,
        ref_cuts: skeleton
            .shots
            .iter()
            .skip(1)
            .map(|shot| shot.start)
            .collect(),
    };
    let mut random = Seeded::new(options.seed);
    let mut lengths = lender.draw(&mut random);
    let mut placed = lender.place(&lengths);
    let mut tries = 1;
    while tries < LEND_DRAWS && lender.copies(&placed.times).is_some() {
        lengths = lender.draw(&mut random);
        placed = lender.place(&lengths);
        tries += 1;
    }
    // Still a copied run (sections of one or two shots cannot be reordered): swap two unequal shots.
    let mut tries = 0usize;
    let mut run = lender.copies(&placed.times);
    while let Some(found) = run.filter(|_| tries < 20) {
        let start = placed
            .times
            .iter()
            .position(|time| (time - found.at).abs() < 1e-3)
            .unwrap_or(0);
        let Some(k) = lengths
            .len()
            .checked_sub(2)
            .map(|most| most.min(start + 2 + tries % 3))
        else {
            break;
        };
        let Some(swap) = (k + 1..lengths.len()).find(|i| (lengths[*i] - lengths[k]).abs() > 0.05)
        else {
            break;
        };
        lengths.swap(k, swap);
        placed = lender.place(&lengths);
        tries += 1;
        run = lender.copies(&placed.times);
    }
    let (at, length) = (options.at, options.length);
    let cues: Vec<f64> = placed
        .times
        .iter()
        .copied()
        .filter(|time| *time > at && (length.is_nan() || length <= 0.0 || *time < length))
        .collect();
    Lent {
        sections: skeleton.sections.len(),
        lengths: skeleton.shots.len(),
        shots: cues.len() + 1,
        seed: options.seed,
        scale: round3(scale),
        len_scale: round3(len_scale),
        snapped: placed.snapped,
        merged: placed.merged,
        dropped: placed.times.len() - cues.len(),
        exact: options.exact,
        cues,
    }
}

/// The receipt's line (`lendNote`): "borrow_rhythm from <ref> '<title>': 6 sections, ...".
pub(crate) fn lend_note(
    skeleton: &Skeleton,
    lent: &Lent,
    ref_id: &str,
    beats_from: Option<&str>,
    seed_from: Option<&str>,
) -> String {
    let title = match skeleton.title.as_deref().filter(|t| !t.is_empty()) {
        Some(title) => format!("'{}'", title.chars().take(48).collect::<String>()),
        None => ref_id.to_string(),
    };
    let seed_words = if lent.exact {
        "its own order (order:\"exact\")".to_string()
    } else {
        let from = seed_from.map(|s| format!(" ({s})")).unwrap_or_default();
        format!("seed {}{from}", lent.seed)
    };
    let snap = match beats_from {
        Some(from) => format!(", {} cuts snapped to {from}", lent.snapped),
        None => ", not snapped (no beat cues or rhythm in the project)".to_string(),
    };
    let scaled = if lent.len_scale == lent.scale {
        format!("scaled {}x", lent.scale)
    } else {
        format!(
            "sections scaled {}x, shot lengths {}x (0.5x to 2x)",
            lent.scale, lent.len_scale
        )
    };
    let merged = match lent.merged {
        0 => String::new(),
        1 => ", 1 cut under 6 frames from the one before merged".to_string(),
        n => format!(", {n} cuts under 6 frames from the one before merged"),
    };
    let dropped = match lent.dropped {
        0 => String::new(),
        n => format!(" ({n} past the scene left out)"),
    };
    let count = lent.cues.len();
    format!(
        "borrow_rhythm from {ref_id} {title}: {}, {} shots from its {} shot lengths, {seed_words}, {scaled}{snap}{merged}: {count} marks rhythm-1 to rhythm-{count}{dropped}",
        plural(lent.sections, "section"),
        lent.shots,
        lent.lengths
    )
}

/// A run of a scene's shot lengths copied from a reference's (`copiedRun`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Run {
    pub run: usize,
    pub at: f64,
    pub scale: f64,
}

/// The longest run of at least `min` of the scene's shot lengths that follows the reference's in
/// order at one scale (0.5 to 2), each within `tolerance` seconds, that chance cannot explain.
/// `at`: the scene time the run starts.
pub(crate) fn copied_run(
    scene_cuts: &[f64],
    ref_cuts: &[f64],
    tolerance: f64,
    min: usize,
) -> Option<Run> {
    let scene: Vec<f64> = scene_cuts.windows(2).map(|w| w[1] - w[0]).collect();
    let refs: Vec<f64> = ref_cuts.windows(2).map(|w| w[1] - w[0]).collect();
    let share = |length: f64| {
        scene
            .iter()
            .filter(|value| (*value - length).abs() <= tolerance)
            .count() as f64
            / scene.len() as f64
    };
    let mut best: Option<Run> = None;
    for i in 0..scene.len() {
        for j in 0..refs.len() {
            let scale = scene[i] / refs[j];
            if !(0.5..=2.0).contains(&scale) {
                continue;
            }
            let mut run = 0;
            while i + run < scene.len()
                && j + run < refs.len()
                && (scene[i + run] - refs[j + run] * scale).abs() <= tolerance
            {
                run += 1;
            }
            if run < min || best.as_ref().is_some_and(|b| run <= b.run) {
                continue;
            }
            let mut chance = (scene.len() * refs.len()) as f64;
            for k in 1..run {
                chance *= share(refs[j + k] * scale);
            }
            if chance < CHANCE {
                best = Some(Run {
                    run,
                    at: scene_cuts[i],
                    scale: round_to(scale, 2),
                });
            }
        }
    }
    best
}

/// One shot of our edit for the skeleton gap: its length and whether lettering is on screen.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct EditShot {
    pub len: f64,
    pub text: bool,
}

/// A reference's lettering for the skeleton gap (`referenceSkeleton`'s text): how many of its
/// shots have a text reveal, and the share of its frames with text when measured.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SkeletonText {
    pub shots: usize,
    pub share: Option<f64>,
}

/// The shots of a reference with a text reveal (`referenceSkeleton`: a reveal time of the text
/// fingerprint's examples inside the shot), and the fingerprint's text share.
pub(crate) fn skeleton_text(
    skeleton: &Skeleton,
    reveals: &[f64],
    share: Option<f64>,
) -> SkeletonText {
    let shots = skeleton
        .shots
        .iter()
        .filter(|shot| {
            reveals
                .iter()
                .any(|at| *at >= shot.start - 1e-6 && *at < shot.start + shot.len)
        })
        .count();
    SkeletonText {
        shots,
        share: share.filter(|s| s.is_finite()),
    }
}

/// The spans between `from` and `to`, cut at the drawn cuts inside.
pub(crate) fn cut_at(from: f64, to: f64, drawn_cuts: &[f64]) -> Vec<(f64, f64)> {
    let inside =
        (drawn_cuts.iter().copied()).filter(|cut| cut - from >= CUT_APART && to - cut >= CUT_APART);
    let starts: Vec<f64> = once(from).chain(inside).collect();
    let ends = starts.iter().skip(1).copied().chain(once(to));
    starts.iter().copied().zip(ends).collect()
}

fn fills_frame(layer: &kino_schema::Layer, scene: &kino_schema::Scene) -> bool {
    use kino_schema::LayerType;
    matches!(layer.layer_type, LayerType::Video | LayerType::Image)
        && layer.visible
        && layer.width >= scene.width * 0.95
        && layer.height >= scene.height * 0.95
}

/// Our edit's shots (`editShots`): the board's shots when there is a board, else the spans
/// between the starts and ends of the first scene's shown videos and images, cut again where its
/// programs draw another picture (`drawn_cuts`); each says whether lettering is shown at its middle:
/// a text layer, or a program that prints one.
pub(crate) fn edit_shots(doc: &kino_schema::Document, drawn_cuts: &[f64]) -> Vec<EditShot> {
    use kino_schema::LayerType;
    let Some(scene) = doc.scenes.iter().find(|s| !s.is_component) else {
        return Vec::new();
    };
    let duration = if scene.duration.is_finite() {
        scene.duration
    } else {
        0.0
    };
    let spans: Vec<(f64, f64)> = match doc.board.as_ref().filter(|b| !b.shots.is_empty()) {
        Some(board) => board
            .shots
            .iter()
            .filter(|shot| shot.dur > 0.0)
            .flat_map(|shot| {
                // A shot of kino's own can hold many pictures: a new one starts where a video or a
                // picture that fills the frame starts.
                let own = shot.media == "none";
                let mut starts: Vec<f64> = (scene.layers.iter())
                    .filter(|layer| own && fills_frame(layer, scene))
                    .filter_map(|layer| kino_anim::shown_range(layer, duration))
                    .map(|(start, _)| round3(start))
                    .collect();
                starts.sort_by(f64::total_cmp);
                starts.dedup_by(|next, kept| *next - *kept < CUT_APART);
                cut_at(shot.cue, shot.cue + shot.dur, &starts)
            })
            .collect(),
        None => {
            let mut edges = vec![0.0, duration];
            for layer in &scene.layers {
                if !matches!(layer.layer_type, LayerType::Video | LayerType::Image)
                    || !kino_audio_plan::shown_with_groups(&scene.layers, layer)
                {
                    continue;
                }
                if let Some(range) = kino_anim::media_playback_range(layer, duration) {
                    edges.push(round3(range.start));
                    edges.push(round3(range.end));
                }
            }
            edges.retain(|t| *t >= 0.0 && *t <= duration);
            edges.sort_by(f64::total_cmp);
            edges.dedup();
            edges
                .windows(2)
                .map(|pair| (pair[0], pair[1]))
                .filter(|(from, to)| to - from > 0.02)
                .collect()
        }
    };
    let spans = (spans.into_iter()).flat_map(|(from, to)| cut_at(from, to, drawn_cuts));
    let shown_at = |layer: &kino_schema::Layer, time: f64| {
        let mut item = Some(layer);
        while let Some(one) = item {
            let hidden = kino_anim::hidden_ranges(&one.animations, duration)
                .iter()
                .any(|(start, end)| time >= *start && time < *end);
            if !one.visible || hidden {
                return false;
            }
            item = one
                .parent_id
                .as_deref()
                .and_then(|id| scene.layers.iter().find(|l| l.id == id));
        }
        true
    };
    let printed = kino_quality::printed_texts(scene);
    let texts: Vec<&kino_schema::Layer> = scene
        .layers
        .iter()
        .filter(|l| {
            (l.layer_type == LayerType::Text && !l.text.trim().is_empty())
                || printed.iter().any(|(program, _)| *program == l.id)
        })
        .collect();
    spans
        .map(|(from, to)| EditShot {
            len: round3(to - from),
            text: texts.iter().any(|l| shown_at(l, (from + to) / 2.0)),
        })
        .collect()
}

/// `skeletonGap`: how far our shots are from a reference's skeleton in three facts: the distance
/// between the shot length distributions (mean gap of 9 quantiles over the larger median, 0 is the
/// same), the share of shots with lettering, and holds (count and lengths, the skeleton's rule).
pub(crate) fn skeleton_gap(
    id: &str,
    skeleton: &Skeleton,
    text: Option<&SkeletonText>,
    shots: &[EditShot],
) -> Option<String> {
    if skeleton.shots.is_empty() || shots.is_empty() {
        return None;
    }
    let sorted = |mut lens: Vec<f64>| {
        lens.sort_by(f64::total_cmp);
        lens
    };
    let ours = sorted(shots.iter().map(|s| s.len).collect());
    let theirs = sorted(skeleton.shots.iter().map(|s| s.len).collect());
    let at =
        |list: &[f64], q: f64| list[(list.len() - 1).min((q * list.len() as f64).floor() as usize)];
    let qs = [0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9];
    let base = median_of(&ours).max(median_of(&theirs)).max(1e-3);
    let sum: f64 = qs
        .iter()
        .map(|q| (at(&ours, *q) - at(&theirs, *q)).abs())
        .sum();
    let distance = round_to(sum / qs.len() as f64 / base, 2);
    let s = |v: f64| round_to(v, 1).to_string();
    let holds_of = |lens: &[f64]| -> Vec<f64> {
        lens.iter()
            .copied()
            .filter(|len| *len >= skeleton.hold_min)
            .collect()
    };
    let hold_words = |lens: Vec<f64>| match (lens.first(), lens.last()) {
        (Some(first), Some(last)) if lens.len() == 1 || first == last => {
            format!("{} ({} s)", lens.len(), s(*first))
        }
        (Some(first), Some(last)) => format!("{} ({} to {} s)", lens.len(), s(*first), s(*last)),
        _ => "0".to_string(),
    };
    let our_text =
        (shots.iter().filter(|s| s.text).count() as f64 / shots.len() as f64 * 100.0 + 0.5).floor();
    let their_text = match text {
        Some(text) => format!(
            "{}% by reveal times{}",
            (text.shots as f64 / skeleton.shots.len() as f64 * 100.0 + 0.5).floor(),
            text.share
                .map(|share| format!(", text on {}% of its frames", (share * 100.0 + 0.5).floor()))
                .unwrap_or_default()
        ),
        None => "not measured".to_string(),
    };
    Some(format!(
        "skeleton gap {id}: shot lengths distance {distance} (median {} vs {} s, {} vs {} shots); lettering on {our_text}% of shots vs {their_text}; holds of {} s or more {} vs {}",
        round_to(median_of(&ours), 2),
        round_to(skeleton.median, 2),
        shots.len(),
        skeleton.shots.len(),
        s(skeleton.hold_min),
        hold_words(holds_of(&ours)),
        hold_words(holds_of(&theirs)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CUTS: [f64; 15] = [
        0.5, 1.0, 1.4, 1.8, 2.2, 2.6, 4.0, 7.5, 8.0, 8.3, 8.6, 8.9, 9.2, 9.3, 10.0,
    ];

    fn made_up() -> Skeleton {
        reference_skeleton(Some("made up"), 12.0, &CUTS, Some(24.0)).expect("skeleton")
    }

    /// One full-frame program that prints a hidden text: two pictures, both with lettering.
    #[test]
    fn a_film_a_program_draws_has_its_cuts_and_lettering() {
        use kino_schema::{Animation, LayerType, create_layer_with_id};
        let mut plate = create_layer_with_id(LayerType::Rectangle, "plate");
        let mut words = create_layer_with_id(LayerType::Text, "words");
        words.text = "Made by hand".to_string();
        words.visible = false;
        let code = "//! input ink\nfn paint(uv: vec2f) -> vec4f { return ink(uv); }";
        let inputs = [("ink".to_string(), "words".to_string())].into();
        let made = kino_anim::create_program_animation(
            code,
            inputs,
            &plate,
            10.0,
            "fx",
            &Default::default(),
        );
        plate.animations = vec![Animation::Effect(made.expect("a program"))];
        let mut doc = kino_schema::create_document();
        doc.scenes[0].duration = 10.0;
        doc.scenes[0].layers = vec![plate, words];
        // A shot of kino's own over footage: each clip that fills the frame starts a new picture.
        let mut film = doc.clone();
        let own = serde_json::json!({ "rev": 1, "music": "none", "shots": [{ "id": "S1", "cue": 0, "dur": 10,
            "pacing": "free", "media": "none", "in": "none", "crop": "whole", "subject": "none",
            "follow": "steady", "text": "none", "sound": "none", "why": "w" }] });
        film.board = Some(serde_json::from_value(own).expect("a board"));
        assert_eq!(edit_shots(&film, &[]).len(), 1);
        for (name, start) in [("b", 3.0), ("a", 0.0), ("c", 6.0)] {
            let mut clip = create_layer_with_id(LayerType::Video, name);
            (clip.x, clip.y) = (0.0, 0.0);
            (clip.width, clip.height) = (film.scenes[0].width, film.scenes[0].height);
            (clip.media_start, clip.media_duration) = (start, 3.0);
            film.scenes[0].layers.push(clip);
        }
        let lens: Vec<f64> = edit_shots(&film, &[]).iter().map(|s| s.len).collect();
        assert_eq!(lens, [3.0, 3.0, 4.0]);
        // The cut 0.1 s before the end is the end.
        let shots = edit_shots(&doc, &[4.0, 9.9]);
        let shot = |len| EditShot { len, text: true };
        assert_eq!(shots, [shot(4.0), shot(6.0)]);
        doc.scenes[0].layers[0].visible = false;
        assert!(!edit_shots(&doc, &[])[0].text);
    }

    /// Canonical skeleton cut-rhythm values for a synthetic reference fixture.
    #[test]
    fn a_skeleton_has_the_originals_sections() {
        let skeleton = made_up();
        assert_eq!((skeleton.median, skeleton.hold_min), (0.4, 1.0));
        // 9.3 is under 6 frames after 9.2, so it is dropped: 15 shots.
        assert_eq!(skeleton.shots.len(), 15);
        assert_eq!(
            skeleton.shots[13],
            Shot {
                start: 9.2,
                len: 0.8
            }
        );
        let sections: Vec<(Kind, f64, f64, usize)> = skeleton
            .sections
            .iter()
            .map(|s| (s.kind, s.from, s.to, s.shots.len()))
            .collect();
        assert_eq!(
            sections,
            vec![
                (Kind::Steady, 0.0, 2.6, 6),
                (Kind::Hold, 2.6, 7.5, 2),
                (Kind::Steady, 7.5, 8.0, 1),
                (Kind::Fast, 8.0, 9.2, 4),
                (Kind::Steady, 9.2, 10.0, 1),
                (Kind::Hold, 10.0, 12.0, 1),
            ]
        );
        assert_eq!((seed_of("proj-123"), seed_of("kino")), (7199, 7550));
    }

    /// The lines `skeletonGap` gives for the same reference, with and without its text facts.
    #[test]
    fn a_skeleton_gap_reads_as_the_originals() {
        let skeleton = made_up();
        let text = skeleton_text(&skeleton, &[0.2, 4.5, 11.0], Some(0.42));
        assert_eq!(
            text,
            SkeletonText {
                shots: 3,
                share: Some(0.42)
            }
        );
        let shot = |len, text| EditShot { len, text };
        let ours = [
            shot(1.0, true),
            shot(2.0, false),
            shot(0.5, false),
            shot(3.0, true),
        ];
        assert_eq!(
            skeleton_gap("r1", &skeleton, Some(&text), &ours).as_deref(),
            Some(
                "skeleton gap r1: shot lengths distance 0.49 (median 2 vs 0.4 s, 4 vs 15 shots); lettering on 50% of shots vs 20% by reveal times, text on 42% of its frames; holds of 1 s or more 3 (1 to 3 s) vs 3 (1.4 to 3.5 s)"
            )
        );
        assert_eq!(
            skeleton_gap("r1", &skeleton, None, &[shot(0.4, false)]).as_deref(),
            Some(
                "skeleton gap r1: shot lengths distance 0.83 (median 0.4 vs 0.4 s, 1 vs 15 shots); lettering on 0% of shots vs not measured; holds of 1 s or more 0 vs 3 (1.4 to 3.5 s)"
            )
        );
        assert_eq!(skeleton_gap("r1", &skeleton, None, &[]), None);
    }

    #[test]
    fn a_lend_draws_the_originals_marks() {
        let skeleton = made_up();
        let beats: Vec<f64> = (0..40).map(|i| 0.05 + f64::from(i) * 0.5).collect();
        let lent = lend_skeleton(
            &skeleton,
            &LendOptions {
                length: 20.0,
                at: 0.0,
                fit: Some(20.0),
                seed: seed_of("proj-123"),
                exact: false,
                beats: &beats,
                seams: &[10.02],
                fps: 30.0,
            },
        );
        assert_eq!(
            lent.cues,
            vec![
                1.05, 1.55, 2.55, 3.05, 3.55, 4.55, 10.02, 12.55, 13.55, 13.833, 14.55, 14.833,
                15.55, 16.55
            ]
        );
        assert_eq!((lent.shots, lent.snapped, lent.merged), (15, 12, 0));
        assert_eq!(
            lend_note(
                &skeleton,
                &lent,
                "file:abc",
                Some("40 beat cues"),
                Some("from the project id; seed:<n> overrides")
            ),
            "borrow_rhythm from file:abc 'made up': 6 sections, 15 shots from its 15 shot lengths, seed 7199 (from the project id; seed:<n> overrides), scaled 1.667x, 12 cuts snapped to 40 beat cues: 14 marks rhythm-1 to rhythm-14"
        );
        // Scaled under half: shot lengths stay at 0.5x and two cuts too close merge.
        let short = lend_skeleton(
            &skeleton,
            &LendOptions {
                length: 6.0,
                at: 1.0,
                fit: Some(5.0),
                seed: 7,
                exact: false,
                beats: &[],
                seams: &[],
                fps: 24.0,
            },
        );
        assert_eq!(short.cues, vec![1.25, 2.083, 4.125, 4.833, 5.167]);
        assert_eq!(
            (short.scale, short.len_scale, short.merged),
            (0.417, 0.5, 2)
        );
        // order:"exact" at its own seconds: the reference's own cuts.
        let exact = lend_skeleton(
            &skeleton,
            &LendOptions {
                length: 30.0,
                at: 0.0,
                fit: None,
                seed: 3,
                exact: true,
                beats: &[],
                seams: &[],
                fps: 30.0,
            },
        );
        assert_eq!(exact.cues.len(), 14);
        assert_eq!(exact.cues[6], 4.0);
        assert!(
            lend_note(&skeleton, &exact, "file:abc", None, None).contains(
                "its own order (order:\"exact\"), scaled 1x, not snapped (no beat cues or rhythm in the project): 14 marks"
            )
        );
    }

    #[test]
    fn a_copied_run_is_found_only_past_chance() {
        let refs = [0.0, 1.0, 3.0, 3.5, 5.5, 6.0, 7.5, 9.0, 9.25, 10.0];
        let copied: Vec<f64> = refs.iter().map(|t| t * 2.0).collect();
        let run = copied_run(&copied, &refs, 1.0 / 30.0 + 0.01, COPY_RUN);
        assert_eq!(
            run,
            Some(Run {
                run: 9,
                at: 0.0,
                scale: 2.0
            })
        );
        let even = [0.0, 1.0, 2.0, 2.5, 3.0, 4.0, 4.5, 6.0, 7.0, 8.0];
        let refs = [0.0, 2.0, 4.0, 5.0, 6.0, 8.0, 9.0, 12.0, 14.0, 16.0];
        assert_eq!(copied_run(&even, &refs, 1.0 / 30.0 + 0.01, COPY_RUN), None);
    }
}
