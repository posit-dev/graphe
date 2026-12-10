//! Render a markdown string to a self-contained HTML file.
//!
//! Run with `cargo run --example html` — writes `graphe-example.html`
//! to the current directory. The pattern is the one-shot counterpart
//! of the table scenario: one `StyleRegistry` per document, its
//! collected CSS inlined into a `<style>` block, the fragment's root
//! style carried on the wrapping `<main>`.
//!
//! The markdown and sheet mirror hephaestus's
//! `examples/rich_text_marquee_parity.rs`, so the HTML render can be
//! compared directly against that example's PNG.

use agalma::font::FontFeature;
use agalma::palette::{Palette, ThemeColor};
use agalma::style::HAlign;
use graphe::length::{em, pt, RichMargin};
use graphe::sheet::RichTextStyleSheet;
use graphe::style::{Direction, ResolvedStyle, StyleDelta};
use graphe::{parse, reduce_html, StyleRegistry, TextStyle};
use std::sync::Arc;
use zygos::color::rgb8;
use zygos::LinetypeStep;

const SOURCE: &str = "# Rich text at a glance

A one-block tour of the marquee-flavoured styling vocabulary.

## Inline formatting

Plain text can carry **strong emphasis**, *soft emphasis*, _underline_,
~~struck through~~ fragments, and inline `code` spans. Underscore emphasis
underlines rather than slanting, matching marquee. Braces that are meant
literally get escaped: \\{like so\\}, or doubled as {{like so}}. Named or hex
colour spans work anywhere:
{.crimson red}, {#3369e8 hex-blue}. Combine styles by **nesting**: {.royalblue *slanted*}.
Superscript ^like this^ and subscript ~like this~ require whitespace around the
outer markers (pulldown-cmark's grammar) — chemistry / physics notation with
tightly-glued markers falls back to literal.

Per-glyph outlines paint through the sheet's `text_stroke` field. A
{.haloed HALOED} span sets a coloured outline behind its fill; combine it
with a distinct `color` on the same class so parley splits the run at the
span boundary (the outline scope is defined by the resulting glyph run).

OpenType features are per-span too: {.smcp small caps here} route through
the `smcp` feature via a sheet class; {.tnum 0123456789} pushes `tnum` for
tabular numerals so digits share a fixed advance.

## Lists

- Unordered items get bullets from the sheet's cycle.
- Second item, showing that tight lists stack tighter than loose lists.
  - Nested items indent under their parent's continuation position.
  - The nested marker cycles to `◦`.

Ordered lists number themselves, and multi-digit ordinals right-align on
their period because markers live in the list's start gutter rather than
in the item's own text flow:

1. First step
2. Second step
3. Third step
4. Fourth
5. Fifth
6. Sixth
7. Seventh
8. Eighth
9. Ninth
10. Tenth — note the right-aligned period

## Blockquotes and code

> Blockquote content indents past a left-edge bar. Multiple lines fit into the
> wrapped column just like regular paragraphs.

```rust
fn code_block() {
    println!(\"backgrounded and monospaced\");
}
```

---

A horizontal rule sits above this paragraph, drawn as the rule block's\nbottom-only border.

:::note
Fenced divs pick up a custom class; users can theme them via the sheet.
:::

## Custom indent + hanging + justification

:::first-line-indent
Sheet-defined class `.first-line-indent` sets an `Em(2)` first-line
indent — this paragraph's first line steps in by two em, while continuation
lines start flush with the block's left. Try wrapping a few sentences at
this width and see the effect apply to each paragraph inside the div.
:::

:::hanging-block
Sheet-defined class `.hanging-block` sets an `Em(2.5)` hanging indent —
the first line stays flush at the left while every wrapped continuation
line steps in. Handy for a definition-list-style layout where each
paragraph's first word acts as the term.
:::

:::justified
Sheet-defined class `.justified` sets `align: HAlign::Justify` — parley
distributes trailing whitespace across each line so both the left and
the right edge align. Effect is most visible on paragraphs that wrap
across multiple lines with mixed word lengths.
:::

:::dashed-note
`border_type` sets a dash pattern on any block border — this div has
a dashed rectangle around it. Adjacent same-width sides share one
polyline stroke so the corner is a single mitred join, not two abutting
segments meeting at the same point.
:::

:::l-shape
`.l-shape` sets top + left borders only. They collapse into one
polyline through the top-left corner rather than rendering as two
independent segments.
:::

:::stamped-note
`border_type` also accepts `LinetypeStep::Marker` — small shape stamps
spaced along the border. This div's pattern alternates dashes with
`circle` marker stamps, walked by the same primitive `LineGeom` uses.
:::

:::rtl-quote
> نص عربي مع اقتباس — the blockquote bar flips to the right edge under
> `Direction::Rtl`, first-line indent applies from the right, and
> `HAlign::Start` right-aligns text. Latin words inside still shape
> left-to-right (parley's UBA is untouched).
:::";

/// The sheet from hephaestus's `rich_text_marquee_parity` example,
/// selector for selector.
fn parity_sheet() -> RichTextStyleSheet {
    let mut sheet = RichTextStyleSheet::new();
    sheet.set(
        "first-line-indent",
        StyleDelta {
            indent: Some(em(2.0)),
            ..StyleDelta::empty()
        },
    );
    sheet.set(
        "hanging-block",
        StyleDelta {
            hanging: Some(em(2.5)),
            ..StyleDelta::empty()
        },
    );
    sheet.set(
        "justified",
        StyleDelta {
            align: Some(HAlign::Justify),
            ..StyleDelta::empty()
        },
    );
    sheet.set(
        "haloed",
        StyleDelta {
            weight: Some(700),
            color: Some(ThemeColor::Fixed(rgb8(230, 60, 60))),
            text_stroke: Some(ThemeColor::Fixed(rgb8(255, 235, 205))),
            text_stroke_width: Some(pt(2.0)),
            ..StyleDelta::empty()
        },
    );
    sheet.set(
        "smcp",
        StyleDelta {
            features: Some(vec![FontFeature {
                tag: *b"smcp",
                value: 1,
            }]),
            ..StyleDelta::empty()
        },
    );
    sheet.set(
        "tnum",
        StyleDelta {
            features: Some(vec![FontFeature {
                tag: *b"tnum",
                value: 1,
            }]),
            ..StyleDelta::empty()
        },
    );
    sheet.set(
        "dashed-note",
        StyleDelta {
            border_color: Some(ThemeColor::Fixed(rgb8(160, 90, 40))),
            border_width: Some(RichMargin::all(pt(1.5))),
            border_type: Some(Arc::from(vec![
                LinetypeStep::Dash(6.0),
                LinetypeStep::Gap(3.0),
            ])),
            border_radius: Some(pt(4.0)),
            padding: Some(RichMargin::all(pt(8.0))),
            margin: Some(RichMargin::new(pt(6.0), pt(0.0), pt(6.0), pt(0.0))),
            ..StyleDelta::empty()
        },
    );
    sheet.set(
        "stamped-note",
        StyleDelta {
            border_color: Some(ThemeColor::Fixed(rgb8(80, 130, 90))),
            border_width: Some(RichMargin::all(pt(1.0))),
            border_type: Some(Arc::from(vec![
                LinetypeStep::Dash(6.0),
                LinetypeStep::Gap(3.0),
                LinetypeStep::Marker(Arc::from("circle")),
                LinetypeStep::Gap(3.0),
            ])),
            padding: Some(RichMargin::all(pt(8.0))),
            margin: Some(RichMargin::new(pt(6.0), pt(0.0), pt(6.0), pt(0.0))),
            ..StyleDelta::empty()
        },
    );
    sheet.set(
        "rtl-quote",
        StyleDelta {
            text_direction: Some(Direction::Rtl),
            padding: Some(RichMargin::all(pt(6.0))),
            margin: Some(RichMargin::new(pt(6.0), pt(0.0), pt(6.0), pt(0.0))),
            ..StyleDelta::empty()
        },
    );
    sheet.set(
        "l-shape",
        StyleDelta {
            border_color: Some(ThemeColor::Fixed(rgb8(60, 100, 160))),
            border_width: Some(RichMargin::new(pt(2.0), pt(0.0), pt(0.0), pt(2.0))),
            padding: Some(RichMargin::all(pt(8.0))),
            margin: Some(RichMargin::new(pt(6.0), pt(0.0), pt(6.0), pt(0.0))),
            ..StyleDelta::empty()
        },
    );
    sheet
}

fn main() {
    let sheet = parity_sheet();
    let base = ResolvedStyle::from_base(&TextStyle::new(13.0));
    let palette = Palette::default();

    let mut registry = StyleRegistry::new(&palette);
    let fragment = reduce_html(&parse(SOURCE), &sheet, &base, &mut registry);

    // The root class carries the document-wide style (base + the
    // sheet's `base` selector) on the wrapping element; the example
    // constrains the column to the parity example's wrap width.
    let root = registry.register(
        &base,
        None,
        Some("max-width:660pt;margin:0 auto;padding:0 8pt;"),
    );

    let document = format!(
        "<!DOCTYPE html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n\
         <title>graphe example</title>\n<style>\n{}\n.{root}{{font-family:sans-serif;}}\n\
         </style>\n</head>\n<body>\n<main class=\"{root}\">\n{fragment}\n</main>\n</body>\n</html>\n",
        registry.render_css(),
    );

    let path = std::env::current_dir()
        .expect("cwd")
        .join("examples/graphe-example.html");
    std::fs::write(&path, &document).expect("write example html");
    println!("wrote {} ({} bytes)", path.display(), document.len());
}
