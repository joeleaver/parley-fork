// Copyright 2026 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! RINCH (rinch #3700): `font-size-adjust` ([`crate::FontSizeAdjust`]).
//!
//! The face is rinch's generated "Rinch Axis Test" (`assets/RinchAxisTest-README.txt`): `x` is
//! 500 units on every axis, and its x-height moves along `opsz` (500 units at 8, 544 at the
//! optical size 22.05). It has no `b`, so `b` falls back to Roboto. Chrome 159 on the same face
//! at `font-size: 20px; font-size-adjust: 0.6` draws a thousand `x`s 11023.42px wide: a used
//! size of 22.046875px (whole 1/64 px, the x-height read at the optical size of the used size
//! itself), and 24px under `font-optical-sizing: none` (the x-height at the default optical
//! size, 500 units), and 17.140625px under `font-variation-settings: "opsz" 72` (the x-height
//! at that optical size, 700 units: the author's variations are read too; Chrome's thousand `x`s
//! are 8562.45px there, as wide as it draws them at `font-size: 17.140625px` itself, its
//! advances being rounded at that size). A `line-height: normal`
//! line grows with the used size, `1.5` stays 30px.

use std::vec;
use std::vec::Vec;

use super::utils::ColorBrush;
use super::utils::fonts::create_font_context;
use crate::{
    FontFamily, FontOpticalSizing, FontSizeAdjust, FontVariation, FontVariations, Layout,
    LayoutContext, LineHeight, PositionedLayoutItem, StyleProperty, TextStyle,
};

const AXIS: &[u8] = include_bytes!("assets/RinchAxisTest.ttf");

struct Case<'a> {
    family: &'a str,
    adjust: Option<FontSizeAdjust>,
    sizing: FontOpticalSizing,
    line_height: LineHeight,
    scale: f32,
    variations: &'a [FontVariation],
    /// Lines a whole number of pixels tall, as a browser lays them out.
    quantize: bool,
}

impl Default for Case<'_> {
    fn default() -> Self {
        Self {
            family: "Rinch Axis Test",
            adjust: Some(FontSizeAdjust::ExHeight(0.6)),
            sizing: FontOpticalSizing::Auto,
            line_height: LineHeight::MetricsRelative(1.0),
            scale: 1.,
            variations: &[],
            quantize: false,
        }
    }
}

/// `text` at 20px in `case`; `span`, if given, is a range of it with its own adjustment.
fn layout(
    text: &str,
    case: &Case<'_>,
    span: Option<(core::ops::Range<usize>, Option<FontSizeAdjust>)>,
) -> Layout<ColorBrush> {
    let mut fcx = create_font_context();
    fcx.collection
        .register_fonts(peniko::Blob::new(std::sync::Arc::new(AXIS)), None);
    let root = TextStyle {
        font_family: FontFamily::from(case.family),
        font_size: 20.,
        font_optical_sizing: case.sizing,
        font_size_adjust: case.adjust,
        line_height: case.line_height,
        font_variations: FontVariations::List(case.variations.into()),
        ..TextStyle::default()
    };
    let mut lcx: LayoutContext<ColorBrush> = LayoutContext::new();
    let mut builder = lcx.tree_builder(&mut fcx, case.scale, case.quantize, &root);
    match span {
        None => builder.push_text(text),
        Some((range, adjust)) => {
            builder.push_text(&text[..range.start]);
            builder.push_style_modification_span(&[StyleProperty::FontSizeAdjust(adjust)]);
            builder.push_text(&text[range.clone()]);
            builder.pop_style_span();
            builder.push_text(&text[range.end..]);
        }
    }
    let (mut layout, _) = builder.build();
    layout.break_all_lines(None);
    layout
}

/// Each run's font size and its glyphs' advances.
fn runs(layout: &Layout<ColorBrush>) -> Vec<(f32, Vec<f32>)> {
    let mut out = Vec::new();
    for line in layout.lines() {
        for item in line.items() {
            if let PositionedLayoutItem::GlyphRun(run) = item {
                out.push((
                    run.run().font_size(),
                    run.glyphs().map(|g| g.advance).collect(),
                ));
            }
        }
    }
    out
}

fn line_height(layout: &Layout<ColorBrush>) -> f32 {
    layout.lines().next().unwrap().metrics().line_height
}

#[test]
fn text_is_shaped_at_the_adjusted_size() {
    let runs = runs(&layout("xx", &Case::default(), None));
    assert_eq!(runs, [(22.046875, vec![11.0234375; 2])]);
}

#[test]
fn none_is_the_computed_size() {
    let case = Case {
        adjust: None,
        ..Case::default()
    };
    assert_eq!(runs(&layout("xx", &case, None)), [(20., vec![10.; 2])]);
    assert_eq!(TextStyle::<ColorBrush>::default().font_size_adjust, None);
}

#[test]
fn the_aspect_is_read_at_the_used_sizes_optical_size() {
    let case = Case {
        sizing: FontOpticalSizing::None,
        ..Case::default()
    };
    assert_eq!(runs(&layout("xx", &case, None)), [(24., vec![12.; 2])]);
}

#[test]
fn each_font_is_adjusted_on_its_own_aspect() {
    let mixed = Case {
        family: "Rinch Axis Test, Roboto",
        ..Case::default()
    };
    let roboto = Case {
        family: "Roboto",
        ..Case::default()
    };
    let runs_mixed = runs(&layout("xxbb", &mixed, None));
    let runs_roboto = runs(&layout("bb", &roboto, None));
    assert_eq!(runs_mixed.len(), 2, "{runs_mixed:?}");
    assert_eq!(runs_mixed[0], (22.046875, vec![11.0234375; 2]));
    assert_eq!(
        runs_mixed[1], runs_roboto[0],
        "the fallback at its own size"
    );
    assert_ne!(runs_roboto[0].0, 22.046875);
    assert_ne!(runs_roboto[0].0, 20.);
    // Whole 1/64 px.
    assert_eq!((runs_roboto[0].0 * 64.).fract(), 0.);
}

#[test]
fn a_span_with_its_own_adjustment_is_shaped_apart() {
    let runs = runs(&layout("xxxx", &Case::default(), Some((2..4, None))));
    assert_eq!(
        runs,
        [(22.046875, vec![11.0234375; 2]), (20., vec![10.; 2])]
    );
}

#[test]
fn a_normal_line_height_grows_with_the_used_size() {
    // Chrome 159: 22px tall, 20px without the adjustment.
    let case = Case {
        quantize: true,
        ..Case::default()
    };
    assert_eq!(line_height(&layout("x", &case, None)), 22.);
    let plain = Case {
        adjust: None,
        ..case
    };
    assert_eq!(line_height(&layout("x", &plain, None)), 20.);
}

#[test]
fn a_line_height_relative_to_the_font_size_keeps_the_computed_size() {
    let case = Case {
        line_height: LineHeight::FontSizeRelative(1.5),
        quantize: true,
        ..Case::default()
    };
    let layout = layout("x", &case, None);
    assert_eq!(line_height(&layout), 30.);
    assert_eq!(runs(&layout)[0].0, 22.046875);
}

#[test]
fn the_used_size_is_in_unscaled_pixels() {
    let case = Case {
        scale: 2.,
        ..Case::default()
    };
    assert_eq!(
        runs(&layout("x", &case, None)),
        [(44.09375, vec![22.046875])]
    );
}

#[test]
fn the_aspect_is_read_at_the_authors_variations() {
    let opsz = [FontVariation::new(crate::setting::Tag::new(b"opsz"), 72.)];
    let case = Case {
        variations: &opsz,
        ..Case::default()
    };
    assert_eq!(
        runs(&layout("x", &case, None)),
        [(17.140625, vec![8.5703125])]
    );
}

const INK: &[u8] = include_bytes!("assets/RinchInkTest.ttf");
const MISS: &[u8] = include_bytes!("assets/RinchInkTestCcmp.ttf");

/// The size of `text` at 20px in `family` (one of the ink faces) under `adjust`.
fn ink_size(family: &str, text: &str, adjust: FontSizeAdjust) -> f32 {
    let mut fcx = create_font_context();
    for face in [INK, MISS] {
        fcx.collection
            .register_fonts(peniko::Blob::new(std::sync::Arc::new(face)), None);
    }
    let root = TextStyle {
        font_family: FontFamily::from(family),
        font_size: 20.,
        font_size_adjust: Some(adjust),
        ..TextStyle::default()
    };
    let mut lcx: LayoutContext<ColorBrush> = LayoutContext::new();
    let mut builder = lcx.tree_builder(&mut fcx, 1., false, &root);
    builder.push_text(text);
    let (mut layout, _) = builder.build();
    layout.break_all_lines(None);
    let sizes: Vec<f32> = runs(&layout).into_iter().map(|(size, _)| size).collect();
    assert_eq!(sizes.len(), 1, "{family}: one run");
    sizes[0]
}

/// RINCH (rinch #3717): a metric the face lacks, as Chrome 159 sizes the text. A face with no
/// `x`, `H`, `0` or `水` at 20px: `0.6` is 15px (the x-height is the 800-unit ascent),
/// `cap-height 0.9` 22.5px (the ascent), `ch-width 0.5` 20px (`0.5`), `ic-width 0.9` and
/// `ic-height 0.9` 18px (`1`). A face whose `x` has no outline: `0.6` is 12px (`1`), where the
/// face with no `x` takes the ascent.
#[test]
fn a_missing_metric_takes_chromes_fallback() {
    let miss = "Rinch Ink Test Ccmp";
    assert_eq!(ink_size(miss, "aei", FontSizeAdjust::ExHeight(0.6)), 15.);
    assert_eq!(ink_size(miss, "aei", FontSizeAdjust::CapHeight(0.9)), 22.5);
    assert_eq!(ink_size(miss, "aei", FontSizeAdjust::ChWidth(0.5)), 20.);
    assert_eq!(ink_size(miss, "aei", FontSizeAdjust::IcWidth(0.9)), 18.);
    assert_eq!(ink_size(miss, "aei", FontSizeAdjust::IcHeight(0.9)), 18.);
    assert_eq!(
        ink_size("Rinch Ink Test", "AB", FontSizeAdjust::ExHeight(0.6)),
        12.
    );
}
