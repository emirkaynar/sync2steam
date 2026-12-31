# Visual cue artwork

The SVGs are the editable masters. The download glyph is original project artwork.
Epic, GOG, Xbox, Game Pass and Not installed are plain text in outlined Inter, taken from the
Inter variable font shipped in cosmic-text 0.19.0 at weight 700, optical size
14. The store names are identifiers. See [Inter's SIL Open Font License](Inter-OFL.txt).
The fallback title uses the unmodified [Noto Sans](NotoSans-OFL.txt) font
distributed with cosmic-text 0.19.0.

From the workspace root with Python and Pillow 12.1.1 installed, run
`python scripts/export-cue-masks.py`. It renders the masters' polygonal
compound paths with SVG's nonzero fill rule at four times their declared dimensions,
then downsamples their alpha to the SVG dimensions using Lanczos.
Keep path coordinates as absolute M/L/Z commands and group each compound path
separately. The text masters use 60-pixel canvases, a 41.93-pixel cap height
and a baseline at y = 46.24. Scale the text masks uniformly from this
reference height to keep the cap height, baseline and glyph proportions
consistent. The versioned PNGs are the only badge inputs needed at runtime.

Run `cargo test -p sync2steam-steam --release --locked --offline export_visual_fixtures -- --ignored --nocapture`
to render synthetic portrait, hero and transparent fallback samples into
`target/visual-cues` and print their elapsed render times and PNG sizes.
