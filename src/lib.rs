//! Marquee-flavoured markdown, renderer-free: markdown source in, a
//! rich event stream and — with the `reduce` feature — a
//! style-cascaded document model out.
//!
//! Modelled on the R package [marquee](https://marquee.r-lib.org). The
//! parser recognises standard CommonMark (strikethrough, superscript,
//! subscript and math enabled) plus the marquee extensions:
//! `:::class … :::` fenced divs and `{selector body}` inline spans.
//! `_x_` is underline and `*x*` is italic — marquee's reading of the
//! two emphasis delimiters. **Parsing never fails**: a malformed
//! construct degrades to the characters that spell it, because markdown
//! here is a formatting convenience layered over arbitrary user
//! strings.
//!
//! Two consumption levels:
//!
//! - **Events** — [`parse`] turns source into a [`RichEvent`] stream:
//!   matched block and inline start/end pairs plus leaf events. A
//!   consumer that keeps the document's structure (an HTML emitter
//!   mapping `{.note x}` to `<span class="note">`, say) works at this
//!   level and needs no style vocabulary.
//! - **Reduced document** (`reduce` feature) — [`mod@reduce`] cascades
//!   a [`RichTextStyleSheet`](sheet::RichTextStyleSheet) over the event
//!   stream and flattens the document into one string plus byte-ranged
//!   side tables ([`BuiltRuns`]), lengths already in points. This is
//!   the IR a glyph-shaping layout pass consumes.
//! - **HTML fragment** (`reduce` feature) — [`mod@reduce_html`] runs the
//!   same cascade but preserves structure as nested elements, emitting
//!   an HTML fragment whose classes resolve against a caller-shared
//!   [`StyleRegistry`]. One registry serves many fragments (table
//!   cells), so each distinct style costs one CSS rule.

pub mod parser;
#[cfg(feature = "reduce")]
pub mod reduce;
#[cfg(feature = "reduce")]
pub mod reduce_html;

pub use parser::{parse, parse_with_spans, Parsed, RichEvent, Selector};

#[cfg(feature = "reduce")]
pub use reduce::css::StyleRegistry;
#[cfg(feature = "reduce")]
pub use reduce::{
    reduce, reduce_with_spans, BaselineRun, Block, BlockKind, BuiltRuns, InlineObject, InlineRun,
    LinkRun,
};
#[cfg(feature = "reduce")]
pub use reduce_html::reduce_html;

// Re-exported so a consumer of the reduced model names one crate for
// the vocabulary `reduce` resolves against.
#[cfg(feature = "reduce")]
pub use agalma::css::css_color;
#[cfg(feature = "reduce")]
pub use agalma::filter;
#[cfg(feature = "reduce")]
pub use agalma::rich::{length, sheet, style};
#[cfg(feature = "reduce")]
pub use agalma::text::TextStyle;
#[cfg(feature = "reduce")]
pub use zygos::color::Color;
