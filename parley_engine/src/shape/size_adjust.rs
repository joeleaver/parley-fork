// Copyright 2026 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! RINCH (rinch #3700): CSS `font-size-adjust`, the size each font of a run is used at.
//!
//! The property scales a font so that one of its metrics (the x-height by default, or the cap
//! height, the advance of `0`, or of `水`) is the given fraction of the computed font size. It
//! applies to **each font on its own**, fallback fonts included, as Chrome 159 does: text in
//! `font-family: A, B` that `A` has no glyph for is drawn in `B` at the size `B`'s own aspect
//! gives. How Chrome finds the size, measured on rinch's generated axis face and Inter:
//!
//! - The **aspect** (the metric over the size) is read at a size that an `opsz` face's metrics
//!   depend on under `font-optical-sizing: auto`. Chrome 159 takes **three steps** of
//!   `used = factor * size / aspect(previous)` from the computed size, each reading the aspect at
//!   the optical size of the step before, and draws the font at the third (rinch #3782). That is
//!   not the fixed point: the steps swing either side of it, and an aspect that moves fast with
//!   the size is left short of it. On rinch's axis face at 20px, `ch-width 0.659` (its `0` is
//!   400 units at `opsz` 8 and 800 at 72) steps 27.73, 25.17, 25.94: Chrome draws it at
//!   25.9375px, where the fixed point is 25.78.
//! - Each step reads the aspect at Chrome's **effective size**, the step's size rounded down to
//!   whole hundredths, and an advance (`ch-width`, `ic-width`) at that size rounded down to whole
//!   1/64 px, where `FreeType` sets it, over the effective size. The used size is the third
//!   step's, in hundredths, then **whole 1/64 CSS px, rounded down**. Measured on the axis face
//!   over 441 cases per basis and value of `font-optical-sizing` (9 sizes from 10 to 64px,
//!   factors 0.45 to 0.75 in steps of 1/160), this gives Chrome's size exactly in 421 `ch-width`
//!   and 440 `ex-height` cases under `auto` and 262 and 440 under `none`, the rest within 1/64
//!   px but two `ch-width` ones under `auto` (Chrome draws those below the size of a smaller
//!   factor). Eight steps toward the fixed point in whole 1/64 px, as before, gave 34 and 194
//!   under `auto`, and missed by up to 99/64 px.
//! - It is read where the font is drawn: at its synthesis (a bold's `wght` moves it), its optical
//!   size and the author's `font-variation-settings` after them (an `"opsz" 72` there moves it,
//!   and fixes the optical size). Chrome 159 reads its `ex` and `ch` units without the
//!   variations, which a caller sizing those passes as empty.
//! - A metric the face lacks takes Chrome 159's fallback (rinch #3717, measured on faces with no
//!   `x`, `H`, `0` or `水`, and with an empty `x`): the **ascent** for the x-height of a face with
//!   no `x` glyph and for the cap height (Skia reads a missing glyph's height as the ascent), `1`
//!   for an `x` glyph with no ink, `0.5` for the `0` advance, `1` for the ideographic advance. The
//!   ideographic *height* (`ic-height`) reads the vertical advance, which nothing here lays out,
//!   so it is `1` as well.
//! - An x-height or cap height missing from the `OS/2` table (older than version 2, or zero) is
//!   measured from the `x` or `H` glyph **hinted at the used size** in device pixels by the
//!   autohinter in its light mode, which is what Chrome's `FreeType` `slight` hinting measures.

#[cfg(feature = "libm")]
#[allow(unused_imports, reason = "the float methods are inherent under `std`")]
use core_maths::CoreFloat;

use linebender_resource_handle::FontData;
use parlance::FontVariation;
use skrifa::MetadataProvider;
use skrifa::instance::{Location, Size};

/// CSS `font-size-adjust` (RINCH, rinch #3700): the metric a font is scaled to hold at the given
/// fraction of the font size. `from-font` is the computed value's number, which the caller
/// resolves (CSS computes it to the first available font's own aspect).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FontSizeAdjust {
    /// `ex-height`: the x-height (the default basis).
    ExHeight(f32),
    /// `cap-height`.
    CapHeight(f32),
    /// `ch-width`: the advance of `0`.
    ChWidth(f32),
    /// `ic-width`: the advance of `水` (U+6C34).
    IcWidth(f32),
    /// `ic-height`: the vertical advance of `水`.
    IcHeight(f32),
}

/// The steps from the computed size to the used size: Chrome 159's three (module docs). A step
/// that gives the size it started from ends the walk early, as the rest would give it again.
const STEPS: usize = 3;

impl FontSizeAdjust {
    /// The fraction of the font size the metric is held at.
    pub fn factor(self) -> f32 {
        match self {
            Self::ExHeight(f)
            | Self::CapHeight(f)
            | Self::ChWidth(f)
            | Self::IcWidth(f)
            | Self::IcHeight(f) => f,
        }
    }

    /// The size `font` is used at for a computed font size of `size` CSS px: three steps of
    /// `factor * size / aspect(previous)` from `size`, then whole 1/64 px rounded down (module
    /// docs).
    ///
    /// `synthesis` is the one `font`'s face was matched with, without an optical size;
    /// `optical_sizing` says whether the face's `opsz` axis follows the used size
    /// (`font-optical-sizing: auto`); `variations` are the author's, applied after both. `device_scale` is device pixels per CSS pixel, which a
    /// hinted glyph is measured in. Returns `size` when the factor is not finite or not
    /// positive, or the font cannot be read.
    pub fn used_size(
        self,
        font: &FontData,
        synthesis: fontique::Synthesis,
        variations: &[FontVariation],
        size: f32,
        device_scale: f32,
        optical_sizing: bool,
    ) -> f32 {
        let factor = self.factor();
        if !(factor.is_finite() && factor >= 0.0 && size.is_finite() && size > 0.0) {
            return size;
        }
        let Ok(face) = skrifa::FontRef::from_index(font.data.as_ref(), font.index) else {
            return size;
        };
        let device_scale = if device_scale.is_finite() && device_scale > 0.0 {
            device_scale
        } else {
            1.0
        };
        let mut used = size;
        let mut moved = false;
        for _ in 0..STEPS {
            let synthesis = if optical_sizing {
                synthesis.with_optical_size(used)
            } else {
                synthesis
            };
            let location = face.axes().location(
                synthesis
                    .variation_settings()
                    .iter()
                    .map(|(tag, value)| (skrifa::Tag::new(&tag.to_be_bytes()), *value))
                    .chain(
                        variations
                            .iter()
                            .map(|v| (skrifa::Tag::new(&v.tag.to_bytes()), v.value)),
                    ),
            );
            let aspect = self.aspect(&face, &location, hundredths(used), device_scale);
            let next = factor * size / aspect;
            if !(next.is_finite() && next >= 0.0) || next == used {
                break;
            }
            used = next;
            moved = true;
            if !optical_sizing {
                // Nothing the aspect is read at moves with the size, but a measured glyph's top,
                // which is hinted at it: go on only for that.
                if !self.measures_glyph(&face, &location) {
                    break;
                }
            }
        }
        if moved {
            whole_64ths(hundredths(used))
        } else {
            size
        }
    }

    /// Whether this basis is measured from a hinted glyph in `face` (its `OS/2` height is
    /// missing), so that its aspect depends on the size.
    fn measures_glyph(self, face: &skrifa::FontRef<'_>, location: &Location) -> bool {
        let metrics = skrifa::metrics::Metrics::new(face, Size::unscaled(), location);
        match self {
            Self::ExHeight(_) => os2_height(metrics.x_height).is_none(),
            Self::CapHeight(_) => os2_height(metrics.cap_height).is_none(),
            _ => false,
        }
    }

    /// The metric over the size, of `face` at `location` used at `size` CSS px (Chrome's
    /// effective size, in hundredths) and `device_scale` device pixels per CSS pixel, with Stylo's
    /// `from-font` fallbacks for a metric it lacks.
    ///
    /// `FreeType` takes a size in whole 1/64 px, rounded down: an advance is read there (an `0`
    /// at 25.94px is 25.9375px's), over `size` itself, as Chrome 159 divides it (rinch #3782). A
    /// height from `OS/2` is the size's own fraction, and a measured one is hinted at the 1/64 px
    /// size in device pixels.
    fn aspect(
        self,
        face: &skrifa::FontRef<'_>,
        location: &Location,
        size: f32,
        device_scale: f32,
    ) -> f32 {
        let metrics = skrifa::metrics::Metrics::new(face, Size::unscaled(), location);
        let upem = f32::from(metrics.units_per_em);
        if upem <= 0.0 {
            return self.fallback();
        }
        let set_size = whole_64ths(size);
        let ppem = set_size * device_scale;
        let advance = |c: char| {
            let gid = face.charmap().map(c)?;
            face.glyph_metrics(Size::unscaled(), location)
                .advance_width(gid)
                .map(|w| w / upem * set_size / size)
        };
        // A height missing from `OS/2` is the top of its glyph, hinted, in device pixels.
        let height = |os2: Option<f32>, glyph: char| match os2_height(os2) {
            Some(h) => Some(h / upem),
            None => measured_top(face, location, ppem, glyph).map(|top| top / ppem),
        };
        let metric = match self {
            // No `x` at all reads the ascent; an `x` with no ink above the baseline, `1`.
            Self::ExHeight(_) if face.charmap().map('x').is_none() => {
                Some(os2_height(metrics.x_height).unwrap_or(metrics.ascent) / upem)
            }
            Self::ExHeight(_) => Some(height(metrics.x_height, 'x').unwrap_or(1.0)),
            Self::CapHeight(_) => {
                Some(height(metrics.cap_height, 'H').unwrap_or(metrics.ascent / upem))
            }
            Self::ChWidth(_) => advance('0'),
            Self::IcWidth(_) => advance('\u{6C34}'),
            Self::IcHeight(_) => None,
        };
        metric.unwrap_or_else(|| self.fallback())
    }

    /// The aspect of a metric the face lacks (the x-height and cap height have their own, in
    /// [`Self::aspect`]), and of every metric of a face with no units per em.
    fn fallback(self) -> f32 {
        match self {
            Self::ExHeight(_) | Self::CapHeight(_) | Self::ChWidth(_) => 0.5,
            Self::IcWidth(_) | Self::IcHeight(_) => 1.0,
        }
    }
}

/// An `OS/2` height, if the table has a non-zero one.
fn os2_height(height: Option<f32>) -> Option<f32> {
    height.filter(|h| *h > 0.0)
}

/// `px` rounded down to whole 1/64 px, as Chrome's used size is.
fn whole_64ths(px: f32) -> f32 {
    (px * 64.0).floor() / 64.0
}

/// `px` rounded down to whole hundredths, as Chrome's effective font size is
/// (`kFontSizePrecisionMultiplier`).
fn hundredths(px: f32) -> f32 {
    (px * 100.0).floor() / 100.0
}

/// The top of `glyph` in `face` at `ppem` device pixels, hinted by the autohinter in its light
/// mode (Chrome's `FreeType` `slight` hinting); unhinted on a whole pixel when the face cannot be
/// hinted. `None` without the glyph, or with a top at or below the baseline.
fn measured_top(
    face: &skrifa::FontRef<'_>,
    location: &Location,
    ppem: f32,
    glyph: char,
) -> Option<f32> {
    use skrifa::outline::{DrawSettings, Engine, HintingInstance, HintingOptions};
    use skrifa::outline::{SmoothMode, Target};
    if !(ppem.is_finite() && ppem > 0.0) {
        return None;
    }
    let outlines = face.outline_glyphs();
    let outline = outlines.get(face.charmap().map(glyph)?)?;
    let options = HintingOptions {
        engine: Engine::Auto(None),
        target: Target::Smooth {
            mode: SmoothMode::Light,
            symmetric_rendering: true,
            preserve_linear_metrics: false,
        },
    };
    let hinted = HintingInstance::new(&outlines, Size::new(ppem), location, options)
        .ok()
        .and_then(|hinter| {
            let mut pen = TopPen(None);
            outline
                .draw(DrawSettings::hinted(&hinter, false), &mut pen)
                .ok()?;
            pen.0
        });
    let top = hinted.or_else(|| {
        let mut pen = TopPen(None);
        outline
            .draw(DrawSettings::unhinted(Size::new(ppem), location), &mut pen)
            .ok()?;
        pen.0.map(|top| top.round())
    })?;
    (top > 0.0).then_some(top)
}

/// The highest point of an outline (its control points: exact for the straight-topped `x` and
/// `H` it measures).
struct TopPen(Option<f32>);

impl TopPen {
    fn point(&mut self, y: f32) {
        self.0 = Some(self.0.map_or(y, |top| top.max(y)));
    }
}

impl skrifa::outline::OutlinePen for TopPen {
    fn move_to(&mut self, _x: f32, y: f32) {
        self.point(y);
    }
    fn line_to(&mut self, _x: f32, y: f32) {
        self.point(y);
    }
    fn quad_to(&mut self, _cx0: f32, cy0: f32, _x: f32, y: f32) {
        self.point(cy0);
        self.point(y);
    }
    fn curve_to(&mut self, _cx0: f32, cy0: f32, _cx1: f32, cy1: f32, _x: f32, y: f32) {
        self.point(cy0);
        self.point(cy1);
        self.point(y);
    }
    fn close(&mut self) {}
}
