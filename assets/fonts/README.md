# Bundled fonts

Inter's normal faces were converted from the matching Fontsource WOFF files to
TrueType without changing their outlines. Inter's italic faces, Montserrat's
faces, and Noto Serif's normal/italic faces are the original Fontsource WOFF2
files. Fontkit reads those
bytes in both the browser and export service; exports contain the shaped glyph
outlines and do not require installed fonts.

- Inter: [Fontsource](https://fontsource.org/fonts/inter), SIL Open Font License
  in [OFL.txt](OFL.txt).
- Montserrat: [Fontsource](https://fontsource.org/fonts/montserrat), SIL Open Font
  License in [Montserrat-OFL.txt](Montserrat-OFL.txt).
- Noto Serif: [Fontsource](https://fontsource.org/fonts/noto-serif), SIL Open Font
  License in [NotoSerif-OFL.txt](NotoSerif-OFL.txt).

Open-foundry faces (Velvetyne, Collletttivo, independent designers) are not bundled: they are
fetched on demand. `assets/foundry-fonts.json` holds each family's SIL OFL 1.1 license text,
credit, source repository, pinned commit and file checksum (built by
`scripts/build-foundry-catalog.mjs`). Fontshare families (Indian Type Foundry, ITF Free Font License
2.0, text kept once under `licenses` in that file; added by `scripts/build-fontshare-catalog.mjs`)
hold no file at all: kino reads a face from Fontshare's own download zip when a project uses it,
keeps it unedited on that machine only, and never serves it to a share link.

Bundled faces cover the Latin subsets distributed with these files. Other
families and character coverage can be imported as TTF, OTF, WOFF, or WOFF2.
Unloaded fonts and missing glyphs produce an explicit error.
