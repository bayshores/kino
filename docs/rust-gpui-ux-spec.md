# kino Rust + GPUI Consolidated UX Specification

**Target**: Native macOS desktop app built with Rust + GPUI (`crates/kino-ui` + `crates/kino-app`).
**Goal**: Deliver one calm, avant-garde, zero-confusion desktop experience ("Screening" direction) while preserving 100% of kino's capabilities, keyboard shortcuts (`F1` to `F4`, `Cmd+K`, `:commands`), Stage Themes, and Tahoe liquid-glass docks.

---

## Non-Negotiable UI & Copy Invariants (Design Memory Contract)

Every GPUI view, component, and PR in `crates/kino-ui` must enforce these rules:

1. **Reuse exact sizes, never invent ad-hoc pixels**: Before creating a row, button, switch, or panel, reuse the shared token/component in `crates/kino-ui/src/theme.rs` and `crates/kino-ui/src/components.rs`.
2. **Visual screenshot verification before "done"**: Every UI change is verified against offscreen Metal PNG captures (`cargo test --locked -p kino-ui --test headless_render` / `kino --snapshot`) in **both Dark and Light themes** across all 3 breakpoints (`>= 1160px`, `720..1159px`, `< 720px`) on both an empty project and a populated project. Check: equal row heights, shared left edge and baseline, equal gaps, zero clipping or overflow, zero duplicate labels, zero window-level scrollbars.
3. **Desktop app first**: Check every screen and interaction in the native GPUI desktop app, never in a web browser.
4. **Minimal foreground, avant-garde character**: Centered stage frame; agent's current tool call as one plain sentence under it (yellow text in dark mode, `#121212` black text on `#f7d417` yellow fill in light mode); IBM Plex Sans Condensed (plus JetBrains Mono for code); dark/light theme toggle with smooth 600ms circular reveal (0ms under Reduce Motion); **zero purple**.
5. **Strict edge alignment & zero margin clutter**: Everything under the stage (Voice line, transport row, timeline/strip) locks strictly to the video frame's left and right edges. Nothing floats in the side margins. The window itself never scrolls; only designated inner containers scroll.
6. **Clean typography & zero AI-slop tells**: No handwriting or script fonts. Never stack a small colored uppercase eyebrow/kicker label over a big headline. No small uppercase letterspaced metadata labels. No `"A · B · C"` dot-separated label strings.
7. **Plain, low-text copy**: Show `"Agent"` (or `"Agent 1"`, `"Agent 2"` for multiple), never invented agent names like `"Nova"`. Remove any control that duplicates an always-visible control. Buttons carry a clear word and are 32 to 36px tall (except topbar icon-only slots). No `"connected"` / `"reconnect"` / `"MCP"` jargon in normal foreground UI. Omit empty sections completely (never draw headings over `"None yet."`).
8. **Ask video questions inside kino**: Storyboard approvals, song length, cut picks, and stops happen inside the kino desktop app's Unified Decision Overlay, never pushed back to a terminal.
9. **Fixed ink contrast**: Text on fixed-color fills (`yellow`, agent identity colors) always uses fixed ink tokens (`on_yellow = #121212`, `on_who = #121212`) that never invert in light mode.
10. **Icon identity**: 3D chrome Mobius film loop rendered in Blender (no letter marks, no yellow app icon).

---

## 1. Native GPUI Surface Architecture (`crates/kino-ui/src/`)

### Architecture Summary: 1 Morphing Stage + 1 Slim 3-View Drawer + 1 Secondary Screen

The native GPUI workspace (`crates/kino-ui/src/shell.rs`) organizes all workflows into a small, predictable set of surfaces:

- **1 Morphing Stage ("Your video")** with automatic states: `New Video`, `Live Stage`, `Decision Overlay`, `Reference`, and `Storyboard`.
- **1 Slim 3-View Drawer** (`Chat`, `Activity`, `Project`) docked right of the video on `>= 1160px` or below on `720..1159px`.
- **1 Secondary Screen** (`Settings`) reached from the topbar or keyboard, with a `"Your video"` return button in the topbar (`F1`).
- **Lightweight Utility Overlays** (`Cmd+K` / `:` Command Palette, `?` Shortcuts Overlay, Share Popover, Anchored Popovers, Confirm Dialog, Drop Overlay, and the `F4` Tool Browser).

### 1A. Core Screens & Stage Modes (`crates/kino-ui/src/`)

| Surface | Module(s) in `crates/kino-ui/src/` | Responsibility & Behavior |
|---|---|---|
| **Workspace Shell & Topbar** | `shell.rs`, `topbar.rs`, `statusbar.rs` | Instant native boot (`< 350ms`) into `New Video` or last project; topbar holds `kino`, `ProjectSwitcher`, live render progress chip, `"Your video"` (`F1`), `Timeline`, `Chat`, `Follow agent`, `Hold`, `Share`, `Settings`, `Theme`, and `Render`. |
| **Stage: New Video** | `new_video.rs`, `desk.rs`, `desk_cards.rs`, `desk_view.rs` | First-open canvas with ambient Stage Theme (`loop.mp4` or `poster.webp` under Reduce Motion), drawn hero lettering, Tahoe liquid-glass dock, format/starter pickers, and drag-and-drop media attachment. |
| **Stage: Live** | `stage.rs`, `stage_frames.rs`, `stage_sound.rs`, `timeline.rs`, `lanes.rs`, `sound_waves.rs` | Centered video frame rendered off-thread at project aspect, synced `cpal` audio playback, under-stage Voice line and transport bar, pinned notes, viewing-log reaction ticks, and collapsible timeline with Film, Layers, Voice, Captions, Music, Sound, and Agent lanes. |
| **Stage: Decision Overlay** | `decision.rs` | Unified in-stage decision frame for action approvals, checkpoint stops (storyboard, rough cut, color, sound), visual variant/sketch grids, sound auditions, and blind comparisons (`A`/`B`/`C` letter badges, individual `"Pick"` buttons, `Approve` / `Approve with note` / `Redo`, yellow span bar over timeline). |
| **Stage: Reference** | `reference.rs`, `sound_waves.rs` | Live full-width reference view while `Follow agent` is on (waveform, beat markers, and plain-language notes rather than stock thumbnails), with a quiet `"Your video"` return pill (`F1`). Saved references also inspect inline in `Activity`. |
| **Stage: Storyboard** | `storyboard.rs` | In-stage proportional filmstrip, shot selector (`j`/`k`), and `c` shot note sharing the stage frame and topbar. |
| **Home: projects** | `home_shelf.rs`, `home_shelf_view.rs`, `home_tilt.rs`, `projects.rs` | The newest videos float at the bottom of `New Video`; a click, `Find a project` or `All projects` lines all of them up in one row with name, day, length and folder, a search by name or folder, `Yours` / `Trash`, and Copy, Trash, Restore and Delete forever. Opened from a video, it starts with that video; `Escape`, `F1` and `Back to video` return to it as it was left. |
| **Secondary Screen: Settings** | `settings.rs`, `settings_panels.rs`, `settings_tiles.rs`, `settings_icons.rs` | Left-nav sections (`Appearance`, `Agents`, `Stops & Approvals`, `Export & Render`, `Storage`, `Updates`) plus quiet footer links (`Shortcuts ?`, `Licenses`). Houses agent connect/update rows, helper limits, and model/effort defaults. |
| **Tool Browser (`+` / `F4`)** | `tool_browser.rs` | Floating card grid over the chat box (12 cards with search and live clip previews); clicking a card adds it to the composer as a removable chip. |

### 1B. Slim 3-View Drawer (`crates/kino-ui/src/drawer.rs`, `turn_review.rs`, `rewind_inline.rs`)

| Drawer View | Capabilities |
|---|---|
| **`Chat`** (Default View 1) | Chronological conversation, inline collapsible live work steps, active agent header (`Stop` / `Sign in`), `"+"` tool browser, `"Comment on frame"`, and inline frame-pinned notes with clickable timestamp chips and `All` / `Frame notes` filter. |
| **`Activity`** (View 2) | Live tool calls, grouped turns with inline before/after turn diff (`turn_review.rs`), `u` Undo (`rewind_inline.rs`), inline inspected-frame filmstrips (`See`), `Details` raw call toggle (`t`), `/` filter, saved/studied references, and automatic multi-agent `Crew` controls when 2+ agents run. |
| **`Project`** (View 3) | Brief, Plan, Stops, Quality Checks (click jumps straight to frame), Media (`Add files`), and Renders (with Finder reveal), strictly omitting every empty section. |

### 1C. Consolidated GPUI Overlays (`crates/kino-ui/src/overlays.rs`, `notices.rs`, `whats_new.rs`)

| Overlay | Behavior |
|---|---|
| **Command Palette (`Cmd+K` / `:`)** | Pure-Rust fuzzy + typed command parser dispatching GPUI actions across all catalog commands and typed arguments. |
| **Shortcuts Sheet (`?`)** | Centered keyboard reference overlay (`?` toggles, `Esc` closes) without leaving the current screen. |
| **Confirm Dialog & Inline Voice Confirm** | Turn undo and quick actions confirm inline inside the under-stage Voice bar; destructive actions (archive project, revoke share link, stop agent) use one compact centered dialog (`y`/`n`/`Esc`). |
| **Anchored Share Popover** | Anchored under the topbar Share icon (`Watch` / `Comment` role, label input, copy-on-create capability URL, revoke list). |
| **Anchored Popovers, Tooltips & Drop Overlay** | Shared viewport-clamped popover primitive (`gap: 4px`, `edge: 8px`, auto-flip above/below) for `ProjectSwitcher`, `RenderMenu`, prompt pickers, tooltips, and full-window file drop target. |
| **What's new card** | Bottom right corner of Home after an update: up to three big changes, one at a time, each with a picture of the app. It never covers a button, and is two buttons in a small window. |

### 1D. Keyboard & Command Map (`crates/kino-ui/src/input.rs`, `shell.rs`, `overlays.rs`)

| Input | Behavior |
|---|---|
| `F1` | Returns to **Morphing Stage ("Your video")** from any secondary screen or overlay, and from the row of all projects when it was opened from a video. |
| `F2` | If 2+ agents are active: opens `Your video` with Drawer on **`Activity` (Crew mode)**. If 0 or 1 agent: opens **`Settings > Agents`**. |
| `F3` | Opens saved references in **`Activity`** (or `Reference` mode while an agent is reading one). |
| `F4` | Opens or closes the tool browser over the chat box. |
| `Cmd+K` / `:` | Opens **Command Palette** with all catalog commands and typed arguments. |
| `?` | Toggles **Shortcuts Overlay** without leaving the current screen. |
| `1`, `2`, `3` | Focuses Stage (`1`), toggles/focuses Drawer (`2`), focuses Timeline (`3`). |
| `:chat`, `:notes` | Opens Drawer -> **`Chat`** (`:notes` activates the `Frame notes` filter chip). |
| `:agent`, `:log`, `:seen`, `:transcript`, `t`, `/` | Opens Drawer -> **`Activity`** (`:seen` opens inspected frames; `:transcript` / `t` toggles raw calls; `/` focuses filter). |
| `:session`, `:checks`, `:brief` | Opens Drawer -> **`Project`** (`:checks` scrolls to Checks section). |
| `:turn T3`, `[`, `]` | Opens Drawer -> **`Activity`** expanded on a turn with before/after diff + `u` undo. |
| `:variants`, `:picks`, `:try` | Opens Morphing Stage -> **`Decision Overlay`** in the matching mode. |
| `:board`, `:storyboard` | Switches Morphing Stage -> **`Storyboard`** mode. |
| `:projects` (`:p`), `:settings` (`:s`), `:tools`, `:crew` | Opens the row of projects on Home, `Settings`, the tool browser, or `F2` destination respectively. |
| `:theme [dark\|light]`, `:dark`, `:light` | Switches theme with 600ms circular reveal (0ms under Reduce Motion). |
| `:render`, `:export [draft\|final] [mp4\|webm\|mov\|gif]`, `:cancel`, `:hold [note]`, `:release`, `:follow`, `:shares`, `:safe`, `:grid`, `:boxes`, `:mark seen`, `:note <text>`, `:open <id>` | Dispatches the corresponding GPUI command through `live_bridge.rs`. |

---

## 2. Exact Shared Component & Geometry Inventory

All dimensions below are centralized in `crates/kino-ui/src/theme.rs` and `crates/kino-ui/src/components.rs` (with Stage Theme packs in `assets/stage-themes/`) so every GPUI view shares one mathematical rhythm.

### 2A. Layout & Geometry Constants (`crates/kino-ui/src/theme.rs`)

| Constant | Exact Value | Where Used |
|---|---|---|
| `TOPBAR_H` | `52.0 px` | Topbar shell height (macOS hidden-inset titlebar drag strip). |
| `MAC_TRAFFIC_LIGHT_POS` | `(18.0, 19.0) px` | Native macOS traffic light origin (`TitlebarOptions`). |
| `MAC_LEFT_PAD` | `90.0 px` (`84.0 px` at `<900px`; `GUTTER` in fullscreen) | Left clearance in Topbar so brand never collides with traffic lights. |
| `BTN_H` | `34.0 px` (settings/inline compact: `32.0 px`; voice/pick primary: `36.0 px`) | Every worded button (meets 32-36px rule). |
| `ICON_BTN_W` | `36.0 px` (`34.0 px` at `<1100px`, `32.0 px` at `<900px`) | Topbar icon-only slots (Share, Settings, Theme). |
| `VOICE_MIN_H` | `52.0 px` (`40.0 px` when bottom drawer open) | Under-stage Voice line / note field row, padding `8px 0 4px`. |
| `TRANSPORT_H` | `40.0 px` (`36.0 px` when bottom drawer open) | Play, timecode, frame-step `<`/`>`, and right-aligned reaction/note marks. |
| `TIMELINE_OPEN_H` | `clamp(250px, 28vh, 350px)` (`clamp(220px, 31vh, 250px)` at `h<=740`; `clamp(180px, 30vh, 210px)` at `h<=620`) | Expanded full timeline inside crisp `1px solid line` hairline border. |
| `TIMELINE_HEADER_H` | `26.0 px` | Timeline zoom bar (`-`, `+`, Fit) inside timeline border. |
| `TIMELINE_RULER_H` | `36.0 px` (`30.0 px` lane background start) | Sticky time ruler + playhead triangle (`9x7 px`) + `2px` playhead line. |
| `TIMELINE_LABEL_W` | `clamp(116px, 12vw, 192px)` (`14.5ch..24ch`) | Sticky left layer-name column with `1px solid line` right hairline divider. |
| `TIMELINE_BAR_H` | `7.0 px` (top offset `5.0 px`) | Layer duration bar inside 18px track lane. |
| `SHOT_STRIP_AUDIO_H` | `12.0 px` (`8.0 px` top margin; `3.0 px` yellow agent-work underline) | Compact shot strip mode when full timeline is folded. |
| `DRAWER_SIDE_W` | `clamp(400px, calc(100vw - 2*GUTTER - 32px - stage_w), 520px)` | Right-docked 3-view drawer on `>= 1160px`, gap `SIDE_GAP = 32.0 px`. |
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

### 2B. Typography Scale (Bundled `.ttf`/`.otf` via `crates/kino-platform/src/fonts.rs`)

| Role | Font Family | Size / Line-Height | Weight | Notes |
|---|---|---|---|---|
| **Brand wordmark** | `IBM Plex Sans Condensed` | `20px / 20px` | `800` | Tracking `-0.02em`. |
| **Decision Question / Stage Headline** | `IBM Plex Sans Condensed` | `clamp(26px, 1.4vw + 14px, 36px) / 1.18` | `650` | Tracking `-0.024em`. Never has an eyebrow label above it. |
| **Voice Line (working)** | `IBM Plex Sans Condensed` | `22px / 30px` (`18px / 26px` at `<=1339px`) | `500` | Tracking `-0.01em`; yellow text in dark, `#121212` on `#f7d417` in light. |
| **Voice Line (idle/quiet)** | `IBM Plex Sans Condensed` | `16px / 24px` | `400` | Quiet `fg_mid`, no yellow highlight box. |
| **Section Heading (`Settings`, `Project`)** | `IBM Plex Sans Condensed` | `22px / 28px` | `700` | Plain sentence case. |
| **Choice / Row Title** | `IBM Plex Sans Condensed` | `18px / 24px` (decision) / `15px / 22px` (settings) | `600` / `500` | No dot-separated metadata strings. |
| **Body / UI Control** | `IBM Plex Sans Condensed` | `14px / 20px` (`13px` compact tabs/settings controls) | `400` / `500` | Ligatures disabled for crisp labels. |
| **Timecode / Mono Badges / Keys** | `IBM Plex Sans Condensed` | `14px / 18px` (stage clock), `12px` (timestamps/meta), `11px` (ruler/version/chips) | `400` / `500` | Tabular numerals (`tnum`) everywhere. |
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

### 2D. Tahoe Liquid-Glass & Stage Theme Packs (`assets/stage-themes/`, `crates/kino-schema/src/stage_themes.rs`)

GPUI loads self-contained pack folders (`<theme-id>/{manifest.json, loop.mp4, poster.webp, hero.svg}`) from bundled resources and `<data>/stage-themes/`:

- **10 Core Launch Editions**: `rain-glass` ("what's the edit?"), `still-water` ("put it on screen."), `mist-pine` ("cut starts here."), `silk-shadow` ("roll something good."), `studio-glass` ("say the vision."), `concrete` ("start from scratch."), `seascape` ("what's in your head?"), `long-shutter` ("make it move."), `monolith` ("frame one."), `horizon` ("show me the scene.") + 2 unlockable secret packs (`angel-hour`, `late-night-cut`).
- **5 Tahoe Glass Dock Styles**: `tahoe-glass`, `split-islands`, `two-tier-console`, `sculpted-cradle`, `whisper-rail`.
- **GPU & Accessibility Discipline**:
  - `WindowBackgroundAppearance::Blurred` for Tahoe vibrancy; `loop.mp4` plays via zero-copy `AVPlayerLooper` (`crates/kino-platform/src/video_surface.rs`) ONLY while on `New Video` with window visible, immediately paused when hidden or when a visual scene opens.
  - `hero.svg` is rasterized once via `resvg` at HiDPI scale and cached as a `RenderImage`.
  - Dark-layer scrim slider `0..70%` (`default 22%`) guarantees hero and dock readability.
  - **Reduce Motion**: Always shows static `poster.webp` (never starts `AVPlayerLooper`), all transitions = `0ms`.
  - **Reduce Transparency**: Replaces frosted glass docks and Tahoe topbar capsules with opaque `well`/`bg1` + `1px solid line` borders.

### 2E. Motion Tokens & Responsive Breakpoints

- **Motion Tokens** (`crates/kino-ui/src/motion.rs`): `T_FAST = 120ms`, `T_UI = 180ms`, `T_PANEL = 260ms`, `THEME_REVEAL = 600ms`. Easing: enter `(0.16, 1, 0.3, 1)`, move `(0.22, 1, 0.36, 1)`, exit `(0.4, 0, 1, 1)`. All collapse to `0ms` under macOS `Reduce Motion`.
- **Wide Desktop (`w >= 1160px`)**: Full worded controls in topbar; `Timeline` starts open on `>= 1160x760`; 3-View Drawer docks on the right (`400..520px`, `32px` gap).
- **Medium Desktop (`720px <= w <= 1159px`)**: 3-View Drawer opens below the stepped-back video frame; `Timeline` starts folded to the compact shot strip; below `900px`, `Timeline`, `Chat`, and `Hold` collapse to `32px` icon buttons while keeping tooltips and shortcuts.
- **Narrow / Compact (`w < 720px`)**: Vertical stack inside a single scrolling body (window chrome stays fixed): Waiting Decision banner -> Stage + Transport -> collapsible Project summary -> Chat & Notes composer.

---

## 3. Trademark & Plain-Language Naming Audit

### Rule for Third-Party Trademarks and File Formats

Product names such as "Rive" are registered trademarks of their owners. Bundling MIT-licensed runtimes so kino can open `.riv` files is permitted with attribution in `THIRD_PARTY_NOTICES.md`, but kino names its person-facing features after **what they do in plain English** (adding file extensions like `.riv` or `.glb` only where import compatibility matters). Keep third-party names inside `THIRD_PARTY_NOTICES.md`, internal schema IDs, and exact CLI install commands when a tool is missing.

### Person-Facing Naming & Jargon Standards

| Category | Avoid in Foreground UI | Where Enforced (`crates/`) | Plain-English GPUI Copy | What Stays Internal / Unchanged |
|---|---|---|---|---|
| **Third-party trademark** | `"Rive animation"`, `"Rive"` | `crates/kino-agent/src/library.rs`, `crates/kino-ui/src/new_video.rs`, `crates/kino-ui/src/tool_browser.rs` | **`"Animated vector"`** (chip: **`"Vector rig"`**; file hint: **`"Animated vector (.riv)"`**). Summary: `"Rigged vector characters, icons, and interactive motion (.riv)."` | Keep `.riv` accept filter, internal capability ID `"rive"`, and MIT notice in `THIRD_PARTY_NOTICES.md`. |
| **Third-party library name** | `"Three.js scenes and 3D models"` | `crates/kino-ui/src/tool_browser.rs`, `crates/kino-ui/src/new_video.rs` | **`"Interactive 3D scenes and 3D models"`** | Keep bundled 3D script library and MIT notice in `THIRD_PARTY_NOTICES.md`. |
| **3D file jargon** | `"GLB models"` alone | `crates/kino-agent/src/library.rs` | **`"3D models (.glb)"`** | Keep `.glb`/`.gltf` file filter and `glb-model`. |
| **Color jargon** | `"LUTs"` alone | `crates/kino-agent/src/library.rs`, `crates/kino-ui/src/tool_browser.rs` | **`"Color looks, hue adjustments, color grades (.cube), and film finish."`** | Keep internal effect key `"lut"` and `.cube` filter. |
| **Protocol jargon ("MCP")** | `"MCP agent"`, `"MCP paused"`, `"Connect external agent (MCP)"` | `crates/kino-ui/src/topbar.rs`, `crates/kino-ui/src/drawer.rs`, `crates/kino-ui/src/settings_panels.rs` | Topbar badge: **`"<App> active"`** / **`"External agent"`** / **`"Agent paused"`**. Settings disclosure: **`"Connect another agent app"`** (`"Copy setup config"` button; show `"MCP"` only inside copyable JSON snippets). | Keep `kino mcp`, `mcp.json`, `.mcpb`, and MCP protocol intact under the hood. |
| **Connection jargon** | `"Connected"`, `"reconnecting..."`, `"Reconnecting to local service..."` | `crates/kino-ui/src/live_bridge.rs`, `crates/kino-ui/src/topbar.rs`, `crates/kino-ui/src/drawer.rs` | **`"Ready"`**, **`"Syncing..."`**, **`"Back in sync"`**, **`"Copy prompt to continue with your agent"`**, **`"Restarting kino engine..."`**. | Internal bridge and SSE reconnect state names stay in code. |
| **Hardware/codec jargon** | `"Software (libx264)"`, `"VideoToolbox (Apple)"`, `"NVENC (NVIDIA)"` | `crates/kino-ui/src/settings_panels.rs` | **`"Software (CPU)"`**, **`"Apple hardware"`**, **`"NVIDIA hardware"`**, **`"AMD hardware"`**, **`"Intel hardware"`**, **`"Linux hardware"`**. | Internal settings values (`videotoolbox`, `nvenc`, `software`, etc.) unchanged. |
| **Bundled CLI tool names** | Separate `"FFmpeg"`, `"FFprobe"`, `"Gifski"` status rows | `crates/kino-ui/src/settings_panels.rs` | Collapse healthy bundled tools into **`"Video & GIF engine: Ready"`**. Surface `FFmpeg` / `Gifski` by name with a `brew install` command only when missing in a dev build. | Keep full attributions in `THIRD_PARTY_NOTICES.md` and `Help > Licenses`. |
| **Technical/internal words** | `"rev"`, `"ops"`, `"turn T3"`, `"A · B · C"` dot separators | `crates/kino-agent/src/library.rs`, `crates/kino-ui/src/live_bridge.rs`, `crates/kino-ui/src/drawer.rs` | Use commas (`", "`) instead of dot separators, **`"edits"`** instead of `"operations"`, and plain step summaries (`"3 changes, 2 hr ago"`) instead of raw `"T3"` / `"rev 14"` (keep `T3` searchable in `:turn T3`). | Internal JSON fields (`rev`, `ops`, `T3`) stay unchanged. |
| **Agent app names (Nominative, Keep)** | Invented pet names like `"Nova"` | `crates/kino-agent/src/providers.rs`, `crates/kino-ui/src/drawer.rs`, `crates/kino-ui/src/settings_panels.rs` | Keep real app names (`"Claude Code"`, `"Codex"`, `"Antigravity"`, `"Cursor"`, `"VS Code"`, `"Claude"`) in pickers and `Settings > Agents`; label running sessions **`"Agent"`** or **`"Agent 1"`**, **`"Agent 2"`**. | Same in `crates/kino-agent/src/providers.rs`. |

**Legal Hygiene Check**: Never use Apple's video-app trademark names anywhere in UI or docs, and never mention rival video editors by name.

---

## 4. Zero-Confusion Flows (5 Real User Journeys)

### Flow 1: First Open -> Prompt -> Live Stage Morph
- **Clicks / Screen Switches**: **1 type + Enter (0 screen switches)**.
- App opens in `< 350ms` into `New Video` with ambient Stage Theme (`loop.mp4` or `poster.webp` under Reduce Motion) and Tahoe glass dock. User optionally drops media anywhere, picks format or starter, types their goal, and presses `Enter`. `AVPlayerLooper` stops immediately and the stage cross-morphs (`260ms`) into `Live Stage` with the centered video frame, timeline, right-docked `Chat` drawer, and under-stage yellow `Voice` line.

### Flow 2: Agent Asks Storyboard / Pick Question -> User Decides In-App
- **Clicks / Screen Switches**: **1 click (or 1 key `A`/`B`/`C` or `a`) (0 manual navigation)**.
- When the agent calls `notes` for a storyboard stop, approval, or sketch/cut round and `Follow agent` is on, the stage transitions in place to the **Unified Decision Overlay** (`decision.rs`). Storyboard stops show the proportional filmstrip with `Approve` (`a`), `Approve with note` (`Tab`), and `Redo` (`d`); sketch/cut rounds show lettered `A`/`B`/`C` options with individual `"Pick"` buttons and a yellow timeline span bar. Picking returns immediately to `Live Stage`.

### Flow 3: Agent Reads a Reference Sound -> Follow Mode
- **Clicks / Screen Switches**: **0 clicks automatic (1 click `"Your video"` to peek back anytime)**.
- While `Follow agent` is on and the agent inspects a candidate track, the stage switches to full-width **`Reference` mode** (`reference.rs`): `"Your video"` return pill (`F1`), full-width audio waveform (`sound_waves.rs`) with beat markers, plain track metadata, inline Play/Pause preview, and aligned under-stage `Voice` line. Returns automatically to `Live Stage` when the agent resumes editing.

### Flow 4: Undo a Bad Edit
- **Clicks / Screen Switches**: **1 click (`Cmd+Z` / `u`) for latest turn; 2 clicks for an older turn**.
- Pressing `Cmd+Z` or `u` (or clicking `Undo` on the Voice bar) opens an inline confirmation right inside the Voice bar. For earlier turns, open Drawer -> **`Activity`**, inspect the inline turn diff (`turn_review.rs`), and click **`Revert`**.

### Flow 5: Export Final MP4
- **Clicks / Screen Switches**: **1 click (`Render` or `r`) to start; 1 click to reveal in Finder**.
- Click **`Render`** (or press `r`) for Final MP4, or open the attached menu for Draft MP4, Final GIF, Final WebM, or Final MOV. The button shows live progress with a 3px yellow bottom bar, and completion shows a Render Done card (`Open`, `Show in Finder`, `Close`) plus an entry at the top of Drawer -> **`Project` -> `Renders`**.

---

## 5. Implementation Verification Gate (`crates/kino-ui`)

1. **Shared Tokens & Primitives**: `KinoTheme`, geometry constants, bundled fonts (`theme.rs`), and optical/layout primitives (`components.rs`) enforce consistent sizing and zero cheap gradients (`ui_rules.rs` tests `steady_layout`, `every_screen_has_no_redundant_controls`, and `no_cheap_gradients_or_radar_sweeps`).
2. **Headless Metal Visual Gate**: `cargo test --locked -p kino-ui --test headless_render` and `kino --snapshot` verify Dark and Light themes across `1440x900`, `1160x760`, `900x700`, and `640x900` for every Stage mode, Drawer view, and Secondary Screen.
