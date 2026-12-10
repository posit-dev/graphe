# AGENTS.md

`graphe` is marquee-flavoured markdown as a standalone, renderer-free
crate: markdown source in, a rich event stream out, plus an optional
style cascade. Extracted from hephaestus's `src/text/rich/` so
renderer-free consumers (ggsql's HTML table writer is the driver) can
parse markdown without pulling in a scene renderer. Modelled on the R
package [marquee](https://marquee.r-lib.org).

## Pipeline

1. **`src/parser.rs`** — markdown → `Vec<RichEvent>`. Wraps
   `pulldown-cmark` (strikethrough / superscript / subscript / math
   enabled) with a line-based pre-pass for `:::class` fenced divs and a
   per-`Text`-payload post-pass for `{selector body}` inline spans.
   Parsing never fails: malformed constructs degrade to the characters
   that spell them.
2. **`src/reduce/`** (`reduce` feature, on by default) — events →
   `BuiltRuns`: one flattened `String` plus byte-ranged side tables
   (inline runs, baseline shifts, links, blocks, image objects), every
   style fully resolved against a `RichTextStyleSheet`, lengths in
   points. This is the IR a glyph-shaping layout pass consumes. The
   cascade machinery (style/block/list stacks, tight-loose detection,
   marker generation) lives in `src/reduce/cascade.rs`, shared by both
   backends; `src/reduce/css.rs` turns resolved styles into CSS.
3. **`src/reduce_html.rs`** (`reduce` feature) — events → HTML
   fragment, same cascade, structure preserved as nested elements.
   Styles decouple into a caller-shared `StyleRegistry` (one per
   table, one CSS rule per distinct resolved style); colours resolve
   against a caller-supplied palette, lengths emit as `pt`. Markers
   are explicit `<span class="marker">` spans; math is source text;
   `broken_image` and dash patterns degrade per the module docs.

The style vocabulary the cascade resolves (`RichTextStyleSheet`,
`StyleDelta` / `ResolvedStyle`, the `LengthSpec` model, `css_color`,
`TextStyle`) lives in **agalma**; the `Color` a resolved style carries
is **zygos**'s. Both are optional so a parse-only build
(`--no-default-features`) depends on `pulldown-cmark` alone. Graphe
re-exports them (`graphe::length` / `sheet` / `style`, `css_color`,
`TextStyle`, `Color`) so consumers name one crate.

## Consumers

- **hephaestus** (`../hephaestus`) — depends on the default feature
  set from crates.io; `src/text/rich/mod.rs` re-exports
  `graphe::parser` / `graphe::reduce` as `text::rich::parser` /
  `text::rich::reduce`, and its shape/draw stages consume `BuiltRuns`.
  The sibling checkout is for developing the two together.
- **ggsql** (`../ggsql`) — the HTML table writer consumes the
  `RichEvent` stream directly (structure preserved, styling via CSS
  classes), parse-only.

## Conventions

- **Parse-level guarantees are contractual.** Infallibility, `_x_` =
  underline, `{selector body}` one-token heads, `\{` / `{{` literal
  braces, raw HTML as literal text — consumers rely on the marquee
  semantics, not just on the types.
- **`BuiltRuns` is shaping-oriented.** Don't grow convenience
  structure-walking APIs here for consumers that want a tree; the
  event stream is the structure-preserving level.
- Doc comments on every public item, one concise sentence; describe
  purpose, not implementation. See hephaestus's root AGENTS.md for the
  shared comment style.

## Commands

```sh
cargo test                              # parser + reduce suites
cargo check --no-default-features       # parse-only: pulldown-cmark alone
cargo clippy --all-features --all-targets -- -D warnings
cargo fmt
```
