# kino Rust + GPUI Consolidated UX Specification

**Target**: Native macOS desktop app built with Rust + GPUI (`crates/kino-ui` + `crates/kino-app`).
**Goal**: Consolidate kino's 14 secondary screens, 7 drawer tabs, and 6 modals/popovers into one calm, avant-garde, zero-confusion desktop experience ("Screening" direction) while preserving 100% of kino's capabilities, keyboard shortcuts (`F1` to `F4`, `Cmd+K`, `:commands`), and compatibility with the parallel `first-open-redesign` Stage Themes and 5 Tahoe liquid-glass docks.

---

## Non-Negotiable UI & Copy Invariants (Design Memory Contract)

Every GPUI view, component, and PR in `crates/kino-ui` must enforce these rules:

1. **Reuse exact sizes, never invent ad-hoc pixels**: Before creating a row, button, switch, or panel, reuse the shared token/component in `crates/kino-ui/src/theme.rs` and `crates/kino-ui/src/components/`.
2. **Visual screenshot verification before "done"**: Every UI change is verified against offscreen Metal PNG captures (`VisualTestAppContext` / `kino --snapshot`) in **both Dark and Light themes** across all 3 breakpoints (`>= 1160px`, `720..1159px`, `< 720px`) on both an empty project and a populated project. Check: equal row heights, shared left edge and baseline, equal gaps, zero clipping or overflow, zero duplicate labels, zero window-level scrollbars.
3. **Desktop app first**: Check every screen and interaction in the native GPUI desktop app, never in a web browser.
4. **Minimal foreground, avant-garde character**: Centered stage frame; agent's current tool call as one plain sentence under it (yellow text in dark mode, `#121212` black text on `#f7d417` yellow fill in light mode); Bricolage Grotesque + DM Mono (plus JetBrains Mono for box/braille glyphs); dark/light theme toggle with smooth 600ms circular reveal (0ms under Reduce Motion); **zero purple**.
5. **Strict edge alignment & zero margin clutter**: Everything under the stage (Voice line, transport row, timeline/strip) locks strictly to the video frame's left and right edges. Nothing floats in the side margins. The window itself never scrolls; only designated inner containers scroll.
6. **Clean typography & zero AI-slop tells**: No handwriting or script fonts. Never stack a small colored uppercase eyebrow/kicker label over a big headline. No small uppercase letterspaced metadata labels. No `"A · B · C"` dot-separated label strings.
7. **Plain, low-text copy**: Show `"Agent"` (or `"Agent 1"`, `"Agent 2"` for multiple), never invented agent names like `"Nova"`. Remove any control that duplicates an always-visible control. Buttons carry a clear word and are 32 to 36px tall (except topbar icon-only slots). No `"connected"` / `"reconnect"` / `"MCP"` jargon in normal foreground UI. Omit empty sections completely (never draw headings over `"None yet."`).
8. **Ask video questions inside kino**: Storyboard approvals, song length, cut picks, and stops happen inside the kino desktop app's Unified Decision Overlay, never pushed back to a terminal.
9. **Fixed ink contrast**: Text on fixed-color fills (`yellow`, agent identity colors) always uses fixed ink tokens (`on_yellow = #121212`, `on_who = #121212`) that never invert in light mode.
10. **Icon identity**: 3D chrome Mobius film loop rendered in Blender (no letter marks, no yellow app icon).

---

## 1. Before -> After Surface Consolidation Table

### Architecture Summary: From 27 Fragmented Surfaces to 1 + 1 + 3

The old Electron dashboard accumulated **14 secondary screens + 7 drawer tabs + 6 modals/popovers = 27 distinct surfaces**. The consolidated GPUI architecture collapses them into:

- **1 Morphing Stage ("Your video")** with 5 automatic states: `New Video`, `Live Stage`, `Decision Overlay`, `Reference`, and `Storyboard`.
- **1 Slim 3-View Drawer** (`Chat`, `Activity`, `Project`) docked right of the video on `>= 1160px` or below on `720..1159px`.
- **3 Secondary Screens** (`Projects`, `Studio`, `Settings`) reached from the topbar or keyboard, each with a `"Your video"` return button in the topbar (`F1`).
- **Lightweight Utility Overlays** (`Cmd+K` / `:` Command Palette, `?` Shortcuts Overlay, Share Popover, Anchored Popovers, Confirm Dialog, Drop Overlay).

### 1A. Old 14 Secondary Screens (+ Boot & Foot) -> Consolidated GPUI Destination

| # | Old Surface (`frontend/dashboard/`) | Consolidated GPUI Destination | What Changes & Why |
|---|---|---|---|
| 1 | `projects` (`ProjectsScreen`) | **Secondary Screen 1: `Projects`** | Kept as dedicated screen (Active / Trash segmented toggle, poster cards, `j`/`k`/`Enter`/`y`/`Delete` + undo toast, `"New video"` button). Drops heavy bordered "New project" tile; uses stage gutter `clamp(24, 3vw, 48)`. |
| 2 | `settings` (`SettingsScreen`, 9 sections + upcoming Appearance) | **Secondary Screen 3: `Settings`** (6 sections) | Merged 10 sections into 6 logical left-nav sections (`1 Appearance`, `2 Agents`, `3 Stops & Approvals`, `4 Export & Render`, `5 Storage`, `6 Updates`) + quiet footer links (`Studio`, `Shortcuts ?`). Absorbs Crew start/limits/timers into `Agents`. |
| 3 | `turn` (`TurnScreen`) | **Drawer -> `Activity` (inline Turn Diff)** | Clicking any turn or running `:turn T3` expands the before/after visual diff and `u` Undo inline inside `Activity` (or stage split preview if wide), eliminating a whole dead-end screen. |
| 4 | `variants` (`VariantsScreen`) | **Morphing Stage -> `Decision Overlay` (Visual Grid mode)** | Unified with `Try` and `Pick`: question on top, lettered A/B/C/D tiles, own `"Pick A"` buttons, `1-6` / `r` reject with note. Zero separate screen to learn. |
| 5 | `approval` (`ApprovalScreen`) | **Morphing Stage -> `Decision Overlay` (Action Approval mode)** | Renders the pending permission ask inside the same consistent decision frame (question on top, context card, `Allow once` / `Always allow` / `Not yet` + optional note via `Tab`). Single-action urgent asks can still be answered in 1 click from the Voice bar. |
| 6 | `stop` (`StopScreen` + `stops.jsx`) | **Morphing Stage -> `Decision Overlay` (Checkpoint Stop mode)** | Storyboard, rough-cut, color, and sound checkpoints use the exact same stage decision header and action bar (`Approve`, `Approve with note`, `Redo with note`; `A`/`D` remain disabled on stops). |
| 7 | `board` (`BoardScreen`) | **Morphing Stage -> `Storyboard` mode** | In-stage proportional filmstrip + shot selector (`j`/`k`) + `c` shot note, sharing the stage frame and topbar without jumping to an isolated full screen. |
| 8 | `try` (`TryScreen`: SketchRound, ClipRound, QuestionRound) | **Morphing Stage -> `Decision Overlay` (Sketch / Clip / Question modes)** | Preserves the owner-approved Round 4 layout verbatim: question on top in the agent's yellow line, lettered A/B/C options with individual `"Pick A"` buttons, watched sketch large on left and others stacked right, yellow span bar over timeline. |
| 9 | `crew` (`CrewScreen`, `F2`) | **Drawer -> `Activity` (auto `Crew` mode when 2+ agents) + `Settings > Agents`** | Owner asked: *"I never use the crew page what is it even for?"* Daily multi-agent controls (Watch, Hold, Stop, message-to) appear automatically in `Activity` only when 2+ agents run; rarely used start-helper, timers, and budget limits move to `Settings > Agents`. |
| 10 | `inspire` (`InspireScreen` + `inspireLive.jsx`, `F3`) | **Morphing Stage -> `Reference` mode (live) + Secondary Screen 2: `Studio` (`References` tab)** | Live agent reading takes the stage automatically when Follow agent is on (cuts or waveform + words, never a stock thumbnail). Browsing saved references, music, sounds, and agent ideas lives in `Studio -> References`. |
| 11 | `library` (`LibraryScreen`, `F4`) | **Secondary Screen 2: `Studio` (`Library` tab)** | Unified with `References` inside one searchable `Studio` screen with a clean 2-item segmented switcher (`Library` | `References`). Looping preview + `"Ask for this"` composer preserved. |
| 12 | `brief` (`BriefScreen`) | **Drawer -> `Project` tab** | Eliminates the confusing duplication between `SessionPane` and `BriefScreen`. One live `Project` view shows Brief, Plan, Checks, Stops, Media, and Renders, omitting every empty section. `"Add files"` and `"Message agent"` sit on the facts line; no second Render button. |
| 13 | `help` (`HelpScreen`) | **Utility Overlay: `?` Shortcuts Sheet** | Lightweight centered overlay (`?` toggles, `Esc` closes) so checking a key never navigates away from your video. |
| 14 | `transcript` (`TranscriptScreen`) | **Drawer -> `Activity` (`Raw calls` toggle)** | Power-user raw tool call log becomes a clean toggle inside `Activity` (`t` shortcut opens `Activity` in raw mode), removing a whole screen most users never touch. |
| + | `BootScreen` | **Native GPUI instant shell** | Native Rust binary boots in `< 350ms` directly into `New Video` or last project; `BootScreen` only renders if storage fails to open (with Retry). |
| + | `PageFoot` | **Removed (replaced by Topbar `"Your video"` + live Render chip)** | Eliminates bottom-bar clutter on the 3 secondary screens; active render progress and `"Your video"` (`F1`) stay in one consistent place in the topbar. |

### 1B. Old 7 Drawer Tabs (`AgentPane`) -> Slim 3-View Drawer

| # | Old Tab (`agentPane.jsx`) | Consolidated Drawer View | Consolidation Rationale |
|---|---|---|---|
| 1 | `chat` (`ChatView`) | **`Chat`** (Default View 1) | Keeps chronological conversation, inline collapsible work steps, active agent header (`Stop` / `Sign in`), `"+"` Studio Picker, and `"Comment on frame"` button. |
| 2 | `notes` (`LogPane` notes) | **Merged into `Chat`** | Frame-pinned notes and share-link comments appear inline in `Chat` with clickable `0:04` timestamp chips and filter chip (`All` / `Frame notes`). Zero split between "chat" and "notes". |
| 3 | `agent` (`AgentView` / `CrewView`) | **`Activity`** (View 2) | Live tool calls with hover `See` and `Undo`, expandable facts, and automatic multi-agent `Crew` bar when 2+ agents work. |
| 4 | `log` (`LogPane` edits/turns) | **Merged into `Activity`** | Turns group calls chronologically inside `Activity` with expandable diff preview and 1-click `Undo`. |
| 5 | `seen` (`SeenPane` looks) | **Merged into `Activity` (inline lightbox)** | Clicking `See` on a call (or `:seen`) opens the inspected frame filmstrip inline inside `Activity` (fixing the old cut-off `SeenDrawer` bug). |
| 6 | `session` (`SessionPane`) | **`Project`** (View 3) | Shows Brief, Plan, Stops, Media (`Add files`), and Renders (with Finder reveal), strictly omitting every empty section. |
| 7 | `checks` (`LogPane` checks) | **Merged into `Project`** | Quality checks appear as a compact section inside `Project` (with badge count on the `Project` tab and statusline link) that jumps straight to the frame on click. |

**Idle Rail Behavior**: When no agent has worked for 2 minutes and nothing waits for the user, the side drawer quietly folds to a slim `36px` edge rail (when not explicitly pinned open by the topbar `Chat` button), maximizing stage breathing room.

### 1C. Old 6 Modals & Popovers -> Consolidated GPUI Overlays

| # | Old Modal / Popover | Consolidated GPUI Surface | What Changes |
|---|---|---|---|
| 1 | `CommandLine` (`Cmd+K` / `:`) | **Command Palette Overlay** | Unchanged trigger (`Cmd+K` toggles, `:` opens). Single pure-Rust fuzzy + typed parser dispatching identical GPUI `Action`s. |
| 2 | `ConfirmBox` | **Inline `Voice` Confirm + Compact Confirm Dialog** | Turn undo and quick actions confirm inline inside the `Voice` bar; destructive actions (archive project, revoke share link, stop agent) use one compact centered GPUI dialog (`y`/`n`/`Esc`). |
| 3 | `JudgeBox` (blind 2-frame) | **Morphing Stage -> `Decision Overlay` (Blind Compare mode)** | Uses the unified decision shell (`1`, `2`, `=`, `s`, `Esc`), revealing which frame is yours vs reference at completion. |
| 4 | `PickBox` (blind dual-video) | **Morphing Stage -> `Decision Overlay` (Blind Sync Video mode)** | Uses the unified decision shell on one synced clock (`Space`, `1`, `2`, `=`, `0`, `a`/`b` solo sound, `Esc`, optional word chips + note). |
| 5 | `ShareBox` | **Anchored Share Popover** | Stays anchored under the topbar Share icon (`Watch` / `Comment` segmented role, label input, copy-on-create URL, revoke list). |
| 6 | Anchored Popovers (`ProjectSwitcher`, `RenderMenu`, PromptBox 3 pickers, Chat `"+"` Studio Picker) + `Tooltip` + `DropTargetOverlay` | **Shared GPUI `AnchoredPopover`, `Tooltip`, and `DropOverlay`** | One viewport-clamped popover primitive (`gap: 4px`, `edge: 8px`, auto-flip above/below). `ProjectSwitcher` lists recent 6 projects + `New video`, `All projects`, `Studio` (`F4`). (`Brief & files` moves to the `Project` drawer tab so the switcher stays lean.) |

### 1D. Seamless Legacy Compatibility (`F1` to `F4`, `:commands`, `Cmd+K`)

Zero muscle memory is broken, and zero tab words appear in the topbar:

| Legacy Input | Consolidated Behavior |
|---|---|
| `F1` | Returns to **Morphing Stage ("Your video")** from any secondary screen or overlay. |
| `F2` | If 2+ agents are active: opens `Your video` with Drawer on **`Activity` (Crew mode)**. If 0 or 1 agent: opens **`Settings > Agents`** (where helper limits, timers, and start-helper live). |
| `F3` | Opens **`Studio`** on the **`References`** segmented view. |
| `F4` | Opens **`Studio`** on the **`Library`** segmented view. |
| `Cmd+K` / `:` | Opens **Command Palette** with all 23 catalog commands + typed arguments. |
| `?` | Toggles **Shortcuts Overlay** without leaving the current screen. |
| `1`, `2`, `3` | Focuses Stage (`1`), toggles/focuses Drawer (`2`), focuses Timeline (`3`). |
| `:chat`, `:notes` | Opens Drawer -> **`Chat`** (`:notes` activates the `Frame notes` filter chip). |
| `:agent`, `:log`, `:seen`, `:transcript`, `t` | Opens Drawer -> **`Activity`** (`:seen` opens inspected frames lightbox; `:transcript` / `t` toggles raw calls view). |
| `:session`, `:checks`, `:brief` | Opens Drawer -> **`Project`** (`:checks` scrolls to Checks section). |
| `:turn T3` | Opens Drawer -> **`Activity`** expanded on Turn `T3` with before/after visual diff + `u` undo. |
| `:variants`, `:picks`, `:try` | Opens Morphing Stage -> **`Decision Overlay`** in the matching mode. |
| `:board`, `:storyboard` | Switches Morphing Stage -> **`Storyboard`** mode. |
| `:projects` (`:p`), `:settings` (`:s`), `:inspire`, `:library` (`:lib`), `:crew` | Opens `Projects`, `Settings`, `Studio (References)`, `Studio (Library)`, or `F2` destination respectively. |
| `:theme [dark\|light]`, `:dark`, `:light` | Switches theme with 600ms circular reveal (0ms under Reduce Motion). |
| `:render`, `:export [draft\|final] [mp4\|webm\|mov\|gif]`, `:cancel`, `:hold [note]`, `:release`, `:follow`, `:shares`, `:safe`, `:grid`, `:boxes`, `:mark seen`, `:note <text>`, `:open <id>` | Dispatches the exact same GPUI `Action`s with zero behavior changes. |

---

## 2. Exact Shared Component & Geometry Inventory

All dimensions below are copied directly from finished kino surfaces (`dashboard.css`, `stage.css`, `timeline.css`, `settings.css`, `tries.css`, and `first-open-redesign` Stage Theme packs) so every GPUI view shares one mathematical rhythm.

### 2A. Layout & Geometry Constants (`crates/kino-ui/src/theme.rs`)

| Constant | Exact Value | Where Used |
|---|---|---|
| `TOPBAR_H` | `52.0 px` | Topbar shell height (macOS hidden-inset titlebar drag strip). |
| `MAC_TRAFFIC_LIGHT_POS` | `(18.0, 19.0) px` | Native macOS traffic light origin (`TitlebarOptions`). |
| `MAC_LEFT_PAD` | `90.0 px` (`84.0 px` at `<900px`; `GUTTER` in fullscreen) | Left clearance in Topbar so brand never collides with traffic lights. |
| `BTN_H` | `34.0 px` (settings/inline compact: `32.0 px`; voice/pick primary: `36.0 px`) | Every worded button (meets 32-36px rule). |
| `ICON_BTN_W` | `36.0 px` (`34.0 px` at `<1100px`, `32.0 px` at `<900px`) | Topbar icon-only slots (Share, Settings, Theme). |
| `VOICE_MIN_H` | `52.0 px` (`40.0 px` when bottom drawer open) | Under-stage Voice line / `StageNoteField` row, padding `8px 0 4px`. |
| `TRANSPORT_H` | `40.0 px` (`36.0 px` when bottom drawer open) | Play, timecode, frame-step `<`/`>`, and right-aligned reaction/note marks. |
| `TIMELINE_OPEN_H` | `clamp(250px, 28vh, 350px)` (`clamp(220px, 31vh, 250px)` at `h<=740`; `clamp(180px, 30vh, 210px)` at `h<=620`) | Expanded full timeline inside crisp `1px solid line` hairline border. |
| `TIMELINE_HEADER_H` | `26.0 px` | Timeline zoom bar (`-`, `+`, Fit) inside timeline border. |
| `TIMELINE_RULER_H` | `36.0 px` (`30.0 px` lane background start) | Sticky time ruler + playhead triangle (`9x7 px`) + `2px` playhead line. |
| `TIMELINE_ROW_H` | `18.0 px` | Every layer row and story/agent sub-lane (exact whole-row scroll clipping). |
| `TIMELINE_LABEL_W` | `clamp(116px, 12vw, 192px)` (`14.5ch..24ch`) | Sticky left layer-name column with `1px solid line` right hairline divider. |
| `TIMELINE_BAR_H` | `7.0 px` (top offset `5.0 px`) | Layer duration bar inside 18px track lane. |
| `SHOT_STRIP_AUDIO_H` | `12.0 px` (`8.0 px` top margin; `3.0 px` yellow agent-work underline) | Compact shot strip mode when full timeline is folded. |
| `DRAWER_SIDE_W` | `clamp(400px, calc(100vw - 2*GUTTER - 32px - stage_w), 520px)` | Right-docked 3-view drawer on `>= 1160px`, gap `SIDE_GAP = 32.0 px`. |
| `DRAWER_RAIL_W` | `36.0 px` | Idle-folded slim edge rail after 2 minutes of inactivity. |
| `DRAWER_TAB_BAR_H` | `32.0 px` (tab chips `28.0 px` height, `0 10px` pad, `2px` gap) | 3-tab switcher (`Chat`, `Activity`, `Project`). |
| `ACTIVITY_ROW_MIN_H` | `38.0 px` (`16px` icon, `10px` column gap, `24x24px` chevron) | Single agent tool-call row in `Activity`. |
| `STATUSBAR_H` | `30.0 px` (`26.0 px` quiet Screening mode) | Bottom statusline: playback clock, checks link, live dot, hold chip. |
| `SETTINGS_NAV_W` | `240.0 px` (content max `960.0 px`, `28px` top pad) | Left sticky section navigation in `Settings`. |
| `SETTINGS_NAV_ITEM_H` | `35.0 px` (`32.0 px` horizontal wrap at `<= 960px`) | Section nav item row height. |
| `SETTINGS_ROW_MIN_H` | `48.0 px` (`7px 0` pad, `24px` col gap, `1px solid line_soft` bottom) | Standard setting row (`label` left, `control` right). |
| `DECISION_MAX_W` | `780.0 px` (text questions) / `1080.0 px` (media tiles/sketches) | Centered Decision Overlay width; choice rows `min_h: 78px`, letter badge `38x38px` (`32x32px` on sketches). |
| `GUTTER` | `clamp(24px, 3vw, 48px)` (`14px` at `<900px`) | Consistent horizontal outer padding across Topbar, Stage, and Secondary Screens. |
| `GAP` / `INSET` | `GAP = 6.0 px`, `INSET = 14.0 px` | Standard spacing and pane inset. |
| `RADIUS` | `0.0 px` (Screening chrome & hairline panels); `16.0..24.0 px` (Tahoe liquid-glass New Video docks & capsules) | Crisp architectural edges on editing chrome; tactile Tahoe frosted glass on New Video & capsule pills. |

### 2B. Typography Scale (Bundled `.ttf`/`.otf` via `cx.text_system().add_fonts`)

Convert `.woff2` to `.ttf`/`.otf` for GPUI CoreText registration before opening any window:

| Role | Font Family | Size / Line-Height | Weight | Notes |
|---|---|---|---|---|
| **Brand wordmark** | `Bricolage Grotesque` | `20px / 20px` | `800` | Tracking `-0.02em`. |
| **Decision Question / Stage Headline** | `Bricolage Grotesque` | `clamp(26px, 1.4vw + 14px, 36px) / 1.18` | `650` | Tracking `-0.024em`. Never has an eyebrow label above it. |
| **Voice Line (working)** | `Bricolage Grotesque` | `22px / 30px` (`18px / 26px` at `<=1339px`) | `500` | Tracking `-0.01em`; yellow text in dark, `#121212` on `#f7d417` in light. |
| **Voice Line (idle/quiet)** | `Bricolage Grotesque` | `16px / 24px` | `400` | Quiet `fg_mid`, no yellow highlight box. |
| **Section Heading (`Settings`, `Project`, `Studio`)** | `Bricolage Grotesque` | `22px / 28px` | `700` | Plain sentence case. |
| **Choice / Row Title** | `Bricolage Grotesque` | `18px / 24px` (decision) / `15px / 22px` (settings) | `600` / `500` | No dot-separated metadata strings. |
| **Body / UI Control** | System UI (`SF Pro Text`) / `Bricolage Grotesque` | `14px / 20px` (`13px` compact tabs/settings controls) | `400` / `500` | `font-variant-ligatures: none`. |
| **Timecode / Mono Badges / Keys** | `DM Mono` | `14px / 18px` (stage clock), `12px` (timestamps/meta), `11px` (ruler/version/chips) | `400` / `500` | Tabular numerals (`tnum`) everywhere. |
| **Box/Braille Micro-Glyphs** | `JetBrains Mono` | `11px..12px` | `400` / `700` | Only for ASCII resolve / braille spinners when needed. |

### 2C. Color Tokens (`KinoTheme`, Zero Purple, WCAG AA Verified)

| Token | Dark Theme | Light Theme | Purpose & Contrast Rule |
|---|---|---|---|
| `bg0` | `#0a0a0a` | `#f4f2ec` | Window canvas background. |
| `well` | `#111110` | `#eceae2` | Raised input wells, timeline lanes, status band. |
| `bg1` | `#181817` | `#e6e3da` | Buttons, hover fills, popovers, cards. |
| `bg2` | `#22221f` | `#dcd8ce` | Active/selected row fill, active topbar toggles. |
| `line` | `#3a3936` | `#c4c0b5` | Primary hairline borders (open timeline outer frame + column divider, buttons). |
| `line_soft` | `#252523` | `#dedbd2` | Subtle row dividers inside lists and settings. |
| `fg0` | `#f2f0ea` | `#121212` | Primary ink. |
| `fg_mid` | `#c9c6be` | `#3a3834` | Secondary labels, nav items, idle voice text. |
| `fg1` | `#a09d96` | `#55524b` | Quiet metadata (>= 4.5:1 on `bg0`, `bg1`, `bg2`). |
| `fg2` | `#85827b` | `#66635c` | Faintest text (>= 4.5:1 on `bg0`; promote to `fg1` on `bg1`/`bg2`). |
| `yellow` | `#f7d417` | `#f7d417` | kino's single brand accent: agent work, waiting asks, playhead, render bar. |
| `accent` | `#f7d417` | `#121212` | Focus rings, active underlines, playhead. |
| `on_accent` | `#121212` | `#f4f2ec` | Text on `accent` fills. |
| `voice` | `#f7d417` | `#121212` | Agent's voice sentence ink. |
| `voice_bg` | `transparent` | `#f7d417` | Agent's voice highlight box (boxed in light mode for legibility). |
| `solid` | `#f2f0ea` | `#121212` | High-emphasis CTA fill (`Render`, active tab, recommended `Pick`). |
| `on_solid` | `#0a0a0a` | `#f4f2ec` | Ink on `solid` fill (>= 16:1 contrast). |
| `ok` | `#6fd3a0` | `#1a6e43` | Done, ready, good mark, live dot. |
| `err` | `#ff5b4f` | `#b8140a` | Error, failed check, failed render. |
| `rec` | `#f0281c` | `#f0281c` | Active screen recording pill (white `#ffffff` ink). |
| `bar` | `#55524d` | `#a3a099` | Inactive timeline layer bar (`#8d96a3` active). |
| **`on_yellow` (FIXED)** | **`#121212`** | **`#121212`** | **Never flips with theme.** Always used on `#f7d417` fills. |
| **`on_who` (FIXED)** | **`#121212`** | **`#121212`** | **Never flips with theme.** Always used on bright agent identity badges/lanes. |

### 2D. Tahoe Liquid-Glass & Stage Theme Tokens (`first-open-redesign` Contract)

GPUI loads the exact self-contained pack folders created by the parallel `first-open-redesign` work (`<theme-id>/{manifest.json, loop.mp4, poster.webp, hero.svg}`) from bundled resources and `<data>/stage-themes/`:

- **10 Core Launch Editions**: `rain-glass` ("what's the edit?"), `still-water` ("put it on screen."), `mist-pine` ("cut starts here."), `silk-shadow` ("roll something good."), `studio-glass` ("say the vision."), `concrete` ("start from scratch."), `seascape` ("what's in your head?"), `long-shutter` ("make it move."), `monolith` ("frame one."), `horizon` ("show me the scene.") + 2 unlockable secret packs (`angel-hour`, `late-night-cut`).
- **5 Tahoe Glass Dock Styles** (`DOCK_LAYOUTS`):
  1. `tahoe-glass`: Single frosted glass dock + refractive `"Make it"` key, mode pills floating cleanly above.
  2. `split-islands`: Two balanced floating glass islands (prompt left, format/agent + `"Roll"` key right).
  3. `two-tier-console`: Prompt bar + `"Start"` key stacked over a lower utility/mode glass shelf.
  4. `sculpted-cradle`: Taller two-row glass cradle for multi-line direction + obsidian `"Go"` keycap.
  5. `whisper-rail`: Slim bottom dock (`"Roll"` key) + floating right-edge vertical mode rail.
- **GPU & Accessibility Discipline**:
  - `WindowBackgroundAppearance::Blurred` for Tahoe vibrancy; `loop.mp4` plays via zero-copy `AVPlayerLooper` -> GPUI `surface()` ONLY while on `New Video` with window visible, immediately paused when hidden or when a visual scene opens.
  - `hero.svg` (up to 959 paths) rasterized once via `resvg` at HiDPI scale and cached as a `RenderImage`.
  - Dark-layer scrim slider `0..70%` (`default 22%`) guarantees hero and dock readability.
  - **Reduce Motion**: Always shows static `poster.webp` (never starts `AVPlayerLooper`), all transitions = `0ms`.
  - **Reduce Transparency**: Replaces frosted glass docks and Tahoe topbar capsules with opaque `well`/`bg1` + `1px solid line` borders.

### 2E. Motion Tokens & Responsive Breakpoints

- **Motion Tokens**: `T_FAST = 120ms`, `T_UI = 180ms`, `T_PANEL = 260ms`, `THEME_REVEAL = 600ms` (radial reveal from click origin). Easing: enter `(0.16, 1, 0.3, 1)`, move `(0.22, 1, 0.36, 1)`, exit `(0.4, 0, 1, 1)`. All collapse to `0ms` under macOS `Reduce Motion`.
- **Breakpoint 1: Wide Desktop (`w >= 1160px`)**:
  - Topbar shows full worded controls: `kino` + version badge + `ProjectSwitcher` | (center multi-agent chips only if 2+ agents) | `Update` (if ready) + `External app` badge (if active) + `Timeline` + `Chat` + `Follow agent [✓]` + `Rec` (if recording) + `Hold` + `Share` + `Settings` + `Theme` + `Render ▾`.
  - `Timeline` starts **open** automatically on windows `>= 1160x760` (`18px` rows + hairline outer border + name/track vertical hairline).
  - 3-View Drawer docks on the **right** (`400..520px`, `32px` gap), aligned cleanly to the top of the video frame and bottom of the timeline.
- **Breakpoint 2: Medium Desktop (`720px <= w <= 1159px`)**:
  - 3-View Drawer opens **below** the stepped-back video frame (`list-open` layout), keeping video, voice, controls, drawer, and strip locked to the same center column edges.
  - `Timeline` starts folded to the compact shot strip (one click to open).
  - At `< 1100px`: center chips hide, topbar padding tightens (`gap: 6px`). At `< 900px`: `Timeline`, `Chat`, `Hold` collapse to `32px` icon buttons (keeping tooltips and shortcuts); `Follow agent` keeps its checkbox + words.
- **Breakpoint 3: Narrow / Compact (`w < 720px`)**:
  - Vertical stack inside a single scrolling body (window chrome stays fixed): Waiting Decision banner -> Stage + Transport -> collapsible Project summary -> Chat & Notes composer. Alpha version badge hides to prevent overflow.

---

## 3. Trademark & Plain-Language Naming Audit

### Direct Answer: Is "Rive" a Copyrighted / Trademarked Name?

**Yes.** "Rive" is a registered trademark of Rive, Inc. (trademark law, rather than copyright, is what protects product names). Bundling and running the MIT-licensed `@rive-app/canvas-advanced-single` runtime so kino can open `.riv` files is completely permitted as long as we keep the MIT license text in `THIRD_PARTY_NOTICES.md` and `Help > Bundled licenses & sources`. **However**, naming a kino button, starter chip, or library capability `"Rive animation"` uses someone else's trademark as a product feature name and can imply official affiliation, while also confusing beginners who do not know what "Rive" means.

**Rule for kino's UI**: Name features after **what they do in plain English** (and include the file extension like `.riv` or `.glb` only where file import/format compatibility matters). Keep third-party project and library names inside `THIRD_PARTY_NOTICES.md`, internal code/schema IDs (for backward compatibility with saved documents and `SKILL.md`), and exact CLI install commands when a tool is missing.

### Complete Person-Facing Naming & Jargon Replacement Table

| Category | Current UI String | Exact File(s) Found | Plain-English GPUI Replacement | What Stays Internal / Unchanged |
|---|---|---|---|---|
| **Third-party trademark** | `"Rive animation"`, `"Rive"`, `"Rigged Rive vector characters..."`, `"Build around a rigged Rive animation for: "`, `"Adding Rive animation"`, `"Importing Rive animation"` | `backend/agent/library-catalog.mjs:44-47`, `engine/studioCapabilities.js:13-16,339,433`, `frontend/dashboard/studioState.js:22,73`, `frontend/dashboard/promptBox.jsx:56` | Label: **`"Animated vector"`** (chip/short: **`"Vector rig"`**; file hint: **`"Animated vector (.riv)"`**). Summary: `"Rigged vector characters, icons, and interactive motion (.riv)."` Starter prompt: `"Build around a rigged animated vector for: "` Live headline: `"Adding animated vector"` / `"Importing animated vector"` | Keep `.riv` accept filter, internal capability ID `"rive"`, `rivePlayer`, and MIT notice in `THIRD_PARTY_NOTICES.md`. |
| **Third-party library name** | `"Three.js scenes and 3D models"` | `frontend/dashboard/studioState.js:21` | **`"Interactive 3D scenes and 3D models"`** | Keep `three` bundle and MIT notice in `THIRD_PARTY_NOTICES.md`. |
| **3D file jargon** | `"Imported GLB 3D models..."`, `"Interactive 3D scenes, lighting, and GLB models."` | `backend/agent/library-catalog.mjs:39`, `engine/studioCapabilities.js:10` | **`"Imported 3D models (.glb) on a lit studio turntable..."`** and **`"Interactive 3D scenes, lighting, and 3D models (.glb)."`** | Keep `.glb`/`.gltf` file filter and `glb-model`. |
| **Color jargon** | `"Color looks, selective hue ranges, LUTs, and film finish."` | `engine/studioCapabilities.js:70` | **`"Color looks, hue adjustments, color grades (.cube), and film finish."`** | Keep internal effect key `"lut"` and `.cube` filter. |
| **Protocol jargon ("MCP")** | `"MCP agent"`, `"<App> MCP"`, `"MCP paused"`, `"Connect external agent (MCP)"`, `"No agent app found. Install one to start, or connect via MCP."`, `"Install an agent app or connect via MCP in Settings before messaging."`, `"MCP config"` | `frontend/dashboard/Topbar.jsx:295-311`, `frontend/dashboard/studioState.js:128,135,255`, `frontend/dashboard/promptMenus.jsx:158,176,328`, `frontend/dashboard/chatView.jsx:559`, `frontend/dashboard/settings.jsx:617,662` | Topbar badge: **`"<App> active"`** / **`"External agent"`** / **`"Agent paused"`**. Disclosure in Settings: **`"Connect another agent app"`** (with subtle secondary hint `"Local tool server"` and `"Copy setup config"` button; only show `"MCP"` inside the copyable JSON snippet / developer disclosure). | Keep `kino mcp`, `mcp.json`, `.mcpb`, and MCP protocol intact under the hood. |
| **Connection jargon** | `"Connected"`, `"reconnecting..."`, `"reconnected, re-read everything"`, `"reconnected, replayed N events"`, `"Copy prompt to reconnect your agent"`, `"Reconnecting to local service..."` | `frontend/dashboard/chatView.jsx:87`, `frontend/dashboard/dashboardSession.js:414,451,459,464`, `frontend/dashboard/voice.jsx:358`, `frontend/dashboard/Topbar.jsx:163` | `"Connected"` -> **`"Ready"`**; `"reconnecting..."` -> **`"Syncing..."`**; `"reconnected, ..."` -> **`"Back in sync"`**; `"Copy prompt to reconnect your agent"` -> **`"Copy prompt to continue with your agent"`**; `"Reconnecting to local service..."` -> **`"Restarting kino engine..."`**. (Note: in-process Rust engine eliminates almost all local disconnect states anyway.) | Internal SSE reconnect state names stay in code. |
| **Hardware/codec jargon** | `"Software (libx264)"`, `"VideoToolbox (Apple)"`, `"NVENC (NVIDIA)"`, `"AMF (AMD)"`, `"Quick Sync (Intel)"`, `"VA-API (Linux)"` | `frontend/dashboard/words.js:37-44`, `frontend/dashboard/settings.jsx:359` | **`"Software (CPU)"`**, **`"Apple hardware"`**, **`"NVIDIA hardware"`**, **`"AMD hardware"`**, **`"Intel hardware"`**, **`"Linux hardware"`** (with codec detail only in subtle tooltip or render receipt). | Internal settings values (`videotoolbox`, `nvenc`, `software`, etc.) unchanged. |
| **Bundled CLI tool names** | `"FFmpeg"`, `"FFprobe"`, `"Gifski"` rows in Settings & Readiness banners | `frontend/dashboard/settings.jsx:49-101`, `frontend/dashboard/promptMenus.jsx:219-240` | When bundled & healthy in the Rust `.app`: collapse into one calm row **`"Video & GIF engine: Ready"`** (no need to alarm beginners with 3 CLI tool names). Only surface `FFmpeg` / `Gifski` by name with a copyable `brew install` command if running a dev build with missing tools. | Keep full attributions in `THIRD_PARTY_NOTICES.md` and `Help > Bundled licenses & sources`. |
| **Technical/internal words** | `"rev"`, `"ops"`, `"turn T3"`, `"A · B · C"` dot separators (e.g. `format.aspects.join(", ") · format.length`) | `backend/agent/library-catalog.mjs:298`, `frontend/dashboard/agentPane.jsx:50`, `frontend/dashboard/keys.js:127` | Replace `·` in `library-catalog.mjs:298` with a comma (`", "`). Replace `"operations"` SR/UI text with **`"edits"`**. Show human step summaries (`"Edit 3: tightened intro cut"`) instead of raw `"T3"` / `"rev 14"` (keep `T3` searchable in `:turn T3`). | Internal JSON fields (`rev`, `ops`, `T3`) stay unchanged. |
| **Agent app names (Nominative, Keep)** | `"Claude Code"`, `"Codex"`, `"Antigravity"`, `"Cursor"`, `"VS Code"`, `"Claude"` | `frontend/dashboard/chatView.jsx:21-28`, `frontend/dashboard/studioState.js:129-134`, `engine/agentApps.js` | **Keep as-is** in the agent app picker and `Settings > Agents` because the user is explicitly selecting which installed desktop/CLI app drives kino. Never invent pet names (`"Nova"`) for running sessions; always label active sessions **`"Agent"`** or **`"Agent 1"`**, **`"Agent 2"`**. | Same in backend and `agentApps`. |

**Important Legal Hygiene Check**: Never use Apple's video-app trademark names anywhere in UI or docs (`Final Cut`, `ProMotion`, etc.), and never mention rival video editors by name.

---

## 4. Zero-Confusion Flows (5 Real User Journeys)

Each flow demonstrates how the 1 Morphing Stage + 1 Slim 3-View Drawer + 3 Secondary Screens eliminate page-hunting and minimize clicks.

### Flow 1: First Open -> Prompt -> Live Stage Morph
- **Clicks / Screen Switches**: **1 type + Enter (0 screen switches)**.
- **Step 1 (Launch)**: App opens in `< 350ms` into `Morphing Stage: New Video`. Ambient Stage Theme `loop.mp4` (or `poster.webp` under Reduce Motion) plays silently behind the cached `hero.svg` tagline (`"what's the edit?"`) and the user's chosen Tahoe glass dock (default `tahoe-glass`). Topbar is in minimal mode (`kino`, `ProjectSwitcher` if projects exist, `Settings`, `Theme`).
- **Step 2 (Compose)**: User optionally drops a video clip or audio track anywhere on the window (triggering full-window `DropOverlay` -> chip attached inside dock), picks Format (`16:9 1080p` / `9:16`) or clicks a plain-English starter (`3D scene`, `Hand-drawn`, `Screen recording`, `Subject cut-out`, `Animated vector`), types their goal, and presses `Enter` (or clicks `"Make it"`).
- **Step 3 (Morph)**: `AVPlayerLooper` stops immediately (zero background GPU waste). The Stage smoothly cross-morphs (`T_PANEL = 260ms`) into `Live Stage`: centered video frame, full-width `Timeline` (auto-open if `>= 1160x760`), right-docked `Chat` drawer showing their prompt and live collapsible work steps, and the under-stage `Voice` line updating in yellow (`"Building opening title scene..."`).

### Flow 2: Agent Asks Storyboard / Pick Question -> User Decides In-App
- **Clicks / Screen Switches**: **1 click (or 1 key `A`/`B`/`C` or `a`) (0 manual navigation)**.
- **Step 1 (Ask arrives)**: Agent calls `notes` (question / sketch round / storyboard stop / approval). Because `Follow agent` is checked by default, the Morphing Stage smoothly transitions in place to the **Unified Decision Overlay** (and sets the macOS Dock badge count if the window is unfocused). The agent never falls back to asking in a terminal.
- **Step 2 (Evaluate)**:
  - *If a Storyboard Stop*: The question sits on top in the agent's yellow line (`"Does this 5-shot storyboard pace feel right?"`), the proportional filmstrip sits below (`j`/`k` inspects shots, `c` adds a note on one shot), and clear buttons sit below: **`Approve`** (`a`), **`Approve with note`** (`Tab`), **`Redo`** (`d`).
  - *If a Sketch / Cut Pick*: The question sits on top, the watched option is large on the left, the other options stack on the right, each has a crisp `A` / `B` / `C` badge and its own **`Pick A`** button, and a yellow bar over the shot strip marks the exact time span this pick decides.
- **Step 3 (Decide)**: User clicks **`Pick B`** (or **`Approve`**). The chosen option highlights in yellow from the left, the agent immediately receives the answer, and the Stage smoothly returns to `Live Stage` as the agent continues editing.

### Flow 3: Agent Reads a Reference Sound -> Follow Mode
- **Clicks / Screen Switches**: **0 clicks automatic (1 click `"Your video"` to peek back anytime)**.
- **Step 1 (Agent searches/reads audio)**: While `Follow agent` is on, the agent inspects a candidate music track or sound effect.
- **Step 2 (Full-width Reference View)**: The Morphing Stage switches smoothly to **`Reference` mode** at full useful width (zero narrow centered column, zero floating thumbnail in the left margin, **never a big stock YouTube speaker thumbnail**). It shows:
  - Top left inside frame header: quiet `"Your video"` return pill (`F1`) + `"Agent is listening to..."`.
  - Main hero area: crisp full-width **audio waveform** (`Wave` bars + peak line + beat markers) paired with plain words (track title, duration, tempo/mood, why the agent is checking it) and an inline Play/Pause preview button.
  - Under-stage `Voice` line stays locked to the exact same left/right edges (`"Checking beat drops on Build Up (0:14)..."`).
- **Step 3 (Auto-return)**: The moment the agent finishes reading and returns to editing the scene, the Stage automatically glides back to `Live Stage` with the new audio track visible on the timeline.

### Flow 4: Undo a Bad Edit
- **Clicks / Screen Switches**: **1 click (or `Cmd+Z` / `u`) for latest turn; 2 clicks for an older turn**.
- **Fast Path (Most Recent Edit)**: User sees an unwanted change land on the stage. They press **`Cmd+Z`** (or `u`, or click **`Undo`** on the right edge of the under-stage `Voice` line). An inline confirmation appears right inside the `Voice` bar (`"Undo last edit?"` -> **`Undo`** / **`Cancel`**). One click reverts the project cleanly, flashes a brief status note, and updates the stage and timeline immediately.
- **Targeted Path (Earlier Turn)**: User opens the drawer to **`Activity`** (or presses `2` -> `Activity`), hovers any earlier edit row to inspect its inline before/after diff, and clicks **`Undo`** on that row. No separate `TurnScreen` or `log` tab required.

### Flow 5: Export Final MP4
- **Clicks / Screen Switches**: **1 click (`Render` or `r`) to start; 1 click to reveal in Finder**.
- **Step 1 (Start)**: From any view in the project, user clicks the solid **`Render`** button at the top right (or presses `r`) for Final MP4, or opens the attached `▾` menu for `Draft MP4`, `Final GIF`, `Final WebM`, or `Final MOV`.
- **Step 2 (Live Progress)**: The topbar `Render` button morphs into a live progress readout with a 3px yellow bottom fill bar (`42%`), and the under-stage `Voice` line mirrors the stage (`"Rendering Final MP4... 42%"` + **`Cancel`** button / `x`). The user can keep watching or chatting while it renders.
- **Step 3 (Deliver)**: When finished, a completion toast with **`Show in Finder`** appears, and the finished file sits at the top of Drawer -> **`Project` -> `Renders`** (where clicking **`Show in Finder`** calls `NSWorkspace.activateFileViewerSelectingURLs`).

---

## 5. Implementation Checklist for `crates/kino-ui`

1. **Theme & Tokens First**: Implement `KinoTheme` (`dark()`, `light()`, fixed `on_yellow` / `on_who`), `Geometry` constants, and bundled `.ttf`/`.otf` font registration in `crates/kino-ui/src/theme.rs`.
2. **Core Shared Primitives**: Build reusable `TopButton`, `SolidButton`, `AnchoredPopover`, `SegmentedControl`, `SettingRow`, `VoiceBar`, and `TimelineRow(18px)` once and forbid raw pixel literals in screen modules.
3. **Stage State Machine**: Represent the 5 morphing stage states as one Rust enum `StageMode { NewVideo, Live, Decision(DecisionKind), Reference(RefView), Storyboard }`, driven deterministically by `AppState` + `follow_agent`.
4. **Drawer 3-View Enum**: `DrawerTab { Chat, Activity, Project }`, with `Activity` switching its header to multi-agent `Crew` controls automatically whenever `active_agents.len() >= 2`.
5. **Visual Parity Gate**: Add `kino --snapshot` automated PNG checks covering Dark + Light themes across `1440x900`, `1160x760`, `900x700`, and `640x900` for every Stage mode, Drawer view, and all 3 Secondary Screens.
