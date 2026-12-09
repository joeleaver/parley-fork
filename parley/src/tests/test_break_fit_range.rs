// Copyright 2026 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! RINCH (rinch #3249): [`Layout::break_fit_range`], the max advances at which a line breaking
//! makes every decision it made.
//!
//! Each case is broken at a sweep of widths. At each, the range must hold the width it was broken
//! at, and breaking again anywhere strictly inside it must commit the same lines (text, break
//! reason, advance, hanging white space, indent). And where every word fits, a width just below
//! the range must commit different ones: its low end is no higher than it need be.

use std::string::String;
use std::vec::Vec;

use super::utils::ColorBrush;
use super::utils::fonts::{FONT_FAMILY_LIST, create_font_context};
use crate::{
    FontFamily, IndentOptions, InlineBox, InlineBoxKind, Layout, LayoutContext, LineHeight,
    OverflowWrap, TextStyle, VerticalAlign, WhiteSpaceCollapse,
};

fn root_style() -> TextStyle<'static, 'static, ColorBrush> {
    TextStyle {
        font_family: FontFamily::from(FONT_FAMILY_LIST),
        font_size: 16.,
        line_height: LineHeight::Absolute(20.),
        ..TextStyle::default()
    }
}

/// One case: its text (`#` is a 12px wide in-flow box), root style and indent.
struct Case {
    text: &'static str,
    style: TextStyle<'static, 'static, ColorBrush>,
    indent: f32,
}

fn case(text: &'static str) -> Case {
    Case {
        text,
        style: root_style(),
        indent: 0.,
    }
}

fn build(c: &Case) -> Layout<ColorBrush> {
    let mut fcx = create_font_context();
    let mut lcx: LayoutContext<ColorBrush> = LayoutContext::new();
    let mut builder = lcx.tree_builder(&mut fcx, 1., false, &c.style);
    for (i, piece) in c.text.split('#').enumerate() {
        if i > 0 {
            builder.push_inline_box(InlineBox {
                id: i as u64,
                kind: InlineBoxKind::InFlow,
                index: 0,
                width: 12.,
                height: 10.,
                baseline: None,
                vertical_align: VerticalAlign::BASELINE,
            });
        }
        if !piece.is_empty() {
            builder.push_text(piece);
        }
    }
    let (mut layout, _) = builder.build();
    if c.indent != 0. {
        layout.set_text_indent(c.indent, IndentOptions::default());
    }
    layout
}

/// What a line breaking committed: each line's text, break reason, advance, hanging white space
/// and indent.
fn lines(layout: &Layout<ColorBrush>, text: &str) -> Vec<String> {
    layout
        .lines()
        .map(|l| {
            let m = l.metrics();
            let range = l.text_range();
            let piece = text.get(range).unwrap_or("?");
            std::format!(
                "{piece:?} {:?} {} {} {}",
                l.break_reason(),
                m.advance,
                m.hanging_advance,
                m.indent
            )
        })
        .collect()
}

fn broken(c: &Case, width: f32) -> (Vec<String>, (f32, f32)) {
    let mut layout = build(c);
    layout.break_all_lines(Some(width));
    (lines(&layout, c.text), layout.break_fit_range())
}

fn cases() -> Vec<Case> {
    let preserve = TextStyle {
        white_space_collapse: WhiteSpaceCollapse::Preserve,
        ..root_style()
    };
    let anywhere = TextStyle {
        overflow_wrap: OverflowWrap::Anywhere,
        ..root_style()
    };
    std::vec![
        case("The quick brown fox jumps over the lazy dog, twice and then once more."),
        case("A paragraph\nwith a forced break and then a longer tail that wraps."),
        case("Extra\u{AD}ordinary hyphen\u{AD}ation of long com\u{AD}pound\u{AD}words here"),
        case("an arrow -> and a->b and fi fl ligatures in office waffles"),
        case("boxes # between # words#and#glued to text # at ends #"),
        Case {
            text: "trailing preserved spaces   \nand more   \nlast   ",
            style: preserve.clone(),
            indent: 0.,
        },
        Case {
            text: "pre-wrap   text  with   runs of    spaces that wrap",
            style: preserve,
            indent: 0.,
        },
        Case {
            text: "Averyveryverylongunbreakablewordthatoverflows then short words",
            style: anywhere,
            indent: 0.,
        },
        Case {
            text: "An indented first line that wraps onto a second and a third line.",
            style: root_style(),
            indent: 23.5,
        },
        Case {
            text: "A negative indent hangs the first line out to the left of the rest.",
            style: root_style(),
            indent: -9.25,
        },
    ]
}

/// Widths inside `(lo, hi)` to break at again, an infinite end taken 40px past the other.
fn inside(lo: f32, hi: f32, width: f32) -> Vec<f32> {
    let lo = if lo.is_finite() {
        lo
    } else {
        width.min(hi) - 40.
    };
    let hi = if hi.is_finite() {
        hi
    } else {
        width.max(lo) + 40.
    };
    [0.001_f32, 0.25, 0.5, 0.75, 0.999]
        .iter()
        .map(|t| lo + (hi - lo) * t)
        .filter(|w| *w > lo && *w < hi)
        .collect()
}

#[test]
fn every_width_inside_the_range_commits_the_same_lines() {
    let mut checked = 0;
    for c in cases() {
        for step in 0..60 {
            let width = 30. + step as f32 * 7.3;
            let (at, (lo, hi)) = broken(&c, width);
            assert!(
                lo <= width && width <= hi,
                "{:?} at {width}: range {lo}..{hi} misses its own width",
                c.text
            );
            for w2 in inside(lo, hi, width) {
                let (again, _) = broken(&c, w2);
                assert_eq!(
                    again, at,
                    "{:?}: broken at {width} (range {lo}..{hi}) and at {w2}",
                    c.text
                );
                checked += 1;
            }
        }
    }
    assert!(checked > 2000, "only {checked} widths checked");
}

#[test]
fn a_width_below_a_plain_range_commits_other_lines() {
    // Where every word fits, the range's low end is the widest line's content: any less and a
    // line wraps sooner. (Its high end is where the first atom that did not fit would fit, which
    // may still leave the rest of its word on the next line: the range is never wider than the
    // lines allow, and may be narrower. Where a word overflows a line it is placed whether it fits
    // or not, and the low end is narrower too.)
    let mut ends = 0;
    for c in cases().into_iter().take(1) {
        for step in 0..60 {
            let width = 60. + step as f32 * 7.3;
            let (at, (lo, _)) = broken(&c, width);
            if lo.is_finite() {
                let (other, _) = broken(&c, lo - 0.01);
                assert_ne!(
                    other,
                    at,
                    "{:?}: broken at {width}, the range starts at {lo}, and {} commits the same \
                     lines",
                    c.text,
                    lo - 0.01
                );
                ends += 1;
            }
        }
    }
    assert!(ends > 50, "only {ends} range ends checked");
}

#[test]
fn only_fitting_bounds_a_breaking_with_no_soft_wrap() {
    // Every atom fits: the range ends below at the widest line, and has no top.
    let c = case("no\nsoft\nwraps");
    let mut layout = build(&c);
    layout.break_all_lines(Some(1000.));
    let widest = layout
        .lines()
        .map(|l| l.metrics().advance)
        .fold(0., f32::max);
    assert_eq!(layout.break_fit_range(), (widest, f32::INFINITY));
    // An empty layout decides nothing by the width.
    let mut empty = build(&case(""));
    empty.break_all_lines(Some(5.));
    assert_eq!(empty.break_fit_range(), (f32::NEG_INFINITY, f32::INFINITY));
}

#[test]
fn white_space_that_hangs_as_far_as_it_overflows_pins_the_range() {
    let c = Case {
        text: "abc      ",
        style: TextStyle {
            white_space_collapse: WhiteSpaceCollapse::Preserve,
            ..root_style()
        },
        indent: 0.,
    };
    let advance = |c: &Case| {
        let mut layout = build(c);
        layout.break_all_lines(None);
        layout.lines().next().unwrap().metrics().advance
    };
    let text = advance(&Case {
        text: "abc",
        style: root_style(),
        indent: 0.,
    });
    let spaces = advance(&c) - text;
    assert!(spaces > 10., "the spaces are {spaces} wide");
    // Part of the spaces fit: how much hangs follows the width.
    let width = text + spaces * 0.5;
    let (at, (lo, hi)) = broken(&c, width);
    assert_eq!((lo, hi), (width, width), "{at:?}");
    // All of them fit, or none: nothing hangs, or all of it.
    let (_, (lo, hi)) = broken(&c, text + spaces + 3.);
    assert!(lo < hi, "{lo}..{hi}");
    let (_, (lo, hi)) = broken(&c, text - 0.5);
    assert!(lo < hi, "{lo}..{hi}");
}

/// Lines taken by character count were not fitted to any width, so the
/// range holds none.
#[test]
fn a_breaking_by_character_count_holds_at_no_width() {
    let mut layout = build(&case("some words to count"));
    let mut breaker = layout.break_lines();
    while breaker.break_next_with_length(4).is_some() {}
    breaker.finish();
    let (lo, hi) = layout.break_fit_range();
    assert!(lo > hi, "({lo}, {hi})");
}
