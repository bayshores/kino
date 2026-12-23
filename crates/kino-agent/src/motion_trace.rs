//! Motion trace builder for `look {mode:"motion"}` and critique packets: summarizes scene
//! motion from the quality model at its sample
//! rate (no rendering), as one line a 0.5 s step with quiet steps merged. The critic packet ends
//! with it, so a critic that cannot watch video still sees a push, a dip or a sliver at the edge.
//!
//! Each sample measures cover (how much of the frame full-frame pictures cover), the plate (the
//! topmost full-frame picture, with its scale rate and speed), the largest other mover and the
//! largest sliver at the frame edge (as edge_linger measures one); a cut is where the top plate
//! changes in one frame. The camera rules' findings are its verdicts, passed in by the caller.

use kino_quality::check_view::{CheckView, ViewItem, area, box_at, intersection};
use kino_quality::{DrawnPace, Finding, Rect, Severity};
use kino_render_gpu::look::LookCanvas;
use kino_schema::{CueKind, Document, LayerType};
use kino_store::AgentCodes;

use crate::look_plan::sec;
use crate::refs::ref_name;

pub const TRACE_STEP: f64 = 0.5;
/// A plate covers at least this share of the frame.
const PLATE_SHARE: f64 = 0.95;
/// Below these a layer counts as still: scale rate (share a second) and speed (widths a second).
const STILL_SCALE: f64 = 0.03;
const STILL_SPEED: f64 = 0.02;
/// A sliver at the edge is noted when it lasts this long in a step.
const EDGE_NOTE: f64 = 0.1;
/// The camera rules, whose findings are the trace's verdicts.
const CAMERA_RULES: &[&str] = &["lone_zoom", "edge_linger", "transition_dip", "cut_mid_move"];
/// The text stops near this many characters and says how to see the rest.
const TRACE_CHARS: usize = 7000;
// The sliver measure of edge_linger.
const SLIVER_SELF: f64 = 0.25;
const SLIVER_FRAME: f64 = 0.15;
const SLIVER_MIN: f64 = 0.004;
const EDGE_BAND: f64 = 0.035;
const SLIVER_OPACITY: f64 = 0.15;

#[derive(Clone)]
struct Moving {
    name: String,
    scale: f64,
    speed: f64,
    share: f64,
}

/// The per-sample motion between two times.
pub struct Trace {
    fps: f64,
    times: Vec<f64>,
    cover: Vec<f64>,
    plate: Vec<Option<Moving>>,
    mover: Vec<Option<Moving>>,
    edge: Vec<Option<(String, f64)>>,
    cuts: Vec<(f64, String, String)>,
    /// What the scene's programs draw, which no layer's box or timing tells.
    drawn: DrawnPace,
}

impl Trace {
    /// The times the top full-frame plate changes in one frame (look review's seams).
    pub fn cut_times(&self) -> Vec<f64> {
        self.cuts.iter().map(|(time, _, _)| *time).collect()
    }
}

fn drawn(item: &ViewItem) -> bool {
    !item.is_mask
        && !matches!(
            item.kind,
            LayerType::Group | LayerType::Audio | LayerType::Text
        )
}

/// `box` minus `cut`: up to four pieces.
fn subtract(rect: Rect, cut: Rect) -> Vec<Rect> {
    let inside = intersection(rect, cut);
    if area(inside) <= 0.0 {
        return vec![rect];
    }
    [
        Rect::new(rect.x0, rect.y0, rect.x1, inside.y0),
        Rect::new(rect.x0, inside.y1, rect.x1, rect.y1),
        Rect::new(rect.x0, inside.y0, inside.x0, inside.y1),
        Rect::new(inside.x1, inside.y0, rect.x1, inside.y1),
    ]
    .into_iter()
    .filter(|p| area(*p) > 0.0)
    .collect()
}

/// The share of the frame a sliver of `item` at the frame edge covers at a sample, or None
/// (`edgeSliver`): partly off frame, under 25% of it and under 15% of the frame seen, at least
/// 0.4% of the frame, with a seen piece along the edge it is near.
fn edge_sliver(view: &CheckView, item: &ViewItem, i: usize, coverers: &[&ViewItem]) -> Option<f64> {
    if f64::from(item.samples.opacity[i]) < SLIVER_OPACITY {
        return None;
    }
    let frame = view.width * view.height;
    let seen_box = view.visible_box_at(item, i);
    let whole = area(seen_box);
    if whole <= 0.0 {
        return None;
    }
    let in_frame = area(intersection(seen_box, view.frame_rect()));
    if in_frame >= whole - 1.0 || in_frame < SLIVER_MIN * frame {
        return None;
    }
    let mut pieces: Vec<Rect> = vec![intersection(seen_box, view.frame_rect())];
    pieces.retain(|p| area(*p) > 0.0);
    for cover in coverers {
        if cover.z <= item.z || cover.samples.opacity[i] < 0.9 || cover.samples.blur[i] > 2.0 {
            continue;
        }
        let over = view.visible_box_at(cover, i);
        pieces = pieces.into_iter().flat_map(|p| subtract(p, over)).collect();
        if pieces.is_empty() {
            break;
        }
    }
    pieces.retain(|p| area(*p) >= 16.0);
    let seen: f64 = pieces.iter().map(|p| area(*p)).sum();
    if seen / whole >= SLIVER_SELF || seen / frame >= SLIVER_FRAME || seen < SLIVER_MIN * frame {
        return None;
    }
    let (band_x, band_y) = (EDGE_BAND * view.width, EDGE_BAND * view.height);
    let at_edge = pieces.iter().any(|p| {
        if p.x1 - p.x0 <= p.y1 - p.y0 {
            p.x0 <= band_x || p.x1 >= view.width - band_x
        } else {
            p.y0 <= band_y || p.y1 >= view.height - band_y
        }
    });
    at_edge.then_some(seen / frame)
}

/// The per-sample motion of the view between `from` and `to` (`motionTrace`).
pub fn motion_trace(view: &CheckView, from: f64, to: f64, codes: &AgentCodes) -> Trace {
    let fps = view.fps;
    let frame = view.frame_rect();
    let frame_area = view.frame_area();
    let share = |r: Rect| area(intersection(r, frame)) / frame_area;
    let name = |item: &ViewItem| ref_name(&item.id, codes);
    let pictures: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|i| drawn(i) && !i.scene_background && i.painted)
        .collect();
    let edge_items: Vec<&ViewItem> = view
        .items
        .iter()
        .filter(|i| {
            drawn(i)
                && i.painted
                && !matches!(i.role.as_deref(), Some("decor" | "background"))
                && !i.perpetual
                && !i.loops
        })
        .collect();
    let coverers: Vec<&ViewItem> = view.items.iter().filter(|i| drawn(i) && i.opaque).collect();
    let count = view.times.len();
    let rates = |item: &ViewItem, i: usize| -> (f64, f64) {
        let a = if i + 1 < count { i } else { i.wrapping_sub(1) };
        if a == usize::MAX || a + 1 >= count {
            return (0.0, 0.0);
        }
        let (p, q) = (box_at(item, a), box_at(item, a + 1));
        let grow = (area(q).max(1.0) / area(p).max(1.0)).sqrt();
        let dx = (q.x0 + q.x1 - p.x0 - p.x1) / 2.0;
        let dy = (q.y0 + q.y1 - p.y0 - p.y1) / 2.0;
        ((grow - 1.0) * fps, dx.hypot(dy) * fps / view.width.max(1.0))
    };
    let mut out = Trace {
        fps,
        times: Vec::new(),
        cover: Vec::new(),
        plate: Vec::new(),
        mover: Vec::new(),
        edge: Vec::new(),
        cuts: Vec::new(),
        drawn: DrawnPace::default(),
    };
    if count == 0 {
        return out;
    }
    let first = view.frame_at(from);
    let last = view.frame_at(to).max(first);
    let mut previous: Option<&ViewItem> = None;
    for i in first..=last {
        let mut through = 1.0;
        let mut plate: Option<(&ViewItem, f64, f64)> = None;
        let mut mover: Option<Moving> = None;
        for item in &pictures {
            let opacity = f64::from(item.samples.opacity[i]);
            if opacity < 0.05 {
                continue;
            }
            let on_frame = share(view.visible_box_at(item, i));
            if item.opaque && on_frame >= PLATE_SHARE {
                through *= 1.0 - opacity.min(1.0);
                if opacity >= 0.5 && plate.is_none_or(|(p, _, _)| item.z > p.z) {
                    let (scale, speed) = rates(item, i);
                    plate = Some((item, scale, speed));
                }
                continue;
            }
            if opacity < 0.3 || on_frame < 0.01 {
                continue;
            }
            let (scale, speed) = rates(item, i);
            if scale.abs() < STILL_SCALE && speed < STILL_SPEED {
                continue;
            }
            if mover.as_ref().is_none_or(|m| on_frame > m.share) {
                mover = Some(Moving {
                    name: name(item),
                    scale,
                    speed,
                    share: on_frame,
                });
            }
        }
        let mut edge: Option<(String, f64)> = None;
        for item in &edge_items {
            if let Some(s) = edge_sliver(view, item, i, &coverers)
                && edge.as_ref().is_none_or(|e| s > e.1)
            {
                edge = Some((name(item), s));
            }
        }
        let time = view.times[i];
        // A cut: the top plate changes in one frame (a dissolve changes it gradually).
        if let (Some((now, _, _)), Some(before)) = (plate, previous)
            && now.id != before.id
            && i > 0
        {
            let snapped_in = now.samples.opacity[i - 1] < 0.05;
            let snapped_out =
                before.samples.opacity[i - 1] >= 0.95 && before.samples.opacity[i] < 0.05;
            if snapped_in || snapped_out {
                out.cuts.push((time, name(before), name(now)));
            }
        }
        previous = plate.map(|p| p.0);
        out.times.push(time);
        out.cover.push(1.0 - through);
        out.plate.push(plate.map(|(item, scale, speed)| Moving {
            name: name(item),
            scale,
            speed,
            share: 1.0,
        }));
        out.mover.push(mover);
        out.edge.push(edge);
    }
    out
}

fn pct(value: f64) -> String {
    format!(
        "{}{}%/s",
        if value >= 0.0 { "+" } else { "" },
        (value * 100.0).round()
    )
}

/// A finding's verdict for the trace: its span and the first part of its message.
pub struct CameraFinding {
    pub rule: String,
    pub error: bool,
    pub at: f64,
    pub until: Option<f64>,
    pub message: String,
}

/// The trace as text (`traceText`): one line a step, quiet steps merged; `marks` (cues and
/// findings, as [time, words]) are noted on their step, camera findings in full. Returns the text
/// and, when it was cut short, the time the rest starts.
pub fn trace_text(
    trace: &Trace,
    marks: &[(f64, String)],
    findings: &[CameraFinding],
) -> (String, Option<f64>) {
    let step = TRACE_STEP;
    let start = trace.times.first().copied().unwrap_or(0.0);
    let end = trace.times.last().copied().unwrap_or(0.0);
    struct Step {
        at: f64,
        quiet: bool,
        still: String,
        line: String,
    }
    let mut steps: Vec<Step> = Vec::new();
    let mut k = 0usize;
    loop {
        let at = start + k as f64 * step;
        if at > end + 1e-6 {
            break;
        }
        k += 1;
        let inside = |t: f64| t >= at - 1e-6 && t < at + step - 1e-6;
        let indexes: Vec<usize> = (0..trace.times.len())
            .filter(|&i| inside(trace.times[i]))
            .collect();
        if indexes.is_empty() {
            continue;
        }
        let cover = indexes
            .iter()
            .map(|&i| trace.cover[i])
            .fold(f64::INFINITY, f64::min);
        let score = |m: &Option<Moving>| m.as_ref().map_or(-1.0, |m| m.scale.abs() + m.speed);
        let busiest = indexes.iter().copied().fold(indexes[0], |best, i| {
            if score(&trace.mover[i]) > score(&trace.mover[best]) {
                i
            } else {
                best
            }
        });
        let plate_score = |i: usize| {
            trace.plate[i]
                .as_ref()
                .map_or(0.0, |p| p.scale.abs() + p.speed)
        };
        let plate_index = indexes.iter().copied().fold(indexes[0], |best, i| {
            if plate_score(i) > plate_score(best) {
                i
            } else {
                best
            }
        });
        let plate = &trace.plate[plate_index];
        let mover = &trace.mover[busiest];
        let edge = indexes.iter().filter_map(|&i| trace.edge[i].as_ref()).fold(
            None::<&(String, f64)>,
            |best, e| match best {
                Some(b) if b.1 >= e.1 => Some(b),
                _ => Some(e),
            },
        );
        let edge_frames = indexes.iter().filter(|&&i| trace.edge[i].is_some()).count();
        let mut notes: Vec<String> = Vec::new();
        for (time, from, to) in &trace.cuts {
            if inside(*time) {
                notes.push(format!("cut {time:.2}s {from}>{to}"));
            }
        }
        for time in &trace.drawn.cuts {
            if inside(*time) {
                notes.push(format!("cut {time:.2}s inside the drawn picture"));
            }
        }
        for f in findings {
            let first = f.at.max(start);
            if !inside(first) {
                continue;
            }
            let span = match f.until {
                Some(until) => format!("{}-{}s", f.at, until),
                None => format!("{}s", f.at),
            };
            let head = f
                .message
                .split(": ")
                .next()
                .unwrap_or("")
                .split(" while ")
                .next()
                .unwrap_or("");
            notes.push(format!(
                "{} {} {span}: {head}",
                if f.error { "E" } else { "W" },
                f.rule
            ));
        }
        if let Some((name, share)) = edge
            && edge_frames as f64 / trace.fps >= EDGE_NOTE - 1e-6
        {
            notes.push(format!(
                "edge {name} {:.1}% of frame for {:.2}s",
                share * 100.0,
                edge_frames as f64 / trace.fps
            ));
        }
        let in_step: Vec<&(f64, String)> = marks.iter().filter(|(t, _)| inside(*t)).collect();
        for level in ["E", "W"] {
            let mut rules: Vec<&str> = Vec::new();
            for (_, words) in &in_step {
                if let Some(rule) = words.strip_prefix(&format!("{level} "))
                    && !rules.contains(&rule)
                {
                    rules.push(rule);
                }
            }
            if !rules.is_empty() {
                notes.push(format!("{level}: {}", rules.join(" ")));
            }
        }
        for (_, words) in &in_step {
            if !(words.starts_with("E ") || words.starts_with("W ")) {
                notes.push(words.clone());
            }
        }
        let drawn = (trace.drawn.most_changed(at, at + step)).filter(|s| DrawnPace::moves(*s));
        let still_box = |p: &Moving| p.scale.abs() < STILL_SCALE && p.speed < STILL_SPEED;
        let changes = |share: f64| format!("drawn, {}% changes", (share * 100.0).round().max(1.0));
        let plate_words = match plate {
            Some(p) if drawn.is_some() && still_box(p) => {
                format!("{} {}", p.name, changes(drawn.unwrap_or_default()))
            }
            Some(p) if still_box(p) => {
                format!("{} still", p.name)
            }
            Some(p) => format!("{} {} {:.2}w/s", p.name, pct(p.scale), p.speed),
            None => drawn.map_or_else(|| "none".to_string(), changes),
        };
        let quiet = mover.is_none() && drawn.is_none() && notes.is_empty();
        let still = format!(
            "{}plate {plate_words}",
            if cover < 0.98 {
                format!("cover {cover:.2} | ")
            } else {
                String::new()
            }
        );
        let mover_words = match mover {
            Some(m) => format!(
                "mover {} {} {:.2}w/s {}%",
                m.name,
                pct(m.scale),
                m.speed,
                (m.share * 100.0).round()
            ),
            None => "no mover".to_string(),
        };
        let tail = if notes.is_empty() {
            String::new()
        } else {
            format!(" | {}", notes.join("; "))
        };
        steps.push(Step {
            at,
            quiet,
            still,
            line: format!("{at:.1} cover {cover:.2} | plate {plate_words} | {mover_words}{tail}"),
        });
    }
    let mut lines: Vec<String> = Vec::new();
    let mut index = 0;
    while index < steps.len() {
        let entry = &steps[index];
        if !entry.quiet {
            lines.push(entry.line.clone());
            index += 1;
            continue;
        }
        let mut stop = index;
        while stop + 1 < steps.len()
            && steps[stop + 1].quiet
            && steps[stop + 1].still == entry.still
        {
            stop += 1;
        }
        lines.push(if stop > index {
            format!(
                "{:.1}-{:.1} quiet | {}",
                entry.at,
                end.min(steps[stop].at + step),
                entry.still
            )
        } else {
            entry.line.clone()
        });
        index = stop + 1;
    }
    let mut text = String::new();
    let mut cut_at = None;
    for line in lines {
        if text.len() + line.len() + 1 > TRACE_CHARS {
            cut_at = line
                .split([' ', '-'])
                .next()
                .and_then(|n| n.parse::<f64>().ok());
            break;
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&line);
    }
    (text, cut_at)
}

/// The text `look {mode:"motion"}` gives in the original (`motionLook`): the head line, the trace
/// and, when cut short, the call for the rest. `findings` are the scene's check findings.
#[allow(clippy::too_many_arguments)]
pub fn motion_look_text(
    view: &CheckView,
    doc: &Document,
    scene_ref: &str,
    from: f64,
    to: f64,
    findings: &[Finding],
    codes: &AgentCodes,
    drawn: DrawnPace,
) -> String {
    motion_look(view, doc, scene_ref, (from, to), findings, codes, drawn).0
}

/// What `look {mode:"motion"}` gives (`motionLook`): its text and the graph (`motionGraphImage`)
/// with the check findings, cues and beats marked.
pub fn motion_look(
    view: &CheckView,
    doc: &Document,
    scene_ref: &str,
    (from, to): (f64, f64),
    findings: &[Finding],
    codes: &AgentCodes,
    drawn: DrawnPace,
) -> (String, Trace, Vec<GraphMark>, Vec<CameraFinding>) {
    let mut trace = motion_trace(view, from, to, codes);
    trace.drawn = drawn;
    let shown: Vec<&Finding> = findings
        .iter()
        .filter(|f| f.at.is_some() && !f.waived && f.severity != Severity::Info)
        .collect();
    let camera: Vec<CameraFinding> = shown
        .iter()
        .filter(|f| CAMERA_RULES.contains(&f.rule.as_str()))
        .filter_map(|f| {
            let at = f.at?;
            (f.until.unwrap_or(at) >= from && at <= to).then(|| CameraFinding {
                rule: f.rule.clone(),
                error: f.severity == Severity::Error,
                at,
                until: f.until,
                message: f.message.clone(),
            })
        })
        .collect();
    // A finding or cue is noted once in the text; beats and camera findings are not marks.
    let mut marks: Vec<(f64, String)> = Vec::new();
    let mut add = |time: f64, words: String| {
        if !marks
            .iter()
            .any(|(t, w)| *w == words && (t - time).abs() < 0.5)
        {
            marks.push((time, words));
        }
    };
    for f in &shown {
        if CAMERA_RULES.contains(&f.rule.as_str()) {
            continue;
        }
        let level = if f.severity == Severity::Error {
            "E"
        } else {
            "W"
        };
        add(f.at.unwrap_or(0.0), format!("{level} {}", f.rule));
    }
    for cue in doc.cues.iter().flatten() {
        if cue.time.is_finite()
            && !matches!(cue.kind, CueKind::Beat | CueKind::Onset | CueKind::Accent)
        {
            add(cue.time, format!("cue {}", cue.name));
        }
    }
    let (lines, more) = trace_text(&trace, &marks, &camera);
    let head = format!(
        "motion {scene_ref} {}\u{2013}{}s from the model (no render). Each 0.5 s: cover (1 = full-frame pictures cover the frame), plate (the top full-frame picture: scale rate, speed in frame widths/s; \"drawn, 34% changes\" = a program changes that share of the picture in about half a second), the biggest other mover, an edge sliver (0.1 s or more), notes: camera findings in full (lone_zoom, edge_linger, transition_dip, cut_mid_move; check has their fixes). look {{mode:\"frames\", from}} shows every frame.",
        sec(from),
        sec(to)
    );
    let rest = more
        .map(|m| format!("\nmore: look {{mode:\"motion\", from:{m}, to:{}}}", sec(to)))
        .unwrap_or_default();
    // The graph marks every finding and cue; beats are ticks (the rhythm's when no beat cues).
    let mut graph: Vec<GraphMark> = shown
        .iter()
        .map(|f| GraphMark {
            time: f.at.unwrap_or(0.0),
            kind: MarkKind::Finding,
        })
        .collect();
    let cues: Vec<_> = doc
        .cues
        .iter()
        .flatten()
        .filter(|c| c.time.is_finite())
        .collect();
    for cue in &cues {
        let beat = matches!(cue.kind, CueKind::Beat | CueKind::Onset | CueKind::Accent);
        graph.push(GraphMark {
            time: cue.time,
            kind: if beat { MarkKind::Beat } else { MarkKind::Cue },
        });
    }
    if let Some(rhythm) = &doc.rhythm
        && rhythm.bpm > 0.0
        && !cues.iter().any(|c| matches!(c.kind, CueKind::Beat))
    {
        let mut time = if rhythm.offset.is_finite() {
            rhythm.offset
        } else {
            0.0
        };
        while time <= to {
            if time >= from {
                graph.push(GraphMark {
                    time,
                    kind: MarkKind::Beat,
                });
            }
            time += 60.0 / rhythm.bpm;
        }
    }
    (format!("{head}\n{lines}{rest}"), trace, graph, camera)
}

/// What a mark on the motion graph is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MarkKind {
    Beat,
    Cue,
    Finding,
}

/// A time marked on the motion graph.
pub struct GraphMark {
    pub time: f64,
    pub kind: MarkKind,
}

const GRAPH_BACK: [u8; 4] = [0x10, 0x11, 0x14, 255];
const GRAPH_LANE: [u8; 4] = [0x16, 0x18, 0x1d, 255];
const INK_COVER: [u8; 4] = [255, 255, 255, 255];
const INK_PLATE: [u8; 4] = [0x2e, 0xc4, 0xb6, 255];
const INK_MOVER: [u8; 4] = [0xff, 0x7a, 0x59, 255];
const INK_EDGE: [u8; 4] = [0xff, 0xd2, 0x3f, 255];
const INK_BEAT: [u8; 4] = [0x5b, 0x60, 0x70, 255];
const INK_CUE: [u8; 4] = [0x7f, 0xb7, 0xff, 255];
const INK_TEXT: [u8; 4] = [0xb8, 0xbc, 0xc4, 255];
const INK_FINDING_SPAN: [u8; 4] = [255, 70, 70, 71];
/// The graph's width in pixels.
pub const GRAPH_WIDTH: u32 = 1200;

/// The lane a camera finding's span is shaded on: transition_dip on cover, lone_zoom on scale,
/// cut_mid_move on speed, edge_linger on edge.
fn finding_lane(rule: &str) -> Option<usize> {
    match rule {
        "transition_dip" => Some(0),
        "lone_zoom" => Some(1),
        "cut_mid_move" => Some(2),
        "edge_linger" => Some(3),
        _ => None,
    }
}

/// The graph (`motionGraphImage`): four lanes over time (cover; scale rate of plate and mover;
/// their speed; edge sliver share) with cuts, beats, cues and findings marked; camera findings
/// shade their span red on their lane.
pub fn motion_graph_image(
    trace: &Trace,
    marks: &[GraphMark],
    findings: &[CameraFinding],
) -> Result<kino_render_gpu::ffmpeg_pipe::RgbaFrameBuffer, kino_render_gpu::RenderError> {
    type Series<'a> = ([u8; 4], Box<dyn Fn(usize) -> f64 + 'a>);
    let plate_scale = |i: usize| trace.plate[i].as_ref().map_or(0.0, |m| m.scale.abs());
    let mover_scale = |i: usize| trace.mover[i].as_ref().map_or(0.0, |m| m.scale.abs());
    let plate_speed = |i: usize| trace.plate[i].as_ref().map_or(0.0, |m| m.speed);
    let mover_speed = |i: usize| trace.mover[i].as_ref().map_or(0.0, |m| m.speed);
    let lanes: Vec<(&str, f64, bool, Vec<Series>)> = vec![
        (
            "cover (0-1)",
            1.0,
            false,
            vec![(INK_COVER, Box::new(|i: usize| trace.cover[i]))],
        ),
        (
            "scale rate |%/s| plate / mover (0-150)",
            1.5,
            false,
            vec![
                (INK_PLATE, Box::new(plate_scale)),
                (INK_MOVER, Box::new(mover_scale)),
            ],
        ),
        (
            "speed (frame widths/s) plate / mover (0-2)",
            2.0,
            false,
            vec![
                (INK_PLATE, Box::new(plate_speed)),
                (INK_MOVER, Box::new(mover_speed)),
            ],
        ),
        (
            "edge: sliver % of frame (0-15)",
            0.15,
            true,
            vec![(
                INK_EDGE,
                Box::new(|i: usize| trace.edge[i].as_ref().map_or(0.0, |e| e.1)),
            )],
        ),
    ];
    let width = GRAPH_WIDTH;
    let (left, right, top, lane_height, lane_gap, axis) = (12.0, 12.0, 52.0, 110.0, 26.0, 30.0);
    let height = top + lanes.len() as f32 * (lane_height + lane_gap) + axis;
    let mut canvas = LookCanvas::new(width, height as u32, GRAPH_BACK)?;
    let w = width as f32;
    let start = trace.times.first().copied().unwrap_or(0.0);
    let end = (start + 1.0 / trace.fps.max(1.0)).max(trace.times.last().copied().unwrap_or(0.0));
    let x = |time: f64| left + ((time - start) / (end - start)) as f32 * (w - left - right);
    for (index, (title, most, fill, series)) in lanes.iter().enumerate() {
        let y0 = top + index as f32 * (lane_height + lane_gap);
        let y1 = y0 + lane_height;
        canvas.fill_rect(left, y0, w - left - right, lane_height, GRAPH_LANE);
        canvas.draw_text(title, left as i32 + 4, y0 as i32 - 20, 2, INK_TEXT);
        for (color, value) in series {
            let points: Vec<[f32; 2]> = trace
                .times
                .iter()
                .enumerate()
                .map(|(i, time)| {
                    let share = (value(i) / most).min(1.0) as f32;
                    [x(*time), y1 - share * lane_height]
                })
                .collect();
            if *fill {
                let mut shape = points.clone();
                if let (Some(first), Some(last)) = (points.first(), points.last()) {
                    shape.push([last[0], y1]);
                    shape.push([first[0], y1]);
                }
                let mut faded = *color;
                faded[3] = 153;
                canvas.fill_polygon(&shape, faded);
            } else {
                for pair in points.windows(2) {
                    let (a, b) = (pair[0], pair[1]);
                    canvas.stroke_line(a[0], a[1], b[0], b[1], 2.0, *color, None);
                }
            }
        }
    }
    let bottom = top + lanes.len() as f32 * (lane_height + lane_gap) - lane_gap;
    for f in findings {
        let Some(lane) = finding_lane(&f.rule) else {
            continue;
        };
        let (a, b) = (f.at.max(start), end.min(f.until.unwrap_or(f.at + 0.1)));
        if b < a {
            continue;
        }
        let y = top + lane as f32 * (lane_height + lane_gap);
        let span = (x(b) - x(a) + 2.0).max(3.0);
        canvas.fill_rect(x(a) - 1.0, y, span, lane_height, INK_FINDING_SPAN);
    }
    for mark in marks {
        if mark.time < start || mark.time > end {
            continue;
        }
        let at = x(mark.time);
        if mark.kind == MarkKind::Beat {
            canvas.fill_rect(at, bottom + 2.0, 1.0, 6.0, INK_BEAT);
            continue;
        }
        let ink = if mark.kind == MarkKind::Finding {
            INK_EDGE
        } else {
            INK_CUE
        };
        canvas.stroke_line(at, top, at, bottom, 1.0, ink, Some(&[3.0, 3.0]));
    }
    for (time, _, _) in &trace.cuts {
        let at = x(*time);
        canvas.stroke_line(at, top - 4.0, at, bottom, 2.0, INK_COVER, None);
    }
    // The time axis: a label about every 100 px.
    let span = end - start;
    let tick = [0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 20.0]
        .into_iter()
        .find(|value| span / value * 100.0 <= f64::from(width))
        .unwrap_or(30.0);
    let mut time = (start / tick).ceil() * tick;
    while time <= end + 1e-6 {
        canvas.fill_rect(x(time), bottom + 10.0, 1.0, 5.0, INK_TEXT);
        let label = format!("{}s", (time * 100.0).round() / 100.0);
        canvas.draw_text(&label, x(time) as i32 + 3, bottom as i32 + 14, 2, INK_TEXT);
        time += tick;
    }
    canvas.draw_text(
        "white: cover, cuts \u{b7} teal: plate \u{b7} orange: mover \u{b7} red: camera findings \u{b7} yellow: edge, findings \u{b7} blue: cues \u{b7} grey ticks: beats",
        left as i32 + 4,
        8,
        1,
        INK_TEXT,
    );
    Ok(canvas.into_rgba())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moving(name: &str, scale: f64, speed: f64) -> Option<Moving> {
        Some(Moving {
            name: name.into(),
            scale,
            speed,
            share: 0.4,
        })
    }

    #[test]
    fn trace_text_merges_quiet_steps_and_notes_cuts_and_findings() {
        let fps = 10.0;
        let times: Vec<f64> = (0..30).map(|i| f64::from(i) / fps).collect();
        let n = times.len();
        let plate = |name: &str| {
            moving(name, 0.0, 0.0).map(|mut m| {
                m.share = 1.0;
                m
            })
        };
        let trace = Trace {
            fps,
            plate: (0..n)
                .map(|i| plate(if i < 20 { "L1" } else { "L2" }))
                .collect(),
            mover: (0..n)
                .map(|i| {
                    if (20..25).contains(&i) {
                        moving("L3", 0.2, 0.5)
                    } else {
                        None
                    }
                })
                .collect(),
            cover: vec![1.0; n],
            edge: vec![None; n],
            cuts: vec![(2.0, "L1".into(), "L2".into())],
            times,
            drawn: DrawnPace::default(),
        };
        let findings = [CameraFinding {
            rule: "lone_zoom".into(),
            error: true,
            at: 2.1,
            until: None,
            message: "L3 zooms 20% over still footage L2 at 2.10s.".into(),
        }];
        let (text, more) = trace_text(&trace, &[(0.6, "cue drop".into())], &findings);
        assert_eq!(more, None);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "0.0 cover 1.00 | plate L1 still | no mover");
        assert_eq!(
            lines[1],
            "0.5 cover 1.00 | plate L1 still | no mover | cue drop"
        );
        assert_eq!(lines[2], "1.0-2.0 quiet | plate L1 still");
        // A program that fills a still box and draws a move and a cut in it.
        let mut film = trace;
        film.drawn = DrawnPace {
            cuts: vec![1.2],
            changed: vec![(0.0, 0.5, 0.0), (0.9, 1.4, 0.34)],
        };
        let (drawn, _) = trace_text(&film, &[], &findings);
        let drawn: Vec<&str> = drawn.lines().collect();
        assert_eq!(drawn[0], "0.0 cover 1.00 | plate L1 still | no mover");
        assert_eq!(
            drawn[2],
            "1.0 cover 1.00 | plate L1 drawn, 34% changes | no mover | cut 1.20s inside the drawn picture"
        );
        assert!(lines[3].starts_with("2.0 cover 1.00 | plate L2 still | mover L3 +20%/s 0.50w/s 40% | cut 2.00s L1>L2; E lone_zoom 2.1s: L3 zooms 20% over still footage L2 at 2.10s."), "{}", lines[3]);
    }
}
