//! Lip sync math: when a voice wants a mouth open or closed, and which of a clip's own frames show
//! that. Nothing here draws or bends a mouth; it only picks frames.
//!
//! Three steps, all pure:
//! 1. [`voice_steps`]: how open the mouth should be at each step of the line, from the words'
//!    spelling (p, b and m close the lips) and the voice's loudness.
//! 2. [`best_path`]: for a drawn or animated character, one clip frame for every step. It runs
//!    forward through one shot, with short holds and short steps back, and pays for every jump the
//!    rest of the picture would show. [`best_stretch`]: for a real person, only where to start
//!    and one steady speed.
//! 3. [`score`]: how often the mouth and the voice agree, for any choice of frames, so the result
//!    can be compared with simply playing the clip.

/// A mouth at or over this share of its own widest opening counts as open.
pub const OPEN_AT: f64 = 0.35;
/// Lips move a little before the sound they make.
const LEAD: f64 = 0.04;
/// Loudness is read in 10 ms frames.
pub const LOUD_STEP: f64 = 0.01;
/// A gap between words this long is a pause: the mouth closes.
const PAUSE: f64 = 0.15;
/// The furthest one step may go back or ahead, in clip frames. This is the "short run" an editor
/// reuses for mouth flaps.
pub const MOST_BACK: usize = 6;
pub const MOST_AHEAD: usize = 4;
/// What a frame with no measured mouth costs, as if it were half wrong.
const UNSEEN_COST: f64 = 0.4;
/// A change of the rest of the picture this large (root mean square of gray, 0 to 1) costs as much
/// as a mouth that is fully wrong.
const VISIBLE_JUMP: f64 = 0.05;
/// What a held frame, a skipped frame and a step back cost beside a mouth that misses the voice
/// (0 to 1 a step), so the clip plays forward wherever the mouth allows. Set on four clips: half
/// of these gave 33 steps back in 82 frames, twice the step back lost closed mouths.
const HOLD_COST: f64 = 0.05;
const SKIP_COST: f64 = 0.03;
const BACK_COST: f64 = 0.10;
/// The steady speeds tried for a real person.
const STEADY_SPEEDS: [f64; 7] = [1.0, 0.95, 1.05, 0.9, 1.1, 0.85, 1.15];

/// One word of the line, in seconds.
#[derive(Debug, Clone, PartialEq)]
pub struct SpokenWord {
    pub text: String,
    pub start: f64,
    pub end: f64,
}

/// What the voice wants at one step.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VoiceStep {
    /// 0 closed to 1 wide open.
    pub open: f64,
    /// How much it matters here (0 outside the line).
    pub weight: f64,
    /// The lips must meet: a p, b or m.
    pub lips_meet: bool,
}

const NOTHING_SAID: VoiceStep = VoiceStep {
    open: 0.0,
    weight: 0.0,
    lips_meet: false,
};

/// One part of a word: how open the mouth is, and for a consonant how long it lasts at most.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Shape {
    open: f64,
    most: Option<f64>,
}

const LIPS_SECONDS: f64 = 0.09;
const CONSONANT_SECONDS: f64 = 0.07;

/// The base letter of an accented Latin letter.
fn plain_letter(c: char) -> char {
    match c {
        'à'..='å' | 'æ' => 'a',
        'è'..='ë' => 'e',
        'ì'..='ï' => 'i',
        'ò'..='ö' | 'ø' => 'o',
        'ù'..='ü' => 'u',
        'ý' | 'ÿ' => 'y',
        'ç' => 'c',
        'ñ' => 'n',
        other => other,
    }
}

/// The mouth shapes a word's spelling asks for, in order; empty when it has no Latin letters.
fn shapes_of(word: &str) -> Vec<Shape> {
    let letters: Vec<char> = word
        .to_lowercase()
        .chars()
        .map(plain_letter)
        .filter(char::is_ascii_lowercase)
        .collect();
    let vowel = |i: usize| match letters[i] {
        'a' | 'e' | 'i' | 'o' | 'u' => true,
        'y' => i > 0,
        _ => false,
    };
    let mut end = letters.len();
    // A last e after a consonant is silent when the word has another vowel ("time", not "the").
    if end > 2 && letters[end - 1] == 'e' && !vowel(end - 2) && (0..end - 2).any(vowel) {
        end -= 1;
    }
    let mut shapes = Vec::new();
    let mut i = 0;
    while i < end {
        let from = i;
        if vowel(i) {
            while i < end && vowel(i) {
                i += 1;
            }
            let group: String = letters[from..i].iter().collect();
            let open = match group.as_str() {
                "oo" | "u" | "ue" | "ew" => 0.5,
                "ee" | "ea" | "ie" => 0.6,
                g if g.contains('a') => 1.0,
                g if g.contains('o') => 0.85,
                _ => 0.65,
            };
            shapes.push(Shape { open, most: None });
            continue;
        }
        let next = letters.get(i + 1).copied().filter(|_| i + 1 < end);
        let (open, most, used) = match (letters[i], next) {
            ('p', Some('h')) => (0.15, CONSONANT_SECONDS, 2),
            // "lamb", "climb": the b is silent, the m still closes the lips.
            ('m', Some('b')) if i + 2 == end => (0.0, LIPS_SECONDS, 2),
            ('p' | 'b' | 'm', Some(b)) if b == letters[i] => (0.0, LIPS_SECONDS, 2),
            ('p' | 'b' | 'm', _) => (0.0, LIPS_SECONDS, 1),
            ('f' | 'v', _) => (0.15, CONSONANT_SECONDS, 1),
            ('w', _) => (0.25, CONSONANT_SECONDS, 1),
            ('h', _) => (0.5, 0.04, 1),
            _ => (0.35, CONSONANT_SECONDS, 1),
        };
        shapes.push(Shape {
            open,
            most: Some(most),
        });
        i += used;
    }
    shapes
}

/// The word's shapes placed in time: consonants keep their short length, vowels take the rest (a
/// long sung note is a long open mouth).
fn placed_shapes(word: &SpokenWord) -> Vec<(f64, f64, Shape)> {
    let shapes = shapes_of(&word.text);
    let length = (word.end - word.start).max(0.0);
    let vowels = shapes.iter().filter(|s| s.most.is_none()).count();
    let consonants: f64 = shapes.iter().filter_map(|s| s.most).sum();
    let room = if vowels > 0 { length * 0.6 } else { length };
    let shrink = if consonants > 0.0 {
        (room / consonants).min(1.0)
    } else {
        1.0
    };
    let each = if vowels > 0 {
        (length - consonants * shrink) / vowels as f64
    } else {
        0.0
    };
    let mut at = word.start;
    shapes
        .into_iter()
        .map(|shape| {
            let lasts = shape.most.map_or(each, |most| most * shrink);
            let from = at;
            at += lasts;
            (from, at, shape)
        })
        .collect()
}

/// Loudness in dB (10 ms frames) as 0 (silent) to 1 (as loud as the voice gets).
pub fn loud_shares(db: &[f32], silence: f32) -> Vec<f64> {
    let mut heard: Vec<f32> = db.iter().copied().filter(|v| *v >= silence).collect();
    heard.sort_by(f32::total_cmp);
    let Some(top) = heard.get(heard.len() * 9 / 10).copied() else {
        return vec![0.0; db.len()];
    };
    let floor = silence - 3.0;
    let span = f64::from((top - floor).max(6.0));
    db.iter()
        .map(|v| (f64::from(v - floor) / span).clamp(0.0, 1.0))
        .collect()
}

/// Given words with no times of their own, spread over the stretches where the voice sounds, by
/// their length in letters.
pub fn place_words(text: &str, sounding: &[(f64, f64)]) -> Vec<SpokenWord> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let letters = |w: &str| w.chars().filter(|c| c.is_alphanumeric()).count().max(1) as f64;
    let total: f64 = words.iter().map(|w| letters(w) + 1.0).sum();
    let heard: f64 = sounding.iter().map(|(a, b)| b - a).sum();
    if words.is_empty() || heard <= 0.0 {
        return Vec::new();
    }
    // A second of sound counted along the sounding stretches, back on the clock.
    let clock = |along: f64, ends: bool| {
        let mut left = along;
        for (a, b) in sounding {
            if left < b - a || (ends && left <= b - a + 1e-9) {
                return (a + left).min(*b);
            }
            left -= b - a;
        }
        sounding.last().map_or(0.0, |(_, b)| *b)
    };
    let mut along = 0.0;
    words
        .iter()
        .map(|word| {
            let from = along;
            along += (letters(word) + 1.0) / total * heard;
            SpokenWord {
                text: (*word).to_string(),
                start: clock(from, false),
                end: clock(along, true),
            }
        })
        .filter(|w| w.end > w.start)
        .collect()
}

/// What the voice wants every `step` seconds, `count` times from second `start`. `line` is the
/// part to sync; outside it nothing matters. `loud` are [`loud_shares`] from second `loud_from`.
/// With no words the loudness alone opens the mouth.
pub fn voice_steps(
    words: &[SpokenWord],
    (loud, loud_from): (&[f64], f64),
    line: (f64, f64),
    (start, step, count): (f64, f64, usize),
) -> Vec<VoiceStep> {
    let placed: Vec<(f64, f64, Shape, bool)> = words
        .iter()
        .flat_map(|word| {
            let shapes = placed_shapes(word);
            if shapes.is_empty() {
                // No Latin letters to read: the whole word is one opening.
                let whole = Shape {
                    open: 0.9,
                    most: None,
                };
                return vec![(word.start, word.end, whole, false)];
            }
            shapes
                .into_iter()
                .map(|(a, b, shape)| (a, b, shape, shape.open == 0.0))
                .collect()
        })
        .collect();
    let loudness = |t: f64| {
        let at = ((t - loud_from) / LOUD_STEP).floor();
        if at < 0.0 {
            return 0.0;
        }
        loud.get(at as usize).copied().unwrap_or(0.0)
    };
    let wanted = |t: f64| -> VoiceStep {
        let sound = loudness(t);
        if let Some((_, _, shape, lips)) = placed.iter().find(|(a, b, _, _)| t >= *a && t < *b) {
            return VoiceStep {
                open: if shape.most.is_none() {
                    shape.open * (0.35 + 0.65 * sound)
                } else {
                    shape.open
                },
                weight: if *lips { 1.5 } else { 1.0 },
                lips_meet: *lips,
            };
        }
        if words.is_empty() {
            return VoiceStep {
                open: sound,
                weight: 1.0,
                lips_meet: false,
            };
        }
        let before = words.iter().map(|w| w.end).rfind(|e| *e <= t);
        let after = words.iter().map(|w| w.start).find(|s| *s > t);
        let pause = after.unwrap_or(f64::INFINITY) - before.unwrap_or(f64::NEG_INFINITY) >= PAUSE;
        VoiceStep {
            open: if pause { 0.0 } else { 0.2 },
            weight: if pause { 1.0 } else { 0.3 },
            lips_meet: false,
        }
    };
    (0..count)
        .map(|i| {
            let from = start + i as f64 * step;
            let middle = from + step / 2.0;
            if middle < line.0 || middle >= line.1 {
                return NOTHING_SAID;
            }
            // The mean of the step in 10 ms parts; lips that meet for half of it win.
            let parts = ((step / LOUD_STEP).round() as usize).max(1);
            let (mut open, mut weight, mut lips) = (0.0, 0.0, 0);
            for part in 0..parts {
                let t = from + (part as f64 + 0.5) / parts as f64 * step + LEAD;
                let now = wanted(t);
                open += now.open;
                weight += now.weight;
                lips += usize::from(now.lips_meet);
            }
            let lips_meet = lips * 2 >= parts;
            VoiceStep {
                open: if lips_meet { 0.0 } else { open / parts as f64 },
                weight: weight / parts as f64,
                lips_meet,
            }
        })
        .collect()
}

/// A clip as lip sync sees it, one entry a frame.
#[derive(Debug, Clone, Default)]
pub struct ClipFrames {
    /// How open the mouth is, 0 to 1 of its own range; None where it was not seen.
    pub open: Vec<Option<f64>>,
    /// A small gray copy of the picture (0 to 1) with the mouth's own cells set to -1.
    pub looks: Vec<Vec<f32>>,
}

/// Raw openings (any unit) as shares of the clip's own closed to widest; None when the mouth
/// hardly moves (its range is under `least`).
pub fn open_shares(raw: &[Option<f64>], least: f64) -> Option<Vec<Option<f64>>> {
    let mut seen: Vec<f64> = raw.iter().flatten().copied().collect();
    seen.sort_by(f64::total_cmp);
    if seen.is_empty() {
        return None;
    }
    let at = |share: f64| seen[((seen.len() - 1) as f64 * share).round() as usize];
    let (closed, widest) = (at(0.05), at(0.95));
    if widest - closed < least {
        return None;
    }
    Some(
        raw.iter()
            .map(|v| v.map(|v| ((v - closed) / (widest - closed)).clamp(0.0, 1.0)))
            .collect(),
    )
}

/// How much the picture outside the mouth differs between two frames (root mean square of gray).
pub fn look_change(a: &[f32], b: &[f32]) -> f64 {
    let (mut sum, mut cells) = (0.0, 0usize);
    for (x, y) in a.iter().zip(b) {
        if *x >= 0.0 && *y >= 0.0 {
            sum += f64::from(x - y) * f64::from(x - y);
            cells += 1;
        }
    }
    (sum / cells.max(1) as f64).sqrt()
}

impl ClipFrames {
    fn len(&self) -> usize {
        self.open.len()
    }

    /// The number of the shot each frame is in: a new one starts where the picture changes far
    /// more than it does around it.
    pub fn shots(&self) -> Vec<usize> {
        let steps: Vec<f64> = self
            .looks
            .windows(2)
            .map(|pair| look_change(&pair[0], &pair[1]))
            .collect();
        let mut shot = 0;
        let mut shots = vec![0; self.len()];
        for (i, change) in steps.iter().enumerate() {
            let around = i.saturating_sub(4)..(i + 5).min(steps.len());
            let mut near: Vec<f64> = around.filter(|k| *k != i).map(|k| steps[k]).collect();
            near.sort_by(f64::total_cmp);
            let usual = near.get(near.len() / 2).copied().unwrap_or(0.0);
            if *change > 0.08 && *change > usual * 3.0 {
                shot += 1;
            }
            if let Some(slot) = shots.get_mut(i + 1) {
                *slot = shot;
            }
        }
        shots
    }

    fn miss(&self, frame: usize, voice: &VoiceStep) -> f64 {
        voice.weight
            * match self.open[frame] {
                Some(open) => (open - voice.open).powi(2),
                None => UNSEEN_COST,
            }
    }
}

/// One clip frame for each step of the voice, for a drawn, animated or puppet character: forward
/// through one shot where it can, with holds and steps back of at most [`MOST_BACK`] frames where
/// the mouth needs them and the rest of the picture hides them. Frames and steps have the same
/// rate, so playing the clip is one frame a step. None when the clip has no frames.
pub fn best_path(clip: &ClipFrames, voice: &[VoiceStep]) -> Option<Vec<usize>> {
    let frames = clip.len();
    if frames == 0 || voice.is_empty() || clip.looks.len() != frames {
        return None;
    }
    let shots = clip.shots();
    let moves = MOST_BACK + MOST_AHEAD + 1;
    // What it costs to go from `frame` to `frame + move - MOST_BACK`.
    let mut jumps = vec![f64::INFINITY; frames * moves];
    for frame in 0..frames {
        let next = (frame + 1).min(frames - 1);
        let same_shot = shots[next] == shots[frame];
        let plays = if same_shot {
            look_change(&clip.looks[frame], &clip.looks[next])
        } else {
            0.0
        };
        for (step, cost) in jumps[frame * moves..(frame + 1) * moves]
            .iter_mut()
            .enumerate()
        {
            let to = (frame + step) as isize - MOST_BACK as isize;
            if to < 0 || to as usize >= frames || shots[to as usize] != shots[frame] {
                continue;
            }
            let to = to as usize;
            // A move that is not "the next frame" costs a little for itself, and as much more as
            // the rest of the picture differs from what playing on would show.
            let own = match to as isize - frame as isize {
                1 => 0.0,
                0 => HOLD_COST,
                2 => SKIP_COST,
                ahead if ahead > 2 => 2.0 * SKIP_COST + 0.01 * ahead as f64,
                back => BACK_COST - 0.005 * back as f64,
            };
            let change = look_change(&clip.looks[frame], &clip.looks[to]);
            *cost = own + ((change - plays).abs() / VISIBLE_JUMP).powi(2).min(4.0);
        }
    }
    let mut best: Vec<f64> = (0..frames).map(|f| clip.miss(f, &voice[0])).collect();
    let mut came: Vec<u8> = vec![0; frames * voice.len()];
    for (at, wanted) in voice.iter().enumerate().skip(1) {
        let mut now = vec![f64::INFINITY; frames];
        for frame in 0..frames {
            if !best[frame].is_finite() {
                continue;
            }
            for step in 0..moves {
                let jump = jumps[frame * moves + step];
                if !jump.is_finite() {
                    continue;
                }
                let to = frame + step - MOST_BACK;
                let total = best[frame] + jump;
                if total < now[to] {
                    now[to] = total;
                    came[at * frames + to] = step as u8;
                }
            }
        }
        for (frame, cost) in now.iter_mut().enumerate() {
            *cost += clip.miss(frame, wanted);
        }
        best = now;
    }
    let mut frame = (0..frames).min_by(|a, b| best[*a].total_cmp(&best[*b]))?;
    let mut path = vec![frame; voice.len()];
    for at in (1..voice.len()).rev() {
        frame = frame + MOST_BACK - usize::from(came[at * frames + frame]);
        path[at - 1] = frame;
    }
    Some(path)
}

/// For a real person: the start frame and one steady speed whose mouth fits best, every frame in
/// order. None when no stretch of the clip is long enough inside one shot.
pub fn best_stretch(clip: &ClipFrames, voice: &[VoiceStep]) -> Option<(usize, f64)> {
    let shots = clip.shots();
    let last = voice.len().checked_sub(1)?;
    let total: f64 = voice.iter().map(|v| v.weight).sum::<f64>().max(1e-9);
    let mut found: Option<(f64, usize, f64)> = None;
    for speed in STEADY_SPEEDS {
        let reach = (last as f64 * speed).floor() as usize;
        for start in 0..clip.len().saturating_sub(reach) {
            if shots[start] != shots[start + reach] {
                continue;
            }
            let miss: f64 = steady_path(start, speed, voice.len())
                .zip(voice)
                .map(|(frame, wanted)| clip.miss(frame, wanted))
                .sum();
            // A changed speed has to earn its place.
            let cost = miss / total + (speed - 1.0).abs() * 0.1;
            if found.is_none_or(|(best, _, _)| cost < best) {
                found = Some((cost, start, speed));
            }
        }
    }
    found.map(|(_, start, speed)| (start, speed))
}

/// The frames a steady speed shows, one a step.
pub fn steady_path(start: usize, speed: f64, count: usize) -> impl Iterator<Item = usize> {
    (0..count).map(move |i| start + (i as f64 * speed + 1e-9).floor() as usize)
}

/// How often the mouth and the voice agree.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct LipScore {
    /// Share of the steps the voice is open on where the mouth is open too.
    pub open: Option<f64>,
    /// Share of the steps the voice is closed on (pauses, p, b, m) where the mouth is closed.
    pub closed: Option<f64>,
    /// p, b and m sounds, and how many found a closed mouth.
    pub lips: usize,
    pub lips_met: usize,
    /// Steps of the line where the mouth was not seen.
    pub unseen: usize,
}

impl LipScore {
    /// Open and closed count the same, so a mouth that hangs open does not score.
    pub fn whole(&self) -> f64 {
        match (self.open, self.closed) {
            (Some(a), Some(b)) => (a + b) / 2.0,
            (Some(only), None) | (None, Some(only)) => only,
            (None, None) => 0.0,
        }
    }
}

/// Scores a choice of frames (None: nothing shows at that step).
pub fn score(clip: &ClipFrames, voice: &[VoiceStep], shown: &[Option<usize>]) -> LipScore {
    let mut result = LipScore::default();
    let (mut open, mut opened, mut closed, mut shut) = (0usize, 0usize, 0usize, 0usize);
    let mut lips_run: Option<bool> = None;
    for (wanted, frame) in voice.iter().zip(shown) {
        let mouth = frame.and_then(|f| clip.open.get(f).copied().flatten());
        let is_open = mouth.map(|m| m >= OPEN_AT);
        if wanted.weight > 0.0 && mouth.is_none() {
            result.unseen += 1;
        }
        if wanted.weight >= 0.5 && wanted.open >= 0.4 {
            open += 1;
            opened += usize::from(is_open == Some(true));
        } else if wanted.weight >= 0.5 && wanted.open <= 0.2 {
            closed += 1;
            shut += usize::from(is_open == Some(false));
        }
        // One sound may last a few steps; one closed step meets it.
        if wanted.lips_meet {
            let met = lips_run.unwrap_or(false) || is_open == Some(false);
            lips_run = Some(met);
        } else if let Some(met) = lips_run.take() {
            result.lips += 1;
            result.lips_met += usize::from(met);
        }
    }
    if let Some(met) = lips_run {
        result.lips += 1;
        result.lips_met += usize::from(met);
    }
    let share = |hit: usize, all: usize| (all > 0).then_some(hit as f64 / all as f64);
    result.open = share(opened, open);
    result.closed = share(shut, closed);
    result
}

/// A run of steps the clip simply plays through, or holds one frame for.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Run {
    from: usize,
    steps: usize,
    frame: usize,
    held: bool,
}

fn runs_of(path: &[usize]) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    for (at, frame) in path.iter().copied().enumerate() {
        if let Some(run) = runs.last_mut() {
            let moves_on = frame == run.frame + run.steps && !run.held;
            let holds = frame == run.frame && (run.held || run.steps == 1);
            if moves_on || holds {
                run.held = holds;
                run.steps += 1;
                continue;
            }
        }
        runs.push(Run {
            from: at,
            steps: 1,
            frame,
            held: false,
        });
    }
    runs
}

/// The path as keys: (scene second, file second). Each run of frames has a key where it begins and
/// one just before it ends, so no frame between two runs flashes by. `first` is the file second of
/// frame 0 and `step` the length of a frame.
pub fn path_keys(path: &[usize], start: f64, first: f64, step: f64) -> Vec<(f64, f64)> {
    // Just inside the frame, and the end just before the next one (players round by 1 ms).
    let inside = step * 0.02;
    let short = (step * 0.1).max(0.003).min(step * 0.5);
    let mut keys = Vec::new();
    for run in runs_of(path) {
        let begins = start + run.from as f64 * step;
        let lasts = run.steps as f64 * step - short;
        let second = first + run.frame as f64 * step + inside;
        keys.push((begins, second));
        keys.push((
            begins + lasts,
            if run.held { second } else { second + lasts },
        ));
    }
    keys
}

/// What the retime does to the rest of the picture, counted against playing the clip.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RetimeFacts {
    pub back_steps: usize,
    pub furthest_back: usize,
    pub held_steps: usize,
    pub skipped: usize,
    /// The largest change of the picture outside the mouth from one step to the next, as a
    /// multiple of the largest change simply playing these frames would show.
    pub largest_jump: f64,
}

pub fn retime_facts(clip: &ClipFrames, path: &[usize]) -> RetimeFacts {
    let mut facts = RetimeFacts::default();
    let change = |a: usize, b: usize| match (clip.looks.get(a), clip.looks.get(b)) {
        (Some(a), Some(b)) => look_change(a, b),
        _ => 0.0,
    };
    let (mut largest, mut plain) = (0.0f64, 0.0f64);
    for pair in path.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if b < a {
            facts.back_steps += 1;
            facts.furthest_back = facts.furthest_back.max(a - b);
        } else if b == a {
            facts.held_steps += 1;
        } else if b > a + 1 {
            facts.skipped += 1;
        }
        largest = largest.max(change(a, b));
        plain = plain.max(change(a, a + 1));
    }
    facts.largest_jump = if plain > 1e-6 { largest / plain } else { 1.0 };
    facts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn word(text: &str, start: f64, end: f64) -> SpokenWord {
        SpokenWord {
            text: text.into(),
            start,
            end,
        }
    }

    const STEP: f64 = 1.0 / 24.0;

    /// A line of 3 s: "maple" then a pause then "bomb".
    fn line() -> Vec<VoiceStep> {
        let words = [word("maple", 0.2, 1.0), word("bomb", 1.8, 2.6)];
        let loud = vec![1.0; 400];
        voice_steps(&words, (&loud, 0.0), (0.0, 3.0), (0.0, STEP, 72))
    }

    /// A clip whose mouth opens and closes evenly every 12 frames over a slowly moving picture,
    /// with a cut to an unrelated picture at frame 90.
    fn clip() -> ClipFrames {
        let open = (0..120)
            .map(|i| (i < 90).then_some(if (i / 6) % 2 == 0 { 0.0 } else { 1.0 }))
            .collect();
        let looks = (0..120)
            .map(|i| vec![if i < 90 { 0.2 + i as f32 * 0.001 } else { 0.9 }; 16])
            .collect();
        ClipFrames { open, looks }
    }

    #[test]
    fn the_spelling_closes_the_lips_on_p_b_and_m_and_pauses_close_the_mouth() {
        assert_eq!(shapes_of("maple").len(), 4); // m a p l, and a silent e
        assert_eq!(shapes_of("lamb").last().unwrap().open, 0.0);
        assert!(shapes_of("phone")[0].open > 0.0);
        assert!(shapes_of("夜").is_empty());
        let voice = line();
        let meets: Vec<usize> = (0..72).filter(|i| voice[*i].lips_meet).collect();
        assert_eq!(meets.first(), Some(&4)); // the m, with the lips a little early
        assert!(voice[12].open > 0.6, "the a of maple is open");
        assert!(
            (26..40).all(|i| voice[i].open == 0.0),
            "the pause is closed"
        );
        // With no words the loudness alone opens the mouth.
        let hum = voice_steps(&[], (&[0.0, 1.0], 0.0), (0.0, 1.0), (0.0, 0.01, 4));
        assert_eq!(hum.iter().map(|v| v.open).fold(0.0, f64::max), 0.0);
        let spread = place_words("two words", &[(0.0, 0.5), (1.0, 1.5)]);
        assert_eq!(spread.len(), 2);
        assert!(spread[0].start == 0.0 && (spread[1].end - 1.5).abs() < 1e-9);
    }

    #[test]
    fn a_character_path_beats_playing_the_clip_inside_one_shot_with_short_steps_back() {
        let (clip, voice) = (clip(), line());
        let path = best_path(&clip, &voice).unwrap();
        let shown: Vec<Option<usize>> = path.iter().copied().map(Some).collect();
        let plain: Vec<Option<usize>> = (0..72).map(Some).collect();
        let (after, before) = (score(&clip, &voice, &shown), score(&clip, &voice, &plain));
        assert!(after.whole() > before.whole() + 0.2, "{after:?} {before:?}");
        assert_eq!(after.lips_met, after.lips);
        assert!(path.iter().all(|f| *f < 90), "it never crosses the cut");
        let facts = retime_facts(&clip, &path);
        assert!(facts.furthest_back <= MOST_BACK, "{facts:?}");

        // The keys say the same frames back, at any moment of each step.
        let keys = path_keys(&path, 1.0, 0.5, STEP);
        for (i, frame) in path.iter().enumerate() {
            for share in [0.0, 0.5, 0.88] {
                let t = 1.0 + (i as f64 + share) * STEP;
                let next = keys.iter().position(|k| k.0 > t).unwrap_or(keys.len() - 1);
                let (a, b) = (keys[next.max(1) - 1], keys[next.max(1)]);
                let second = a.1 + (b.1 - a.1) * ((t - a.0) / (b.0 - a.0)).clamp(0.0, 1.0);
                assert_eq!(((second - 0.5 + 1e-3) / STEP).floor() as usize, *frame);
            }
        }
    }

    #[test]
    fn a_fast_moving_picture_allows_only_jumps_as_small_as_its_own_movement() {
        let mut clip = clip();
        for (i, look) in clip.looks.iter_mut().enumerate() {
            *look = vec![i as f32 * 0.008; 16];
        }
        let steps = best_path(&clip, &line()).unwrap();
        let facts = retime_facts(&clip, &steps);
        assert!(facts.largest_jump <= 3.01, "{facts:?}");
    }

    #[test]
    fn a_real_person_gets_one_stretch_at_one_speed() {
        let voice = line();
        let mut clip = ClipFrames {
            open: vec![Some(0.5); 200],
            looks: vec![vec![0.5; 4]; 200],
        };
        for (i, wanted) in voice.iter().enumerate() {
            clip.open[37 + i] = Some(wanted.open);
        }
        assert_eq!(best_stretch(&clip, &voice), Some((37, 1.0)));
        clip.open.truncate(20);
        clip.looks.truncate(20);
        assert_eq!(best_stretch(&clip, &voice), None);
    }
}
