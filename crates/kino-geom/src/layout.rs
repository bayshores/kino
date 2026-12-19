//! Shared pure layout math: safe zones, focal cover boxes, pan-slack solving,
//! balanced multi-line text wrapping, and collision-free placement inside safe areas.

use crate::BoundingBox;

/// Fractional safe-area inset on each edge of a frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SafeZone {
    pub top: f64,
    pub bottom: f64,
    pub left: f64,
    pub right: f64,
    pub source: &'static str,
}

/// Landscape safe area (5% graphics-safe inset on each side, EBU R95).
pub const SAFE_ZONE_LANDSCAPE: SafeZone = SafeZone {
    top: 0.05,
    bottom: 0.05,
    left: 0.05,
    right: 0.05,
    source: "EBU R95 graphics-safe area, 5% each side",
};

/// Portrait 9:16 safe area matching Reels/TikTok chrome margins.
pub const SAFE_ZONE_PORTRAIT: SafeZone = SafeZone {
    top: 270.0 / 1920.0,
    bottom: 707.0 / 1920.0,
    left: 120.0 / 1080.0,
    right: 120.0 / 1080.0,
    source: "Reels and TikTok interface areas from third-party measurements",
};

/// Square safe area (6% inset on each side).
pub const SAFE_ZONE_SQUARE: SafeZone = SafeZone {
    top: 0.06,
    bottom: 0.06,
    left: 0.06,
    right: 0.06,
    source: "Square social feed safe margin, 6% each side",
};

/// True for a tall portrait frame (aspect ratio at least 1.5x taller than wide).
pub fn is_portrait_frame(width: f64, height: f64) -> bool {
    width > 0.0 && height / width >= 1.5
}

/// True for a roughly square frame (`0.87 <= w/h <= 1.15`).
pub fn is_square_frame(width: f64, height: f64) -> bool {
    if !(width > 0.0 && height > 0.0) {
        return false;
    }
    let ratio = width / height;
    (0.87..=1.15).contains(&ratio)
}

/// Scale factor relative to 1080p short side (`min(w, h) / 1080`).
pub fn frame_scale(width: f64, height: f64) -> f64 {
    width.min(height).max(1.0) / 1080.0
}

/// Select the safe-zone preset matching a frame's orientation.
pub fn safe_zone_for(width: f64, height: f64) -> SafeZone {
    if is_portrait_frame(width, height) {
        SAFE_ZONE_PORTRAIT
    } else if is_square_frame(width, height) {
        SAFE_ZONE_SQUARE
    } else {
        SAFE_ZONE_LANDSCAPE
    }
}

/// Unified pixel safe-area rectangle inside a `(width, height)` frame.
pub fn safe_area(width: f64, height: f64) -> BoundingBox {
    let w_safe = width.max(1.0);
    let h_safe = height.max(1.0);
    let z = safe_zone_for(w_safe, h_safe);
    let x = (z.left * w_safe).ceil();
    let y = (z.top * h_safe).ceil();
    let right = (w_safe * (1.0 - z.right)).floor();
    let bottom = (h_safe * (1.0 - z.bottom)).floor();
    BoundingBox {
        x,
        y,
        width: (right - x).max(1.0),
        height: (bottom - y).max(1.0),
    }
}

/// Compute a full-frame cover rectangle `(x, y, width, height)` with optional subject focus anchor.
/// Focus coordinates are normalized `[0.0, 1.0]` inside the source media.
/// Always fills the frame with zero background gap.
pub fn cover_box(
    src_w: f64,
    src_h: f64,
    frame_w: f64,
    frame_h: f64,
    focus: Option<(f64, f64)>,
    zoom: f64,
) -> (f64, f64, f64, f64) {
    if !(src_w > 0.0 && src_h > 0.0 && frame_w > 0.0 && frame_h > 0.0) {
        return (0.0, 0.0, frame_w.max(0.0).round(), frame_h.max(0.0).round());
    }
    let safe_zoom = if zoom.is_finite() && zoom >= 1.0 {
        zoom
    } else {
        1.0
    };
    let scale = (frame_w / src_w).max(frame_h / src_h) * safe_zoom;
    let width = src_w * scale;
    let height = src_h * scale;
    let (fx, fy) = focus
        .map(|(x, y)| (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)))
        .unwrap_or((0.5, 0.5));
    let (tx, ty) = if focus.is_some() {
        (0.5, 0.42)
    } else {
        (0.5, 0.5)
    };
    let min_x = (frame_w - width).min(0.0);
    let min_y = (frame_h - height).min(0.0);
    let x = (frame_w * tx - fx * width).clamp(min_x, 0.0);
    let y = (frame_h * ty - fy * height).clamp(min_y, 0.0);
    (x.round(), y.round(), width.round(), height.round())
}

/// Result of solving speed-clamped pan slack for a full-frame cover shot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanSlackSolution {
    pub width: f64,
    pub height: f64,
    pub start_x: f64,
    pub start_y: f64,
    pub end_x: f64,
    pub end_y: f64,
    pub zoom: f64,
}

/// Solve a full-frame cover box and speed-clamped pan endpoints over `duration_s`.
///
/// The pan never opens a gap around the frame edges and never moves faster than
/// `max_speed_frac_per_s * frame_diagonal` pixels per second.
pub fn solve_cover_pan_slack(
    src_w: f64,
    src_h: f64,
    frame_w: f64,
    frame_h: f64,
    focus: Option<(f64, f64)>,
    duration_s: f64,
    max_speed_frac_per_s: f64,
) -> PanSlackSolution {
    let base_zoom = 1.04;
    let (bx, by, bw, bh) = cover_box(src_w, src_h, frame_w, frame_h, focus, base_zoom);
    let slack_x = (bw - frame_w).max(0.0);
    let slack_y = (bh - frame_h).max(0.0);
    let diag = (frame_w * frame_w + frame_h * frame_h).sqrt().max(1.0);
    let dur = duration_s.max(0.0);
    let max_speed = max_speed_frac_per_s.clamp(0.0, 0.25) * diag;
    let max_travel = max_speed * dur;

    // Split slack symmetrically around the focus anchor, clamped by max travel.
    let half_x = (slack_x * 0.35).min(max_travel * 0.5);
    let half_y = (slack_y * 0.35).min(max_travel * 0.5);

    let min_x = (frame_w - bw).min(0.0);
    let min_y = (frame_h - bh).min(0.0);
    let mut start_x = (bx - half_x).clamp(min_x, 0.0);
    let mut end_x = (bx + half_x).clamp(min_x, 0.0);
    let mut start_y = (by - half_y).clamp(min_y, 0.0);
    let mut end_y = (by + half_y).clamp(min_y, 0.0);

    // Clamp total diagonal pan distance to max_travel while preserving direction.
    let dx = end_x - start_x;
    let dy = end_y - start_y;
    let dist = (dx * dx + dy * dy).sqrt();
    if dist > max_travel && dist > 1e-6 {
        let ratio = max_travel / dist;
        let mid_x = (start_x + end_x) * 0.5;
        let mid_y = (start_y + end_y) * 0.5;
        start_x = (mid_x - dx * 0.5 * ratio).clamp(min_x, 0.0);
        end_x = (mid_x + dx * 0.5 * ratio).clamp(min_x, 0.0);
        start_y = (mid_y - dy * 0.5 * ratio).clamp(min_y, 0.0);
        end_y = (mid_y + dy * 0.5 * ratio).clamp(min_y, 0.0);
    }

    PanSlackSolution {
        width: bw,
        height: bh,
        start_x: start_x.round(),
        start_y: start_y.round(),
        end_x: end_x.round(),
        end_y: end_y.round(),
        zoom: base_zoom,
    }
}

/// Balanced multi-line text line-breaker minimizing line-width variance and avoiding
/// 1-word orphan bottom lines when wrapping across multiple lines.
pub fn balanced_wrap<F>(text: &str, max_width: f64, measure: F) -> Vec<String>
where
    F: Fn(&str) -> f64,
{
    let limit = max_width.max(1.0);
    let mut lines = Vec::new();
    for para in text.split('\n') {
        let words: Vec<&str> = para.split_whitespace().collect();
        if words.is_empty() {
            lines.push(String::new());
            continue;
        }
        let n = words.len();
        if n == 1 {
            lines.push(words[0].to_string());
            continue;
        }
        // Single-line fast path.
        let full = words.join(" ");
        if measure(&full) <= limit {
            lines.push(full);
            continue;
        }

        // Measure line widths for slices words[i..j] with memoization.
        let mut widths = vec![vec![0.0f64; n + 1]; n];
        for (i, row) in widths.iter_mut().enumerate().take(n) {
            let mut acc = String::new();
            for (j, word) in words.iter().enumerate().skip(i) {
                if !acc.is_empty() {
                    acc.push(' ');
                }
                acc.push_str(word);
                row[j + 1] = measure(&acc);
            }
        }

        // Find minimum greedy line count so we do not add unnecessary extra lines.
        let mut min_lines = 1usize;
        let mut cursor = 0usize;
        while cursor < n {
            let mut end = cursor + 1;
            while end < n && widths[cursor][end + 1] <= limit {
                end += 1;
            }
            cursor = end;
            if cursor < n {
                min_lines += 1;
            }
        }

        // Target width spreads text evenly across min_lines.
        let total_words_width: f64 = widths[0][n];
        let target = (total_words_width / min_lines as f64).min(limit);

        // DP over (line_count, word_index) minimizing squared deviation from target width,
        // plus a strong penalty for a single-word orphan bottom line.
        let inf = f64::INFINITY;
        let mut dp = vec![vec![inf; n + 1]; min_lines + 1];
        let mut prev = vec![vec![0usize; n + 1]; min_lines + 1];
        dp[0][0] = 0.0;

        for k in 1..=min_lines {
            for j in k..=n {
                for i in (k - 1)..j {
                    if !dp[k - 1][i].is_finite() {
                        continue;
                    }
                    let lw = widths[i][j];
                    let over = lw > limit && j > i + 1;
                    if over {
                        continue;
                    }
                    let diff = lw - target;
                    let mut cost = diff * diff;
                    // Extra overflow penalty if a single word is wider than limit.
                    if lw > limit {
                        cost += (lw - limit) * (lw - limit) * 10.0;
                    }
                    // Penalize single-word orphan bottom line when there are multiple lines.
                    if k == min_lines && min_lines > 1 && j - i == 1 {
                        cost += limit * limit * 0.75;
                    }
                    // Slight preference for bottom-heavy / pyramid balance over top-heavy stubs.
                    if k == min_lines && lw < target * 0.5 {
                        cost += (target * 0.5 - lw).powi(2) * 0.5;
                    }
                    let cand = dp[k - 1][i] + cost;
                    if cand < dp[k][j] {
                        dp[k][j] = cand;
                        prev[k][j] = i;
                    }
                }
            }
        }

        if !dp[min_lines][n].is_finite() {
            // Greedy fallback if strict min_lines DP had no feasible path.
            let mut cur = 0usize;
            while cur < n {
                let mut end = cur + 1;
                while end < n && widths[cur][end + 1] <= limit {
                    end += 1;
                }
                lines.push(words[cur..end].join(" "));
                cur = end;
            }
            continue;
        }

        let mut breaks = Vec::with_capacity(min_lines);
        let mut idx = n;
        for k in (1..=min_lines).rev() {
            let start = prev[k][idx];
            breaks.push((start, idx));
            idx = start;
        }
        breaks.reverse();
        for (s, e) in breaks {
            lines.push(words[s..e].join(" "));
        }
    }
    lines
}

fn rect_overlap_area(a: &BoundingBox, b: &BoundingBox, gap: f64) -> f64 {
    let ax0 = a.x - gap;
    let ay0 = a.y - gap;
    let ax1 = a.x + a.width + gap;
    let ay1 = a.y + a.height + gap;
    let ox = (ax1.min(b.x + b.width) - ax0.max(b.x)).max(0.0);
    let oy = (ay1.min(b.y + b.height) - ay0.max(b.y)).max(0.0);
    ox * oy
}

/// Place a box of `(width, height)` inside `safe` without overlapping any box in `occupied`.
/// Starts from `(preferred_x, preferred_y)` clamped to `safe`. If occupied, searches nearby
/// vertical and horizontal candidates inside `safe`, returning the closest free slot (or the
/// least-overlapping slot inside `safe` if the frame is completely full).
pub fn place_without_overlap(
    preferred_x: f64,
    preferred_y: f64,
    width: f64,
    height: f64,
    safe: &BoundingBox,
    occupied: &[BoundingBox],
    gap: f64,
) -> (f64, f64) {
    let max_x = (safe.x + safe.width - width).max(safe.x);
    let max_y = (safe.y + safe.height - height).max(safe.y);
    let clamp_xy = |x: f64, y: f64| (x.clamp(safe.x, max_x), y.clamp(safe.y, max_y));
    let (px, py) = clamp_xy(preferred_x, preferred_y);
    let g = gap.max(0.0);

    let overlaps_any = |x: f64, y: f64| -> f64 {
        let cand = BoundingBox {
            x,
            y,
            width,
            height,
        };
        occupied
            .iter()
            .map(|o| rect_overlap_area(&cand, o, g))
            .sum()
    };

    if overlaps_any(px, py) <= 0.0 {
        return (px, py);
    }

    // Collect candidate positions directly below/above/beside occupied boxes and safe edges.
    let mut xs = vec![
        px,
        safe.x,
        max_x,
        safe.x + (safe.width - width).max(0.0) * 0.5,
    ];
    let mut ys = vec![
        py,
        safe.y,
        max_y,
        safe.y + (safe.height - height).max(0.0) * 0.5,
    ];
    for o in occupied {
        ys.push(o.y + o.height + g);
        ys.push(o.y - height - g);
        xs.push(o.x + o.width + g);
        xs.push(o.x - width - g);
    }

    let mut best_free: Option<(f64, f64, f64)> = None;
    let mut best_fallback = (px, py, overlaps_any(px, py));

    for &raw_y in &ys {
        for &raw_x in &xs {
            let (cx, cy) = clamp_xy(raw_x, raw_y);
            let area = overlaps_any(cx, cy);
            let dist = ((cx - px).powi(2) + (cy - py).powi(2)).sqrt();
            if area <= 0.0 {
                if best_free.is_none_or(|(_, _, bd)| dist < bd) {
                    best_free = Some((cx, cy, dist));
                }
            } else if area + 1e-3 < best_fallback.2
                || ((area - best_fallback.2).abs() <= 1e-3
                    && dist
                        < ((best_fallback.0 - px).powi(2) + (best_fallback.1 - py).powi(2)).sqrt())
            {
                best_fallback = (cx, cy, area);
            }
        }
    }

    if let Some((bx, by, _)) = best_free {
        (bx.round(), by.round())
    } else {
        (best_fallback.0.round(), best_fallback.1.round())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_area_matches_portrait_landscape_square() {
        let port = safe_area(1080.0, 1920.0);
        assert_eq!(port.x, 120.0);
        assert_eq!(port.y, 270.0);
        assert_eq!(port.width, 1080.0 - 240.0);
        assert_eq!(port.height, 1920.0 - 270.0 - 707.0);

        let land = safe_area(1920.0, 1080.0);
        assert_eq!(land.x, 96.0);
        assert_eq!(land.y, 54.0);
        assert_eq!(land.width, 1920.0 - 192.0);
        assert_eq!(land.height, 1080.0 - 108.0);

        let sq = safe_area(1080.0, 1080.0);
        assert!(sq.x > land.x * 0.5);
        assert_eq!(sq.x, (1080.0 * 0.06_f64).ceil());
        assert_eq!(sq.y, (1080.0 * 0.06_f64).ceil());
    }

    #[test]
    fn cover_box_and_pan_slack_never_gap() {
        let (x, y, w, h) = cover_box(1080.0, 1920.0, 1920.0, 1080.0, Some((0.5, 0.2)), 1.0);
        let (_, y_bot, _, _) = cover_box(1080.0, 1920.0, 1920.0, 1080.0, Some((0.5, 0.8)), 1.0);
        assert!(w >= 1920.0 && h >= 1080.0);
        assert!(x <= 0.0 && x + w >= 1920.0);
        assert!(y <= 0.0 && y + h >= 1080.0);
        assert!(
            y > y_bot,
            "focus near top ({y}) should shift crop lower than bottom focus ({y_bot})"
        );

        let sol =
            solve_cover_pan_slack(1920.0, 1080.0, 1920.0, 1080.0, Some((0.5, 0.5)), 2.0, 0.04);
        assert!(sol.width >= 1920.0 && sol.height >= 1080.0);
        assert!(sol.start_x <= 0.0 && sol.start_x + sol.width >= 1920.0);
        assert!(sol.end_x <= 0.0 && sol.end_x + sol.width >= 1920.0);
        let travel = ((sol.end_x - sol.start_x).powi(2) + (sol.end_y - sol.start_y).powi(2)).sqrt();
        let diag = (1920.0_f64.powi(2) + 1080.0_f64.powi(2)).sqrt();
        assert!(travel <= 0.04 * diag * 2.0 + 1.0);
    }

    #[test]
    fn balanced_wrap_avoids_single_word_orphan() {
        // Each char = 10px, space = 10px. Total width of "Build faster video apps today" = 290px.
        // At max_width = 240px, greedy puts 4 words on line 1 ("Build faster video apps") and
        // 1 orphan word ("today") on line 2. Balanced wrap should split 3 + 2 or 2 + 3.
        let lines = balanced_wrap("Build faster video apps today", 240.0, |s| {
            s.len() as f64 * 10.0
        });
        assert_eq!(lines.len(), 2);
        assert!(
            lines[1].split_whitespace().count() >= 2,
            "got lines: {lines:?}"
        );
        // Edge cases: empty input, single word, and oversized single word exceeding max_width.
        assert_eq!(
            balanced_wrap("", 100.0, |s| s.len() as f64 * 10.0),
            vec![""]
        );
        assert_eq!(
            balanced_wrap("Headline", 200.0, |s| s.len() as f64 * 10.0),
            vec!["Headline"]
        );
        let oversized = balanced_wrap("Supercalifragilistic next", 80.0, |s| s.len() as f64 * 10.0);
        assert_eq!(oversized, vec!["Supercalifragilistic", "next"]);
    }

    #[test]
    fn place_without_overlap_moves_clear_inside_safe_area() {
        let safe = safe_area(1920.0, 1080.0);
        let existing = [BoundingBox {
            x: 100.0,
            y: 100.0,
            width: 500.0,
            height: 120.0,
        }];
        let (x, y) = place_without_overlap(100.0, 100.0, 400.0, 80.0, &safe, &existing, 16.0);
        let placed = BoundingBox {
            x,
            y,
            width: 400.0,
            height: 80.0,
        };
        assert_eq!(rect_overlap_area(&placed, &existing[0], 0.0), 0.0);
        assert!(placed.x >= safe.x && placed.y >= safe.y);
        assert!(placed.x + placed.width <= safe.x + safe.width);
        assert!(placed.y + placed.height <= safe.y + safe.height);
    }
}
