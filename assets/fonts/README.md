# Bundled fonts

Inter's normal and italic (400, 600) faces were converted from the matching Fontsource WOFF/WOFF2
files to TrueType without changing their outlines. The remaining Inter italic weights, Montserrat's
faces, and Noto Serif's normal/italic faces are the original Fontsource WOFF2 files.
`crates/kino-text` parses and shapes those font bytes natively using `skrifa` and `rustybuzz` (and
`crates/kino-platform/src/fonts.rs` registers bundled UI faces for GPUI); exports contain the
shaped glyph outlines and do not require installed fonts.

- Inter: [Fontsource](https://fontsource.org/fonts/inter), SIL Open Font License
  in [OFL.txt](OFL.txt).
- Montserrat: [Fontsource](https://fontsource.org/fonts/montserrat), SIL Open Font
  License in [Montserrat-OFL.txt](Montserrat-OFL.txt).
- Noto Serif: [Fontsource](https://fontsource.org/fonts/noto-serif), SIL Open Font
  License in [NotoSerif-OFL.txt](NotoSerif-OFL.txt).

Open-foundry faces (Velvetyne, Collletttivo, independent designers) are not bundled: they are
fetched on demand. `assets/foundry-fonts.json` holds each family's SIL OFL 1.1 license text,
credit, source repository, pinned commit, and file checksum, loaded natively by
`crates/kino-agent/src/font_catalog.rs` and `crates/kino-text`. Only open-source SIL OFL 1.1 faces
are included in the built-in catalog; users who hold a license to other fonts can import local font
files directly.

Bundled faces cover the Latin subsets distributed with these files. Other families and character
coverage can be imported as TTF, OTF, WOFF, or WOFF2. Unloaded fonts and missing glyphs produce an
explicit error.
