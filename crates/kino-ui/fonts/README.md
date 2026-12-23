# Interface fonts

The typefaces the native app draws its own interface with. They are compiled into the app
(`src/theme.rs`). They are kept out of `assets/fonts` on purpose: every file in that folder is
offered to agents as a font for videos.

- IBM Plex Sans Condensed (Regular, Italic, Medium, SemiBold, SemiBold Italic, Bold): all
  interface text. Unchanged files from [IBM/plex](https://github.com/IBM/plex)
  (`packages/plex-sans-condensed/fonts/complete/ttf`), SIL Open Font License in
  [IBMPlexSansCondensed-OFL.txt](IBMPlexSansCondensed-OFL.txt).
- JetBrains Mono (Regular, Bold): code. SIL Open Font License in
  [JetBrainsMono-OFL.txt](JetBrainsMono-OFL.txt).

Not compiled into the app any more, kept for the render tests:

- Plus Jakarta Sans: [Google Fonts](https://github.com/google/fonts/tree/main/ofl/plusjakartasans),
  SIL Open Font License in [PlusJakartaSans-OFL.txt](PlusJakartaSans-OFL.txt). The Medium,
  SemiBold, Bold and ExtraBold files are fixed-weight instances cut from the variable font with
  fontTools (`varLib.instancer wght=<weight> --update-name-table`), outlines unchanged.
- DM Mono (Regular, Medium): SIL Open Font License in [DMMono-OFL.txt](DMMono-OFL.txt).
