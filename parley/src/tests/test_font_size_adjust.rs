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
    size: f32,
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
            size: 20.,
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

/// `text` in `case`; `span`, if given, is a range of it with its own adjustment.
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
        font_size: case.size,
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

/// An `"opsz" 72` makes the x-height 0.7, so `ex-height 0.6` gives 12 / 0.7 = 17.142857px: 17.14
/// in Chrome's hundredths, 17.125px in whole 1/64 px, the size Chrome 159 draws (rinch #3782).
#[test]
fn the_aspect_is_read_at_the_authors_variations() {
    let opsz = [FontVariation::new(crate::setting::Tag::new(b"opsz"), 72.)];
    let case = Case {
        variations: &opsz,
        ..Case::default()
    };
    assert_eq!(runs(&layout("x", &case, None)), [(17.125, vec![8.5625])]);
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

/// rinch #3782: the used size is three steps from the computed size, each reading the aspect at
/// the optical size of the step before, not the fixed point. The axis face's `0` is 400 units at
/// `opsz` 8 and 800 at 72, so its aspect moves fast with the size. Chrome 159 at 20px draws a
/// hundred `x`s 1296.890625px wide under `ch-width 0.659` (a used size of 25.9375px; the steps
/// are 27.73, 25.17 and 25.94, the fixed point 25.78, where Chrome's `10ch` would be 131.8 and
/// is 132.796875), and 1041.40625px under `ch-width 0.5` (20.828125px, the fixed point
/// 20.8125).
#[test]
fn the_used_size_is_three_steps_from_the_computed_size() {
    for (factor, used) in [(0.659, 25.9375), (0.5, 20.828125)] {
        let case = Case {
            adjust: Some(FontSizeAdjust::ChWidth(factor)),
            ..Case::default()
        };
        let runs = runs(&layout("xx", &case, None));
        assert_eq!(runs, [(used, vec![used / 2.; 2])], "ch-width {factor}");
    }
}

// RINCH (rinch #3781): the used sizes a context keeps across layouts.

fn axis_data() -> linebender_resource_handle::FontData {
    linebender_resource_handle::FontData::new(peniko::Blob::new(std::sync::Arc::new(AXIS)), 0)
}

/// Every layout of one context under one adjustment, font and size finds the used size once:
/// the first layout's search answers the second's shaping and both layouts' line metrics.
#[test]
fn layouts_of_one_context_search_once() {
    let mut fcx = create_font_context();
    fcx.collection
        .register_fonts(peniko::Blob::new(std::sync::Arc::new(AXIS)), None);
    let root = TextStyle {
        font_family: FontFamily::from(Case::default().family),
        font_size: 20.,
        font_size_adjust: Some(FontSizeAdjust::ChWidth(0.659)),
        ..TextStyle::default()
    };
    let mut lcx: LayoutContext<ColorBrush> = LayoutContext::new();
    let mut searches = Vec::new();
    for text in ["xx", "x x x"] {
        let mut builder = lcx.tree_builder(&mut fcx, 1., true, &root);
        builder.push_text(text);
        let (mut layout, _) = builder.build();
        layout.break_all_lines(None);
        assert_eq!(runs(&layout)[0].0, 25.9375);
        searches.push(lcx.take_size_adjust_searches());
    }
    assert_eq!(searches, [1, 0]);
}

#[test]
fn a_repeated_question_is_answered_without_a_search() {
    let font = axis_data();
    let adjust = FontSizeAdjust::ChWidth(0.659);
    let mut sizes = parley_engine::UsedSizes::default();
    let ask = |sizes: &mut parley_engine::UsedSizes, size: f32| {
        sizes.used_size(
            adjust,
            &font,
            fontique::Synthesis::default(),
            &[],
            size,
            1.0,
            true,
        )
    };
    let first = ask(&mut sizes, 20.0);
    assert_eq!(
        first,
        adjust.used_size(&font, fontique::Synthesis::default(), &[], 20.0, 1.0, true)
    );
    assert_eq!(ask(&mut sizes, 20.0), first);
    assert_eq!(sizes.take_searches(), 1);
    // Another size, another adjustment, another device scale: each its own search.
    ask(&mut sizes, 21.0);
    let other = FontSizeAdjust::ExHeight(0.659);
    sizes.used_size(
        other,
        &font,
        fontique::Synthesis::default(),
        &[],
        20.0,
        1.0,
        true,
    );
    sizes.used_size(
        adjust,
        &font,
        fontique::Synthesis::default(),
        &[],
        20.0,
        2.0,
        true,
    );
    sizes.used_size(
        adjust,
        &font,
        fontique::Synthesis::default(),
        &[],
        20.0,
        1.0,
        false,
    );
    assert_eq!(sizes.take_searches(), 4);
}

#[test]
fn the_least_recently_used_goes_first() {
    let font = axis_data();
    let adjust = FontSizeAdjust::ChWidth(0.6);
    let mut sizes = parley_engine::UsedSizes::default();
    let mut ask = |size: f32| {
        sizes.used_size(
            adjust,
            &font,
            fontique::Synthesis::default(),
            &[],
            size,
            1.0,
            true,
        );
        sizes.take_searches()
    };
    for i in 0..parley_engine::UsedSizes::CAPACITY {
        assert_eq!(ask(10.0 + i as f32), 1);
    }
    // 10px is used again, so 11px is now the least recently used.
    assert_eq!(ask(10.0), 0);
    assert_eq!(ask(100.0), 1);
    assert_eq!(ask(10.0), 0);
    assert_eq!(ask(11.0), 1);
}

// RINCH (rinch #3833, #3834): Chrome 159's sizes, measured on the axis face with one `FontFace`
// per case (Parley Fork item 31 has the case matrix and the counts).

/// The axis face's synthesis, which knows the face has an `opsz` axis.
fn axis_synthesis() -> fontique::Synthesis {
    let mut fcx = create_font_context();
    fcx.collection
        .register_fonts(peniko::Blob::new(std::sync::Arc::new(AXIS)), None);
    let family = fcx.collection.family_by_name("Rinch Axis Test").unwrap();
    family.fonts()[0].synthesis(
        fontique::FontWidth::NORMAL,
        fontique::FontStyle::Normal,
        fontique::FontWeight::NORMAL,
    )
}

/// `adjust`'s used size on the axis face at `size` CSS px.
fn used(adjust: FontSizeAdjust, size: f32, optical: bool) -> parley_engine::UsedSize {
    adjust.used_size(&axis_data(), axis_synthesis(), &[], size, 1.0, optical)
}

/// rinch #3834: an advance is `FreeType`'s linear advance, at the size `FreeType` is set to and
/// rounded as it rounds, so under `font-optical-sizing: none` (where the aspect moves only with
/// that rounding) the steps still move the size. Chrome 159 at 20px draws `ch-width 0.6625` at
/// 33.125px and `0.65` at 32.484375px, and at 16px `ch-width 0.50625` under `auto` at 17.625px;
/// an advance read unrounded over the effective size gave 33.109375, 32.5 and 17.640625.
#[test]
fn an_advance_is_freetypes_linear_advance() {
    for (factor, size, optical, chrome) in [
        (0.6625, 20.0, false, 33.125),
        (0.65, 20.0, false, 32.484375),
        (0.50625, 16.0, true, 17.625),
    ] {
        let adjust = FontSizeAdjust::ChWidth(factor);
        assert_eq!(
            used(adjust, size, optical).size,
            chrome,
            "ch-width {factor} at {size}px, optical sizing {optical}"
        );
    }
    // 400 units of 1000 at 25.9375px: a scale of 108790 (16.16), an advance of 679938 / 65536.
    assert_eq!(
        crate::style::freetype_advance(400.0, 1000, 25.94),
        679_938.0 / 65_536.0
    );
}

/// rinch #3834: a search makes its fonts as Chrome's caches keep them, by effective size in
/// truncated hundredths, and a font found again keeps the size that made it. At 20px under
/// `none` Chrome draws `ch-width 0.64375` at 32.171875px, where three steps that make every font
/// anew give 32.1875.
#[test]
fn a_font_found_again_is_the_one_made_first() {
    let found = used(FontSizeAdjust::ChWidth(0.64375), 20.0, false);
    assert_eq!(found.size, 32.171875);
    assert_eq!(found.effective, 32.18);
}

/// rinch #3833: the used size carries the effective size (whole hundredths), which heights are
/// read at, and the size the optical size follows, which is the unrounded size the drawn font
/// was made for. At 20px `ch-width 0.659`: drawn at 25.9375px, effective 25.95px.
#[test]
fn the_used_size_carries_the_effective_and_optical_sizes() {
    let found = used(FontSizeAdjust::ChWidth(0.659), 20.0, true);
    assert_eq!(found.size, 25.9375);
    assert_eq!(found.effective, 25.95);
    assert!(
        found.optical_size >= 25.95 && found.optical_size < 25.96,
        "{found:?}"
    );
    // No adjustment to make: every size is the computed one.
    assert_eq!(
        parley_engine::UsedSize::unadjusted(20.0),
        parley_engine::UsedSize {
            size: 20.0,
            effective: 20.0,
            optical_size: 20.0
        }
    );
}

/// rinch #3847: with no adjustment Chrome 159 still uses a font at its effective size, the
/// computed size in whole hundredths (rounded down in `f32`), and draws it at that in whole
/// 1/64 px. A hundred `x`s of rinch's axis face (each half an em) measured 50 times 10.09375px
/// at 10.11px, 13.328125px at 13.3333px and 20px at 20.019px.
#[test]
fn an_unadjusted_font_is_made_at_chromes_sizes() {
    use parley_engine::UsedSize;
    for (size, effective, drawn) in [
        (10.11, 10.1, 10.09375),
        (13.3333, 13.33, 13.328125),
        (20.019, 20.01, 20.0),
        (16.0, 16.0, 16.0),
    ] {
        assert_eq!(
            UsedSize::made_at(size),
            UsedSize {
                size: drawn,
                effective,
                optical_size: size
            },
            "{size}px"
        );
    }
    assert_eq!(UsedSize::made_at(0.0), UsedSize::unadjusted(0.0));
    assert_eq!(UsedSize::made_at(-1.0), UsedSize::unadjusted(-1.0));
}

/// Text with no adjustment is shaped at those sizes too (rinch #3860), at any layout scale: a
/// size given in CSS px is not read back from the scaled one, which gives 15.999999px for 16px at
/// 1.1 and would draw it a 1/64 px smaller. (`16.8 * 100` is 1679.9999 in `f32`, so 16.79px.)
#[test]
fn unadjusted_text_is_shaped_at_chromes_drawn_size() {
    for scale in [1., 1.1, 1.5, 2., 3.] {
        for (size, drawn) in [
            (10.11, 10.09375),
            (13.3333, 13.328125),
            (16.0, 16.0),
            (16.8, 16.78125),
            (20.019, 20.0),
        ] {
            let case = Case {
                size,
                adjust: None,
                scale,
                ..Case::default()
            };
            let runs = runs(&layout("x", &case, None));
            assert_eq!(runs[0].0, drawn * scale, "{size}px at {scale}");
        }
    }
}

/// A run's metrics are read at the effective size, whole hundredths, not at the 1/64 px size its
/// glyphs are drawn at (rinch #3860): Chrome 159's ascent and `normal` line of Inter are those
/// of the effective size at all of 433 sizes picked around the ones they round over at, those of
/// the drawn size at 330 and of the computed size at 338. 13.3333px and 13.345px are both drawn at 13.328125px, and
/// the second's metrics are not the first's.
#[test]
fn metrics_are_read_at_the_effective_size() {
    let mut fcx = create_font_context();
    fcx.collection
        .register_fonts(peniko::Blob::new(std::sync::Arc::new(AXIS)), None);
    let mut lcx: LayoutContext<ColorBrush> = LayoutContext::new();
    let root = TextStyle {
        font_family: FontFamily::from("Rinch Axis Test"),
        font_size: 13.3333,
        font_optical_sizing: FontOpticalSizing::None,
        line_height: LineHeight::MetricsRelative(1.0),
        ..TextStyle::default()
    };
    let mut builder = lcx.tree_builder(&mut fcx, 1., false, &root);
    builder.push_text("x\n");
    builder.push_style_modification_span(&[StyleProperty::FontSize(13.345)]);
    builder.push_text("x");
    builder.pop_style_span();
    let (mut layout, _): (Layout<ColorBrush>, _) = builder.build();
    layout.break_all_lines(None);
    let mut runs = Vec::new();
    for line in layout.lines() {
        for item in line.items() {
            if let PositionedLayoutItem::GlyphRun(run) = item {
                let m = run.run().font_metrics();
                runs.push((run.run().font_size(), m.ascent + m.descent));
            }
        }
    }
    // The face is one em tall.
    assert_eq!(runs.len(), 2);
    for ((drawn, height), effective) in runs.into_iter().zip([13.33_f32, 13.34]) {
        assert_eq!(drawn, 13.328125);
        assert!((height - effective).abs() < 1e-4, "{height} at {effective}");
    }
    // The span's own line, which its style's metrics make (the strut is the root's).
    let last = layout.lines().last().unwrap().metrics().line_height;
    assert!((last - 13.34).abs() < 1e-4, "{last}");
}
