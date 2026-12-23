# How the kino app looks and behaves

The design of the native Mac app (`crates/kino-ui`), read from the code. The numbers live in
`crates/kino-ui/src/theme.rs` (colors, sizes) and `crates/kino-ui/src/motion.rs` (movement): when a
number here differs from the code, the code is right. What the dashboard is for:
[agent-first-plan.md](agent-first-plan.md#5-the-dashboard).

## 1) Screens

| Screen | What is on it | Code |
| --- | --- | --- |
| Home | The question "what's the edit?", the prompt box, tools to add, and your projects as pictures. The pictures float at the bottom; a click lines them up in one row. | `new_video.rs`, `home_shelf.rs`, `home_tools.rs` |
| Editor | The video, the timeline across the full width under it, and the side panel beside the video. There is no top bar: the title and the buttons stand on the background. | `shell_layout.rs`, `stage.rs`, `timeline.rs`, `drawer.rs` |
| Full window video | The video over the whole window, with one play bar. Play never forces it. | `shell_film.rs`, `stage_film.rs` |
| Filming | A red frame and the running time while the camera records, one strip per clip in the timeline's place, and buttons to pause, stop, change the address or film a clip again. | `shell_shoot.rs`, `stage_shoot.rs`, `shoot_row.rs` |
| Settings | One page of tiles. Each tile draws its setting as it is now; a click opens it in place with every option. | `settings.rs`, `settings_tiles.rs`, `settings_panels.rs` |

The stage changes by itself with the work: a new video, the live picture, a question, a reference,
the storyboard, or the page or app kino is filming. The side panel holds the chat, your notes, the
agent's steps and its questions. Menus and dialogs open over the screen they belong to
(`overlays.rs`).

Every command is in the list behind `Cmd+K`, and in the chat's note box behind `/`. Its rows come
from one place: `overlays::palette_commands`.

## 2) Look

**2A Colors.** Near-black with a silver-white accent on the dark theme, pale gray with dark silver
on the light theme.

| Name | Dark | Light | For |
| --- | --- | --- | --- |
| `bg0` | `#06080b` | `#f3f5f7` | The window |
| `fg0` | white | `#0a0f14` | Words |
| `accent` | `#e8f1fa` | `#22303e` | What is picked, the playhead |
| `err` | `#ff6b61` | `#b3261e` | A problem |
| `rec` | `#f0281c` | same | Recording |

- One soft light lies behind the whole window (`light_field.rs`). It sits low while an agent edits
  and at the side panel when it is your turn. Only a problem gives it a color, a dark red.
- Boxes are soft fills, not outlines. Outlines appear only with macOS "Increase contrast". Fills
  turn solid with "Reduce transparency".
- The video is always shown whole, also when paused, without a drawn border.
- No color marks a state on its own: every state has words.

**2B Type.** IBM Plex Sans Condensed for everything, JetBrains Mono for code only.

| Use | Size |
| --- | --- |
| Headline | 26 to 36 |
| Section | 22 |
| Choice title | 18 |
| Row title | 15 |
| Body | 14 |
| Compact control | 13 |
| Smallest allowed | 12 |

Facts a person needs, such as the length of the video, are full size and in full-strength ink.

**2C Pictures.** Drawn lettering is for titles and moments, never for a button. Drawings on tiles
and cards are kino's own. No control or panel takes its colors or pictures from the open video.

## 3) Sizes

**3A Parts.** Buttons are 34 high (32 in tight places), rows have 6 between them, panels 12 inside,
pages 20 at the edge (14 below 900 wide). Corners are 10.

**3B Windows.**

| Window width | Layout |
| --- | --- |
| 1160 and up | Video and side panel side by side, timeline under both (in a low window the panel takes the full height) |
| 720 to 1159 | Side panel at full height, timeline under the video |
| Below 720 | One column: the panel goes under the video |

The side panel is 260 to 720 wide and the video never gets narrower than 360 (440 in a wide
window). The edges between the parts can be dragged; a double-click puts them back. Sizes are kept
in `ui-prefs.json`.

## 4) Movement

| What | Time |
| --- | --- |
| Hover comes, goes | 350 ms, 400 ms |
| A menu opens, closes | 210 ms, 130 ms |
| Words change | 420 ms |
| Something new comes in | 550 ms, each next one 35 ms later |
| Going from one page to another | 900 ms |
| The background light moves | 1400 ms |

- Things arrive on `(0.2, 0, 0, 1)`, leave on `(0.4, 0, 1, 1)` and travel on
  `(0.45, 0, 0.1, 1)`. Nothing bounces.
- A page change can turn around at any moment (`shell_pages.rs`).
- Hover and picks never move or resize a box (`ui_rules.rs` checks it).
- A window with nothing moving asks for no frames.
- With reduced motion, things change place at once and fades take 100 ms at most.

## 5) Keys

Single keys work when no text box has the cursor. `?` shows the whole list in the app.

| Key | Does |
| --- | --- |
| `Space`, `,` `.`, `0` | Play or pause, step one frame, go to the start |
| `[` `]`, `{` `}` | Older or newer turn, previous or next scene |
| `1`, `2`, `3` | Video, side panel, timeline |
| `<` `>`, `+` `_` | Zoom the timeline, zoom the video |
| `a`, `d` | Approve, or ask for a redo |
| `h`, `Esc`, `Esc Esc` | Pause the agent, stop it, go back to an earlier note |
| `Cmd+Z` or `u` | Undo the last edit |
| `r`, `x` | Export the final video, cancel an export |
| `f`, `l`, `t` | Follow the agent, mark changes as seen, show raw tool calls |
| `s`, `g`, `b`, `o` | Safe area, grid, layer outlines, full quality frame |
| `F1`, `F2`, `F4` | The video, agents, add a tool |
| `Cmd+K` or `:`, `Cmd+,`, `Cmd+P` | Commands, Settings, projects |
| `Cmd+V` | Add a copied file or picture to the video |

The bindings are in `crates/kino-ui/src/shell.rs`.

## 6) Everyone can use it

- Every control has a name and a role for VoiceOver, and changes are read out
  (`reach.rs`, tested in `screen_reader.rs`).
- Everything works with the keyboard, with a visible focus.
- "Reduce motion", "Reduce transparency" and "Increase contrast" follow macOS; the first two can
  also be set in Settings.

## 7) How it is checked

- `cargo test --locked -p kino-ui`: the layout rules, one control per job on a screen, the names
  VoiceOver reads.
- `cargo test --locked -p kino-ui --test headless_render`: draws every screen offscreen on Metal in
  both themes.
- `kino --snapshot <folder> --drive <script>`: photographs hover, press and movement
  ([rust-architecture.md](rust-architecture.md#unified-kino-binary-modes)).
- The rules for new UI are in [AGENTS.md](../AGENTS.md) (Engineering rules).
