# ZorgDramaStudio app icon

**The Zorg mark:** a bold white Z on a rounded tile with a diagonal gradient from Zorg teal
`#2DD4BF` to violet `#8B5CF6`, with a soft highlight at the top left and a row of film-strip
perforations along the top and bottom edges. The Nightly channel uses a deeper field
(`#134E4A` to `#3C2A63`).

- A 512-unit viewBox tile in the SVGs, corner radius about 22 % of the side (Apple's icon grid).
- `filmcraft-macos-512.png` leaves a 10 % transparent margin, as the macOS Dock expects.
- Every file in this directory (and `apps/filmcraft-web/web/favicon.png`) comes from
  `packaging/zorg-icon.py`; edit the script, not the files, and run it again.

The file names are unchanged from the FilmCraft icon this replaces, so packaging needs no changes.
