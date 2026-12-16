// Copyright 2026 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! RINCH (rinch #3831): [`BreakLines::set_prior_line_fit_width`], a line aligned to a width its
//! content measures a little wider than, as if it fit.
//!
//! The first line, `aaa bbb `, is committed at a max advance wide enough for it and then given a
//! width 2px narrower than its content: a layout at a device scale broken where its 1x layout
//! breaks, whose line overflows the scaled width only by the drift between the two. Set with
//! [`BreakLines::set_prior_line_width`] it is start-aligned, as any overflowing line; set to fit,
//! its content ends at the width when end-aligned, its middle is the width's when centred, and
//! justification shrinks its gap until it ends at the width.
//!
//! [`BreakLines::set_prior_line_fit_width`]: crate::layout::BreakLines::set_prior_line_fit_width
//! [`BreakLines::set_prior_line_width`]: crate::layout::BreakLines::set_prior_line_width

use super::utils::ColorBrush;
use super::utils::fonts::{FONT_FAMILY_LIST, create_font_context};
use crate::{
    Alignment, AlignmentOptions, FontFamily, Layout, LayoutContext, LineHeight, TextStyle,
};

const TEXT: &str = "aaa bbb ccc";

fn build() -> Layout<ColorBrush> {
    let mut fcx = create_font_context();
    let mut lcx: LayoutContext<ColorBrush> = LayoutContext::new();
    let style = TextStyle {
        font_family: FontFamily::from(FONT_FAMILY_LIST),
        font_size: 16.,
        line_height: LineHeight::Absolute(20.),
        ..TextStyle::default()
    };
    let mut builder = lcx.tree_builder(&mut fcx, 1., false, &style);
    builder.push_text(TEXT);
    builder.build().0
}

/// The x at which the first line's content (`aaa bbb`, before its hanging space) ends: its
/// last glyph, the space, starts there.
fn content_end(layout: &Layout<ColorBrush>) -> f32 {
    let line = layout.get(0).unwrap();
    let mut end = None;
    for item in line.items() {
        if let crate::PositionedLayoutItem::GlyphRun(run) = item {
            end = run.positioned_glyphs().last().map(|g| g.x).or(end);
        }
    }
    end.unwrap()
}

/// `TEXT` with its first line, `aaa bbb `, given a width 2px narrower than its content (`fit`:
/// set to fit it), aligned to `alignment`. Answers the layout and the width.
fn layout(alignment: Alignment, fit: bool) -> (Layout<ColorBrush>, f32) {
    let mut layout = build();
    // The content's width, from the line broken where it ends.
    let mut probe = build();
    probe.break_all_lines(Some(content_width_bound()));
    let probe_line = probe.get(0).unwrap();
    assert_eq!(
        &TEXT[probe_line.text_range()],
        "aaa bbb ",
        "control: the first line"
    );
    let m = probe_line.metrics();
    let width = m.advance - m.hanging_advance - 2.;
    let mut breaker = layout.break_lines();
    let state = breaker.state_mut();
    state.set_layout_max_advance(content_width_bound());
    state.set_line_max_advance(content_width_bound());
    breaker.break_next().unwrap();
    if fit {
        breaker.set_prior_line_fit_width(width);
    } else {
        breaker.set_prior_line_width(width);
    }
    breaker.break_remaining(content_width_bound());
    layout.align(alignment, AlignmentOptions::default());
    (layout, width)
}

/// A max advance that holds `aaa bbb` and not `aaa bbb ccc`: a px short of the whole text.
fn content_width_bound() -> f32 {
    let mut whole = build();
    whole.break_all_lines(None);
    whole.width() - 1.
}

#[test]
fn an_overflowing_line_is_start_aligned_unless_set_to_fit() {
    for alignment in [Alignment::Right, Alignment::Center, Alignment::Justify] {
        let (l, width) = layout(alignment, false);
        assert_eq!(l.get(0).unwrap().metrics().offset, 0., "{alignment:?}");
        let content = content_end(&l);
        assert!(
            content > width,
            "control: the line overflows ({alignment:?})"
        );
    }
}

#[test]
fn a_line_set_to_fit_is_end_aligned_to_its_width() {
    let (l, width) = layout(Alignment::Right, true);
    assert!(
        (content_end(&l) - width).abs() < 1e-3,
        "{} vs {width}",
        content_end(&l)
    );
    assert!(l.get(0).unwrap().metrics().offset < 0.);
}

#[test]
fn a_line_set_to_fit_is_centred_in_its_width() {
    let (start, _) = layout(Alignment::Left, true);
    let (l, width) = layout(Alignment::Center, true);
    let overflow = content_end(&start) - width;
    assert!(overflow > 1., "control: {overflow}");
    let offset = l.get(0).unwrap().metrics().offset;
    assert!(
        (offset + overflow / 2.).abs() < 1e-3,
        "{offset} vs {overflow}"
    );
}

#[test]
fn a_line_set_to_fit_is_justified_to_its_width() {
    let (l, width) = layout(Alignment::Justify, true);
    assert_eq!(l.get(0).unwrap().metrics().offset, 0.);
    assert!(
        (content_end(&l) - width).abs() < 1e-3,
        "{} vs {width}",
        content_end(&l)
    );
    // The last line is start-aligned, as ever.
    assert_eq!(l.get(1).unwrap().metrics().offset, 0.);
}
