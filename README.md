# graphe

Marquee-flavoured markdown as a standalone, renderer-free crate: markdown source in, a rich event stream out, plus an optional style cascade. Modelled on the R package [marquee](https://marquee.r-lib.org).

`graphe` is for consumers that want markdown's formatting convenience without pulling in a renderer. It wraps [pulldown-cmark](https://crates.io/crates/pulldown-cmark) (strikethrough, superscript, subscript and math enabled) and layers on the marquee extensions: `:::class … :::` fenced divs, `{selector body}` inline spans, and `_x_` as underline (with `*x*` as italic). Raw HTML passes through as literal text.

**Parsing never fails.** A malformed construct degrades to the characters that spell it — an unrecognised selector head renders as `{`-plus-prose, an unclosed span replays its head as text, a stray `:::` line is body text — because markdown here is a formatting convenience layered over arbitrary user strings.

## Two consumption levels

- **Events** — `parse` turns source into a `RichEvent` stream: matched block and inline start/end pairs plus leaf events. A consumer that keeps the document's structure (an HTML emitter mapping `{.note x}` to `<span class="note">`, say) works at this level and needs no style vocabulary. Build with `--no-default-features` and the crate depends on pulldown-cmark alone.
- **Reduced document** (`reduce` feature, on by default) — `reduce` cascades a `RichTextStyleSheet` over the event stream and flattens the document into `BuiltRuns`: one string plus byte-ranged side tables (inline runs with fully resolved styles, baseline shifts, links, block boundaries, image objects), lengths in points. This is the IR a glyph-shaping layout pass consumes.
- **HTML fragment** (`reduce` feature) — `reduce_html` runs the same cascade but preserves structure as nested HTML elements whose generated classes accumulate in a caller-shared `StyleRegistry`: one registry serves many fragments (table cells), each distinct resolved style costing exactly one CSS rule. Colours resolve against a caller-supplied palette; lengths emit as `pt`, matching the shaping output exactly.

```rust
let events = graphe::parse("{.red hello} **world**");
// SpanStart(Class("red")), Text("hello"), SpanEnd, Text(" "), StrongStart, …
```

## Selectors

Inside a `{selector body}` span head, everything up to the first whitespace is the selector:

| Selector | Meaning |
|---|---|
| `.name` | Style-sheet class `name`; falls back to a CSS colour keyword applied as text colour |
| `#RRGGBB` / `#RGB` | Hex colour literal, applied as text colour |
| `.17` | Absolute size in points |
| `#name` | Style-sheet lookup in the id namespace |

Span heads are one token — `{.red .17 x}` is a red span whose body is `.17 x`; nest to combine (`{.red {.17 x}}`). `\{` and `{{` escape to literal braces.

## Vocabulary

The style vocabulary the cascade resolves (`RichTextStyleSheet`, `StyleDelta` / `ResolvedStyle`, the `LengthSpec` model, `css_color`, `TextStyle`) lives in [agalma](https://crates.io/crates/agalma); the `Color` a resolved style carries is [zygos](https://crates.io/crates/zygos)'s. Graphe re-exports both so consumers name one crate.

## Features

| Feature | Effect |
|---|---|
| `reduce` *(default)* | The style cascade and its two backends: events → `BuiltRuns` (for shaping) and events → HTML + deduplicated CSS (`reduce_html`). Off for parse-only consumers that key styling off the event stream itself. Adds `agalma` + `zygos`. |

## Consumers

Extracted from [hephaestus](https://github.com/posit-dev/hephaestus), a 2D scene renderer for data visualization, whose shape/draw stages consume `BuiltRuns`. The event stream also serves structure-preserving consumers (e.g. an HTML table writer) that never touch the cascade.

## License

MIT — see [LICENSE.md](LICENSE.md).
