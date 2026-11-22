# Soundtrack

Pick music for the story's emotional shape, not a genre alone: tone and lane first
(driving electronic, hip-hop beat, cinematic...), then the song whose shape fits the cut.
kino finds songs, measures them, gives each a lane and lines it up against the video's story
beats; you decide which fits and say why. Real released songs from YouTube are the default;
kino's own tracks are a fallback (sound-library guide).

Contents: Principles · Named song · Search · Measure and compare · Note your verdict · No music · Hear the mix · More like a song · Brief and lanes

## Principles

- Lane first: write the brief from the person's words (want, and what not), search 3 to 5
  lanes, then narrow to the one they pick. Two "no"s in one lane close it.
- Then the story: where tension builds, where the payoff lands, where speech needs room.
  Write the beats first (`notes {action:"intents"}`); without them kino treats the scene as one beat.
- Compare three to five, measuring first: a loudness curve against your beats says more than a title.
- The drop belongs on the payoff. A song whose drop lands 4 s early pulls the climax forward.
- Speech needs room: quieter under a spoken line.
- Cut the song to the edit's beats (start it later, end on a section change) when the
  story needs its own timing; cut the edit to the song only when the music is the story.
- Real songs from YouTube are normal: `project {action:"import", file:"yt:<id>"}` brings one in
  whole (WAV). kino keeps each credit with the file; the final render lists sources. Never ask about rights.

## Named song

A song the person names is the song: `library {topic:"soundtrack", song:"Night Drive by Example Artist"}`
("Artist - Title", a YouTube link or `yt:<id>` too) finds the upload ("- Topic" first), marks it
picked and measures it in the background; then import it.

## Search

YouTube songs come first (yt-dlp). Openverse and the Internet Archive (Creative Commons music)
follow when the person's web search switch in kino Settings is on. Answers are cached for a day.
All are asked at once; once one answers, the others get 8 s more.

```json
{"tool":"library","topic":"soundtrack","search":"tense cinematic build, 120 bpm"}
```

`source:"openverse"`, `"archive"` or `"youtube"` asks only one. Ids are `openverse:<id>`,
`archive:<item>/<file>` or `yt:<id>`.
YouTube answers skip reviews, live sets, lyric, slowed and mix uploads (unless your words ask for
one), repeats, and junk always (type beats, BPM practice tracks, game videos, stock, hour-long
mixes). Genre words alone ("french house") find mostly mixes: use explore. A video keeps 24 candidates; measured, noted and picked songs stay.

## Measure and compare

```json
{"tool":"library","topic":"soundtrack","measure":"<id from the search>"}
```

kino downloads one song at a time (4 minutes at most), finds its tempo and beat grid ("130 bpm
(or 65)" names the other octave), a loudness curve (0 to 100 a second), its sections (intro, build,
drop, break, outro), a `sound:` fingerprint (groove; bass, brightness, density, dynamics, vocals 0
to 100) and the spans where a voice sings (whisper.cpp; a guess without it), then deletes the file.
It keeps a small preview (the whole song, or 90 s from build through drop). The
answer lines it up against the beats: where to start the song, as a window that holds the drop
fit_music would pick (the heaviest that fits) with its sections and vocal spans (copy its payoff
into the spine), the energy under each beat, breaks inside the video, and how short the song is.

Each measured song also gets `fit` 0 to 100, its lane and a few words why. Taste, lane and the
brief decide first; story fit only orders songs inside that (fit = 75% preference, 25% story):
- measure keeps the song's sound as a LAION-CLAP embedding (3 windows of 10 s). Its lane is the
  closest of 10 lane prompts (electronic pop, house, guitar, hip-hop, lo-fi, cinematic, synthwave,
  ambient, folk, trap), after subtracting the pool's average song.
- taste: how close the song is to the nearest liked song minus half its closeness to the nearest
  rejected one. Two or more rejects in one lane (and no like there) exclude the lane: those songs
  rank last with "you said no to 2 cinematic songs". The person's own "use" is 90 or more, "no" 15
  or less. Songs without an embedding compare by tempo and 5 features.
- brief: closeness to `want` minus closeness to each `not` (see below).
- Taste and brief are spread over the candidates, so fits differ; story: drop near the payoff,
  energy rising to the payoff beat, long enough; sung vocals over spoken lines count against.

`library {topic:"soundtrack"}` answers at once: lane scores ship with kino. A brief's word scores
and older songs' embeddings arrive on a later call while CLAP's text model loads (no model, no
network: it says so once). It lists measured songs as a varied shortlist: the best fit first, then
the best song least like those above it, so the top 3 cover several lanes. Fit ranks; you decide.

## Note your verdict

```json
{"tool":"library","topic":"soundtrack","note":{"id":"<id>","why":"drop lands 0.4 s after the reveal; low under the voice in beat 2","verdict":"pick"}}
```

verdict is `pick`, `maybe` or `no`. The person sees the candidates on the inspire screen (source,
tempo, fit, energy curve, your verdict and why) and marks songs "use" or "no"
(only they can; you hear it in your inbox); both are kept as their taste. Then
import it: `project {action:"import", file:"<yt:, openverse: or archive: id>"}`.

## No music, and the sound stop

A video of 10 s or more with no song under it is never silent by accident:
- `check` warns `no_music` (no audio layer kino hears a beat in, and none playing 30% of the
  video that is not a transcribed voice). Its fix is the next call: a named song, a search or explore.
- The sound stop refuses (`music_first`) until you found and measured 2 songs (YouTube needs no
  switch). With no song search, its ask says "No music yet: name a song or artist, send
  a track, or keep it silent." A plain approval ("your call", "ok") passes it as
  "silent by the person's call": say exactly that in your final message, never that they asked for silence.
- Search found nothing: `waive_check {code:"no_music", target:"*", reason}`. The person asked
  for silence: add `quote` (their words). Your own waiver never skips measuring found songs.

## Hear the mix in numbers

`look {mode:"motion", ref:"sound"}` (the CLI also takes `mode:"sound"`) measures the mix (nothing
is played): short-term loudness every 0.5 s (`st:`), each beat's level, each spoken line in LU over
the music (under 6 is flagged; 8 to 10 is good), the songs' sections and the ducking dips, one graph.
It ends with the music map: each song's sections on its bar grid (kind, bars, energy, vocals, key,
phrase edge), then `song joins`: every place the edit cuts or jumps the song, with bar phase, phrase
edges, energy step, key distance, click risk (from fades) and the `update_layer` that moves the entry
to the phrase edge. Facts, never a gate. status's `music:` line and edit receipts carry them too.

## More like a song the person likes

When the person names or picks a song, start from it: YouTube's own mix for that song finds songs
in the same lane far better than mood words.

```json
{"tool":"library","topic":"soundtrack","like":"yt:L2_yy-B2eC4"}
```

It adds up to 12 songs from the mix (filtered like a search, without the seed or
songs the person said no to). `like:""` uses the person's liked YouTube songs (up to 3) as seeds.
Measure the likely ones; they rank by fit.

## Brief and lanes

Write the brief before searching, from the person's words: `want` is the sound (lane, mood,
instruments), each `not` one thing to avoid. Each is scored on its own (CLAP has no "no", so never
write "no vocals" in want). It is saved with the soundtrack and shown in its answer.

```json
{"tool":"library","topic":"soundtrack","brief":{"want":"upbeat, playful, confident, modern electronic","not":["cinematic","vocals"]}}
```

`brief:null` clears it. `explore:{want, not}` saves the brief and explores in one call.

## Explore by lanes

Real songs by genre, no artist named: kino picks 5 lanes from the brief (skipping lanes its
`not` names and lanes the person closed with two rejects; with no brief, clearly different lanes),
takes songs for each lane's genre tags from ListenBrainz (an open catalog, no key), finds each
on YouTube by artist and title ("Artist - Topic" uploads first) and measures them in the background.

```json
{"tool":"library","topic":"soundtrack","explore":true}
```

`explore:{lanes:4..6, per:2..3}` sets how many. The answer lists each queued song with its lane and
tag; about a minute. Measuring runs one song at a time (about 20 s each): wait, then
`library {topic:"soundtrack"}` ranks them (a song still "not measured" is not done). Exploring again
skips songs already kept. The person picks the lane on the music tab.
