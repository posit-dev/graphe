//! Reduce a [`RichEvent`] stream to flat styled ranges.
//!
//! The reducer drives a `Cascade` (see `cascade`) over the events
//! and emits one `(byte_range_in_output_text, resolved_delta)` tuple
//! per contiguous run of text sharing the same active style. Baseline
//! shifts collect into a parallel `Vec<(byte_range, em_shift)>` —
//! parley has no `StyleProperty::BaselineShift`, so we hold it
//! separately and apply it as a per-glyph-run y-offset when drawing.
//!
//! The reducer is **inline-only** in this pass: it flattens all block
//! containers (paragraph, blockquote, list, item, heading, code block,
//! div) into their content stream and inserts `\n\n` between
//! top-level paragraphs so parley line-breaks them cleanly. Block
//! layout (indent, margin, background, bullets, hr line) is the next
//! step — the reducer records block boundaries in [`BuiltRuns::blocks`]
//! for that pass to consume, but does not itself position anything.

use std::ops::Range;

use crate::parser::RichEvent;
use crate::sheet::RichTextStyleSheet;
use crate::style::ResolvedStyle;

pub(crate) mod cascade;
pub mod css;

use cascade::{block_image_events, heading_key, Cascade, ClosedBlock, OBJECT_PLACEHOLDER};

// ─── Output types ──────────────────────────────────────────────────────────

/// Product of [`reduce`]: the flattened text plus enough side-data to
/// build a parley `Layout` and render it.
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltRuns {
    /// The concatenated text — what parley shapes.
    pub text: String,
    /// One entry per contiguous run of text sharing the same active
    /// style. The `range` is a byte range into [`Self::text`]; the
    /// `style` has every active span already cascaded in. Runs are in
    /// document order and never overlap. They can leave gaps: the
    /// `\n\n` separators the reducer inserts between top-level blocks
    /// belong to no block, and no block's byte range includes them.
    pub inline: Vec<InlineRun>,
    /// One entry per baseline-shifted range (from `sup` / `sub` etc.).
    /// Non-empty and non-overlapping; the em shift is applied to the
    /// glyph y-position when drawing.
    pub baseline_shifts: Vec<BaselineRun>,
    /// Link destinations over byte ranges of `text`.
    pub links: Vec<LinkRun>,
    /// Block boundaries recorded during reduction, in emission order.
    /// A layout pass consumes this to draw block backgrounds, indent
    /// content, place bullets, etc. Empty when the source is a single
    /// inline stream.
    pub blocks: Vec<Block>,
    /// One entry per image tag, in document order.
    pub objects: Vec<InlineObject>,
}

/// One image tag, reduced to the location it names and the style that
/// sizes it.
///
/// The reducer emits a zero-width space at [`Self::index`] so the
/// object owns a byte position in [`BuiltRuns::text`], which is what
/// lets a shaper place a box there and what lets the block-slicing
/// pass rebase it.
#[derive(Debug, Clone, PartialEq)]
pub struct InlineObject {
    /// Byte offset into [`BuiltRuns::text`] where the object sits.
    pub index: usize,
    /// The location the tag named, verbatim — the name a register
    /// resolves.
    pub dest: String,
    /// Resolved style at the tag. Its `size_pt` is the em an inline
    /// image stands one of, and the em a placeholder is square at.
    pub style: ResolvedStyle,
    /// Whether the tag was the whole content of its paragraph, which
    /// makes it a block image: it fills the block's width instead of
    /// standing one em tall in a line of text.
    pub block: bool,
    /// The `broken_image` selector resolved at the tag, which paints
    /// the placeholder when the location gives no pixels. Resolved
    /// here because this is where the sheet is in scope.
    pub placeholder_style: ResolvedStyle,
}

/// One styled inline run.
#[derive(Debug, Clone, PartialEq)]
pub struct InlineRun {
    /// Byte range into [`BuiltRuns::text`].
    pub range: Range<usize>,
    /// Byte range into the markdown source this run's text came from —
    /// best-effort: contiguous, but may cover markdown sigils (an
    /// escape backslash, a span's head) when they sit inside it. Empty
    /// when the stream was reduced without source spans.
    pub source: Range<usize>,
    /// Resolved style — every active span's delta already cascaded in,
    /// lengths in points.
    pub style: ResolvedStyle,
}

/// A link destination over a byte range of [`BuiltRuns::text`].
///
/// Kept as a side table rather than folded into [`InlineRun`] because a
/// link's *styling* already flows through the `link` selector; what is
/// carried here is the destination, which styling has no place for. A
/// backend that can express a link — SVG's `<a>`, a PDF annotation —
/// reads it; a rasteriser ignores it, which is why a link has never
/// been interactive when drawn to pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkRun {
    /// Byte range of the linked text.
    pub range: Range<usize>,
    /// Destination as the markdown gave it.
    pub dest: String,
}

/// One baseline-shifted range. Nested shifts overlap; the innermost
/// is emitted first, so a first-match lookup finds it.
#[derive(Debug, Clone, PartialEq)]
pub struct BaselineRun {
    /// Byte range into [`BuiltRuns::text`].
    pub range: Range<usize>,
    /// Accumulated shift in points (positive = up).
    pub shift_pt: f64,
}

/// One block-level boundary recorded during reduction. The layout
/// pass uses these to draw backgrounds / borders / bullets and to
/// position the content vertically.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    /// Byte range in [`BuiltRuns::text`] that this block covers.
    pub range: Range<usize>,
    /// Byte range into the markdown source, from the block's opening
    /// event to its closing one. Empty when reduced without spans.
    pub source: Range<usize>,
    /// What kind of block.
    pub kind: BlockKind,
    /// Depth of the block's containing div stack at the time of
    /// emission — `0` at the top level. Used by the layout pass to
    /// resolve nested div boxes.
    pub depth: usize,
    /// Resolved style for the block (from `paragraph`, `h1`,
    /// `block_quote`, custom div classes, etc.). The layout pass
    /// reads margin / padding / background / border / indent /
    /// hanging / bullet from here, all in points.
    pub style: ResolvedStyle,
}

/// The kind of block a [`Block`] describes. Enough to route the
/// layout pass to the right drawing logic (bullets on list items,
/// per-level margins on headings, etc.).
#[derive(Debug, Clone, PartialEq)]
pub enum BlockKind {
    /// Plain paragraph.
    Paragraph,
    /// Heading at the given level (1..=6).
    Heading(u8),
    /// Blockquote container. Nested paragraphs land inside as
    /// separate `Paragraph` blocks with `depth` incremented.
    BlockQuote,
    /// Ordered or unordered list container.
    List {
        /// True for ordered lists.
        ordered: bool,
        /// First number for ordered lists; 1 for unordered.
        start: u64,
    },
    /// One item within a list.
    ListItem {
        /// 1-based item index within its parent list.
        ordinal: u64,
        /// The marker text (`•`, `1.`, …) the layout pass shapes and
        /// places in the list's start gutter. `None` when the sheet
        /// suppresses markers at this nesting depth.
        marker: Option<String>,
    },
    /// Fenced code block. `lang` is the info string on the opening
    /// fence, `None` for indented or unlabelled blocks.
    CodeBlock {
        /// Info string on the opening fence.
        lang: Option<String>,
    },
    /// Horizontal rule (no content).
    Rule,
    /// Fenced div (`:::class`). `class` is the class name captured by
    /// the parser.
    Div {
        /// The class name from the opening `:::class` fence.
        class: String,
    },
}

// ─── Reducer ────────────────────────────────────────────────────────────────

/// Reduce `events` against `sheet` and produce a [`BuiltRuns`].
///
/// The reducer is deterministic and allocation-lean: each event pushes
/// / pops one stack frame and, for text nodes, appends to the output
/// string plus one `InlineRun` (coalesced when the resolved delta
/// hasn't changed since the previous run).
///
/// Every `source` field in the result is empty; use
/// [`reduce_with_spans`] to map runs and blocks back to the markdown.
pub fn reduce(events: &[RichEvent], sheet: &RichTextStyleSheet, base: &ResolvedStyle) -> BuiltRuns {
    reduce_with_spans(events, None, sheet, base)
}

/// [`reduce`], additionally recording each run's and block's source
/// byte range. `spans` is the parallel range vector from
/// [`crate::parser::parse_with_spans`]; pass `None` (or use
/// [`reduce`]) when no source is in play — every `source` field then
/// comes out empty.
pub fn reduce_with_spans(
    events: &[RichEvent],
    spans: Option<&[Range<usize>]>,
    sheet: &RichTextStyleSheet,
    base: &ResolvedStyle,
) -> BuiltRuns {
    let mut r = Reducer {
        text: String::new(),
        inline: Vec::new(),
        baseline_shifts: Vec::new(),
        links: Vec::new(),
        blocks: Vec::new(),
        objects: Vec::new(),
        cascade: Cascade::new(sheet, base),
    };
    let block_images = block_image_events(events);
    for (i, e) in events.iter().enumerate() {
        r.cascade
            .set_source(spans.and_then(|s| s.get(i).cloned()).unwrap_or(0..0));
        r.consume(e, sheet, block_images[i]);
    }
    r.finish()
}

/// Reduction state — one instance per reduction. Marks passed to the
/// cascade are byte offsets into `text`.
struct Reducer {
    text: String,
    inline: Vec<InlineRun>,
    baseline_shifts: Vec<BaselineRun>,
    links: Vec<LinkRun>,
    blocks: Vec<Block>,
    objects: Vec<InlineObject>,
    cascade: Cascade,
}

impl Reducer {
    fn consume(&mut self, event: &RichEvent, sheet: &RichTextStyleSheet, block_image: bool) {
        match event {
            // ── Block boundaries ──
            RichEvent::ParagraphStart => {
                // If we're inside a list item that hasn't opened its
                // body paragraph yet, pulldown-cmark just told us
                // the item is *loose* (CommonMark: only loose items
                // wrap their content in an explicit paragraph). Use
                // the `paragraph` class so this paragraph picks up
                // paragraph's default margin.bottom.
                self.cascade.note_paragraph_start();
                // A paragraph holding nothing but an image is that
                // image's box: it takes the `img` style on top of its
                // own, so `align` and padding on the sheet's `img`
                // entry position the picture.
                self.open_block(BlockKind::Paragraph, sheet, "paragraph");
                if block_image {
                    self.cascade.overlay_block_class("img", sheet);
                }
            }
            RichEvent::ParagraphEnd => self.close_block(),
            RichEvent::HeadingStart { level } => {
                self.commit_pending_item_body(sheet, true);
                self.open_block(BlockKind::Heading(*level), sheet, heading_key(*level));
            }
            RichEvent::HeadingEnd { .. } => self.close_block(),
            RichEvent::BlockQuoteStart => {
                self.commit_pending_item_body(sheet, true);
                self.open_block(BlockKind::BlockQuote, sheet, "block_quote");
            }
            RichEvent::BlockQuoteEnd => self.close_block(),
            RichEvent::ListStart { ordered, start } => self.on_list_start(*ordered, *start, sheet),
            RichEvent::ListEnd => {
                let m = self.text.len();
                if let Some(closed) = self.cascade.on_list_end(m) {
                    self.record_block(closed);
                }
            }
            RichEvent::ItemStart => self.on_item_start(sheet),
            RichEvent::ItemEnd => {
                // Empty item — no content-carrying event ever fired,
                // so commit a synthetic body now to preserve the
                // marker (may be empty) and give the item a leaf.
                self.commit_pending_item_body(sheet, true);
                self.close_block();
            }
            RichEvent::CodeBlockStart { lang } => {
                self.commit_pending_item_body(sheet, true);
                self.open_block(
                    BlockKind::CodeBlock { lang: lang.clone() },
                    sheet,
                    "code_block",
                );
            }
            RichEvent::CodeBlockEnd => self.on_code_block_end(),
            RichEvent::Rule => self.on_rule(sheet),
            RichEvent::DivStart { class } => {
                self.commit_pending_item_body(sheet, true);
                self.open_block(
                    BlockKind::Div {
                        class: class.clone(),
                    },
                    sheet,
                    class,
                );
            }
            RichEvent::DivEnd => self.close_block(),

            // ── Inline style boundaries ──
            RichEvent::EmphasisStart => self.push_inline("em", sheet),
            RichEvent::EmphasisEnd => self.pop_inline(),
            RichEvent::UnderlineStart => self.push_inline("underline", sheet),
            RichEvent::UnderlineEnd => self.pop_inline(),
            RichEvent::StrongStart => self.push_inline("strong", sheet),
            RichEvent::StrongEnd => self.pop_inline(),
            RichEvent::StrikethroughStart => self.push_inline("del", sheet),
            RichEvent::StrikethroughEnd => self.pop_inline(),
            RichEvent::SuperscriptStart => self.push_inline("sup", sheet),
            RichEvent::SuperscriptEnd => self.pop_inline(),
            RichEvent::SubscriptStart => self.push_inline("sub", sheet),
            RichEvent::SubscriptEnd => self.pop_inline(),
            RichEvent::LinkStart { dest } => {
                self.push_inline("link", sheet);
                self.cascade.set_link(self.text.len(), dest.clone());
            }
            RichEvent::LinkEnd => self.pop_inline(),
            RichEvent::SpanStart { selector } => {
                let m = self.text.len();
                self.cascade.push_selector(selector, sheet, m);
            }
            RichEvent::SpanEnd => self.pop_inline(),

            // ── Leaves ──
            RichEvent::Text(t) => {
                self.ensure_item_body_open(sheet);
                self.push_text(t);
            }
            RichEvent::Code(t) => {
                self.ensure_item_body_open(sheet);
                // Inline code = a span styled by the `code` selector.
                self.push_inline("code", sheet);
                self.push_text(t);
                self.pop_inline();
            }
            RichEvent::InlineMath(t) | RichEvent::DisplayMath(t) => {
                self.ensure_item_body_open(sheet);
                // Math renders as its source text — there is no equation shaper.
                self.push_text(t);
            }
            RichEvent::Image { dest } => {
                self.ensure_item_body_open(sheet);
                // Styled by the `img` selector, the way inline code is
                // styled by `code`. The zero-width space gives the
                // object a byte position without inking anything.
                self.push_inline("img", sheet);
                let placeholder_style = self.cascade.resolve_class("broken_image", sheet);
                self.objects.push(InlineObject {
                    index: self.text.len(),
                    dest: dest.clone(),
                    style: self.cascade.top().clone(),
                    block: block_image,
                    placeholder_style,
                });
                self.push_text(OBJECT_PLACEHOLDER);
                self.pop_inline();
            }
            RichEvent::SoftBreak => {
                self.ensure_item_body_open(sheet);
                self.push_text(" ");
            }
            RichEvent::HardBreak => {
                self.ensure_item_body_open(sheet);
                self.push_text("\n");
            }
        }
    }

    /// Open a block, inserting a paragraph break first for the kinds
    /// that carry text so parley's line breaker treats them as
    /// separate paragraphs. No leading blank line on the first block.
    fn open_block(&mut self, kind: BlockKind, sheet: &RichTextStyleSheet, class_key: &str) {
        if matches!(
            kind,
            BlockKind::Paragraph
                | BlockKind::Heading(_)
                | BlockKind::ListItem { .. }
                | BlockKind::CodeBlock { .. }
        ) {
            self.push_paragraph_break();
        }
        let m = self.text.len();
        self.cascade.open_block(kind, sheet, class_key, m);
    }

    fn close_block(&mut self) {
        let m = self.text.len();
        if let Some(closed) = self.cascade.close_block(m) {
            self.record_block(closed);
        }
    }

    fn record_block(&mut self, closed: ClosedBlock) {
        self.blocks.push(Block {
            range: closed.start..closed.end,
            source: closed.source,
            kind: closed.kind,
            depth: closed.depth,
            style: closed.style,
        });
    }

    fn on_list_start(&mut self, ordered: bool, start: u64, sheet: &RichTextStyleSheet) {
        self.commit_pending_item_body(sheet, true);
        let m = self.text.len();
        self.cascade.on_list_start(ordered, start, sheet, m);
    }

    fn on_item_start(&mut self, sheet: &RichTextStyleSheet) {
        self.push_paragraph_break();
        let m = self.text.len();
        self.cascade.on_item_start(sheet, m);
    }

    /// Close a code block, dropping the trailing newline pulldown
    /// emits before the closing fence. Left in place it would make
    /// parley shape an empty last line, which reads as a blank row.
    fn on_code_block_end(&mut self) {
        if let Some(start) = self.cascade.open_block_start() {
            if self.text.len() > start && self.text.ends_with('\n') {
                self.text.pop();
                // Trim any InlineRun that ended at the popped byte so
                // parley doesn't see a range past the new text end.
                let new_len = self.text.len();
                if let Some(last) = self.inline.last_mut() {
                    if last.range.end > new_len {
                        last.range.end = new_len;
                        if last.range.is_empty() {
                            self.inline.pop();
                        }
                    }
                }
            }
        }
        self.close_block();
    }

    /// Record a horizontal rule as a zero-length block. It carries no
    /// text; the layout pass stretches it to the run's content width.
    fn on_rule(&mut self, sheet: &RichTextStyleSheet) {
        self.commit_pending_item_body(sheet, true);
        let start = self.text.len();
        let style = self.cascade.resolve_class("hr", sheet);
        self.blocks.push(Block {
            range: start..start,
            source: self.cascade.source(),
            kind: BlockKind::Rule,
            depth: self.cascade.container_depth(),
            style,
        });
        self.push_paragraph_break();
    }

    /// Open a tight-item body paragraph if an item is waiting for one.
    /// Called by every content-carrying leaf event — the *first* such
    /// event after an `ItemStart` decides "this item is tight" and
    /// creates the `list_item_body` paragraph on the fly.
    fn ensure_item_body_open(&mut self, sheet: &RichTextStyleSheet) {
        if self.cascade.item_body_pending() {
            self.push_paragraph_break();
            let m = self.text.len();
            self.cascade.open_item_body(sheet, m);
        }
    }

    /// Close whatever body-in-progress the current list item has
    /// open. An item whose first content is a nested container still
    /// needs an empty leaf so the layout pass has somewhere to anchor
    /// its marker. If a synthetic body is already open, close it.
    /// No-op when neither state applies.
    fn commit_pending_item_body(&mut self, sheet: &RichTextStyleSheet, close_synthetic: bool) {
        if self.cascade.item_body_pending() {
            self.push_paragraph_break();
            let m = self.text.len();
            if let Some(closed) = self.cascade.open_and_close_item_body(sheet, m) {
                self.record_block(closed);
            }
        } else if close_synthetic && self.cascade.synthetic_open() {
            let m = self.text.len();
            if let Some(closed) = self.cascade.close_synthetic(m) {
                self.record_block(closed);
            }
        }
    }

    fn push_paragraph_break(&mut self) {
        if !self.text.is_empty() && !self.text.ends_with("\n\n") {
            if self.text.ends_with('\n') {
                self.text.push('\n');
            } else {
                self.text.push_str("\n\n");
            }
        }
    }

    fn push_inline(&mut self, key: &str, sheet: &RichTextStyleSheet) {
        let m = self.text.len();
        self.cascade.push_inline(key, sheet, m);
    }

    fn pop_inline(&mut self) {
        let m = self.text.len();
        let popped = self.cascade.pop_style(m);
        if let Some((start, shift_pt)) = popped.baseline {
            self.baseline_shifts.push(BaselineRun {
                range: start..m,
                shift_pt,
            });
        }
        if let Some((start, dest)) = popped.link {
            self.links.push(LinkRun {
                range: start..m,
                dest,
            });
        }
    }

    /// Append a run of literal text at the current styled state.
    /// Coalesces with the previous run when the resolved delta hasn't
    /// changed since it opened.
    fn push_text(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(s);
        let end = self.text.len();
        // If the last run carries the same style and abuts `start`,
        // extend it rather than opening a second run.
        let style = self.cascade.top().clone();
        let src = self.cascade.source();
        if let Some(last) = self.inline.last_mut() {
            // Coalesce only when the merged run would still map to one
            // contiguous source slice.
            if last.range.end == start && last.style == style && last.source.end == src.start {
                last.range.end = end;
                last.source.end = src.end;
                return;
            }
        }
        self.inline.push(InlineRun {
            range: start..end,
            source: src,
            style,
        });
    }

    fn finish(mut self) -> BuiltRuns {
        // If the caller finishes with an unclosed inline / block
        // frame we still return a coherent result — this can happen
        // in tests that feed hand-rolled streams. In production the
        // parser guarantees matched pairs.
        let m = self.text.len();
        let (closed, popped) = self.cascade.finish(m);
        for c in closed {
            self.record_block(c);
        }
        for p in popped {
            if let Some((start, shift_pt)) = p.baseline {
                self.baseline_shifts.push(BaselineRun {
                    range: start..m,
                    shift_pt,
                });
            }
            if let Some((start, dest)) = p.link {
                self.links.push(LinkRun {
                    range: start..m,
                    dest,
                });
            }
        }
        BuiltRuns {
            text: self.text,
            inline: self.inline,
            baseline_shifts: self.baseline_shifts,
            links: self.links,
            blocks: self.blocks,
            objects: self.objects,
        }
    }
}

// ─── Tests ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::length::{em, pt, relative, RichMargin};
    use crate::parser::parse;
    use crate::style::StyleDelta;
    use crate::TextStyle;
    use agalma::palette::ThemeColor;

    const BASE_PT: f64 = 10.0;

    fn base_style() -> ResolvedStyle {
        ResolvedStyle::from_base(&TextStyle::new(BASE_PT as f32))
    }

    fn reduce_with(src: &str, sheet: &RichTextStyleSheet) -> BuiltRuns {
        reduce(&parse(src), sheet, &base_style())
    }

    fn reduce_ok(src: &str) -> BuiltRuns {
        reduce_with(src, &RichTextStyleSheet::new())
    }

    fn run_for<'a>(r: &'a BuiltRuns, text: &str) -> &'a InlineRun {
        r.inline
            .iter()
            .find(|run| &r.text[run.range.clone()] == text)
            .unwrap_or_else(|| panic!("no run for {text:?} in {:?}", r.text))
    }

    fn items(r: &BuiltRuns) -> Vec<&Block> {
        r.blocks
            .iter()
            .filter(|b| matches!(b.kind, BlockKind::ListItem { .. }))
            .collect()
    }

    fn marker_of(b: &Block) -> Option<&str> {
        match &b.kind {
            BlockKind::ListItem { marker, .. } => marker.as_deref(),
            _ => None,
        }
    }

    #[test]
    fn plain_text_yields_one_run_at_the_base_style() {
        let r = reduce_ok("hello");
        assert_eq!(r.text, "hello");
        assert_eq!(r.inline.len(), 1);
        assert_eq!(r.inline[0].range, 0..5);
        let d = &r.inline[0].style;
        let base = base_style();
        assert_eq!(d.weight, base.weight);
        assert_eq!(d.italic, base.italic);
        assert!(d.family.is_none());
        assert_eq!(d.size_pt, BASE_PT);
        assert!(d.color.is_none());
        assert!(!d.underline);
        assert!(!d.strikethrough);
        assert_eq!(d.baseline_pt, 0.0);
        assert!(r.baseline_shifts.is_empty());
    }

    #[test]
    fn a_block_style_does_not_leak_its_box_onto_its_text() {
        // `code_block` paints a background; the text inside it must
        // not carry that background as an inline chip too.
        let r = reduce_ok("```\nlet x = 1;\n```");
        let body = r
            .inline
            .iter()
            .find(|run| r.text[run.range.clone()].contains("let"))
            .expect("code body run");
        assert!(body.style.background.is_none());
        assert_eq!(body.style.padding_pt, [0.0; 4]);
        assert_eq!(body.style.family.as_deref(), Some("monospace"));
    }

    #[test]
    fn bold_run_gets_strong_weight() {
        let r = reduce_ok("a **bold** c");
        assert_eq!(r.inline.len(), 3, "got {:?}", r.inline);
        assert_eq!(run_for(&r, "bold").style.weight, 700);
    }

    #[test]
    fn nested_strong_and_em_overlay() {
        let r = reduce_ok("***both***");
        let both = run_for(&r, "both");
        assert_eq!(both.style.weight, 700);
        assert!(both.style.italic);
    }

    #[test]
    fn underscore_emphasis_underlines() {
        let r = reduce_ok("a _u_ b");
        assert!(run_for(&r, "u").style.underline);
        assert!(!run_for(&r, "u").style.italic);
    }

    #[test]
    fn sup_produces_a_positive_baseline_shift() {
        // pulldown-cmark's `^…^` matcher wants word boundaries around
        // the caret pair, so we surround with spaces here.
        let r = reduce_ok("a ^2^ b");
        assert_eq!(r.baseline_shifts.len(), 1, "got {:?}", r.baseline_shifts);
        let bs = &r.baseline_shifts[0];
        assert_eq!(&r.text[bs.range.clone()], "2");
        assert!(bs.shift_pt > 0.0, "sup shift should be positive");
    }

    #[test]
    fn sub_baseline_shift_is_negative() {
        let r = reduce_ok("a ~2~ b");
        assert_eq!(r.baseline_shifts.len(), 1);
        assert!(r.baseline_shifts[0].shift_pt < 0.0);
    }

    #[test]
    fn sup_inside_sup_stops_shrinking_but_keeps_lifting() {
        let r = reduce_ok("a ^b ^c^^ d");
        let outer = run_for(&r, "b ");
        let inner = run_for(&r, "c");
        assert!((outer.style.size_pt - inner.style.size_pt).abs() < 1e-9);
        assert!(inner.style.baseline_pt > outer.style.baseline_pt);
    }

    #[test]
    fn hex_color_span_sets_color() {
        let r = reduce_ok("{#ff8800 warm}");
        assert!(matches!(
            run_for(&r, "warm").style.color,
            Some(ThemeColor::Fixed(_))
        ));
    }

    #[test]
    fn css_color_fallback_when_class_undefined() {
        let r = reduce_ok("{.steelblue hi}");
        assert!(
            matches!(run_for(&r, "hi").style.color, Some(ThemeColor::Fixed(_))),
            "expected CSS colour fallback"
        );
    }

    #[test]
    fn palette_name_span_defers_to_the_palette() {
        let r = reduce_ok("{@strip_text warm}");
        assert_eq!(
            run_for(&r, "warm").style.color,
            Some(ThemeColor::Named("strip_text".to_string()))
        );
    }

    #[test]
    fn palette_anchors_map_to_their_variants() {
        // The anchors aren't entries in the palette's `named` map, so
        // they must resolve to their dedicated `ThemeColor` variants
        // rather than falling through `Named` to `ink`.
        let r = reduce_ok("{@paper p} {@ink i} {@accent a}");
        assert_eq!(run_for(&r, "p").style.color, Some(ThemeColor::Paper));
        assert_eq!(run_for(&r, "i").style.color, Some(ThemeColor::Ink));
        assert_eq!(run_for(&r, "a").style.color, Some(ThemeColor::Accent));
    }

    #[test]
    fn size_selector_sets_an_absolute_size() {
        let r = reduce_ok("{.17 x}");
        assert!((run_for(&r, "x").style.size_pt - 17.0).abs() < 1e-6);
    }

    #[test]
    fn nested_selectors_overlay() {
        let r = reduce_ok("{.red {.17 x}}");
        let x = run_for(&r, "x");
        assert!(matches!(x.style.color, Some(ThemeColor::Fixed(_))));
        assert!((x.style.size_pt - 17.0).abs() < 1e-6);
    }

    #[test]
    fn user_class_overrides_css_name() {
        let mut sheet = RichTextStyleSheet::new();
        sheet.set(
            "red",
            StyleDelta {
                weight: Some(900),
                ..StyleDelta::empty()
            },
        );
        let r = reduce_with("{.red word}", &sheet);
        let word = run_for(&r, "word");
        assert_eq!(word.style.weight, 900);
        // Colour comes from the CSS fallback ONLY when the class is
        // undefined — so redefining `red` clears the colour bit.
        assert!(word.style.color.is_none());
    }

    #[test]
    fn unknown_hash_selector_leaves_the_body_unstyled() {
        let r = reduce_ok("{#nosuchid word}");
        let word = run_for(&r, "word");
        assert!(word.style.color.is_none());
        assert_eq!(word.style.weight, base_style().weight);
    }

    #[test]
    fn two_paragraphs_separated_by_double_newline() {
        let r = reduce_ok("first\n\nsecond");
        assert!(r.text.contains("\n\n"), "got text = {:?}", r.text);
        let paragraph_count = r
            .blocks
            .iter()
            .filter(|b| matches!(b.kind, BlockKind::Paragraph))
            .count();
        assert_eq!(paragraph_count, 2);
    }

    #[test]
    fn div_block_recorded_with_class() {
        let r = reduce_ok(":::warning\nbody\n:::");
        let div = r
            .blocks
            .iter()
            .find(|b| matches!(&b.kind, BlockKind::Div { class } if class == "warning"))
            .expect("div block");
        let body_run = run_for(&r, "body");
        assert!(div.range.start <= body_run.range.start);
        assert!(div.range.end >= body_run.range.end);
    }

    #[test]
    fn heading_text_inherits_heading_style() {
        let r = reduce_ok("# Big");
        let big = run_for(&r, "Big");
        assert_eq!(big.style.weight, 700, "h1 weight should apply to text");
        assert!(
            big.style.size_pt > BASE_PT * 1.5,
            "h1 size should apply to text, got {}",
            big.style.size_pt
        );
    }

    #[test]
    fn heading_margins_measure_against_the_headings_own_size() {
        let r = reduce_ok("# Big");
        let heading = r
            .blocks
            .iter()
            .find(|b| matches!(b.kind, BlockKind::Heading(1)))
            .expect("h1 block");
        // `em(1)` of top margin at 2.25 × 10pt.
        assert!(
            (heading.style.margin_pt[0] - heading.style.size_pt).abs() < 1e-6,
            "got {:?} for a {}pt heading",
            heading.style.margin_pt,
            heading.style.size_pt
        );
    }

    #[test]
    fn sizes_compound_through_nested_divs() {
        let mut sheet = RichTextStyleSheet::new();
        sheet.set(
            "half",
            StyleDelta {
                size: Some(relative(0.5)),
                ..StyleDelta::empty()
            },
        );
        let r = reduce_with(":::half\n:::half\ndeep\n:::\n:::", &sheet);
        assert!((run_for(&r, "deep").style.size_pt - BASE_PT * 0.25).abs() < 1e-6);
    }

    #[test]
    fn nested_strong_inside_heading_composes() {
        let r = reduce_ok("# **bold** heading");
        let heading = r
            .blocks
            .iter()
            .find(|b| matches!(b.kind, BlockKind::Heading(1)))
            .expect("h1 block");
        for inline in &r.inline {
            if inline.range.start >= heading.range.end || inline.range.end <= heading.range.start {
                continue;
            }
            assert!(
                inline.style.size_pt > BASE_PT * 1.5,
                "run {:?} inside h1 should inherit the heading size, got {}",
                &r.text[inline.range.clone()],
                inline.style.size_pt
            );
            assert_eq!(
                inline.style.weight,
                700,
                "run {:?} inside h1 should be bold",
                &r.text[inline.range.clone()]
            );
        }
    }

    #[test]
    fn code_block_body_gets_monospace_family() {
        let r = reduce_ok("```\nlet x = 1;\n```");
        let body = r
            .inline
            .iter()
            .find(|run| r.text[run.range.clone()].contains("let"))
            .expect("code body run");
        assert_eq!(body.style.family.as_deref(), Some("monospace"));
    }

    #[test]
    fn list_items_carry_ordinal() {
        let r = reduce_ok("1. one\n2. two\n3. three");
        let ords: Vec<u64> = items(&r)
            .iter()
            .map(|b| match b.kind {
                BlockKind::ListItem { ordinal, .. } => ordinal,
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(ords.len(), 3);
        assert!(ords.contains(&1) && ords.contains(&2) && ords.contains(&3));
    }

    #[test]
    fn markers_ride_on_the_item_not_in_its_text() {
        let r = reduce_ok("- alpha");
        let item = items(&r)[0];
        assert_eq!(marker_of(item), Some("•"));
        assert_eq!(
            r.text[item.range.clone()].trim(),
            "alpha",
            "the marker must not be injected into the item's text"
        );
    }

    #[test]
    fn ordered_markers_carry_the_ordinal() {
        let r = reduce_ok("1. one\n2. two");
        let it = items(&r);
        assert_eq!(it.len(), 2);
        let mut markers: Vec<&str> = it.iter().filter_map(|b| marker_of(b)).collect();
        markers.sort_unstable();
        assert_eq!(markers, vec!["1.", "2."]);
    }

    #[test]
    fn custom_bullet_replaces_default() {
        let mut sheet = RichTextStyleSheet::new();
        sheet.set(
            "list_item",
            StyleDelta {
                bullet: Some(vec!["★".to_string()]),
                ..StyleDelta::empty()
            },
        );
        let r = reduce_with("- one", &sheet);
        assert_eq!(marker_of(items(&r)[0]), Some("★"));
    }

    #[test]
    fn empty_bullet_vec_suppresses_marker() {
        let mut sheet = RichTextStyleSheet::new();
        sheet.set(
            "list_item",
            StyleDelta {
                bullet: Some(Vec::new()),
                ..StyleDelta::empty()
            },
        );
        let r = reduce_with("- naked", &sheet);
        assert_eq!(marker_of(items(&r)[0]), None);
    }

    #[test]
    fn empty_string_entry_suppresses_at_that_depth() {
        let mut sheet = RichTextStyleSheet::new();
        sheet.set(
            "list_item",
            StyleDelta {
                bullet: Some(vec!["•".to_string(), String::new()]),
                ..StyleDelta::empty()
            },
        );
        let r = reduce_with("- outer\n  - inner", &sheet);
        let it = items(&r);
        assert_eq!(it.len(), 2);
        // Blocks emit in close order — inner before outer.
        assert_eq!(marker_of(it[0]), None, "depth 1 is suppressed");
        assert_eq!(marker_of(it[1]), Some("•"));
    }

    #[test]
    fn bullet_cycles_through_vector_by_depth() {
        let mut sheet = RichTextStyleSheet::new();
        sheet.set(
            "list_item",
            StyleDelta {
                bullet: Some(vec!["•".to_string(), "◦".to_string()]),
                ..StyleDelta::empty()
            },
        );
        let r = reduce_with("- a\n  - b\n    - c", &sheet);
        let it = items(&r);
        assert_eq!(it.len(), 3);
        // Close order = deepest first.
        assert_eq!(marker_of(it[0]), Some("•"), "depth 2 cycles back");
        assert_eq!(marker_of(it[1]), Some("◦"));
        assert_eq!(marker_of(it[2]), Some("•"));
    }

    #[test]
    fn an_ordered_list_restarts_the_bullet_cycle() {
        // `ul > ol > ul`: the innermost unordered list is one level
        // of *unordered* nesting deep, so it returns to `•`.
        let r = reduce_ok("- a\n  1. b\n     - c");
        let inner = items(&r)
            .into_iter()
            .find(|b| r.text[b.range.clone()].contains('c'))
            .expect("innermost item");
        assert_eq!(marker_of(inner), Some("•"));
    }

    #[test]
    fn tight_list_items_use_list_item_body_class() {
        let mut sheet = RichTextStyleSheet::new();
        sheet.set(
            "list_item_body",
            StyleDelta {
                margin: Some(RichMargin::new(pt(0.0), pt(0.0), pt(1.0), pt(0.0))),
                ..StyleDelta::empty()
            },
        );
        let r = reduce_with("- a\n- b", &sheet);
        let bodies: Vec<&Block> = r
            .blocks
            .iter()
            .filter(|b| matches!(b.kind, BlockKind::Paragraph))
            .collect();
        assert!(bodies.len() >= 2, "expected two body paragraphs");
        for body in bodies {
            assert_eq!(
                body.style.margin_pt,
                [0.0, 0.0, 1.0, 0.0],
                "tight body should carry the list_item_body margin"
            );
        }
    }

    #[test]
    fn loose_list_items_use_paragraph_class() {
        let r = reduce_ok("- a\n\n- b");
        let bodies: Vec<&Block> = r
            .blocks
            .iter()
            .filter(|b| matches!(b.kind, BlockKind::Paragraph))
            .collect();
        assert!(bodies.len() >= 2, "expected two body paragraphs");
        for body in bodies {
            assert!(
                body.style.margin_pt[2] > 0.0,
                "loose body should carry paragraph's bottom margin, got {:?}",
                body.style.margin_pt
            );
        }
    }

    #[test]
    fn lists_indent_their_items_through_container_padding() {
        let r = reduce_ok("- a");
        let list = r
            .blocks
            .iter()
            .find(|b| matches!(b.kind, BlockKind::List { .. }))
            .expect("list container");
        // The default sheet gives lists `em(2)` of start padding.
        assert!((list.style.padding_pt[3] - BASE_PT * 2.0).abs() < 1e-6);
    }

    #[test]
    fn nested_lists_drop_the_container_margin() {
        let r = reduce_ok("- a\n  - b");
        let lists: Vec<&Block> = r
            .blocks
            .iter()
            .filter(|b| matches!(b.kind, BlockKind::List { .. }))
            .collect();
        assert_eq!(lists.len(), 2);
        // Close order = inner first.
        assert_eq!(lists[0].style.margin_pt[0], 0.0);
        assert_eq!(lists[0].style.margin_pt[2], 0.0);
        assert!(
            lists[1].style.margin_pt[0] > 0.0,
            "outer list keeps its gap"
        );
    }

    #[test]
    fn nested_ordered_lists_number_independently() {
        let r = reduce_ok("1. first\n2. second\n   1. inner1\n   2. inner2\n3. third");
        let ords: Vec<u64> = items(&r)
            .iter()
            .map(|b| match b.kind {
                BlockKind::ListItem { ordinal, .. } => ordinal,
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(ords.len(), 5);
        assert_eq!(
            ords.iter().filter(|&&n| n == 1).count(),
            2,
            "expected two `1`s (outer + nested first), got {ords:?}"
        );
    }

    #[test]
    fn base_selector_applies_run_wide() {
        let mut sheet = RichTextStyleSheet::new();
        sheet.set(
            "base",
            StyleDelta {
                tracking: Some(50.0),
                ..StyleDelta::empty()
            },
        );
        let r = reduce_with("plain", &sheet);
        assert_eq!(r.inline[0].style.tracking, 50.0);
    }

    #[test]
    fn em_lengths_inside_a_scaled_block_follow_that_block() {
        let mut sheet = RichTextStyleSheet::new();
        sheet.set(
            "big",
            StyleDelta {
                size: Some(relative(2.0)),
                padding: Some(RichMargin::all(em(1.0))),
                ..StyleDelta::empty()
            },
        );
        let r = reduce_with(":::big\nx\n:::", &sheet);
        let div = r
            .blocks
            .iter()
            .find(|b| matches!(b.kind, BlockKind::Div { .. }))
            .expect("div");
        assert!((div.style.padding_pt[3] - BASE_PT * 2.0).abs() < 1e-6);
    }

    fn reduce_spanned(src: &str) -> BuiltRuns {
        let parsed = crate::parser::parse_with_spans(src);
        reduce_with_spans(
            &parsed.events,
            Some(&parsed.spans),
            &RichTextStyleSheet::new(),
            &base_style(),
        )
    }

    #[test]
    fn plain_reduce_leaves_every_source_empty() {
        let r = reduce_ok("# Head\n\nsome *em* text\n\n---\n\n- item");
        assert!(r.inline.iter().all(|run| run.source.is_empty()));
        assert!(r.blocks.iter().all(|b| b.source.is_empty()));
    }

    #[test]
    fn spanned_reduce_matches_plain_reduce_apart_from_sources() {
        let src = "# Head\n\nsome *em* {.red x}\nmore\n\n> quote\n\n1. a\n2. b";
        let mut spanned = reduce_spanned(src);
        for run in &mut spanned.inline {
            run.source = 0..0;
        }
        for b in &mut spanned.blocks {
            b.source = 0..0;
        }
        assert_eq!(spanned, reduce_ok(src));
    }

    #[test]
    fn inline_runs_map_back_to_their_source() {
        let src = "plain *em* tail";
        let r = reduce_spanned(src);
        let slices: Vec<(&str, &str)> = r
            .inline
            .iter()
            .map(|run| (&r.text[run.range.clone()], &src[run.source.clone()]))
            .collect();
        assert_eq!(
            slices,
            [("plain ", "plain "), ("em", "em"), (" tail", " tail")]
        );
    }

    #[test]
    fn runs_coalesce_across_soft_breaks_with_contiguous_source() {
        let src = "one\ntwo";
        let r = reduce_spanned(src);
        assert_eq!(r.inline.len(), 1);
        assert_eq!(r.inline[0].source, 0..src.len());
    }

    #[test]
    fn runs_do_not_coalesce_across_a_no_op_span() {
        // An unknown class leaves the style untouched, so plain
        // `reduce` merges the whole line into one run. With spans the
        // merged run couldn't map to one contiguous source slice (the
        // span's head sits in between), so it stays split — the one
        // place spanned and plain reduce legitimately diverge.
        let src = "a {.unknown x} b";
        assert_eq!(reduce_ok(src).inline.len(), 1);

        let r = reduce_spanned(src);
        let slices: Vec<&str> = r
            .inline
            .iter()
            .map(|run| &src[run.source.clone()])
            .collect();
        assert_eq!(slices, ["a ", "x", " b"]);
    }

    #[test]
    fn blocks_span_from_their_open_to_their_close() {
        let src = "# Title\n\nbody text\n\n---\n";
        let r = reduce_spanned(src);
        let source_of = |pred: fn(&BlockKind) -> bool| {
            let b = r.blocks.iter().find(|b| pred(&b.kind)).expect("block");
            src[b.source.clone()].trim_end()
        };
        assert_eq!(source_of(|k| matches!(k, BlockKind::Heading(1))), "# Title");
        assert_eq!(
            source_of(|k| matches!(k, BlockKind::Paragraph)),
            "body text"
        );
        assert_eq!(source_of(|k| matches!(k, BlockKind::Rule)), "---");
    }

    #[test]
    fn div_block_source_covers_both_fences() {
        let src = ":::note\ninside\n:::";
        let r = reduce_spanned(src);
        let div = r
            .blocks
            .iter()
            .find(|b| matches!(b.kind, BlockKind::Div { .. }))
            .expect("div block");
        assert_eq!(div.source, 0..src.len());
    }

    #[test]
    fn inline_runs_coalesce_across_soft_breaks() {
        let r = reduce_ok("first\nsecond");
        assert_eq!(r.text, "first second");
        assert_eq!(r.inline.len(), 1, "got {:?}", r.inline);
    }

    #[test]
    fn unclosed_blocks_are_flushed_as_blocks_at_finish() {
        // Hand-rolled stream with no ParagraphEnd: the block must
        // still land in `blocks` rather than vanish.
        let events = vec![
            RichEvent::ParagraphStart,
            RichEvent::Text("dangling".to_string()),
        ];
        let r = reduce(&events, &RichTextStyleSheet::new(), &base_style());
        assert_eq!(r.blocks.len(), 1);
        assert!(matches!(r.blocks[0].kind, BlockKind::Paragraph));
        assert_eq!(r.blocks[0].range, 0..8);
    }

    #[test]
    fn depth_increments_inside_nested_divs() {
        let r = reduce_ok(":::outer\n:::inner\nx\n:::\n:::");
        let inner = r
            .blocks
            .iter()
            .find(|b| matches!(&b.kind, BlockKind::Div { class } if class == "inner"))
            .unwrap();
        let outer = r
            .blocks
            .iter()
            .find(|b| matches!(&b.kind, BlockKind::Div { class } if class == "outer"))
            .unwrap();
        assert_eq!(outer.depth, 0);
        assert_eq!(inner.depth, 1);
    }
}
