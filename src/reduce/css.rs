//! Turn resolved styles into CSS and deduplicate the rules.
//!
//! `style_to_css` maps a [`ResolvedStyle`] — lengths already in
//! points — onto CSS declarations (CSS understands `pt`, so values
//! move verbatim). [`StyleRegistry`] interns the resulting rule
//! bodies under generated class names so that many fragments reduced
//! against the same sheet — table cells, say — share one compact
//! stylesheet instead of repeating declarations per fragment.

use std::collections::HashMap;
use std::fmt::Write as _;

use agalma::filter::{ColorFunction, Filter, FilterPrimitive};
use agalma::length::{Length, LengthAnchors};
use agalma::palette::{Palette, ThemeColor};
use zygos::color::Color;

use agalma::style::HAlign;

use crate::length::LineHeightSpec;
use crate::style::{Direction, ResolvedStyle};

/// A deduplicating store of CSS rules behind generated class names.
///
/// One registry is shared across many `reduce_html` calls (one per
/// table cell, say); identical resolved styles map to the same class,
/// so [`Self::render_css`] emits each rule once. Class names are
/// `gr0`, `gr1`, … in first-use order, making output deterministic.
pub struct StyleRegistry<'p> {
    palette: &'p Palette,
    /// Rule bodies in minting order, paired with their class names.
    rules: Vec<(String, String)>,
    /// Rule body → index into `rules`.
    index: HashMap<String, usize>,
}

impl<'p> StyleRegistry<'p> {
    /// An empty registry whose colours resolve against `palette`.
    pub fn new(palette: &'p Palette) -> Self {
        Self {
            palette,
            rules: Vec::new(),
            index: HashMap::new(),
        }
    }

    /// Intern `style`, returning its class name (minted on first
    /// sight of its rule body). `backdrop` is the resolved colour
    /// behind the text, used to resolve contrast-relative
    /// [`ThemeColor`]s; `None` falls back to the palette's paper.
    /// `extra` appends raw declarations a caller derives outside the
    /// style model (an image's `height`, say).
    pub fn register(
        &mut self,
        style: &ResolvedStyle,
        backdrop: Option<Color>,
        extra: Option<&str>,
    ) -> String {
        let mut body = style_to_css(style, self.palette, backdrop);
        if let Some(extra) = extra {
            if !extra.is_empty() {
                body.push_str(extra);
            }
        }
        if let Some(&i) = self.index.get(&body) {
            return self.rules[i].1.clone();
        }
        let class = format!("gr{}", self.rules.len());
        self.index.insert(body.clone(), self.rules.len());
        self.rules.push((body, class.clone()));
        class
    }

    /// Resolve a [`ThemeColor`] to a concrete colour against this
    /// registry's palette — what drivers use to track the backdrop
    /// behind nested block backgrounds.
    pub fn resolve(&self, color: &ThemeColor, backdrop: Option<Color>) -> Color {
        match backdrop {
            Some(bg) => color.resolve_against(self.palette, bg),
            None => color.resolve(self.palette),
        }
    }

    /// All collected rules as a `<style>`-ready CSS sheet, one
    /// `.grN{…}` rule per line in minting order.
    pub fn render_css(&self) -> String {
        let mut out = String::new();
        for (body, class) in &self.rules {
            let _ = writeln!(out, ".{class}{{{body}}}");
        }
        out
    }
}

/// The CSS declarations for a resolved style, concatenated as
/// `name:value;` pairs. Fields at their neutral value (zero spacing,
/// no decorations) are omitted so rules stay compact; everything a
/// shaping layout would honour — size, weight, colour, tracking,
/// decorations, box spacing, borders — is emitted.
pub(crate) fn style_to_css(
    style: &ResolvedStyle,
    palette: &Palette,
    backdrop: Option<Color>,
) -> String {
    let mut css = String::new();
    if let Some(family) = &style.family {
        push_font_family(&mut css, family);
    }
    let _ = write!(css, "font-weight:{};", style.weight);
    if style.italic {
        css.push_str("font-style:italic;");
    }
    if style.width != 1.0 {
        let _ = write!(css, "font-stretch:{}%;", style.width * 100.0);
    }
    let _ = write!(css, "font-size:{}pt;", fmt_num(style.size_pt));
    if let Some(color) = &style.color {
        let _ = write!(css, "color:{};", color_to_css(color, palette, backdrop));
    }
    if style.tracking != 0.0 {
        // Tracking is in 1/1000 em; convert to points via the size.
        let pt = f64::from(style.tracking) / 1000.0 * style.size_pt;
        let _ = write!(css, "letter-spacing:{}pt;", fmt_num(pt));
    }
    match (style.underline, style.strikethrough) {
        (true, true) => css.push_str("text-decoration:underline line-through;"),
        (true, false) => css.push_str("text-decoration:underline;"),
        (false, true) => css.push_str("text-decoration:line-through;"),
        (false, false) => {}
    }
    if style.baseline_pt != 0.0 {
        let _ = write!(css, "vertical-align:{}pt;", fmt_num(style.baseline_pt));
    }
    if let Some(stroke) = &style.text_stroke {
        let _ = write!(
            css,
            "-webkit-text-stroke:{}pt {};",
            fmt_num(style.text_stroke_width_pt),
            color_to_css(stroke, palette, backdrop)
        );
    }
    if !style.features.is_empty() {
        css.push_str("font-feature-settings:");
        for (i, f) in style.features.iter().enumerate() {
            let tag = String::from_utf8_lossy(&f.tag);
            let _ = write!(
                css,
                "{}\"{}\" {}",
                if i == 0 { "" } else { ", " },
                tag,
                f.value
            );
        }
        css.push(';');
    }
    match style.lineheight {
        LineHeightSpec::Mult(m) => {
            let _ = write!(css, "line-height:{};", fmt_num(m));
        }
        // A `Relative` multiplier survives resolution only at the
        // root; treat it as a plain multiple there.
        LineHeightSpec::Relative(m) => {
            let _ = write!(css, "line-height:{};", fmt_num(m));
        }
        LineHeightSpec::Pt(p) => {
            let _ = write!(css, "line-height:{}pt;", fmt_num(p));
        }
    }
    if let Some(align) = &style.align {
        let value = match align {
            HAlign::Start => "start",
            HAlign::Center => "center",
            HAlign::End => "end",
            HAlign::Justify => "justify",
        };
        let _ = write!(css, "text-align:{value};");
    }
    if let Some(direction) = &style.text_direction {
        let value = match direction {
            Direction::Auto => "auto",
            Direction::Ltr => "ltr",
            Direction::Rtl => "rtl",
        };
        let _ = write!(css, "direction:{value};");
    }
    if style.indent_pt != 0.0 {
        let _ = write!(css, "text-indent:{}pt;", fmt_num(style.indent_pt));
    }
    if style.hanging_pt != 0.0 {
        // Hanging indent = pad the block in, pull the first line back.
        let _ = write!(
            css,
            "padding-left:{}pt;text-indent:{}pt;",
            fmt_num(style.hanging_pt),
            fmt_num(-style.hanging_pt)
        );
    }
    push_box(&mut css, "margin", &style.margin_pt);
    push_box(&mut css, "padding", &style.padding_pt);
    if let Some(background) = &style.background {
        let _ = write!(
            css,
            "background-color:{};",
            color_to_css(background, palette, backdrop)
        );
    }
    let has_border =
        style.border_color.is_some() && style.border_width_pt.iter().any(|&w| w != 0.0);
    if has_border {
        let border = style.border_color.as_ref().expect("border colour");
        let _ = write!(
            css,
            "border:{}pt {} {};",
            fmt_num(max_of(&style.border_width_pt)),
            if style.border_type.is_some() {
                "dashed"
            } else {
                "solid"
            },
            color_to_css(border, palette, backdrop)
        );
        if !style
            .border_width_pt
            .iter()
            .all(|&w| w == style.border_width_pt[0])
        {
            let _ = write!(
                css,
                "border-width:{}pt {}pt {}pt {}pt;",
                fmt_num(style.border_width_pt[0]),
                fmt_num(style.border_width_pt[1]),
                fmt_num(style.border_width_pt[2]),
                fmt_num(style.border_width_pt[3])
            );
        }
    }
    // The radius rounds the background too (CSS clips backgrounds to
    // the border box), so it applies whenever something is painted —
    // a visible border or a background — not only bordered boxes.
    if style.border_radius_pt != 0.0 && (has_border || style.background.is_some()) {
        let _ = write!(css, "border-radius:{}pt;", fmt_num(style.border_radius_pt));
    }
    if let Some(filter) = &style.filter {
        if let Some(decls) = filter_to_css(filter, style.size_pt, palette, backdrop) {
            css.push_str(&decls);
        }
    }
    css
}

/// The CSS declarations for a filter effect, best-effort; `None` for
/// primitives with no CSS approximation (they degrade to no filter,
/// as the module's degrade rules document).
///
/// Direct mappings use the CSS `filter` functions (`blur`,
/// `drop-shadow`, the colour functions). `DropShadowOnly` and
/// `InnerGlow` approximate as `box-shadow` — exact for a block's box
/// (the shadow CSS paints is the border box's, which is what a block
/// filter means), approximate for an inline run (a shadow of the
/// run's box fragments rather than its glyph shapes; glyph-true
/// glows need the SVG filter vocabulary). An inner glow's `width`
/// maps to box-shadow's spread radius (the solid reach) and
/// `std_dev` to the blur radius. `Offset` becomes
/// `transform:translate`, which CSS ignores on non-replaced inline
/// boxes, so span offsets degrade in the browser. Spatial
/// [`Length`]s resolve against the style's own font size, keeping
/// the points-verbatim rule.
pub(crate) fn filter_to_css(
    filter: &Filter,
    size_pt: f64,
    palette: &Palette,
    backdrop: Option<Color>,
) -> Option<String> {
    // Graphs degrade wholesale, never partially.
    let Filter::Single(prim) = filter else {
        return None;
    };
    let pt = |l: Length| fmt_num(l.resolve(size_pt, LengthAnchors::DEFAULT));
    let decl = match prim {
        FilterPrimitive::GaussianBlur { std_dev } => {
            format!("filter:blur({}pt);", pt(*std_dev))
        }
        FilterPrimitive::DropShadow {
            dx,
            dy,
            std_dev,
            color,
        } => format!(
            "filter:drop-shadow({}pt {}pt {}pt {});",
            pt(*dx),
            pt(*dy),
            pt(*std_dev),
            color_to_css(color, palette, backdrop)
        ),
        FilterPrimitive::DropShadowOnly {
            dx,
            dy,
            std_dev,
            color,
        } => format!(
            "box-shadow:{}pt {}pt {}pt {};",
            pt(*dx),
            pt(*dy),
            pt(*std_dev),
            color_to_css(color, palette, backdrop)
        ),
        FilterPrimitive::Offset { dx, dy } => {
            format!("transform:translate({}pt,{}pt);", pt(*dx), pt(*dy))
        }
        FilterPrimitive::InnerGlow {
            width,
            std_dev,
            color,
        } => format!(
            "box-shadow:inset 0 0 {}pt {}pt {};",
            pt(*std_dev),
            pt(*width),
            color_to_css(color, palette, backdrop)
        ),
        FilterPrimitive::ColorFunction(f) => format!("filter:{};", color_function_to_css(f)),
        _ => return None,
    };
    Some(decl)
}

/// The CSS `filter` function for a colour function; the names and
/// argument conventions are identical to CSS's own.
fn color_function_to_css(f: &ColorFunction) -> String {
    let n = |v: f32| fmt_num(f64::from(v));
    let (name, arg) = match f {
        ColorFunction::Brightness(v) => ("brightness", n(*v)),
        ColorFunction::Contrast(v) => ("contrast", n(*v)),
        ColorFunction::Grayscale(v) => ("grayscale", n(*v)),
        ColorFunction::HueRotate(v) => ("hue-rotate", format!("{}deg", n(*v))),
        ColorFunction::Invert(v) => ("invert", n(*v)),
        ColorFunction::Opacity(v) => ("opacity", n(*v)),
        ColorFunction::Saturate(v) => ("saturate", n(*v)),
        ColorFunction::Sepia(v) => ("sepia", n(*v)),
    };
    format!("{name}({arg})")
}

/// Emit `font-family`. Generic family names must NOT be quoted (a
/// quoted `"monospace"` is a literal family lookup that falls back to
/// the default serif when no such family exists); concrete family
/// names are quoted to survive embedded whitespace.
fn push_font_family(css: &mut String, family: &str) {
    const GENERICS: [&str; 7] = [
        "serif",
        "sans-serif",
        "monospace",
        "cursive",
        "fantasy",
        "system-ui",
        "emoji",
    ];
    if GENERICS.contains(&family.to_ascii_lowercase().as_str()) {
        let _ = write!(css, "font-family:{family};");
    } else {
        let _ = write!(css, "font-family:\"{family}\";");
    }
}

/// A `ThemeColor` resolved to a `#rrggbb` / `#rrggbbaa` literal.
/// Contrast-relative colours pick against `backdrop`, falling back to
/// the palette's paper anchor — the same default [`ThemeColor`]
/// itself uses.
pub(crate) fn color_to_css(
    color: &ThemeColor,
    palette: &Palette,
    backdrop: Option<Color>,
) -> String {
    let resolved = match backdrop {
        Some(bg) => color.resolve_against(palette, bg),
        None => color.resolve_against(palette, palette.paper),
    };
    let c = resolved.to_rgba8();
    let (r, g, b, a) = (c.r, c.g, c.b, c.a);
    if a == 255 {
        format!("#{:02x}{:02x}{:02x}", r, g, b)
    } else {
        format!("#{:02x}{:02x}{:02x}{:02x}", r, g, b, a)
    }
}

/// Push a box shorthand (`margin` / `padding`) when any side is
/// non-zero.
fn push_box(css: &mut String, name: &str, sides: &[f64; 4]) {
    if sides.iter().any(|&v| v != 0.0) {
        let _ = write!(
            css,
            "{name}:{}pt {}pt {}pt {}pt;",
            fmt_num(sides[0]),
            fmt_num(sides[1]),
            fmt_num(sides[2]),
            fmt_num(sides[3])
        );
    }
}

fn max_of(sides: &[f64; 4]) -> f64 {
    sides.iter().copied().fold(0.0, f64::max)
}

/// Format a point value compactly: integers without a fraction,
/// anything else trimmed to three decimals.
fn fmt_num(v: f64) -> String {
    if v.fract() == 0.0 {
        format!("{}", v as i64)
    } else {
        let s = format!("{:.3}", v);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Escape text content for HTML: `&`, `<`, `>`.
pub(crate) fn escape_html_text(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Escape an attribute value for HTML (double-quoted): text escapes
/// plus the quote itself.
pub(crate) fn escape_html_attr(s: &str) -> String {
    escape_html_text(s).replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use agalma::filter::FilterPrimitive;
    use agalma::length::pt;
    use agalma::text::TextStyle;

    fn styled(filter: Filter) -> (ResolvedStyle, Palette) {
        let mut style = ResolvedStyle::from_base(&TextStyle::new(10.0));
        style.filter = Some(filter);
        (style, Palette::default())
    }

    fn css_of(filter: Filter) -> String {
        let (style, palette) = styled(filter);
        style_to_css(&style, &palette, None)
    }

    #[test]
    fn blur_maps_to_css_filter() {
        let css = css_of(Filter::blur(pt(4.0)));
        assert!(css.contains("filter:blur(4pt);"), "got {css}");
    }

    #[test]
    fn drop_shadow_maps_to_css_filter() {
        let css = css_of(Filter::drop_shadow(
            pt(2.0),
            pt(3.0),
            pt(1.5),
            ThemeColor::Ink,
        ));
        assert!(
            css.contains("filter:drop-shadow(2pt 3pt 1.5pt #"),
            "got {css}"
        );
    }

    #[test]
    fn glow_maps_to_box_shadow() {
        let css = css_of(Filter::glow(pt(2.0), ThemeColor::Ink));
        assert!(css.contains("box-shadow:0pt 0pt 2pt #"), "got {css}");
        assert!(!css.contains("filter:"), "got {css}");
    }

    #[test]
    fn offset_maps_to_transform() {
        let css = css_of(Filter::Single(FilterPrimitive::Offset {
            dx: pt(1.0),
            dy: pt(-2.5),
        }));
        assert!(
            css.contains("transform:translate(1pt,-2.5pt);"),
            "got {css}"
        );
    }

    #[test]
    fn inner_glow_maps_to_inset_box_shadow() {
        let css = css_of(Filter::inner_glow(pt(2.0), pt(1.0), ThemeColor::Ink));
        // std_dev is the blur, width the solid reach (spread radius).
        assert!(css.contains("box-shadow:inset 0 0 1pt 2pt #"), "got {css}");
    }

    #[test]
    fn color_functions_map_verbatim() {
        use agalma::filter::ColorFunction;
        let css = css_of(Filter::Single(FilterPrimitive::ColorFunction(
            ColorFunction::HueRotate(90.0),
        )));
        assert!(css.contains("filter:hue-rotate(90deg);"), "got {css}");
        let css = css_of(Filter::Single(FilterPrimitive::ColorFunction(
            ColorFunction::Brightness(0.5),
        )));
        assert!(css.contains("filter:brightness(0.5);"), "got {css}");
    }

    #[test]
    fn relative_lengths_resolve_against_the_font_size() {
        // Base is 10 pt: a 0.5em blur is 5 pt.
        let css = css_of(Filter::blur(agalma::length::Length::Rel(0.5)));
        assert!(css.contains("filter:blur(5pt);"), "got {css}");
    }

    #[test]
    fn unsupported_primitives_degrade_to_nothing() {
        let css = css_of(Filter::Single(FilterPrimitive::Tile));
        assert!(!css.contains("filter:"), "got {css}");
        assert!(!css.contains("box-shadow:"), "got {css}");
        let css = css_of(Filter::Graph(agalma::filter::FilterGraph {
            nodes: Vec::new(),
            output: None,
        }));
        assert!(!css.contains("filter:"), "got {css}");
    }

    #[test]
    fn no_filter_emits_nothing() {
        let style = ResolvedStyle::from_base(&TextStyle::new(10.0));
        let palette = Palette::default();
        let css = style_to_css(&style, &palette, None);
        assert!(!css.contains("filter:"), "got {css}");
    }
}
