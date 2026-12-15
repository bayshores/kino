# Bundled fonts

Inter's normal faces were converted from the matching Fontsource WOFF files to
TrueType without changing their outlines. Inter's italic faces, Montserrat's
faces, and Noto Serif's normal/italic faces are the original Fontsource WOFF2
files. Fontkit reads those
bytes in both the browser and export service; exports contain the shaped glyph
outlines and do not require installed fonts.

- Inter: [Fontsource](https://fontsource.org/fonts/inter), SIL Open Font License
  in [OFL.txt](OFL.txt).
- Plus Jakarta Sans: [Google Fonts](https://github.com/google/fonts/tree/main/ofl/plusjakartasans),
  SIL Open Font License in [PlusJakartaSans-OFL.txt](PlusJakartaSans-OFL.txt). The Medium,
  SemiBold, Bold and ExtraBold files are fixed-weight instances cut from the variable font with
  fontTools (`varLib.instancer wght=<weight> --update-name-table`), outlines unchanged.
- Montserrat: [Fontsource](https://fontsource.org/fonts/montserrat), SIL Open Font
  License in [Montserrat-OFL.txt](Montserrat-OFL.txt).
- Noto Serif: [Fontsource](https://fontsource.org/fonts/noto-serif), SIL Open Font
  License in [NotoSerif-OFL.txt](NotoSerif-OFL.txt).

Open-foundry faces (Velvetyne, Collletttivo, independent designers) are not bundled: they are
fetched on demand. `assets/foundry-fonts.json` holds each family's SIL OFL 1.1 license text,
credit, source repository, pinned commit and file checksum (built by
`scripts/build-foundry-catalog.mjs`). Only open-source SIL OFL 1.1 faces are included in the
built-in catalog; users who hold a license to other fonts can import local font files directly.

Bundled faces cover the Latin subsets distributed with these files. Other
families and character coverage can be imported as TTF, OTF, WOFF, or WOFF2.
Unloaded fonts and missing glyphs produce an explicit error.
