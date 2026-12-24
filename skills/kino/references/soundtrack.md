# Soundtrack

Pick music for the story's emotional shape, not genre alone: tone and lane first (driving
electronic, hip-hop, cinematic...), then the song whose shape fits the cut. kino finds, measures
and lines up songs against story beats; you pick and say why. Creative Commons songs
from Wikimedia Commons are always there, plus built-in CC BY 4.0 tracks (sound-library guide);
Openverse and Internet Archive join when the person turns on "Find music and clips online" in Settings. Optional YouTube search via yt-dlp runs only when asked.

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
- Prefer the person's own tracks or CC music. A YouTube track they ask for keeps its source, so they
  can check its rights before publishing.

## Named song

A song the person names is the song: `library {topic:"soundtrack", song:"Night Drive by Example Artist"}`
("Artist - Title", a YouTube link or `yt:<id>` too) finds the upload ("- Topic" first), marks it
picked and measures it in the background; then `project {action:"import", file:"yt:<id>"}` brings in the
whole song with its credit.

## Search

Wikimedia Commons is searched always, Openverse and Internet Archive too with "Find music and clips
online" on in Settings (the person's switch; cached a day). A tempo in the words ("170 bpm") puts the
styles that run near it first; measure to know the real tempo. Commons is often busy: kino asks again for about 10 s, then
uses an older answer; a search that finds no song with all the words lists the closest of kino's own tracks. Pass `source:"youtube"` only when asked to search YouTube via optional yt-dlp.

```json
{"tool":"library","topic":"soundtrack","search":"tense cinematic build, 120 bpm"}
```

`source:"commons"`, `"openverse"`, `"archive"` or `"youtube"` asks only one. Ids are `commons:<id>`, `openverse:<id>`,
`archive:<item>/<file>` or `yt:<id>`.
YouTube results (`source:"youtube"`) skip reviews, live sets, lyric, slowed and mix uploads (unless
asked), repeats, and non-songs (type beats, BPM drills, gameplay, hour mixes). A video keeps 24
candidates; measured, noted and picked songs stay.

## Measure and compare

```json
{"tool":"library","topic":"soundtrack","measure":"<id from the search>"}
```

kino downloads one song at a time (4 min max), finds tempo and beat grid ("130 bpm (or 65)" is the
other octave), loudness (LUFS, and 0 to 100 for each part), sections (intro, build, drop, break, outro), `sound:`
fingerprint (groove; bass, brightness, density, dynamics, vocals 0-100) and vocal spans
(whisper.cpp; a guess without it), then deletes it, keeping a short preview (whole song, or 90 s
build through drop). The reply lines it up to beats: start window holding fit_music's drop with
sections and vocal spans (copy payoff to spine), energy per beat, breaks inside, and shortfall.

Each measured song also gets `fit` 0 to 100, its lane and a few words why. Taste, lane and the
brief decide first; story fit only orders songs inside that (fit = 75% preference, 25% story):
- measure keeps the song's sound as a LAION-CLAP embedding (3 windows of 10 s). Its lane is the
  closest of 10 lane prompts (electronic pop, house, guitar, hip-hop, lo-fi, cinematic, synthwave,
  ambient, folk, trap), after subtracting the pool's average song.
- taste: how close the song is to the nearest liked song minus half its closeness to the nearest
  rejected one. A like counts in every video, a reject only in the video where the person said it:
  the song did not fit there, which says nothing about the next video. Two or more rejects in one
  lane in this video (and no like there) exclude the lane: those songs rank last with "you said no
  to 2 cinematic songs here". The person's own "use" is 90 or more, "no" 15 or less. Songs without
  an embedding compare by tempo and 5 features.
- brief: closeness to `want` minus closeness to each `not` (see below).
- cut (a drawn video without speech, a clip with sound or a moving camera): can this song be cut by
  whole phrases to its own last chord, with the picture following it? The `cut:` line says from
  where and with how many joins; `fit_music {plan:"phrases"}` does it after the import. It is half
  the story score: no clean cut counts 0, and "not known" (the song runs over the 4 min kino
  measures, or was measured before) stands between. The first line says why when a video is not
  checked. It says nothing about the mood: offer three on the real video, the person picks by ear.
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
tempo, fit, energy curve, your verdict and why) and marks songs "use" or "no" (only they can; you
hear it in your inbox): a "use" is kept as their taste, a "no" counts in this video only. Then
import it: `project {action:"import", file:"<the song's id>"}`.

## No music, and the sound stop

A video of 10 s or more with no song under it is never silent by accident:
- `check` warns `no_music` (no audio layer kino hears a beat in, and none playing 30% of the
  video that is not a transcribed voice). Its fix is the next call: a named song, a search or explore.
- The sound stop refuses (`music_first`) until you found and measured 2 songs when that switch is on.
  With it off, use a Commons song, kino's built-in library (`library {topic:"music"}`) or ask: "No music yet:
  name a song or artist, send a track, or keep it silent." A plain approval ("your call", "ok") passes it as
  "silent by the person's call": say exactly that in your final message, never that they asked for silence.
- Search found nothing: `waive_check {code:"no_music", target:"*", reason}`. The person asked
  for silence: add `quote` (their words). Your own waiver never skips measuring found songs.

## See the mix, and hear it in numbers

`look {mode:"audio", from?, to?, layer?}` draws it: frames, every pitch of the mix under them, a row for
each layer, and in words the cuts nothing starts on. Does it fill, thin out and stop where the story does?
A whole song, placed or not: `look {mode:"motion", ref:"sound", layer:"<the import's id or name, or a layer>"}`
gives its tempo, parts with energy, drops, loudest hits, quiet parts and where two pieces join on the beat.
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
{"tool":"library","topic":"soundtrack","like":"yt:sample00005"}
```

It adds up to 12 songs from the mix (filtered like a search, without the seed or
songs the person said no to in this video). `like:""` uses the person's liked YouTube songs (up to 3) as seeds.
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

Optional YouTube explore (only when asked via yt-dlp): kino picks 5 lanes from the brief (skipping
`not` lanes and lanes with two rejects; no brief: varied lanes), pulls songs per lane from
ListenBrainz (open catalog, no key), finds them on YouTube ("Artist - Topic" first) and measures in
the background.

```json
{"tool":"library","topic":"soundtrack","explore":true}
```

`explore:{lanes:4..6, per:2..3}` sets how many; the answer lists them in about a minute. Measuring runs one song at a time (about 20 s each): wait, then
`library {topic:"soundtrack"}` ranks them (a song still "not measured" is not done). Exploring again
skips songs already kept. The person picks the lane on the music tab.
