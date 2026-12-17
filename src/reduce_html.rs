//! Reduce a [`RichEvent`] stream to an HTML fragment styled by the sheet.
//!
//! The HTML backend walks the same cascade as [`mod@crate::reduce`], so the
//! fragment honours the [`RichTextStyleSheet`] exactly: resolved sizes,
//! weights, colours, box spacing, bullets — not just the selector names.
//! Where the flat reducer flattens structure into byte ranges, this
//! backend preserves it as nested elements (`<p>`, `<ul>`, `<div>`, …).
//!
//! **Styling is decoupled.** Elements carry generated `class` attributes;
//! the CSS rules behind them accumulate in a caller-owned
//! [`StyleRegistry`] shared across many fragments, so a table of cells
//! reduced against one sheet emits each rule once. The caller wraps the
//! fragment in a container carrying the root class
//! ([`reduce_html`] returns fragments; register the base style on the
//! container via [`StyleRegistry::register`]).
//!
//! **Degrade rules** (part of the parse-level contract):
//!
//! - Points move verbatim: CSS understands `pt`, so every length is the
//!   same number a shaping layout would use.
//! - Markers are explicit `<span class="marker">` elements — native list
//!   markers would ignore the sheet's bullet vocabulary. Lists carry
//!   `list-style:none` through their registered rule.
//! - Math renders as its source text in `<span class="math">`; there is
//!   no equation shaper.
//! - `broken_image` placeholders have no HTML equivalent (a browser
//!   draws its own); only the `img` selector's sizing is honoured.
//! - `border_type` dash patterns approximate to `border-style:dashed`.
//! - Filters map onto CSS best-effort: `blur`, `drop-shadow` and the
//!   colour functions emit verbatim; glows and inner glows approximate
//!   as `box-shadow`; offsets emit as `transform:translate` (ignored by
//!   browsers on inline spans). Anything needing the SVG filter
//!   vocabulary — matrices, transfers, and whole filter graphs —
//!   degrades to no filter.

use crate::parser::{RichEvent, Selector};
use crate::reduce::cascade::{block_image_events, heading_key, Cascade};
use crate::reduce::css::{escape_html_attr, escape_html_text, StyleRegistry};
use crate::reduce::BlockKind;
use crate::sheet::RichTextStyleSheet;
use crate::style::ResolvedStyle;
use zygos::color::Color;

/// Reduce `events` against `sheet` and produce an HTML fragment.
///
/// Every styled element gets a generated class registered in
/// `registry`; the fragment is not self-contained — pair it with
/// [`StyleRegistry::render_css`]. The fragment never fails: unclosed
/// constructs flush their elements at the end, matching the flat
/// reducer's infallibility.
pub fn reduce_html(
    events: &[RichEvent],
    sheet: &RichTextStyleSheet,
    base: &ResolvedStyle,
    registry: &mut StyleRegistry,
) -> String {
    let cascade = Cascade::new(sheet, base);
    let mut r = HtmlReducer {
        out: String::new(),
        elem_styles: vec![cascade.top().clone()],
        close_tags: Vec::new(),
        backdrops: Vec::new(),
        backdrop: None,
        cascade,
        registry,
    };
    let block_images = block_image_events(events);
    for (i, e) in events.iter().enumerate() {
        r.consume(e, sheet, block_images[i]);
    }
    r.finish()
}

/// HTML reduction state. Marks passed to the cascade are byte offsets
/// into `out`, used only to satisfy the cascade interface — nesting,
/// not position, is what this backend records.
struct HtmlReducer<'r, 'p> {
    out: String,
    /// Style in effect for each open element, innermost last, plus
    /// the document root at index 0. Text opens a `<span>` only when
    /// the cascade top differs from the innermost entry.
    elem_styles: Vec<ResolvedStyle>,
    /// Close tags for open elements, innermost last (`"</p>"`, …).
    close_tags: Vec<String>,
    /// Saved backdrop for each open block element.
    backdrops: Vec<Option<Color>>,
    /// The resolved colour behind the current position, for
    /// contrast-relative [`ThemeColor`](agalma::palette::ThemeColor)s.
    backdrop: Option<Color>,
    cascade: Cascade,
    registry: &'r mut StyleRegistry<'p>,
}

impl HtmlReducer<'_, '_> {
    fn consume(&mut self, event: &RichEvent, sheet: &RichTextStyleSheet, block_image: bool) {
        match event {
            // ── Block boundaries ──
            RichEvent::ParagraphStart => {
                self.cascade.note_paragraph_start();
                self.cascade
                    .open_block(BlockKind::Paragraph, sheet, "paragraph", self.out.len());
                if block_image {
                    self.cascade.overlay_block_class("img", sheet);
                }
                self.write_block_tag("p", None);
            }
            RichEvent::ParagraphEnd => self.close_block(),
            RichEvent::HeadingStart { level } => {
                self.commit_pending_item_body(sheet);
                self.cascade.open_block(
                    BlockKind::Heading(*level),
                    sheet,
                    heading_key(*level),
                    self.out.len(),
                );
                self.write_block_tag(&format!("h{}", (*level).clamp(1, 6)), None);
            }
            RichEvent::HeadingEnd { .. } => self.close_block(),
            RichEvent::BlockQuoteStart => {
                self.commit_pending_item_body(sheet);
                self.cascade.open_block(
                    BlockKind::BlockQuote,
                    sheet,
                    "block_quote",
                    self.out.len(),
                );
                self.write_block_tag("blockquote", None);
            }
            RichEvent::BlockQuoteEnd => self.close_block(),
            RichEvent::ListStart { ordered, start } => {
                self.commit_pending_item_body(sheet);
                self.cascade
                    .on_list_start(*ordered, *start, sheet, self.out.len());
                let tag = if *ordered { "ol" } else { "ul" };
                let attr = if *ordered && *start != 1 {
                    format!(" start=\"{start}\"")
                } else {
                    String::new()
                };
                // Native markers would ignore the sheet's bullets; the
                // items emit explicit marker spans instead.
                self.write_block_tag_extra(tag, &attr, None, "list-style:none;");
            }
            RichEvent::ListEnd => {
                self.cascade.on_list_end(self.out.len());
                self.close_element();
            }
            RichEvent::ItemStart => {
                let marker = self.cascade.on_item_start(sheet, self.out.len());
                // Anchored so the marker's absolute placement measures
                // against the item, not the page.
                self.write_block_tag_extra("li", "", None, "position:relative;");
                if let Some(marker) = marker {
                    // Out of flow (an in-flow span would form its own
                    // line above the body paragraph) and shifted into
                    // the list's start gutter, just left of the item's
                    // content edge.
                    let style = self.cascade.top().clone();
                    let class = self.registry.register(
                        &style,
                        self.backdrop,
                        Some("position:absolute;transform:translateX(calc(-100% - 0.2em));"),
                    );
                    self.out.push_str(&format!(
                        "<span class=\"{class} marker\">{}</span>",
                        escape_html_text(&marker)
                    ));
                }
            }
            RichEvent::ItemEnd => {
                self.commit_pending_item_body(sheet);
                self.close_block();
            }
            RichEvent::CodeBlockStart { lang } => {
                self.commit_pending_item_body(sheet);
                self.cascade.open_block(
                    BlockKind::CodeBlock { lang: lang.clone() },
                    sheet,
                    "code_block",
                    self.out.len(),
                );
                self.write_block_tag("pre", None);
                let lang_attr = lang
                    .as_deref()
                    .map(|l| format!(" class=\"language-{}\"", escape_html_attr(l)))
                    .unwrap_or_default();
                self.out.push_str(&format!("<code{lang_attr}>"));
                self.close_tags.push("</code>".to_string());
            }
            RichEvent::CodeBlockEnd => {
                // Drop the trailing newline pulldown emits before the
                // closing fence, as the flat reducer does.
                if self.out.ends_with('\n') {
                    self.out.pop();
                }
                self.out.push_str("</code>");
                self.close_tags.pop();
                // Closes both the cascade's code block and the <pre>.
                self.close_block();
            }
            RichEvent::Rule => {
                self.commit_pending_item_body(sheet);
                let style = self.cascade.resolve_class("hr", sheet);
                let class = self.registry.register(&style, self.backdrop, None);
                self.out.push_str(&format!("<hr class=\"{class}\">"));
            }
            RichEvent::DivStart { class } => {
                self.commit_pending_item_body(sheet);
                self.cascade.open_block(
                    BlockKind::Div {
                        class: class.clone(),
                    },
                    sheet,
                    class,
                    self.out.len(),
                );
                self.write_block_tag("div", Some(class));
            }
            RichEvent::DivEnd => self.close_block(),

            // ── Inline style boundaries ──
            RichEvent::EmphasisStart => self.open_inline("em", "em", sheet),
            RichEvent::EmphasisEnd => self.close_inline(),
            RichEvent::UnderlineStart => self.open_inline("u", "underline", sheet),
            RichEvent::UnderlineEnd => self.close_inline(),
            RichEvent::StrongStart => self.open_inline("strong", "strong", sheet),
            RichEvent::StrongEnd => self.close_inline(),
            RichEvent::StrikethroughStart => self.open_inline("del", "del", sheet),
            RichEvent::StrikethroughEnd => self.close_inline(),
            RichEvent::SuperscriptStart => self.open_inline("sup", "sup", sheet),
            RichEvent::SuperscriptEnd => self.close_inline(),
            RichEvent::SubscriptStart => self.open_inline("sub", "sub", sheet),
            RichEvent::SubscriptEnd => self.close_inline(),
            RichEvent::LinkStart { dest } => {
                self.cascade.push_inline("link", sheet, self.out.len());
                let style = self.cascade.top().clone();
                let class = self.registry.register(&style, self.backdrop, None);
                self.out.push_str(&format!(
                    "<a href=\"{}\" class=\"{class}\">",
                    escape_html_attr(dest)
                ));
                self.open_elem(style, "</a>");
            }
            RichEvent::LinkEnd => self.close_inline(),
            RichEvent::SpanStart { selector } => {
                self.cascade.push_selector(selector, sheet, self.out.len());
                let style = self.cascade.top().clone();
                let class = self.registry.register(&style, self.backdrop, None);
                // Class selectors keep their name as a hook for
                // external CSS; hash ids (payload includes the `#`)
                // are sheet-internal and not valid CSS class names.
                let extra = match selector {
                    Selector::Class(name) => Some(format!(" {}", escape_html_attr(name))),
                    _ => None,
                };
                self.out.push_str(&format!(
                    "<span class=\"{class}{}\">",
                    extra.unwrap_or_default()
                ));
                self.open_elem(style, "</span>");
            }
            RichEvent::SpanEnd => self.close_inline(),

            // ── Leaves ──
            RichEvent::Text(t) => {
                self.ensure_item_body_open(sheet);
                self.push_text(t);
            }
            RichEvent::Code(t) => {
                self.ensure_item_body_open(sheet);
                self.cascade.push_inline("code", sheet, self.out.len());
                let style = self.cascade.top().clone();
                let class = self.registry.register(&style, self.backdrop, None);
                self.out.push_str(&format!(
                    "<code class=\"{class}\">{}</code>",
                    escape_html_text(t)
                ));
                self.cascade.pop_style(self.out.len());
            }
            RichEvent::InlineMath(t) | RichEvent::DisplayMath(t) => {
                self.ensure_item_body_open(sheet);
                self.out.push_str(&format!(
                    "<span class=\"math\">{}</span>",
                    escape_html_text(t)
                ));
            }
            RichEvent::Image { dest } => {
                self.ensure_item_body_open(sheet);
                self.cascade.push_inline("img", sheet, self.out.len());
                let style = self.cascade.top().clone();
                // One em tall in the line, as the flat reducer sizes it.
                let extra = format!("height:{}pt;", style.size_pt);
                let class = self.registry.register(&style, self.backdrop, Some(&extra));
                self.out.push_str(&format!(
                    "<img src=\"{}\" class=\"{class}\">",
                    escape_html_attr(dest)
                ));
                self.cascade.pop_style(self.out.len());
            }
            RichEvent::SoftBreak => {
                self.ensure_item_body_open(sheet);
                self.out.push(' ');
            }
            RichEvent::HardBreak => {
                self.ensure_item_body_open(sheet);
                self.out.push_str("<br>");
            }
        }
    }

    /// Write the open tag for the block the cascade just opened,
    /// registering its full resolved style (glyph-level declarations
    /// inherit to the block's children in CSS).
    fn write_block_tag(&mut self, tag: &str, extra_class: Option<&str>) {
        self.write_block_tag_extra(tag, "", extra_class, "");
    }

    fn write_block_tag_extra(
        &mut self,
        tag: &str,
        attrs: &str,
        extra_class: Option<&str>,
        extra_css: &str,
    ) {
        let mut style = self.cascade.block_style().expect("open block").clone();
        // Sheet border/padding sides are start/end-relative: under a
        // right-to-left block direction the start edge is the right, so
        // the physical sides mirror (a blockquote bar set on the left
        // flips to the right). CSS handles text alignment itself via
        // `direction`; margins are outer spacing and stay physical.
        if style.text_direction == Some(crate::style::Direction::Rtl) {
            style.border_width_pt.swap(1, 3);
            style.padding_pt.swap(1, 3);
        }
        let class = self.registry.register(
            &style,
            self.backdrop,
            if extra_css.is_empty() {
                None
            } else {
                Some(extra_css)
            },
        );
        let extra = extra_class
            .map(|c| format!(" {}", escape_html_attr(c)))
            .unwrap_or_default();
        self.out
            .push_str(&format!("<{tag} class=\"{class}{extra}\"{attrs}>"));
        // The block's background becomes the backdrop contrast-relative
        // colours inside it resolve against.
        self.backdrops.push(self.backdrop);
        if let Some(bg) = &style.background {
            self.backdrop = Some(self.registry.resolve(bg, self.backdrop));
        }
        self.elem_styles.push(self.cascade.top().clone());
        self.close_tags.push(format!("</{tag}>"));
    }

    /// Record an opened element: its effective style and close tag.
    fn open_elem(&mut self, style: ResolvedStyle, close: impl Into<String>) {
        self.elem_styles.push(style);
        self.backdrops.push(self.backdrop);
        self.close_tags.push(close.into());
    }

    /// Open a semantic inline element styled by the named selector.
    fn open_inline(&mut self, tag: &str, key: &str, sheet: &RichTextStyleSheet) {
        self.cascade.push_inline(key, sheet, self.out.len());
        let style = self.cascade.top().clone();
        let class = self.registry.register(&style, self.backdrop, None);
        self.out.push_str(&format!("<{tag} class=\"{class}\">"));
        self.open_elem(style, format!("</{tag}>"));
    }

    fn close_inline(&mut self) {
        self.cascade.pop_style(self.out.len());
        self.close_element();
    }

    /// Close the innermost open element, restoring its backdrop.
    fn close_element(&mut self) {
        if let Some(close) = self.close_tags.pop() {
            self.out.push_str(&close);
        }
        self.elem_styles.pop();
        if let Some(saved) = self.backdrops.pop() {
            self.backdrop = saved;
        }
    }

    /// Write text, wrapping it in a `<span>` when the cascade top has
    /// moved away from the innermost element's style.
    fn push_text(&mut self, t: &str) {
        let escaped = escape_html_text(t);
        let top = self.cascade.top();
        let enclosing = self.elem_styles.last().expect("root style");
        if top == enclosing {
            self.out.push_str(&escaped);
        } else {
            let style = top.clone();
            let class = self.registry.register(&style, self.backdrop, None);
            self.out
                .push_str(&format!("<span class=\"{class}\">{escaped}</span>"));
        }
    }

    /// Open a tight item's body as a `<p>` carrying the
    /// `list_item_body` box style.
    fn ensure_item_body_open(&mut self, sheet: &RichTextStyleSheet) {
        if self.cascade.item_body_pending() {
            self.cascade.open_item_body(sheet, self.out.len());
            self.write_block_tag("p", None);
        }
    }

    /// Close the current item's body-in-progress, committing an empty
    /// `<p>` for an item that never produced content.
    fn commit_pending_item_body(&mut self, sheet: &RichTextStyleSheet) {
        if self.cascade.item_body_pending() {
            let closed = self
                .cascade
                .open_and_close_item_body(sheet, self.out.len())
                .expect("body block");
            let class = self.registry.register(&closed.style, self.backdrop, None);
            self.out.push_str(&format!("<p class=\"{class}\"></p>"));
        } else if self.cascade.synthetic_open() {
            self.cascade.close_synthetic(self.out.len());
            self.close_element();
        }
    }

    /// Close the cascade block and the element for block-end events.
    fn close_block(&mut self) {
        self.cascade.close_block(self.out.len());
        self.close_element();
    }

    fn finish(mut self) -> String {
        // Unbalanced stream (hand-rolled in tests; the parser pairs
        // everything): flush cascade frames and close every element.
        self.cascade.finish(self.out.len());
        while let Some(close) = self.close_tags.pop() {
            self.out.push_str(&close);
        }
        self.out
    }
}

// ─── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::length::{pt, relative, RichMargin};
    use crate::parser::parse;
    use crate::style::StyleDelta;
    use crate::TextStyle;
    use agalma::palette::Palette;

    const BASE_PT: f64 = 10.0;

    fn base_style() -> ResolvedStyle {
        ResolvedStyle::from_base(&TextStyle::new(BASE_PT as f32))
    }

    /// Reduce `src` against an empty sheet, returning fragment + CSS.
    fn html_ok(src: &str) -> (String, String) {
        html_with(src, &RichTextStyleSheet::new())
    }

    fn html_with(src: &str, sheet: &RichTextStyleSheet) -> (String, String) {
        let palette = Palette::default();
        let mut reg = StyleRegistry::new(&palette);
        let html = reduce_html(&parse(src), sheet, &base_style(), &mut reg);
        (html, reg.render_css())
    }

    #[test]
    fn plain_text_is_a_bare_paragraph() {
        let (html, css) = html_ok("hello");
        assert_eq!(html, "<p class=\"gr0\">hello</p>");
        assert!(css.contains("font-size:10pt"), "got {css}");
    }

    #[test]
    fn inline_styles_get_semantic_tags() {
        let (html, css) = html_ok("a **bold** *it* _u_ ~~del~~");
        assert_eq!(
            html,
            "<p class=\"gr0\">a <strong class=\"gr1\">bold</strong> \
             <em class=\"gr2\">it</em> <u class=\"gr3\">u</u> \
             <del class=\"gr4\">del</del></p>"
                .replace("             ", " ")
        );
        assert!(css.contains(".gr1{font-weight:700;"), "got {css}");
        assert!(css.contains("font-style:italic"), "got {css}");
        assert!(
            css.contains(".gr3{") && css.contains("text-decoration:underline"),
            "got {css}"
        );
        assert!(css.contains("text-decoration:line-through"), "got {css}");
    }

    #[test]
    fn sup_and_sub_map_to_tags_with_baseline() {
        let (html, css) = html_ok("a ^2^ b ~3~ c");
        assert!(html.contains("<sup class=\"gr1\">2</sup>"), "got {html}");
        assert!(html.contains("<sub class=\"gr2\">3</sub>"), "got {html}");
        assert!(css.contains("vertical-align:"), "got {css}");
    }

    #[test]
    fn a_redefined_strong_still_uses_the_tag() {
        // The sheet may restyle `strong`; the tag is semantic, the
        // class carries the truth.
        let mut sheet = RichTextStyleSheet::new();
        sheet.set(
            "strong",
            StyleDelta {
                weight: Some(500),
                ..StyleDelta::empty()
            },
        );
        let (html, css) = html_with("**x**", &sheet);
        assert!(html.contains("<strong class="), "got {html}");
        assert!(css.contains("font-weight:500"), "got {css}");
    }

    #[test]
    fn text_spans_only_on_style_change() {
        let (html, _) = html_ok("plain");
        assert!(
            !html.contains("<span"),
            "no span for unchanged style: {html}"
        );
        let (html, _) = html_ok("{.17 x}");
        assert!(html.contains("<span class=\"gr1\">x</span>"), "got {html}");
    }

    #[test]
    fn span_selectors_resolve() {
        let (_html, css) = html_ok("{#ff8800 warm} {.steelblue cool} {.17 big} {#nosuchid plain}");
        assert!(css.contains("color:#ff8800"), "got {css}");
        // CSS colour keyword fallback.
        assert!(css.contains("color:#4682b4"), "got {css}");
        assert!(css.contains("font-size:17pt"), "got {css}");
        // Unknown id: content renders at the enclosing style — its
        // rule carries no colour or weight change.
        let plain_rule = css
            .lines()
            .find(|l| l.starts_with(".gr4"))
            .expect("plain rule");
        assert!(!plain_rule.contains("color:"), "got {plain_rule}");
        assert!(plain_rule.contains("font-weight:400"), "got {plain_rule}");
    }

    #[test]
    fn palette_name_span_resolves_against_the_palette() {
        let (_html, css) = html_ok("{@strip_text warm}");
        let palette = Palette::default();
        let c = agalma::palette::ThemeColor::Named("strip_text".to_string())
            .resolve(&palette)
            .to_rgba8();
        let want = format!("color:#{:02x}{:02x}{:02x}", c.r, c.g, c.b);
        assert!(css.contains(&want), "expected {want} in {css}");
    }

    #[test]
    fn selector_names_ride_alongside_generated_classes() {
        let (html, _) = html_ok("{.steelblue cool}");
        assert!(html.contains("class=\"gr1 steelblue\""), "got {html}");
        let (html, _) = html_ok(":::warning\nbody\n:::");
        assert!(html.contains("<div class=\"gr0 warning\">"), "got {html}");
    }

    #[test]
    fn heading_carries_its_box_style_on_the_element() {
        let (html, css) = html_ok("# Big");
        assert_eq!(html, "<h1 class=\"gr0\">Big</h1>");
        assert!(css.contains("font-size:22.5pt"), "got {css}");
        assert!(css.contains("font-weight:700"), "got {css}");
        assert!(css.contains("margin:22.5pt 0pt 10pt 0pt"), "got {css}");
        // No span inside: the text inherits from the element.
        assert!(!html.contains("<span"), "got {html}");
    }

    #[test]
    fn code_block_keeps_box_on_pre_and_drops_trailing_newline() {
        let (html, css) = html_ok("```rust\nlet x = 1;\n```");
        assert_eq!(
            html,
            "<pre class=\"gr0\"><code class=\"language-rust\">let x = 1;</code></pre>"
        );
        assert!(css.contains("font-family:monospace;"), "got {css}");
        assert!(css.contains("background-color:"), "got {css}");
        // The text itself needs no span: family inherits from the pre.
        assert!(!html.contains("<span"), "got {html}");
    }

    #[test]
    fn lists_emit_explicit_markers_and_disable_native_ones() {
        let (html, css) = html_ok("- a\n- b");
        assert!(html.contains("<ul class=\"gr0\">"), "got {html}");
        assert_eq!(html.matches("marker\">•</span>").count(), 2, "got {html}");
        assert!(css.contains("list-style:none"), "got {css}");
    }

    #[test]
    fn ordered_lists_carry_ordinals_and_start() {
        let (html, _) = html_ok("3. three\n4. four");
        assert!(
            html.contains("<ol class=\"gr0\" start=\"3\">"),
            "got {html}"
        );
        assert!(html.contains("marker\">3.</span>"), "got {html}");
        assert!(html.contains("marker\">4.</span>"), "got {html}");
        let (html, _) = html_ok("1. one");
        assert!(
            html.contains("<ol class=\"gr0\">"),
            "no start attr for 1: {html}"
        );
    }

    #[test]
    fn custom_bullets_and_suppression_follow_the_sheet() {
        let mut sheet = RichTextStyleSheet::new();
        sheet.set(
            "list_item",
            StyleDelta {
                bullet: Some(vec!["★".to_string()]),
                ..StyleDelta::empty()
            },
        );
        let (html, _) = html_with("- one", &sheet);
        assert!(html.contains("marker\">★</span>"), "got {html}");

        let mut sheet = RichTextStyleSheet::new();
        sheet.set(
            "list_item",
            StyleDelta {
                bullet: Some(Vec::new()),
                ..StyleDelta::empty()
            },
        );
        let (html, _) = html_with("- naked", &sheet);
        assert!(!html.contains("marker\">"), "got {html}");
    }

    #[test]
    fn bullets_cycle_by_unordered_depth() {
        let mut sheet = RichTextStyleSheet::new();
        sheet.set(
            "list_item",
            StyleDelta {
                bullet: Some(vec!["•".to_string(), "◦".to_string()]),
                ..StyleDelta::empty()
            },
        );
        let (html, _) = html_with("- a\n  - b", &sheet);
        assert!(html.contains('•'), "got {html}");
        assert!(html.contains('◦'), "got {html}");
    }

    #[test]
    fn tight_and_loose_items_get_different_body_styles() {
        let mut sheet = RichTextStyleSheet::new();
        sheet.set(
            "list_item_body",
            StyleDelta {
                margin: Some(RichMargin::new(pt(0.0), pt(0.0), pt(1.0), pt(0.0))),
                ..StyleDelta::empty()
            },
        );
        let (tight, css) = html_with("- a\n- b", &sheet);
        let _ = tight;
        assert!(css.contains("margin:0pt 0pt 1pt 0pt"), "tight body: {css}");
        let (_, css) = html_with("- a\n\n- b", &sheet);
        assert!(css.contains("margin:0pt 0pt 10pt 0pt"), "loose body: {css}");
    }

    #[test]
    fn nested_lists_drop_the_container_margin() {
        let (_, css) = html_ok("- a\n  - b");
        // Two ul rules: outer with margin, inner without.
        assert!(css.contains("margin:10pt 0pt 10pt 0pt"), "outer: {css}");
        let inner_rule = css
            .lines()
            .find(|l| l.contains("list-style:none") && !l.contains("margin"));
        assert!(inner_rule.is_some(), "inner list margin zeroed: {css}");
    }

    #[test]
    fn divs_nest_and_compound_sizes() {
        let mut sheet = RichTextStyleSheet::new();
        sheet.set(
            "half",
            StyleDelta {
                size: Some(relative(0.5)),
                ..StyleDelta::empty()
            },
        );
        let (html, css) = html_with(":::half\n:::half\ndeep\n:::\n:::", &sheet);
        assert!(
            html.contains("<div class=\"gr0 half\"><div class="),
            "got {html}"
        );
        assert!(css.contains("font-size:5pt"), "root em halves twice: {css}");
        assert!(css.contains("font-size:2.5pt"), "got {css}");
    }

    #[test]
    fn links_escape_href_and_register_link_style() {
        let (html, css) = html_ok("[x](https://e.com?a=1&b=2)");
        assert!(
            html.contains("href=\"https://e.com?a=1&amp;b=2\""),
            "got {html}"
        );
        assert!(html.contains("<a href="), "got {html}");
        // The default sheet's link colour lands in a rule.
        assert!(css.contains("color:#"), "got {css}");
    }

    #[test]
    fn text_is_escaped() {
        let (html, _) = html_ok("a & b < c > d");
        assert!(html.contains("a &amp; b &lt; c &gt; d"), "got {html}");
    }

    #[test]
    fn images_size_from_the_resolved_style() {
        let (html, css) = html_ok("![pic](img.png)");
        assert!(
            html.contains("<img src=\"img.png\" class=\"gr1\">"),
            "got {html}"
        );
        assert!(css.contains("height:10pt"), "got {css}");
    }

    #[test]
    fn block_images_take_the_img_overlay_on_the_paragraph() {
        let (html, css) = html_ok("![pic](img.png)");
        assert!(html.starts_with("<p class=\"gr0\">"), "got {html}");
        // The default sheet centres block images via the img overlay.
        assert!(css.contains("text-align:center"), "got {css}");
    }

    #[test]
    fn theme_colours_resolve_against_the_palette() {
        let mut sheet = RichTextStyleSheet::new();
        sheet.set(
            "accent",
            StyleDelta {
                color: Some(agalma::palette::ThemeColor::Accent),
                ..StyleDelta::empty()
            },
        );
        let (_, css) = html_with("{.accent x}", &sheet);
        // Palette::default's accent is rgb(0.20, 0.45, 0.85).
        assert!(css.contains("color:#3373d9"), "got {css}");
    }

    #[test]
    fn shared_registry_deduplicates_across_fragments() {
        // The table scenario: many cells, one registry, one rule per
        // distinct style.
        let palette = Palette::default();
        let sheet = RichTextStyleSheet::new();
        let base = base_style();
        let mut reg = StyleRegistry::new(&palette);
        let mut cells = Vec::new();
        for src in ["alpha", "beta", "gamma"] {
            cells.push(reduce_html(&parse(src), &sheet, &base, &mut reg));
        }
        for cell in &cells {
            assert!(cell.starts_with("<p class=\"gr0\">"), "got {cell}");
        }
        let css = reg.render_css();
        assert_eq!(css.lines().count(), 1, "all cells share one rule: {css}");
    }

    #[test]
    fn class_names_are_deterministic() {
        let (html_a, css_a) = html_ok("a **b** c");
        let (html_b, css_b) = html_ok("a **b** c");
        assert_eq!(html_a, html_b);
        assert_eq!(css_a, css_b);
    }

    #[test]
    fn unclosed_streams_flush_coherently() {
        let events = vec![
            RichEvent::ParagraphStart,
            RichEvent::StrongStart,
            RichEvent::Text("dangling".to_string()),
        ];
        let palette = Palette::default();
        let mut reg = StyleRegistry::new(&palette);
        let html = reduce_html(&events, &RichTextStyleSheet::new(), &base_style(), &mut reg);
        assert_eq!(
            html,
            "<p class=\"gr0\"><strong class=\"gr1\">dangling</strong></p>"
        );
    }

    #[test]
    fn a_block_after_a_code_block_does_not_inherit_monospace() {
        // CodeBlockEnd must close the cascade block; otherwise the
        // next block resolves against the code style.
        let (html, css) = html_ok("```rust\nx\n```\n\n> quote");
        let bq_rule_line = css
            .lines()
            .find(|l| l.contains("border:2.5pt solid"))
            .expect("blockquote rule");
        assert!(
            !bq_rule_line.contains("monospace"),
            "blockquote leaked code style: {bq_rule_line}"
        );
        assert!(html.contains("<blockquote"), "got {html}");
    }

    #[test]
    fn corner_radius_applies_to_backgrounds_without_a_border() {
        use agalma::palette::ThemeColor;
        let mut sheet = RichTextStyleSheet::new();
        let chip = StyleDelta {
            background: Some(ThemeColor::Accent),
            border_radius: Some(pt(4.0)),
            ..StyleDelta::empty()
        };
        sheet.set("chip", chip.clone());
        sheet.set("card", chip);
        // Inline span chip.
        let (_, css) = html_with("{.chip x}", &sheet);
        let rule = css
            .lines()
            .find(|l| l.contains("background-color"))
            .expect("chip rule");
        assert!(rule.contains("border-radius:4pt"), "span: {rule}");
        // Block card.
        let (_, css) = html_with(":::card\nx\n:::", &sheet);
        let rule = css
            .lines()
            .find(|l| l.contains("background-color"))
            .expect("card rule");
        assert!(rule.contains("border-radius:4pt"), "block: {rule}");
    }

    #[test]
    fn rtl_blocks_mirror_start_edge_borders_and_padding() {
        // A blockquote inside an rtl div: the bar the sheet puts on
        // the start edge moves to the physical right.
        let mut sheet = RichTextStyleSheet::new();
        sheet.set(
            "rtl",
            StyleDelta {
                text_direction: Some(crate::style::Direction::Rtl),
                ..StyleDelta::empty()
            },
        );
        let (_, css) = html_with(":::rtl\n> q\n:::", &sheet);
        let bq = css
            .lines()
            .find(|l| l.contains("direction:rtl") && l.contains("border"))
            .expect("rtl blockquote rule");
        assert!(bq.contains("border-width:0pt 2.5pt 0pt 0pt"), "got {bq}");
        assert!(bq.contains("padding:0pt 10pt 0pt 0pt"), "got {bq}");
    }

    #[test]
    fn block_filters_land_on_the_block_rule() {
        use crate::filter::Filter;
        use agalma::length::pt;
        let mut sheet = RichTextStyleSheet::new();
        sheet.set(
            "code_block",
            StyleDelta {
                filter: Some(Filter::drop_shadow(
                    pt(2.0),
                    pt(3.0),
                    pt(1.5),
                    agalma::palette::ThemeColor::Ink,
                )),
                ..StyleDelta::empty()
            },
        );
        let (html, css) = html_with("```\nx\n```", &sheet);
        assert!(html.starts_with("<pre class="), "got {html}");
        assert!(
            css.contains("filter:drop-shadow(2pt 3pt 1.5pt #"),
            "got {css}"
        );
    }

    #[test]
    fn span_filters_land_on_the_span_rule() {
        use crate::filter::Filter;
        use agalma::length::pt;
        let mut sheet = RichTextStyleSheet::new();
        sheet.set(
            "censored",
            StyleDelta {
                filter: Some(Filter::blur(pt(2.0))),
                ..StyleDelta::empty()
            },
        );
        let (html, css) = html_with("{.censored secret}", &sheet);
        assert!(html.contains("secret</span>"), "got {html}");
        assert!(css.contains("filter:blur(2pt);"), "got {css}");
    }

    #[test]
    fn unsupported_filters_degrade_to_no_filter() {
        use crate::filter::{Filter, FilterPrimitive};
        let mut sheet = RichTextStyleSheet::new();
        sheet.set(
            "em",
            StyleDelta {
                filter: Some(Filter::Single(FilterPrimitive::Tile)),
                ..StyleDelta::empty()
            },
        );
        let (_, css) = html_with("*x*", &sheet);
        assert!(!css.contains("filter:"), "got {css}");
        assert!(!css.contains("box-shadow:"), "got {css}");
    }
}
