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
//!   `used = factor / aspect(previous) * size` from the computed size, each reading the aspect at
//!   the optical size of the step before, and draws the font at the third (rinch #3782). That is
//!   not the fixed point: the steps swing either side of it, and an aspect that moves fast with
//!   the size is left short of it. On rinch's axis face at 20px, `ch-width 0.659` (its `0` is
//!   400 units at `opsz` 8 and 800 at 72) steps 27.73, 25.17, 25.94: Chrome draws it at
//!   25.9375px, where the fixed point is 25.78.
//! - Each step reads the aspect of a **font** Chrome made, at its **effective size** (the size
//!   asked for, rounded down to whole hundredths) over that size: a height is its fraction of
//!   the effective size; an advance (`ch-width`, `ic-width`) is `FreeType`'s **linear advance**
//!   at the size `FreeType` is set to (the effective size in whole 1/64 px, rounded down), with
//!   `FreeType`'s rounding of the scale and the advance ([`freetype_advance`], rinch #3834). The
//!   next size is `factor / aspect * size`, in `f32` as Chrome computes it. The font is drawn at
//!   its effective size in whole 1/64 px, rounded down ([`UsedSize`]), and Chrome reads its
//!   `ex` and `cap` units at the effective size and `ch` and `ic` as linear advances (rinch
//!   #3833).
//! - **The fonts kept.** The three steps are Chrome's font caches at work, and a step's font is
//!   not always made anew. `FontBuilder::UpdateAdjustedSize` asks for the font at the computed
//!   size; `CSSFontFace::GetFontData` makes it, adjusts once, and gives the font at that size;
//!   one more step gives the size the style's font asks for, which `GetFontData` again makes,
//!   adjusts and makes once more. Both caches key a font by its effective size in hundredths,
//!   **truncated** (`FontCacheKey`), and not by the size asked for: a size whose key a font of
//!   the search already has gets that font, with its effective size and the optical size of the
//!   size that made it (an `opsz` face's optical size is the unrounded size asked for, not the
//!   effective one). At 20px under `none`, `ch-width 0.64375` steps to a size whose key is the
//!   first font's: Chrome draws it at 32.171875px, where fonts made anew give 32.1875. Chrome's
//!   caches also outlive the element: a font another element made first is found again too,
//!   which no search here can know (one page measured differently from one `FontFace` per case
//!   in 7 of 1764 cases), so a search starts with no fonts, as an element alone on a page does.
//! - Measured on the axis face with one `FontFace` per case, over 441 cases per basis and value
//!   of `font-optical-sizing` (9 sizes from 10 to 64px, factors 0.45 to 0.75 in steps of 1/160),
//!   this gives Chrome's drawn size exactly in all 441 `ch-width` cases under `auto` and under
//!   `none`, in all 441 `ex-height` ones under `none`, and in 439 under `auto` (12px `0.7` and
//!   16px `0.525`, 1/64 px under: a height's aspect is computed as the font-relative unit is, so
//!   that `from-font` changes no size, rinch #3864, and no one form gives Chrome's answer in
//!   every case). The steps before (an advance unrounded at the 1/64 px size, one step under
//!   `none`, no fonts kept) gave 423, 441, 266 and 440.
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

/// The size a `font-size-adjust` uses a font at, as Chrome 159 has it (module docs): the size
/// it is drawn at, the effective size its heights are read at, and the size its optical size
/// follows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UsedSize {
    /// The size the font is drawn and shaped at: [`Self::effective`] in whole 1/64 px, rounded
    /// down, as `FreeType` takes it. An advance (`ch`, `ic`) is read here, as `FreeType`'s
    /// linear advance ([`freetype_advance`]).
    pub size: f32,
    /// Chrome's effective font size, in whole hundredths of a CSS px: the size its font is
    /// keyed by, and the size its x-height and cap height, and its line's ascent and descent
    /// (rinch #3860), are read at.
    pub effective: f32,
    /// The size the face's `opsz` axis follows under `font-optical-sizing: auto`: the unrounded
    /// size the font was first made for (module docs, "the fonts kept").
    pub optical_size: f32,
}

impl UsedSize {
    /// A font used at `size` itself, with no adjustment.
    pub fn unadjusted(size: f32) -> Self {
        Self {
            size,
            effective: size,
            optical_size: size,
        }
    }

    /// The sizes Chrome 159 uses a font at for a computed font size of `size` CSS px with no
    /// adjustment (rinch #3847): its effective size `size` in whole hundredths, rounded down in
    /// `f32` as Chrome's `FontCacheKey` and font platform data take it, drawn at that in whole
    /// 1/64 px, rounded down, with its optical size `size` itself. Chrome 159 draws text there
    /// and reads every font-relative unit there: `ex` and `cap` at the effective size, `ch` and
    /// `ic` as [`freetype_advance`]s. Measured on rinch's axis face, a hundred `x`s (each half
    /// an em) at 10.11px are 50 times 10.09375px (10.10 in hundredths, as `10.11 * 100` is
    /// 1010.99994 in `f32`), at 13.3333px 50 times 13.328125px. A size that is not finite and
    /// positive is [`Self::unadjusted`].
    pub fn made_at(size: f32) -> Self {
        if !(size.is_finite() && size > 0.0) {
            return Self::unadjusted(size);
        }
        let effective = hundredths(size);
        Self {
            size: whole_64ths(effective),
            effective,
            optical_size: size,
        }
    }

    /// The drawn and effective sizes in units `scale` to the CSS px (rinch #3860); the optical
    /// size stays in CSS px.
    pub fn scaled(self, scale: f32) -> Self {
        Self {
            size: self.size * scale,
            effective: self.effective * scale,
            optical_size: self.optical_size,
        }
    }
}

/// One font Chrome made in a search ([`Fonts`]): its effective size, and the size its optical
/// size was set from.
#[derive(Clone, Copy)]
struct Made {
    effective: f32,
    optical_size: f32,
}

/// The fonts one search makes and finds again, as Chrome's font caches keep them (module docs):
/// `made`, the face's fonts by key, which keep the optical size of the size that made them; and
/// `found`, the font each requested size's key gave.
#[derive(Default)]
struct Fonts {
    made: [Option<(u32, Made)>; 4],
    found: [Option<(u32, Made)>; 2],
}

/// The key Chrome's font caches give a size: its effective size in hundredths, truncated
/// (`FontCacheKey`'s `font_size_`, from `EffectiveFontSize() * 100`).
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "Chrome truncates the key, saturating"
)]
fn key(effective: f32) -> u32 {
    // Saturating, as Chrome's `saturated_cast`.
    (effective * 100.0) as u32
}

impl Fonts {
    /// The face's font for a requested size `size`: the one made for its key, or a new one.
    fn made(&mut self, size: f32) -> Made {
        let effective = hundredths(size);
        let k = key(effective);
        if let Some((_, made)) = self.made.iter().flatten().find(|(at, _)| *at == k) {
            return *made;
        }
        let made = Made {
            effective,
            optical_size: size,
        };
        if let Some(slot) = self.made.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some((k, made));
        }
        made
    }
}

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
    /// `factor / aspect(previous) * size` from `size`, through Chrome 159's font caches (module
    /// docs).
    ///
    /// `synthesis` is the one `font`'s face was matched with, without an optical size;
    /// `optical_sizing` says whether the face's `opsz` axis follows the used size
    /// (`font-optical-sizing: auto`); `variations` are the author's, applied after both.
    /// `device_scale` is device pixels per CSS pixel, which a hinted glyph is measured in.
    /// Returns [`UsedSize::unadjusted`] when the factor is not finite or negative, the size not
    /// finite or not positive, or the font cannot be read.
    pub fn used_size(
        self,
        font: &FontData,
        synthesis: fontique::Synthesis,
        variations: &[FontVariation],
        size: f32,
        device_scale: f32,
        optical_sizing: bool,
    ) -> UsedSize {
        let factor = self.factor();
        if !(factor.is_finite() && factor >= 0.0 && size.is_finite() && size > 0.0) {
            return UsedSize::unadjusted(size);
        }
        let Ok(face) = skrifa::FontRef::from_index(font.data.as_ref(), font.index) else {
            return UsedSize::unadjusted(size);
        };
        let device_scale = if device_scale.is_finite() && device_scale > 0.0 {
            device_scale
        } else {
            1.0
        };
        // One step: the size the adjustment asks of `made`'s aspect, or none when it has none
        // (a size of 0, an advance of 0).
        let step = |made: Made| -> Option<f32> {
            let synthesis = if optical_sizing {
                synthesis.with_optical_size(made.optical_size)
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
            let aspect = self.aspect(&face, &location, made.effective, device_scale);
            let next = factor / aspect * size;
            (next.is_finite() && next >= 0.0).then_some(next)
        };
        // A requested size's font: the one its key found before, or the font made for it,
        // stepped once and made again (Chrome's `CSSFontFace::GetFontData`).
        let mut fonts = Fonts::default();
        let find = |fonts: &mut Fonts, requested: f32| -> Made {
            let k = key(hundredths(requested));
            if let Some((_, found)) = fonts.found.iter().flatten().find(|(at, _)| *at == k) {
                return *found;
            }
            let first = fonts.made(requested);
            let found = step(first).map_or(first, |next| fonts.made(next));
            if let Some(slot) = fonts.found.iter_mut().find(|slot| slot.is_none()) {
                *slot = Some((k, found));
            }
            found
        };
        // The font the style's size is first adjusted from, stepped once more: the size the
        // style's font asks for (Chrome's `FontBuilder::UpdateAdjustedSize`).
        let first = find(&mut fonts, size);
        let made = match step(first) {
            Some(requested) => find(&mut fonts, requested),
            None => first,
        };
        UsedSize {
            size: whole_64ths(made.effective),
            effective: made.effective,
            optical_size: made.optical_size,
        }
    }

    /// The metric over the size, of `face` at `location` whose effective size is `effective`
    /// CSS px and `device_scale` device pixels per CSS pixel, with Stylo's `from-font` fallbacks
    /// for a metric it lacks.
    ///
    /// Chrome 159 divides each metric by the effective size. A height from `OS/2` is its
    /// fraction of that size; an advance is `FreeType`'s linear advance at the size `FreeType` is
    /// set to, whole 1/64 px rounded down ([`freetype_advance`]: an `0` at 25.94px is
    /// 25.9375px's); a measured height is hinted at that 1/64 px size in device pixels.
    fn aspect(
        self,
        face: &skrifa::FontRef<'_>,
        location: &Location,
        effective: f32,
        device_scale: f32,
    ) -> f32 {
        let metrics = skrifa::metrics::Metrics::new(face, Size::unscaled(), location);
        let units_per_em = metrics.units_per_em;
        let upem = f32::from(units_per_em);
        if upem <= 0.0 {
            return self.fallback();
        }
        let ppem = whole_64ths(effective) * device_scale;
        // Each metric in CSS px at the effective size, as Chrome reads it, then over that size.
        let advance = |c: char| {
            let gid = face.charmap().map(c)?;
            let units = face
                .glyph_metrics(Size::unscaled(), location)
                .advance_width(gid)?;
            Some(freetype_advance(units, units_per_em, effective))
        };
        // A height is its units times the scale, in that order: `from-font`'s factor is computed
        // so (rinch's provider, Chrome's own `ex`), and an ulp between the two would take a
        // hundredth off a size it must leave alone (rinch #3864).
        let scale = effective / upem;
        // A height missing from `OS/2` is the top of its glyph, hinted, in device pixels.
        let height = |os2: Option<f32>, glyph: char| match os2_height(os2) {
            Some(h) => Some(h * scale),
            None => measured_top(face, location, ppem, glyph).map(|top| top / device_scale),
        };
        let ascent = metrics.ascent * scale;
        let metric = match self {
            // No `x` at all reads the ascent; an `x` with no ink above the baseline, `1`.
            Self::ExHeight(_) if face.charmap().map('x').is_none() => {
                Some(os2_height(metrics.x_height).map_or(ascent, |h| h * scale))
            }
            Self::ExHeight(_) => Some(height(metrics.x_height, 'x').unwrap_or(effective)),
            Self::CapHeight(_) => Some(height(metrics.cap_height, 'H').unwrap_or(ascent)),
            Self::ChWidth(_) => advance('0'),
            Self::IcWidth(_) => advance('\u{6C34}'),
            Self::IcHeight(_) => None,
        };
        metric.map_or_else(|| self.fallback(), |px| px / effective)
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

/// `FreeType`'s linear advance, in CSS px, of an advance of `units` font units in a face of
/// `units_per_em` set to `size` CSS px (rinch #3834): the size in whole 1/64 px rounded down,
/// its scale `FT_DivFix(size_26_6, units_per_em)` and the advance `FT_MulDiv(units, scale, 64)`
/// in 16.16, each rounded to nearest as `FreeType` rounds them. Chrome 159 (Skia over
/// `FreeType`, unhinted advances) reads an advance there, and its `ch` and `ic` units too.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "FreeType's 26.6 size and 16.16 advance are truncated and rounded as it rounds them"
)]
pub fn freetype_advance(units: f32, units_per_em: u16, size: f32) -> f32 {
    if units_per_em == 0 || !(size.is_finite() && size > 0.0) || !units.is_finite() {
        return 0.0;
    }
    let set = i64::from((size * 64.0) as i32);
    let upem = i64::from(units_per_em);
    let scale = (set * 65536 + upem / 2) / upem;
    // In `i128`: neither factor is bounded by a font that a fuzzer wrote.
    let product = i128::from(units.round() as i64) * i128::from(scale);
    let linear = if product >= 0 {
        (product + 32) / 64
    } else {
        -((-product + 32) / 64)
    };
    (linear as f64 / 65536.0) as f32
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
