// Copyright 2026 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! RINCH (rinch #3380): `font-optical-sizing` ([`crate::FontOpticalSizing`]).
//!
//! The face is rinch's generated "Rinch Axis Test" (`assets/RinchAxisTest-README.txt`): `a` is
//! 500 units at `opsz` 8 (the axis default) and 1000 at 72, linearly between, so at opsz 20 it is
//! 593.75, which the shaper rounds to 594 (11.88px at 20px); `x` does not move. Chrome 159 on the same face (`@font-face`, one `a` per box) gives
//! 11.89px at `font-size: 20px` under `auto` (the same opsz; Skia rounds the interpolated advance
//! its own way), 10px
//! under `none`, 20px under `font-variation-settings: "opsz" 72`, 30px at 40px, 2px at 4px and
//! 100px at 100px (the size clamped to the axis' range).

use std::vec::Vec;

use super::utils::ColorBrush;
use super::utils::fonts::create_font_context;
use crate::setting::{FontVariation, Tag};
use crate::{
    FontFamily, FontOpticalSizing, FontVariations, Layout, LayoutContext, PositionedLayoutItem,
    TextStyle,
};

const AXIS: &[u8] = include_bytes!("assets/RinchAxisTest.ttf");

/// `text` laid out in the axis face at `font_size` under `sizing` and `variations`, at `scale`.
fn layout(
    text: &str,
    font_size: f32,
    sizing: FontOpticalSizing,
    variations: &[FontVariation],
    scale: f32,
) -> Layout<ColorBrush> {
    let mut fcx = create_font_context();
    fcx.collection
        .register_fonts(peniko::Blob::new(std::sync::Arc::new(AXIS)), None);
    let root = TextStyle {
        font_family: FontFamily::from("Rinch Axis Test"),
        font_size,
        font_optical_sizing: sizing,
        font_variations: FontVariations::List(variations.into()),
        ..TextStyle::default()
    };
    let mut lcx: LayoutContext<ColorBrush> = LayoutContext::new();
    let mut builder = lcx.tree_builder(&mut fcx, scale, false, &root);
    builder.push_text(text);
    let (mut layout, _) = builder.build();
    layout.break_all_lines(None);
    layout
}

/// The advance of each glyph.
fn advances(layout: &Layout<ColorBrush>) -> Vec<f32> {
    let mut out = Vec::new();
    for line in layout.lines() {
        for item in line.items() {
            if let PositionedLayoutItem::GlyphRun(run) = item {
                out.extend(run.glyphs().map(|g| g.advance));
            }
        }
    }
    out
}

fn a_advance(font_size: f32, sizing: FontOpticalSizing, variations: &[FontVariation]) -> f32 {
    advances(&layout("a", font_size, sizing, variations, 1.))[0]
}

#[test]
fn auto_sets_the_optical_size_to_the_font_size() {
    assert_eq!(a_advance(20., FontOpticalSizing::Auto, &[]), 11.88);
    assert_eq!(a_advance(40., FontOpticalSizing::Auto, &[]), 30.);
}

#[test]
fn auto_is_the_default() {
    assert_eq!(
        TextStyle::<ColorBrush>::default().font_optical_sizing,
        FontOpticalSizing::Auto
    );
}

#[test]
fn none_keeps_the_faces_default_optical_size() {
    assert_eq!(a_advance(20., FontOpticalSizing::None, &[]), 10.);
}

#[test]
fn a_size_past_the_axis_is_clamped_to_it() {
    assert_eq!(a_advance(4., FontOpticalSizing::Auto, &[]), 2.);
    assert_eq!(a_advance(100., FontOpticalSizing::Auto, &[]), 100.);
}

#[test]
fn font_variation_settings_overrides_the_optical_size() {
    let opsz_72 = [FontVariation::new(Tag::new(b"opsz"), 72.)];
    assert_eq!(a_advance(20., FontOpticalSizing::Auto, &opsz_72), 20.);
    // An axis other than `opsz` leaves the optical size alone.
    let wght = [FontVariation::new(Tag::new(b"wght"), 400.)];
    assert_eq!(a_advance(20., FontOpticalSizing::Auto, &wght), 11.88);
}

#[test]
fn the_optical_size_is_in_unscaled_pixels() {
    // At scale 2 the glyphs are twice as wide, and the optical size is still 20.
    let scaled = advances(&layout("a", 20., FontOpticalSizing::Auto, &[], 2.))[0];
    assert_eq!(scaled, 23.76);
}

#[test]
fn the_runs_coordinates_carry_the_optical_size() {
    // opsz 20 is 12/64 of the way from 8 to 72: 0.1875, 3072 in F2Dot14.
    let layout = layout("x", 20., FontOpticalSizing::Auto, &[], 1.);
    let line = layout.lines().next().unwrap();
    let Some(PositionedLayoutItem::GlyphRun(run)) = line.items().next() else {
        panic!("a glyph run");
    };
    let coords: Vec<i16> = run
        .run()
        .normalized_coords()
        .iter()
        .map(|c| c.to_bits())
        .collect();
    assert_eq!(coords, [0, 3072], "wght at its default, opsz at 20");
}

/// RINCH (rinch #3450): a shape plan is shared by the optical sizes that select the same `GSUB`
/// feature variation record, and only by them. "Rinch Feature Variations"
/// (`assets/make_feature_variations_font.py`) substitutes `a.alt` (900 units) for `a` (500) from
/// opsz 40 up, so one layout context shaping `a` at each size in turn must switch glyphs at 40px
/// both ways, from plans it already holds.
#[test]
fn a_shared_plan_keeps_each_sizes_feature_variations() {
    const FEATURE_VARIATIONS: &[u8] = include_bytes!("assets/RinchFeatureVariations.ttf");
    let mut fcx = create_font_context();
    fcx.collection.register_fonts(
        peniko::Blob::new(std::sync::Arc::new(FEATURE_VARIATIONS)),
        None,
    );
    let mut lcx: LayoutContext<ColorBrush> = LayoutContext::new();
    for font_size in [20., 40., 20., 60., 39., 72.] {
        let root = TextStyle {
            font_family: FontFamily::from("Rinch Feature Variations"),
            font_size,
            ..TextStyle::default()
        };
        let mut builder = lcx.tree_builder(&mut fcx, 1., false, &root);
        builder.push_text("a");
        let (mut layout, _) = builder.build();
        layout.break_all_lines(None);
        let units: f32 = if font_size >= 40. { 900. } else { 500. };
        let got = advances(&layout);
        assert_eq!(got.len(), 1, "at {font_size}px");
        assert!(
            (got[0] - units * font_size / 1000.).abs() < 0.001,
            "at {font_size}px: {got:?}, {units} units"
        );
    }
}
