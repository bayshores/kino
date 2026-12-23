# Render

Contents: Render ladder and queue (batch exports: workspace reference)

Videos and stills come from `render` (the person sees each job in the dashboard). `out` is an
absolute folder; the file in it is named after the project. A path with an extension (`.../cut.mp4`) is
the file itself. The `kino` command resolves a relative path or `~`. A file this project's own
render wrote, unchanged since, is replaced. Any other file there asks the person first
(`awaiting_approval`, exit code 1): nothing was rendered, and the answer offers a free name.

## Render ladder and queue

- For explicit rough review, `render {preview:"fast", from:10, to:15, wait:true}` uses
  draft quality, at most 640px on the long side and 15fps, no motion blur or dither.
  A lower requested `fps` or `options.draftWidth` wins. Omit the range for a complete fast draft. Fast review is not motion-quality approval.
- `from` and `to` select one draft video's scene-clock interval. Give both, within the scene,
  with normal playback and no `options.duration`. The interval snaps outward to whole frames;
  replies include the actual `range`. Pictures and sound preserve their original timing;
  caption sidecars start at zero. With `quality:"final"` a range of up to 5 s is an excerpt at
  final quality: a look at the quality, not the film, so the film's gates do not run, and the
  receipt and the file name (`cut-excerpt-1.5s-3s.mp4`) say excerpt. Non-video formats reject ranges.
- Excerpts skip rendering the rest of the movie. Repeating an unchanged excerpt reuses its
  checked export. A changed scene invalidates that file cache, including edits outside the range.
  Export the complete draft or final after approving excerpts, to check joins and audio.

- `render {action:"start", quality:"final", out, wait:true}` once `check` shows 0 errors (a real edit: 0 defect warnings) and
  `look {mode:"review"}` has shown every moment. Its receipt ends with Open notes (taste warnings, moments not reviewed, critic lines), never a refusal for them. With `wait:true` it
  answers when the file is checked; if the render takes longer, it says it is still running:
  then `render {action:"wait"}` until it returns the file. Use `quality:"draft"` only
  if you need to see real motion. A final's answer ends with one `publish:` line and a `.credits.txt` beside the file (guide workspace).
- Past the build, status (and the answer to the last stop) says `to final: 1) … N) render final`,
  and a refused final names every gate still open. From the first build on, check's counts line adds `a final render also needs: <gate by name> (<tool action>), ...` (nothing when none is open), and, for the style bible, `worth doing before a final render, which does not wait on it: ...`. If the bible's fonts differ from the screen, that second line names the layers and a refusal gives two calls, your choice: `notes brief` to update the bible to the screen, or `set_font` to set those layers back (every caption line in that face). Text set back to a wide face from a condensed one can wrap: read the edit receipt's `text_wrap`. Plan them all at once, in that order
  (stops, intents, fixes, check, review, versus): a fix redoes what comes after. The viewer,
  the critic and the direction lock are advice: a final render does not wait on them.
- `quality:"draft"` is half each scene dimension by default (even video sizes) at 30fps; `fps`
  sets another rate up to 30 (the footage's 24 or 25). `width` and `height` (a box the picture
  fits) or `size` (`"720p"`, `"1080p"`, `"4k"`, `"1280x720"` or `"full"`) draw it at that size, up to
  the scene's, and it stays a draft (30fps or less, no blur or dither); `size` wins over `width`. They work in `options`
  or beside quality: `kino render quality=draft width=1920 height=1080`. The receipts name the size.
  `quality:"final"` uses full dimensions and `fps` (default 30; 23.976, 29.97 and 59.94 for
  editing apps and broadcast, or `options:{fps:"30000/1001"}`), `motionBlur:0.5` (two shutter
  samples) and `dither:true`. `motionBlur:0`, `dither:false` turn them off. Unwaived errors (in a real edit, a brief and over 30 layers or 10+ in 15 s+, non-taste warnings too) block final, and so do the video's open stops (`stops_open`:
  ask them in order, or the person allows them in settings; drafts still render). Saved
  reduced-motion choices stay in effect.
- Motion blur comes from how layers move while the shutter is open. By default each frame
  draws as many samples as the fastest move in the picture (a floor under a camera too) needs
  for the copies to sit at most 8 px apart (2 to 32), so a fast move smears evenly;
  `motionSamples:2..16` fixes the count (2 shows a fast move as two copies). Each sample is one
  more draw of the frame: where a fly-over takes 32, `motionSamples:8` takes a quarter of the time. Footage keeps the picture of the frame's own time, as `look` shows it. The shutter stops at a cut: where a layer,
  a scene or a program's clip starts or ends, each frame shows only its own side. The dashboard, its cached
  playback and `look` show a preview of the blur; a final png shows the real one:

```json
{"action":"start","quality":"final","format":"png","options":{"time":1.2,"shutterAngle":180,"motionSamples":8}}
```
- `scene:"all"` exports up to 20 scenes as separate files. Unchanged scenes reuse checked
  files, even after a restart, and a draft mp4 redraws only the 2 s segments an edit reaches
  (`R of T segments reused`). `wait` reports `cachedScenes`, `redrawnScenes` and `files` with
  checks. Use the returned job ID:

```json
{"action":"start","scene":"all","quality":"draft","format":"mp4"}
{"action":"queue"}
{"action":"wait","job":"R1"}
```

- `queue` lists recent jobs; `status` shows one; `cancel` stops work (a job that already
  finished answers `Nothing to cancel` with its saved files). Two exports run at once. Restart
  interrupted jobs to reuse finished scenes; job history persists.
- Formats: mp4, webm, mov, gif, png, jpeg, apng, png-sequence (ZIP), lottie (native vector canvas;
  no blur/dither). `options` passes transparent, profile, loop, GIF quality, PNG time, imageDPIRatio.
  A jpeg still (`.jpg`) takes a png's options plus `quality` 1..100 (default 90); clear areas
  take the scene background, else black; `transparent:true` is refused.
- MP4 only: `options:{videoEncoder, videoQuality}` replace the person's export settings for
  one render. A final aims at 28 Mbit/s at 1080p30, 42 at 1080p60 and 79 at 4K30 ("high");
  "standard" is half of that, "small" a quarter. For more or less, `videoQuality` also takes the
  Mbit/s itself, 1 to 200: `options:{videoQuality:40}`. The answer says the file's size, length
  and Mbit/s. `videoEncoder` is "auto", "software" (libx264) or a hardware family:
  "videotoolbox" (Mac), "nvenc", "qsv", "amf" or "vaapi". A named encoder that does not work on
  this computer is an error that lists the others that do. One that works here but not at this
  file's size encodes it with libx264, and `wait` says why, for example `encoded with libx264
  (NVENC cannot encode frames this small: 128x72)`:

```json
{"action":"start","quality":"draft","format":"mp4","options":{"duration":1,"videoEncoder":"software","videoQuality":"high"}}
```

- The graphics card, frames at once and memory to leave free are the person's dashboard
  settings; you cannot change them. `wait` says what drew each file and what encoded it, such as `drawn on Apple M3 Pro (Metal) (graphics card), 1 frame at once; encoded
  with h264_videotoolbox, standard quality`. A `graphics-card-not-used`
  warning means the processor drew although this computer has a card: tell the person
  (docs/running.md says how).
- File checks cover dimensions, frames, duration, codec, audio-stream offset and sound peak
  where supported. A master limiter keeps exported sound at or under -1 dBTP true peak,
  measured after AAC or Opus encoding: when encoding pushed a peak over, the render turns the
  sound down once to fit (the video is not encoded again) and `wait` says by how much. Before it, every mp4, webm or mov (drafts too) brings the
  whole mix (after ducking) to a loudness target: options:{loudness} auto (default: the median
  LUFS of two or more measured references saved for their sound, kept inside -18 to -9, each named
  in the receipt; with fewer, the receipt says why none counts and a song-led
  mix keeps the song's own LUFS when over -14, else -14), a number from -30 to -6 LUFS
  (`loudness:-10`: 'target -10 asked'), web (-14), podcast (-16), broadcast (-23),
  off (top-level `loudness` too); wait says why. `audioLoudness` warns 0.5 LU off target.
  An unmeasured reference: the auto receipt names `library {topic:"inspire", name:"measure yt:..."}`.
  Over 6 dB of limiting only on brief peaks (0.3 s each, 5% in all, lone hits not counted), else
  the gain holds: `sound: -10.3 LUFS, 0.8 LU under (target -9.5 asked, held under: ...)`. A song's
  own hits holding it need a louder-mastered song.
  Without a target, a mix that would clip gets a warning naming the moment and the sounds playing:
  lower them. Every clipping place: `check`'s `mix:` line (its xN clears a place with
  `loudness:"off"`; sound reference).
- Drafts and finals (mp4, webm, mov) list each cut's brightness and hue jump and each section's
  brightness range, read from the rendered file, beside your measured references' (older ones:
  `library {topic:"inspire", name:"measure <id>"}`).
- Final video audits compare each decoded frame with its renderer frame and measure audio;
  unsupported checks are explicit. GIF can merge frames; PNG ZIPs have no timing metadata.
- It also compares each decoded frame with the renderer frames beside it.
  When 8 or more frames in a row look like a neighbour, the file runs a frame early or late
  (a frame was dropped or repeated) and the render fails, naming the first and last frame.
  A picture that does not change cannot show a shift. That is an encoding fault, not your scene:
  render again; if it fails again, report the message and the scene. If the message says the
  encoder may have dropped detail, render again with the `videoQuality` or `videoEncoder` it names.
