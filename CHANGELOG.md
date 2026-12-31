# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.3.1] - 2026-12-31

### Changed

- **Bumped agalma to 0.3.** The re-exported style vocabulary
  (`graphe::length` / `sheet` / `style`, `css_color`, `TextStyle`) now
  comes from agalma 0.3.0; no changes to graphe's own API or
  behaviour.

## [0.3.0] - 2026-12-21

### Added

- **Palette-name span selector.** `{@name body}` colours the body with
  the theme palette's named colour `name`, resolved at render time
  against the caller-supplied palette (an unknown name resolves to the
  palette's `ink`); `@paper`, `@ink`, and `@accent` address the
  palette's anchors. Distinct from the `{.name body}` class / CSS
  colour-keyword fallback, which still leaves unknown names unstyled.
- **Source spans.** `parse_with_spans` returns a `Parsed` — the event
  stream plus each event's byte range in the markdown source — and
  `reduce_with_spans` threads those ranges into the new
  `InlineRun::source` and `Block::source` fields, so a shaped glyph or
  block can be mapped back to the markdown that produced it. `parse`
  and `reduce` are unchanged in behaviour; `reduce` leaves every
  `source` empty. Code that builds an `InlineRun` or `Block` by struct
  literal now has to supply `source`.

## [0.2.1] - 2026-12-14

### Added

- **Filter effects in the HTML backend.** A resolved style's `filter`
  (agalma's `Filter` vocabulary) now reaches the CSS: `blur`,
  `drop-shadow` and the colour functions (`brightness`, `hue-rotate`,
  …) emit as CSS `filter` functions; glows and inner glows approximate
  as `box-shadow`; offsets emit as `transform:translate`. Primitives
  with no CSS equivalent — color matrices, component transfers,
  convolution, and whole filter graphs — degrade to no filter, never a
  partial one. The `filter` module is re-exported as `graphe::filter`.

## [0.2.0] - 2026-12-10

### Added

- **`reduce_html` — markdown → HTML truthful to the stylesheet.** A
  second reduction backend: the same cascade as `reduce`, but
  structure preserved as nested HTML elements (`<p>`, `<ul>`, `<div>`,
  …) carrying generated class attributes. Styles accumulate in a
  caller-shared `StyleRegistry` that deduplicates rules across many
  fragments — one registry per table, one CSS rule per distinct
  resolved style, however many cells use it. Colours resolve against a
  caller-supplied palette at registration time; lengths emit as `pt`,
  matching the shaping output exactly. Markers are explicit
  `<span class="marker">` elements (native list markers would ignore
  the sheet's bullet vocabulary); math renders as source text in
  `<span class="math">`; `broken_image` placeholders and dash patterns
  degrade to documented approximations. Markers position out of flow
  into the list's start gutter, generic font families emit unquoted,
  corner radii round backgrounds as well as borders, and start-edge
  borders/padding mirror under `Direction::Rtl`.
- **`examples/html.rs`.** Renders the same markdown and sheet as
  hephaestus's `rich_text_marquee_parity` example to a self-contained
  HTML file (`cargo run --example html`), for side-by-side comparison
  with the shaping backend's PNG.

### Changed

- The cascade machinery in `reduce` (style stack, block stack, list
  numbering, tight/loose list detection, marker generation) is
  extracted into an internal `Cascade` shared by both reduction
  backends, so the marquee-semantics decisions live in exactly one
  place. No behaviour change: the `reduce` output is byte-identical.

## [0.1.0] - 2026-12-10

Initial release. Marquee-flavoured markdown as a standalone,
renderer-free crate, extracted from hephaestus's `src/text/rich/`:
markdown source in, a rich event stream out, plus an optional style
cascade. Modelled on the R package
[marquee](https://marquee.r-lib.org).

### Added

- **`parse` → `Vec<RichEvent>`.** Standard CommonMark via
  pulldown-cmark (strikethrough, superscript, subscript and math
  enabled) plus the marquee extensions: `:::class … :::` fenced divs
  (a line-based pre-pass) and `{selector body}` inline spans (a
  per-`Text`-payload post-pass). `_x_` is underline and `*x*` is
  italic; raw HTML passes through as literal text. Parsing never
  fails — a malformed construct degrades to the characters that spell
  it: an unrecognised selector head renders as `{`-plus-prose, an
  unclosed span replays its head as text, a stray `:::` line is body
  text, and an unclosed `:::` fence closes at end of input. Lines
  inside a fenced code block are never div fences.
- **Selectors.** `.name` looks up a style-sheet class and falls back
  to a CSS colour keyword, `#RRGGBB` / `#RGB` is a hex colour literal,
  `.17` is an absolute size in points, and `#name` is an id-namespace
  sheet lookup. Span heads are one token; `\{` / `{{` escape to
  literal braces.
- **`reduce` feature (default).** `reduce(events, sheet, base)`
  cascades a `RichTextStyleSheet` over the event stream and flattens
  the document into `BuiltRuns`: one string plus byte-ranged side
  tables (inline runs with fully resolved styles, baseline shifts,
  links, block boundaries, image objects), lengths in points — the IR
  a glyph-shaping layout pass consumes. Tight vs loose list items are
  distinguished per CommonMark, bullets cycle by unordered nesting
  depth, and a paragraph holding nothing but an image becomes the
  image's block box. With `--no-default-features` the crate depends on
  pulldown-cmark alone for parse-only consumers (e.g. an HTML emitter
  keying styling off the event stream).
- **Vocabulary re-exports.** The style vocabulary the cascade resolves
  (`RichTextStyleSheet`, `StyleDelta` / `ResolvedStyle`, the
  `LengthSpec` model, `css_color`, `TextStyle`) comes from agalma and
  the `Color` a resolved style carries from zygos; graphe re-exports
  them so consumers name one crate.
