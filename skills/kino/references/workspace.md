# Workspace

Copying between projects, many variants from a CSV, imports, and workspace actions.

## More editing ops

- `duplicate_layers`, `multi_transform`, `import_svg`, `copy_layers`, `copy_scene`,
  `copy_animations`, `apply_easing`, `apply_text_effect`, `use_piece`: `library {topic:"op", name}` for each.
- `copy_layers {fromProject, layers:["title"], scene:"s1"}` copies dependencies too;
  `replaceLayers:["old-title"]` pastes in place. Source names/codes belong to fromProject.
- `multi_transform {layers:["card"], action:{kind:"scale",scaleX:120,scaleY:120}}` scales about
  the shared center; move uses dx/dy, rotate uses degrees. The layers' animations go along: a
  slide still ends where the layer is, and a quarter turn makes a slide up slide across.
- `import_svg {svg:"<svg xmlns='http://www.w3.org/2000/svg' width='64' height='64'><rect width='64' height='64' fill='#FF6B4A'/></svg>"}`
  imports editable vectors; read receipt warnings.
- `bulk_create {scene, csv}` makes one variant scene per CSV row (the header is `id` and layer
  names) and returns its result CSV in `summaries`; `dry_run` identifies it as a preview. With
  `deleteMissing:true` it deletes the variants the CSV leaves out, so the edit asks the person
  first (`awaiting_approval`, naming the scenes); a `dry_run` never asks. If more scenes would
  go by the time they allow it, nothing is deleted and it asks again (new Q id).

## Imports and workspace actions

- Media: `project {action:"import", file:"/absolute/path.png"}` returns a `src` for an image,
  video or audio layer.
- `project {action:"duplicate", id, name:"New name"}` names the copy; without `name`, or with a
  blank one, it is `<old> [copy]`.
- Project files: `project import /absolute/file.motion` (or `.json`) migrates into a new file.
- Workspace actions: `project {action:"manage", id, options:{resource, action, ...}}`.
  Resources: projects, templates, folders, trash, comments, shares, easings, effects, pieces, media,
  document, csv, exports. Load `library {topic:"rules", name:"workspace"}` for exact fields first.
- Pieces (reuse across projects): `options:{resource:"pieces", action:"save", name, layers:["title","card"]}`
  (or `scene:"s1"`) keeps layers or a scene with animations, components, media and fonts, even after
  the source project is deleted; `list` is one short line each. `edit {op:"use_piece", piece, scene?,
  at?:seconds, x?, y?, name?}` puts one in a project (one undo). `export {piece, out?}` writes a
  `.kinopiece` file; `project import /absolute/name.kinopiece` reads one into the workspace.
- Saved easings and text effects: `options:{resource:"easings", action:"save", name, easing:[x1,y1,x2,y2]}`
  and `options:{resource:"effects", action:"save", name, sourceAnimation}`; then
  `apply_easing {name, animationIds}` and `apply_text_effect {name, layers}` use them.
- Share-link comments reach your status inbox, one line each. Answer one with
  `options:{resource:"comments", action:"add", parentId, text}`. A new comment may name a
  `layer` (name or code), a range `time` to `timeEnd`, or no scene for the whole video.
- Share links, deleting from Trash forever and deleting a folder that holds projects may answer
  `awaiting_approval`. A folder delete covers only the projects it named: if more are in the
  folder when it is allowed, it asks again.

## Exports through the workspace

- `project {action:"manage", id, options:{resource:"exports", action:"start", quality:"draft",
  options:{format:"png", time:1}}}`, then `wait {batch}`, adds ZIPs and cancel/resume of a
  batch. A draft export is half size by default at 30fps (fps up to 30; size as above); `quality:"final"` uses the size and fps in
  `options`. Its `out` must be an absolute folder.
- A png-sequence never replaces a file it did not write: it takes the next free name.
- Big final exports may answer `awaiting_approval`, as `render` does.

## Publishing: what in the video is someone else's

Never ask about rights, warn or swap while editing: found clips, songs and show footage are the person's call. At upload time kino says the facts, once:

- Every final render's answer ends with one `publish:` line: the found sources by kind (song, clips from verified channels, YouTube uploads, CC BY items) and what the platform usually does (a claim, a mute, a block, a takedown). The platform is the brief's `plays_on`; with none named, YouTube, TikTok and Instagram, one each. A final mp4, webm or mov also gets `<name>.credits.txt` beside it: a description block with each source's title, author, license and link. Facts only, never a gate.
- The person says where it goes: `notes {action:"publish", where:"youtube"}` (also shorts, tiktok, instagram, facebook, x, snapchat, twitch, vimeo; none: the brief's). It answers the platform's facts (its music library, length and shape limits, where credits go) and swaps as ready calls: the song for a library track near its tempo, a long clip trimmed or replaced by another scanned shot. Tell the person; send a swap only on their yes.
