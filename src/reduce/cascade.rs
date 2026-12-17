//! The style-cascade machinery shared by the reduction backends.
//!
//! A [`Cascade`] walks a [`RichEvent`] stream maintaining the stacks a
//! marquee cascade needs — the span style stack, the open-block stack,
//! and the list-numbering stack — without owning any output buffer.
//! Backends ([`super::reduce`]'s flat-run reducer and
//! [`crate::reduce_html`]'s HTML emitter) drive it with *marks*: byte
//! offsets into whatever buffer they are building, recorded where the
//! flat reducer records text positions and ignored where the HTML
//! emitter's nested elements make positions irrelevant.

use std::ops::Range;

use crate::css_color;
use crate::length::pt;
use crate::parser::{RichEvent, Selector};
use crate::sheet::RichTextStyleSheet;
use crate::style::{ResolvedStyle, StyleDelta};
use agalma::palette::ThemeColor;

use super::BlockKind;

/// Zero-width space: what an image tag leaves in the text so its
/// object has a byte position to hang on. Invisible in every font and
/// a line-break opportunity, so a run of images can wrap between them.
pub(crate) const OBJECT_PLACEHOLDER: &str = "\u{200b}";

/// A block closed by the cascade, handed to the driver to record.
pub(crate) struct ClosedBlock {
    /// Driver-supplied mark captured when the block opened.
    pub start: usize,
    /// Driver-supplied mark passed to [`Cascade::close_block`].
    pub end: usize,
    /// Source byte range from the event that opened the block to the
    /// one that closed it. Empty when the driver sets no source spans.
    pub source: Range<usize>,
    /// What kind of block.
    pub kind: BlockKind,
    /// Depth of the block's containing div stack at open time.
    pub depth: usize,
    /// Resolved style captured at open time.
    pub style: ResolvedStyle,
}

/// What a popped style frame had open, for the driver to close out.
///
/// The `usize` in each option is the mark captured when the frame
/// opened; the driver pairs it with its own current position.
#[derive(Default)]
pub(crate) struct PoppedStyle {
    /// Baseline shift started by this frame, as `(start_mark, shift_pt)`.
    pub baseline: Option<(usize, f64)>,
    /// Link opened by this frame, as `(start_mark, dest)`.
    pub link: Option<(usize, String)>,
}

/// One frame on the cascade stack.
struct StyleFrame {
    /// The resolved style in effect while this frame is on the stack.
    style: ResolvedStyle,
    /// Mark where this frame's baseline shift began, when the frame
    /// changed the shift relative to its parent.
    baseline_start: Option<usize>,
    /// Mark and destination when this frame is a link.
    link: Option<(usize, String)>,
}

/// One frame on the block stack.
struct BlockFrame {
    /// Driver-supplied mark captured when this block opened.
    start: usize,
    /// Source byte offset of the event that opened this block.
    source_start: usize,
    kind: BlockKind,
    /// Depth of the block-container stack when this block opened.
    depth: usize,
    /// Resolved style captured at open-time.
    style: ResolvedStyle,
}

/// One list container's running state.
struct ListFrame {
    /// The number of the next item to open.
    next_ordinal: u64,
    /// `true` for ordered lists.
    ordered: bool,
}

/// Which events belong to a paragraph whose whole content is one
/// image — both the `ParagraphStart` and the `Image` itself, so the
/// paragraph can take the `img` style and the object knows it is a
/// block.
///
/// This is marquee's rule: an image tag is a span like any other
/// until it is the only thing in its paragraph, at which point it
/// becomes the paragraph's box.
pub(crate) fn block_image_events(events: &[RichEvent]) -> Vec<bool> {
    let mut out = vec![false; events.len()];
    for (i, e) in events.iter().enumerate() {
        if !matches!(e, RichEvent::ParagraphStart) {
            continue;
        }
        let mut image: Option<usize> = None;
        let mut lone = true;
        let mut end = None;
        for (j, inner) in events.iter().enumerate().skip(i + 1) {
            match inner {
                RichEvent::ParagraphEnd => {
                    end = Some(j);
                    break;
                }
                RichEvent::Image { .. } if image.is_none() => image = Some(j),
                // Whitespace around the tag is what a source file
                // looks like; anything else makes the image inline.
                RichEvent::Text(t) if t.trim().is_empty() => {}
                _ => {
                    lone = false;
                    break;
                }
            }
        }
        if let (true, Some(j), Some(_)) = (lone, image, end) {
            out[i] = true;
            out[j] = true;
        }
    }
    out
}

/// The marker text for a list item at the given ordinal and bullet
/// nesting depth. `None` when the sheet's `list_item.bullet` vector
/// is empty (user opts out of markers) or when the depth's bullet is
/// an empty string.
pub(crate) fn compute_marker(
    sheet: &RichTextStyleSheet,
    ordered: bool,
    ordinal: u64,
    bullet_depth: usize,
) -> Option<String> {
    if ordered {
        return Some(format!("{ordinal}."));
    }
    match sheet.get("list_item").and_then(|d| d.bullet.as_ref()) {
        Some(v) if v.is_empty() => None,
        Some(v) => {
            let s = &v[bullet_depth % v.len()];
            if s.is_empty() {
                None
            } else {
                Some(s.clone())
            }
        }
        None => Some("•".to_string()),
    }
}

/// The sheet selector a heading of the given level resolves against.
pub(crate) fn heading_key(level: u8) -> &'static str {
    match level {
        1 => "h1",
        2 => "h2",
        3 => "h3",
        4 => "h4",
        5 => "h5",
        _ => "h6",
    }
}

pub(crate) fn rgb8_to_color(r: u8, g: u8, b: u8) -> zygos::color::Color {
    zygos::color::Color::from_rgba8(r, g, b, 255)
}

/// The style cascade: span styles, open blocks, and list numbering.
///
/// Constructed with the document root already resolved (the caller's
/// base style with the sheet's `base` selector applied). All methods
/// take `mark`s — positions meaningful to the driving backend — so
/// the cascade never touches an output buffer.
pub(crate) struct Cascade {
    /// The run's base font size — what `Rem` lengths measure against.
    base_size_pt: f64,
    /// Cascade stack, root at index 0 and the deepest span on top.
    style_stack: Vec<StyleFrame>,
    /// Stack of open blocks.
    block_stack: Vec<BlockFrame>,
    /// Stack of active lists.
    list_stack: Vec<ListFrame>,
    /// True between an `ItemStart` and the item's body opening. See
    /// the tight/loose discussion on the reduce driver's consume.
    item_body_pending: bool,
    /// True while a synthetic tight-item body paragraph sits open.
    synthetic_paragraph_open: bool,
    /// Source byte range of the event currently being consumed, as
    /// set by [`Cascade::set_source`] — `0..0` for a driver that
    /// tracks no source spans. Blocks record their source from it.
    source: Range<usize>,
}

impl Cascade {
    /// The document root: the caller's base style with the sheet's
    /// `base` selector applied, so a sheet can set run-wide line
    /// height or tracking without every block repeating it.
    pub(crate) fn new(sheet: &RichTextStyleSheet, base: &ResolvedStyle) -> Self {
        let root = match sheet.get("base") {
            Some(d) => base.apply(d, base, base.size_pt),
            None => base.clone(),
        };
        Self {
            base_size_pt: base.size_pt,
            style_stack: vec![StyleFrame {
                style: root,
                baseline_start: None,
                link: None,
            }],
            block_stack: Vec::new(),
            list_stack: Vec::new(),
            item_body_pending: false,
            synthetic_paragraph_open: false,
            source: 0..0,
        }
    }

    /// Set the source byte range of the event about to be consumed.
    pub(crate) fn set_source(&mut self, source: Range<usize>) {
        self.source = source;
    }

    /// Source byte range of the event currently being consumed.
    pub(crate) fn source(&self) -> Range<usize> {
        self.source.clone()
    }

    /// The style currently in effect — top of the cascade stack.
    pub(crate) fn top(&self) -> &ResolvedStyle {
        &self.style_stack.last().expect("cascade root").style
    }

    /// The resolved style of the block currently open, including any
    /// overlay applied after opening.
    pub(crate) fn block_style(&self) -> Option<&ResolvedStyle> {
        self.block_stack.last().map(|f| &f.style)
    }

    /// Resolve a sheet selector against the current cascade top.
    pub(crate) fn resolve_class(&self, key: &str, sheet: &RichTextStyleSheet) -> ResolvedStyle {
        let n = self.style_stack.len();
        let parent = &self.style_stack[n - 1].style;
        let grandparent = &self.style_stack[n.saturating_sub(2)].style;
        match sheet.get(key) {
            Some(d) => parent.apply(d, grandparent, self.base_size_pt),
            None => parent.clone(),
        }
    }

    pub(crate) fn lookup_class(
        &self,
        name: &str,
        sheet: &RichTextStyleSheet,
    ) -> Option<StyleDelta> {
        sheet.get(name).cloned()
    }

    /// Container-depth = how many BlockQuote / Div / List /
    /// ListItem frames are currently open.
    pub(crate) fn container_depth(&self) -> usize {
        self.block_stack
            .iter()
            .filter(|f| {
                matches!(
                    f.kind,
                    BlockKind::BlockQuote
                        | BlockKind::List { .. }
                        | BlockKind::ListItem { .. }
                        | BlockKind::Div { .. }
                )
            })
            .count()
    }

    /// Cascade `delta` onto the current top of stack and push the
    /// result.
    fn push_resolved(&mut self, delta: &StyleDelta, mark: usize) {
        let n = self.style_stack.len();
        let parent = &self.style_stack[n - 1].style;
        let grandparent = &self.style_stack[n.saturating_sub(2)].style;
        let style = parent.apply(delta, grandparent, self.base_size_pt);
        self.push_style(style, mark);
    }

    fn push_style(&mut self, style: ResolvedStyle, mark: usize) {
        let baseline_start = (style.baseline_pt != self.top().baseline_pt).then_some(mark);
        self.style_stack.push(StyleFrame {
            style,
            baseline_start,
            link: None,
        });
    }

    /// Pop the top style frame, reporting whatever it had open.
    /// Refuses to pop the root frame.
    pub(crate) fn pop_style(&mut self, mark: usize) -> PoppedStyle {
        if self.style_stack.len() <= 1 {
            return PoppedStyle::default();
        }
        let frame = self.style_stack.pop().expect("non-root frame");
        PoppedStyle {
            baseline: frame
                .baseline_start
                .filter(|&start| mark > start)
                .map(|start| (start, frame.style.baseline_pt)),
            link: frame.link.filter(|&(start, _)| mark > start),
        }
    }

    /// Push an inline span styled by the named sheet selector.
    pub(crate) fn push_inline(&mut self, key: &str, sheet: &RichTextStyleSheet, mark: usize) {
        let style = self.resolve_class(key, sheet);
        self.push_style(style, mark);
    }

    /// Record the top frame as a link with the given destination and
    /// start mark.
    pub(crate) fn set_link(&mut self, mark: usize, dest: String) {
        if let Some(frame) = self.style_stack.last_mut() {
            frame.link = Some((mark, dest));
        }
    }

    /// Push a `{selector body}` span, resolving the selector the way
    /// marquee does (sheet entry, then CSS colour keyword, then
    /// literal size / hex colour).
    pub(crate) fn push_selector(
        &mut self,
        sel: &Selector,
        sheet: &RichTextStyleSheet,
        mark: usize,
    ) {
        let delta = match sel {
            Selector::Class(name) => self.lookup_class(name, sheet).unwrap_or_else(|| {
                // Fall back to CSS colour keyword.
                css_color(name).map_or_else(StyleDelta::empty, |[r, g, b]| StyleDelta {
                    color: Some(ThemeColor::Fixed(rgb8_to_color(r, g, b))),
                    ..StyleDelta::empty()
                })
            }),
            Selector::HexColor([r, g, b]) => StyleDelta {
                color: Some(ThemeColor::Fixed(rgb8_to_color(*r, *g, *b))),
                ..StyleDelta::empty()
            },
            Selector::Size(size_pt) => StyleDelta {
                size: Some(pt(*size_pt)),
                ..StyleDelta::empty()
            },
            // An id the sheet doesn't define carries no style — the
            // span's content still renders, matching the unknown-class
            // fallback.
            Selector::HashName(name) => self
                .lookup_class(name, sheet)
                .unwrap_or_else(StyleDelta::empty),
            // A palette name defers to the caller's palette at resolve
            // time; an unknown name lands on `ink` there. The anchors
            // map to their dedicated variants — they aren't entries in
            // the palette's `named` map, so a plain `Named` lookup
            // would mis-resolve `paper` / `accent` to `ink`.
            Selector::PaletteName(name) => StyleDelta {
                color: Some(match name.as_str() {
                    "paper" => ThemeColor::Paper,
                    "ink" => ThemeColor::Ink,
                    "accent" => ThemeColor::Accent,
                    _ => ThemeColor::Named(name.clone()),
                }),
                ..StyleDelta::empty()
            },
        };
        self.push_resolved(&delta, mark);
    }

    /// Open a block styled by the named sheet selector, recording
    /// `mark` as its start. The cascade its content inherits carries
    /// only the glyph-level fields — the block paints its own box, so
    /// a descendant span must not repaint the background and border.
    pub(crate) fn open_block(
        &mut self,
        kind: BlockKind,
        sheet: &RichTextStyleSheet,
        class_key: &str,
        mark: usize,
    ) {
        let style = self.resolve_class(class_key, sheet);
        let depth = self.container_depth();
        self.push_style(style.for_inline(), mark);
        self.block_stack.push(BlockFrame {
            start: mark,
            source_start: self.source.start,
            kind,
            depth,
            style,
        });
    }

    /// Close the innermost open block, reporting it to the driver.
    pub(crate) fn close_block(&mut self, mark: usize) -> Option<ClosedBlock> {
        // Pop the cascade frame first (LIFO). block_stack and
        // style_stack were pushed in the same order, so they stay
        // balanced.
        self.pop_style(mark);
        let source_end = self.source.end;
        self.block_stack.pop().map(|frame| ClosedBlock {
            start: frame.start,
            end: mark,
            source: frame.source_start..source_end.max(frame.source_start),
            kind: frame.kind,
            depth: frame.depth,
            style: frame.style,
        })
    }

    /// Cascade `key`'s delta onto the block currently open, and onto
    /// the cascade its content inherits. Used for a block image,
    /// where marquee gives the paragraph the image element's style.
    pub(crate) fn overlay_block_class(&mut self, key: &str, sheet: &RichTextStyleSheet) {
        let Some(delta) = self.lookup_class(key, sheet) else {
            return;
        };
        let n = self.style_stack.len();
        let base_size = self.base_size_pt;
        if let Some(frame) = self.block_stack.last_mut() {
            let grandparent = &self.style_stack[n.saturating_sub(2)].style;
            frame.style = frame.style.apply(&delta, grandparent, base_size);
        }
        let inherited = self
            .block_stack
            .last()
            .map(|frame| frame.style.for_inline());
        if let (Some(inherited), Some(frame)) = (inherited, self.style_stack.last_mut()) {
            frame.style = inherited;
        }
    }

    /// Open a list container. Nested lists sit inside a ListItem's
    /// content flow, so the top/bottom margin that separates a list
    /// from surrounding prose would read as a spurious gap; zero it.
    pub(crate) fn on_list_start(
        &mut self,
        ordered: bool,
        start: u64,
        sheet: &RichTextStyleSheet,
        mark: usize,
    ) {
        let nested = !self.list_stack.is_empty();
        self.list_stack.push(ListFrame {
            next_ordinal: start,
            ordered,
        });
        self.open_block(
            BlockKind::List { ordered, start },
            sheet,
            if ordered { "list_ordered" } else { "list" },
            mark,
        );
        if nested {
            if let Some(frame) = self.block_stack.last_mut() {
                frame.style.margin_pt[0] = 0.0;
                frame.style.margin_pt[2] = 0.0;
            }
        }
    }

    /// Close a list container and pop its numbering state.
    pub(crate) fn on_list_end(&mut self, mark: usize) -> Option<ClosedBlock> {
        let closed = self.close_block(mark);
        self.list_stack.pop();
        closed
    }

    /// Open a list item as a *container*, returning the marker text
    /// the sheet assigns it. Its body paragraph opens later, once the
    /// driver knows whether the item is tight (`list_item_body`) or
    /// loose (`paragraph`).
    pub(crate) fn on_item_start(
        &mut self,
        sheet: &RichTextStyleSheet,
        mark: usize,
    ) -> Option<String> {
        let (ordinal, ordered) = self
            .list_stack
            .last_mut()
            .map(|f| {
                let n = f.next_ordinal;
                f.next_ordinal += 1;
                (n, f.ordered)
            })
            .unwrap_or((1, false));
        // Bullets cycle on consecutive *unordered* nesting: an `ol`
        // between two `ul`s restarts the bullet set, matching marquee.
        let bullet_depth = self
            .list_stack
            .iter()
            .rev()
            .take_while(|f| !f.ordered)
            .count()
            .saturating_sub(1);
        let marker = compute_marker(sheet, ordered, ordinal, bullet_depth);
        self.open_block(
            BlockKind::ListItem {
                ordinal,
                marker: marker.clone(),
            },
            sheet,
            "list_item",
            mark,
        );
        self.item_body_pending = true;
        marker
    }

    /// True between an `ItemStart` and the item's body opening.
    pub(crate) fn item_body_pending(&self) -> bool {
        self.item_body_pending
    }

    /// True while a synthetic tight-item body paragraph sits open.
    pub(crate) fn synthetic_open(&self) -> bool {
        self.synthetic_paragraph_open
    }

    /// Note an explicit `ParagraphStart`: the pending item is loose
    /// and this paragraph is its body.
    pub(crate) fn note_paragraph_start(&mut self) {
        self.item_body_pending = false;
    }

    /// Open the synthetic `list_item_body` paragraph of a tight item.
    pub(crate) fn open_item_body(&mut self, sheet: &RichTextStyleSheet, mark: usize) {
        self.item_body_pending = false;
        self.open_block(BlockKind::Paragraph, sheet, "list_item_body", mark);
        self.synthetic_paragraph_open = true;
    }

    /// Open and immediately close an empty `list_item_body` paragraph
    /// for an item that never produced content.
    pub(crate) fn open_and_close_item_body(
        &mut self,
        sheet: &RichTextStyleSheet,
        mark: usize,
    ) -> Option<ClosedBlock> {
        self.item_body_pending = false;
        self.open_block(BlockKind::Paragraph, sheet, "list_item_body", mark);
        self.close_block(mark)
    }

    /// Close a synthetic tight-item body left open by a nested
    /// container or the item's end.
    pub(crate) fn close_synthetic(&mut self, mark: usize) -> Option<ClosedBlock> {
        self.synthetic_paragraph_open = false;
        self.close_block(mark)
    }

    /// The start mark of the innermost open block, for drivers that
    /// trim trailing content at block end (code-block newlines).
    pub(crate) fn open_block_start(&self) -> Option<usize> {
        self.block_stack.last().map(|f| f.start)
    }

    /// Flush any frames left open by an unbalanced stream, reporting
    /// the closed blocks and popped styles to the driver.
    pub(crate) fn finish(&mut self, mark: usize) -> (Vec<ClosedBlock>, Vec<PoppedStyle>) {
        let mut closed = Vec::new();
        while let Some(frame) = self.block_stack.pop() {
            closed.push(ClosedBlock {
                start: frame.start,
                end: mark,
                source: frame.source_start..self.source.end.max(frame.source_start),
                kind: frame.kind,
                depth: frame.depth,
                style: frame.style,
            });
        }
        let mut popped = Vec::new();
        while self.style_stack.len() > 1 {
            popped.push(self.pop_style(mark));
        }
        (closed, popped)
    }
}
