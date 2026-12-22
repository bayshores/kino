//! A whole film as small pictures, from its key frames only. A key frame is stored whole, so
//! FFmpeg reads the others without decoding them: an 8 minute 1080p film takes about 2 seconds.
//! An encoder puts a key frame at most cuts, so the pictures also follow the shots.

use std::path::Path;
use std::process::{Command, Stdio};

use crate::ffmpeg_pipe::{BACKGROUND_THREADS, RgbaFrameBuffer, lower_priority};
use crate::shot_detect::parse_scdet_stderr;
use crate::{FfmpegPipeConfig, RenderError};

/// Pictures read for each one kept, so there is a choice near every moment.
const READ_FOR_EACH: usize = 4;

/// At most `most` key frames spread over `from` to `to` seconds of a video, each `size` big, with
/// their times in the file.
pub fn key_frames(
    config: &FfmpegPipeConfig,
    file: &Path,
    (from, to): (f64, f64),
    (width, height): (u32, u32),
    most: usize,
) -> Result<Vec<(f64, RgbaFrameBuffer)>, RenderError> {
    let long = (to - from).max(0.1);
    let gap = long / (most.max(1) * READ_FOR_EACH) as f64;
    let filter = format!(
        "select='isnan(prev_selected_t)+gte(t-prev_selected_t,{gap:.4})',scale={width}:{height},showinfo=checksum=0"
    );
    let mut command = Command::new(&config.ffmpeg_path);
    lower_priority(&mut command);
    let out = command
        .args(["-hide_banner", "-nostdin", "-nostats", "-v", "info"])
        .args(["-filter_threads", "1", "-threads", BACKGROUND_THREADS])
        .args(["-skip_frame", "nokey", "-ss", &format!("{from:.3}")])
        .args(["-copyts", "-t", &format!("{long:.3}"), "-i"])
        .arg(file)
        .args(["-map", "0:v:0", "-an", "-sn", "-dn"])
        .args(["-fps_mode", "passthrough", "-vf", &filter])
        .args(["-pix_fmt", "rgba", "-f", "rawvideo", "pipe:1"])
        .stdin(Stdio::null())
        .output()?;
    let said = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        let last = said.lines().rev().find(|line| !line.trim().is_empty());
        return Err(RenderError::Render(
            last.unwrap_or("FFmpeg read no key frames").to_string(),
        ));
    }
    let (times, _) = parse_scdet_stderr(&said);
    let bytes = (width * height * 4) as usize;
    let frames = out.stdout.chunks_exact(bytes);
    let read: Vec<(f64, &[u8])> = times.into_iter().zip(frames).collect();
    let times: Vec<f64> = read.iter().map(|(time, _)| *time).collect();
    spread(&times, (from, to), most)
        .into_iter()
        .map(|index| {
            let (time, data) = read[index];
            Ok((time, RgbaFrameBuffer::new(width, height, data.to_vec())?))
        })
        .collect()
}

/// Which of the sorted `times` to keep: the one nearest the middle of each of `most` equal parts.
fn spread(times: &[f64], (from, to): (f64, f64), most: usize) -> Vec<usize> {
    if times.len() <= most {
        return (0..times.len()).collect();
    }
    let part = (to - from) / most as f64;
    let mut kept = Vec::with_capacity(most);
    for index in 0..most {
        let start = from + part * index as f64;
        let near = |at: &usize| (times[*at] - start - part / 2.0).abs();
        let mine = (0..times.len()).filter(|at| (start..start + part).contains(&times[*at]));
        kept.extend(mine.min_by(|a, b| near(a).total_cmp(&near(b))));
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_frames_cover_the_whole_file_with_their_own_times() {
        assert_eq!(spread(&[0.0, 1.0, 2.0, 3.0, 9.0], (0.0, 10.0), 2), [2, 4]);

        // 20 s with a key frame each second; the color turns from red to blue at 10 s.
        let file = std::env::temp_dir().join(format!("kino-keys-{}.mp4", std::process::id()));
        let made = Command::new("ffmpeg")
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg("color=red:s=160x90:r=10:d=10[a];color=blue:s=160x90:r=10:d=10[b];[a][b]concat")
            .args(["-c:v", "libx264", "-g", "10", "-pix_fmt", "yuv420p"])
            .arg(&file)
            .status()
            .is_ok_and(|status| status.success());
        assert!(made, "ffmpeg made no clip");
        let config = FfmpegPipeConfig::default();
        let all = key_frames(&config, &file, (0.0, 20.0), (16, 10), 10).unwrap();
        assert_eq!(all.len(), 10);
        let red = |frame: &RgbaFrameBuffer| frame.data[0] > 150;
        assert!(all.iter().all(|(t, frame)| red(frame) == (*t < 10.0)));
        assert!(all[0].0 < 2.0 && all[9].0 >= 18.0, "{:?}", all[9].0);
        // A part of it, still in the file's own seconds.
        let part = key_frames(&config, &file, (12.0, 16.0), (16, 10), 10).unwrap();
        assert!(part.iter().all(|(t, _)| (11.0..=16.1).contains(t)));
        assert!(part.len() >= 4, "{}", part.len());
        let _ = std::fs::remove_file(file);
    }
}
