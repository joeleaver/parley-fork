// Copyright 2021 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Text shaping implementation using `harfrust`for shaping
//! and `icu` for text analysis.

use alloc::vec::Vec;
use parley_engine::shape::{CharCluster, Coverage};
use parley_engine::{
    Analysis, AnalysisDataSources, FontInstance, FontInstanceRef, ShapeOptions, ShapedText, Shaper,
};
use smallvec::SmallVec;

use super::layout::Layout;
use super::resolve::{ResolveContext, ResolvedStyle};
use super::style::{Brush, FontFeature, UsedSize};
use crate::inline_box::LayoutInlineBox;
use crate::util::{nearly_eq, nearly_zero};
use crate::{FontContext, FontData, InlineBoxKind, Spacing};

use fontique::{self, Query, QueryFamily, QueryFont};
use parlance::{BidiLevel, GenericFamily, Tag};

/// If these font features are passed to the shaper, optional ligatures are not applied.
///
/// Required ligation such as is common in cursive scripts' fonts is still applied.
///
/// Following [CSS Text 3 § 7.2][css-letter-spacing], pass these features if you are going to apply
/// something like `letter-spacing`. Unfortunately, that specification doesn't say which font
/// features specifically should be disabled. Here, we disable the OpenType features for "common",
/// "discretionary" and "historic" ligatures as given by [CSS Fonts 4 § 6.4][css-fonts-ligatures].
///
/// As of writing, this list matches Gecko. Blink additionally disables contextual alternates
/// (`calt`), but that's perhaps not desirable: disabling contextual alternates potentially makes
/// text render wrong.
///
/// [css-letter-spacing]: https://www.w3.org/TR/css-text-3/#letter-spacing-property
/// [css-fonts-ligatures]: https://www.w3.org/TR/css-fonts-4/#font-variant-ligatures-prop
const OPTIONAL_LIGATURES_OFF: [FontFeature; 4] = [
    FontFeature::new(Tag::new(b"liga"), 0),
    FontFeature::new(Tag::new(b"clig"), 0),
    FontFeature::new(Tag::new(b"dlig"), 0),
    FontFeature::new(Tag::new(b"hlig"), 0),
];

pub(crate) fn shape_text<'a, B: Brush>(
    rcx: &'a ResolveContext,
    fcx: &'a mut FontContext,
    styles: &'a [ResolvedStyle<B>],
    inline_boxes: &[LayoutInlineBox],
    analysis: &Analysis,
    box_levels: &[BidiLevel],
    char_style_indices: &[u16],
    scx: &mut Shaper,
    used_sizes: &mut parley_engine::UsedSizes,
    mut text: &str,
    layout: &mut Layout<B>,
    analysis_data_sources: &AnalysisDataSources,
) {
    // If we have both empty text and no inline boxes, shape with a fake space
    // to generate metrics that can be used to size a cursor.
    if text.is_empty() && inline_boxes.is_empty() {
        text = " ";
    }

    // Do nothing if there is no text or styles (there should always be a default style)
    if text.is_empty() || styles.is_empty() {
        // Process any remaining inline boxes whose index is greater than the length of the text
        // RINCH (rinch #2542): at the paragraph's level, so an rtl paragraph of boxes alone runs
        // right to left.
        let level = layout.data.base_level;
        for box_idx in 0..inline_boxes.len() {
            // Push the box to the list of items
            layout.data.push_inline_box(box_idx, level);
        }
        return;
    }

    let mut fq = fcx.collection.query(&mut fcx.source_cache);

    let mut inline_box_iter = inline_boxes.iter().map(|b| &b.inline_box).peekable();

    // Merge font features with letter-spacing ligature suppression.
    //
    // TODO: This allocation is slightly unfortunate (though solvable). It's required currently,
    // because the iterator providing `ShapeOptions` has to provide a borrowed `&'a [FontFeature]`,
    // which cannot be tied to the lifetime of the call to `Iterator::next`. What we'd need is a
    // lending iterator (i.e., we probably just need to let `parley_engine` take some trait
    // providing the items).
    let style_features: &'_ Vec<SmallVec<[FontFeature; 8]>> = &styles
        .iter()
        .map(|style| {
            let style_features = rcx.features(style.font_features).unwrap_or(&[]);
            if !nearly_zero(style.letter_spacing) {
                // Later values override earlier values.
                OPTIONAL_LIGATURES_OFF
                    .into_iter()
                    .chain(style_features.iter().copied())
                    .collect()
            } else {
                style_features.iter().copied().collect()
            }
        })
        .collect();

    // Split when shaping-relevant style properties change and at inline boxes.
    let items = {
        // TODO: we currently walk characters here, but we could instead just walk boundaries of
        // styles and inline boxes.
        let char_count = char_style_indices.len();

        // The first character of the item currently being built.
        let mut item_start_char = 0_usize;

        // Positioned at `item_start_char`, i.e., the first character not yet covered by an item.
        let mut chars = text.char_indices().enumerate().peekable();
        core::iter::from_fn(move || {
            if item_start_char == char_count {
                return None;
            }

            let item_style_index = char_style_indices[item_start_char];
            let item_style = &styles[usize::from(item_style_index)];

            // Items are at least one character long, therefore the item's own first character is
            // never a split point.
            chars.next();

            let char_end = loop {
                let Some(&(char_index, (byte_index, _))) = chars.peek() else {
                    // End of text.
                    break char_count;
                };

                // Split at inlines boxes, so each box falls on a shaping boundary.
                //
                // We loop because there may be multiple boxes at this index.
                let mut split = false;
                while let Some(inline_box) = inline_box_iter.peek() {
                    if inline_box.index < byte_index {
                        // Inline boxes *before* this index are popped (this occurs if the itemizer
                        // split a run and we were not called, such as at a bidi boundary).
                        inline_box_iter.next();
                    } else if inline_box.index == byte_index {
                        let kind = inline_box.kind;
                        inline_box_iter.next();
                        // RINCH (rinch #2470): a strut box is no shaping boundary: kerning,
                        // ligatures and joining go on across it, as Chrome's do across an empty
                        // element. The run is split at it after shaping
                        // (`split_runs_at`).
                        split |= kind != InlineBoxKind::Strut;
                    } else {
                        break;
                    }
                }

                if split {
                    break char_index;
                }

                let style_index = char_style_indices[char_index];
                if style_index != item_style_index {
                    let style = &styles[usize::from(style_index)];
                    // RINCH (rinch #3700): a `font-size-adjust` sets the size each font of the
                    // item is shaped at, from the item's size (`FontSelector::font_size`).
                    split = !nearly_eq(style.font_size, item_style.font_size)
                        || style.font_size_adjust != item_style.font_size_adjust
                        || style.locale != item_style.locale
                        || style.font_variations != item_style.font_variations
                        || style.font_features != item_style.font_features
                        || !nearly_eq(style.letter_spacing, item_style.letter_spacing)
                        || !nearly_eq(style.word_spacing, item_style.word_spacing);
                }

                if split {
                    break char_index;
                }

                chars.next();
            };

            item_start_char = char_end;
            Some(parley_engine::itemize::Item {
                char_end: char_end as u32,
                options: ShapeOptions {
                    language: item_style.locale,
                    font_size: item_style.font_size,
                    features: &style_features[item_style_index as usize],
                    variations: rcx.variations(item_style.font_variations).unwrap_or(&[]),
                },
            })
        })
    };

    let font_selector = FontSelector::new(
        &mut fq,
        rcx,
        styles,
        layout.data.scale,
        used_sizes,
        analysis_data_sources,
    );

    scx.shape_text(
        text,
        analysis,
        char_style_indices,
        items,
        font_selector,
        &mut layout.data.shaped_text,
    );

    split_runs_at(
        &mut layout.data.shaped_text,
        inline_boxes
            .iter()
            .map(|b| &b.inline_box)
            .filter(|b| b.kind == InlineBoxKind::Strut)
            .map(|b| b.index),
    );
    // RINCH (rinch #3870): an element with one edge box has none to cut the text at its other side.
    if let Some(edges) = &layout.data.inline_edges {
        split_runs_at(&mut layout.data.shaped_text, edges.cuts());
    }

    let mut inline_box_iter = inline_boxes
        .iter()
        .map(|b| &b.inline_box)
        .enumerate()
        .peekable();
    for shaped_run_idx in 0..layout.data.shaped_text.runs().len() {
        let shaped_run = &layout.data.shaped_text.runs()[shaped_run_idx];
        let run_text_byte_start = shaped_run.range.byte_range.start;
        let run_style_index = char_style_indices[shaped_run.range.char_range.start];
        let run_style = &styles[usize::from(run_style_index)];

        // Push inline boxes positioned before the start of this item.
        //
        // RINCH (rinch #2542, #2588): an inline box is an object replacement character (U+FFFC)
        // to the bidi algorithm, which the analysis resolved with the text around it
        // (`Analysis::inline_box_levels`), not the previous run's level. An element's edge box is
        // not (rinch #3870).
        while let Some((box_idx, inline_box)) = inline_box_iter.peek() {
            if inline_box.index <= run_text_byte_start {
                layout.data.push_inline_box(*box_idx, box_levels[*box_idx]);
                inline_box_iter.next();
            } else {
                break;
            }
        }

        layout.data.process_shaped_run(
            shaped_run_idx,
            // TODO: should we get the *item's* style here?
            //
            // Using the run's style for word and letter spacing is probably correct (and in fact,
            // we probably shouldn't itemize on them; we should just ensure we don't ligate if
            // they're non-zero).
            run_style,
            Spacing::new(run_style.word_spacing, run_style.letter_spacing),
            char_style_indices,
        );
    }

    // Process any remaining inline boxes whose index is greater than the length of the text.
    for (box_idx, _inline_box) in inline_box_iter {
        layout.data.push_inline_box(box_idx, box_levels[box_idx]);
    }
}

/// RINCH (rinch #2470): split each shaped run one of the byte indices `cuts` (ascending) falls
/// inside, there: at a strut box ([`InlineBoxKind::Strut`], shaped across, see [`shape_text`]), so
/// that the box is an item between the two halves and the line breaker places it on the line its
/// text position is on. The halves keep the glyphs and advances shaped together. A cut inside an
/// atom (a ligature, a grapheme) splits the run after the atom.
fn split_runs_at(shaped: &mut ShapedText, cuts: impl IntoIterator<Item = usize>) {
    let mut run = 0;
    for cut in cuts {
        while shaped
            .runs()
            .get(run)
            .is_some_and(|r| r.range.byte_range.end <= cut)
        {
            run += 1;
        }
        let Some(r) = shaped.runs().get(run) else {
            break;
        };
        if cut <= r.range.byte_range.start {
            continue;
        }
        let clusters = shaped.shaped_clusters();
        let characters = shaped.characters();
        let range = r.shaped_clusters_range.clone();
        // The first cluster at or after the box that starts an atom and is not inside a
        // ligature split.
        let mut at = range.start
            + clusters[range.start as usize..range.end as usize].partition_point(|c| {
                (characters[c.chars_start() as usize].text_byte_start as usize) < cut
            }) as u32;
        while at < range.end
            && (!clusters[at as usize].is_grapheme_start()
                || shaped
                    .ligature_split_at(at)
                    .is_some_and(|i| shaped.ligature_splits()[i].clusters.start != at))
        {
            at += 1;
        }
        if at < range.end {
            shaped.split_run(run, at);
            run += 1;
        }
    }
}

/// The font to use if a font query doesn't return any font candidates at all.
#[derive(Debug)]
enum LastResortFont {
    Unresolved,
    Resolved(FontInstance),
    Unavailable,
}

struct FontSelector<'a, 'b, B: Brush> {
    query: &'b mut Query<'a>,
    fonts_id: Option<usize>,
    rcx: &'a ResolveContext,
    styles: &'a [ResolvedStyle<B>],
    style_index: u16,
    attrs: fontique::Attributes,
    /// RINCH (rinch #3380): the layout's scale, which a style's font size is multiplied by and its
    /// optical size is not ([`ResolvedStyle::optical_size`]).
    scale: f32,

    /// Whether [`Self::query`] yields any font, cached.
    query_yields_font: Option<bool>,

    /// The font to use if [`Self::query`] doesn't return any font.
    last_resort_font: LastResortFont,

    /// RINCH (rinch #3700): the fonts selected under a `font-size-adjust`, each with the size it
    /// is used at, for [`parley_engine::FontSelector::font_size`]. Few: one per font and size
    /// in the text.
    adjusted: Vec<AdjustedFont>,
    /// RINCH (rinch #3781): the context's used sizes, which answer a font and size an earlier
    /// layout asked for.
    used_sizes: &'b mut parley_engine::UsedSizes,

    analysis_data_sources: &'a AnalysisDataSources,
}

impl<'a, 'b, B: Brush> FontSelector<'a, 'b, B> {
    /// Construct a new `FontSelector`.
    ///
    /// If `query` ends up not returning a font for a query, the `last_resort_font` is returned
    /// instead.
    fn new(
        query: &'b mut Query<'a>,
        rcx: &'a ResolveContext,
        styles: &'a [ResolvedStyle<B>],
        scale: f32,
        used_sizes: &'b mut parley_engine::UsedSizes,
        analysis_data_sources: &'a AnalysisDataSources,
    ) -> Self {
        let attrs = fontique::Attributes::default();

        Self {
            query,
            fonts_id: None,
            rcx,
            styles,
            style_index: 0,
            attrs,
            scale,
            query_yields_font: None,
            last_resort_font: LastResortFont::Unresolved,
            adjusted: Vec::new(),
            used_sizes,

            analysis_data_sources,
        }
    }
}

impl<'a, 'b, B: Brush> parley_engine::FontSelector for FontSelector<'a, 'b, B> {
    fn begin_segment(
        &mut self,
        segment: &parley_engine::itemize::Segment,
        options: &ShapeOptions<'_>,
    ) {
        self.query.set_fallbacks(fontique::FallbackKey::new(
            segment.script,
            options.language.as_ref(),
        ));
        self.query_yields_font = None;
    }

    fn select_font(
        &mut self,
        _segment: &parley_engine::itemize::Segment,
        _options: &ShapeOptions<'_>,
        cluster: &mut CharCluster,
    ) -> Option<FontInstanceRef<'_>> {
        let style_index = cluster.style_index();
        let is_emoji = cluster.is_emoji();

        if style_index != self.style_index || is_emoji || self.fonts_id.is_none() {
            self.style_index = style_index;
            let style = &self.styles[style_index as usize];

            let fonts_id = style.font_family.id();
            let fonts = self.rcx.stack(style.font_family).unwrap_or(&[]);
            let fonts = fonts.iter().copied().map(QueryFamily::Id);
            if is_emoji {
                use core::iter::once;
                let emoji_family = QueryFamily::Generic(GenericFamily::Emoji);
                self.query.set_families(fonts.chain(once(emoji_family)));
                self.fonts_id = None;
                self.query_yields_font = None;
            } else if self.fonts_id != Some(fonts_id) {
                self.query.set_families(fonts);
                self.fonts_id = Some(fonts_id);
                self.query_yields_font = None;
            }

            let attrs = fontique::Attributes {
                width: style.font_width,
                weight: style.font_weight,
                style: style.font_style,
            };
            if self.attrs != attrs {
                self.query.set_attributes(attrs);
                self.attrs = attrs;
                self.query_yields_font = None;
            }
        }

        // Fall back to the last-resort font if the query doesn't yield a font (with a charmap) at
        // all. This is checked before the actual query below due to lifetime issues. While this is
        // not *too* expensive, once the new borrow checker (Polonius) is stable, we could remove
        // this check and do the last-resort scan after the failed query:
        // <https://blog.rust-lang.org/2026/08/04/enabling-polonius-alpha-on-nightly/>.
        let query = &mut *self.query;
        let query_yields_font = *self.query_yields_font.get_or_insert_with(|| {
            let mut yields_font = false;
            query.matches_with(|font| {
                if font.charmap().is_some() {
                    yields_font = true;
                    fontique::QueryStatus::Stop
                } else {
                    fontique::QueryStatus::Continue
                }
            });
            yields_font
        });
        if !query_yields_font {
            if matches!(self.last_resort_font, LastResortFont::Unresolved) {
                if let Some(font) = any_font(self.query) {
                    self.last_resort_font = LastResortFont::Resolved(FontInstance {
                        font: FontData {
                            data: font.blob,
                            index: font.index,
                        },
                        synthesis: font.synthesis,
                    });
                } else {
                    self.last_resort_font = LastResortFont::Unavailable;
                }

                self.fonts_id = None;
            }

            let style = &self.styles[usize::from(self.style_index)];
            return if let LastResortFont::Resolved(ref font) = self.last_resort_font {
                let synthesis = adjusted_synthesis(
                    &mut self.adjusted,
                    self.used_sizes,
                    self.rcx,
                    style,
                    font,
                    self.scale,
                );
                let mut font = font.as_ref();
                font.synthesis = synthesis;
                Some(font)
            } else {
                None
            };
        }

        let mut selected_font = None;
        let mut best_coverage = Coverage::NONE;

        self.query.matches_with(|font| {
            let Some(charmap) = font.charmap() else {
                return fontique::QueryStatus::Continue;
            };

            let coverage = cluster.calculate_coverage(
                |ch| {
                    charmap
                        .map(ch)
                        .map(|g| {
                            // Any non-zero value indicates the existence of a glyph.
                            g != 0
                        })
                        .unwrap_or_default()
                },
                self.analysis_data_sources,
            );
            if coverage > best_coverage {
                selected_font = Some(font);
                best_coverage = coverage;

                if coverage.is_complete() {
                    fontique::QueryStatus::Stop
                } else {
                    fontique::QueryStatus::Continue
                }
            } else {
                if selected_font.is_none() {
                    selected_font = Some(font);
                }
                fontique::QueryStatus::Continue
            }
        });

        let style = &self.styles[usize::from(self.style_index)];
        let scale = self.scale;
        let adjusted = &mut self.adjusted;
        let used_sizes = &mut *self.used_sizes;
        let rcx = self.rcx;
        selected_font.map(|font| {
            // RINCH (rinch #3380, #3700): with the style's optical size, if the font has the
            // axis: the size this font is used at.
            let synthesis = match style.font_size_adjust {
                None => style.synthesis_for(font.synthesis),
                Some(_) => {
                    let instance = FontInstance {
                        font: FontData {
                            data: font.blob.clone(),
                            index: font.index,
                        },
                        synthesis: font.synthesis,
                    };
                    adjusted_synthesis(adjusted, used_sizes, rcx, style, &instance, scale)
                }
            };
            FontInstanceRef {
                data: &font.blob,
                index: font.index,
                synthesis,
            }
        })
    }

    fn font_size(
        &mut self,
        options: &ShapeOptions<'_>,
        font: &FontInstance,
        style_index: u16,
    ) -> UsedSize {
        let style = &self.styles[usize::from(style_index)];
        // RINCH (rinch #3860): text with no adjustment is drawn at Chrome's sizes too.
        let Some(adjust) = style.font_size_adjust else {
            return UsedSize::made_at(style.css_font_size).scaled(self.scale);
        };
        self.adjusted
            .iter()
            .find(|a| {
                a.adjust == adjust
                    && a.font_size.to_bits() == style.font_size.to_bits()
                    && a.optical_sizing == style.font_optical_sizing
                    && a.variations == style.font_variations.id()
                    && a.font.font.index == font.font.index
                    && a.font.font.data.id() == font.font.data.id()
                    && a.synthesis == font.synthesis
            })
            .map_or(UsedSize::unadjusted(options.font_size), |a| a.used_size)
    }
}

/// RINCH (rinch #3700): a font selected under a `font-size-adjust`, and the size it is used at.
struct AdjustedFont {
    /// The font, with the synthesis its face was matched with.
    font: FontInstance,
    /// The style's computed font size, in layout units.
    font_size: f32,
    adjust: crate::FontSizeAdjust,
    optical_sizing: crate::FontOpticalSizing,
    /// The style's resolved `font-variation-settings` (its id in the resolve context), which the
    /// aspect is read at.
    variations: usize,
    /// The synthesis the font is shaped with ([`ResolvedStyle::font_at`]).
    synthesis: fontique::Synthesis,
    /// The sizes the font is used at, in layout units.
    used_size: UsedSize,
}

/// RINCH (rinch #3700): the synthesis `font` is shaped with in `style` ([`ResolvedStyle::font_at`]),
/// recording the size it is used at in `adjusted` (computed once per font and size).
fn adjusted_synthesis<B: Brush>(
    adjusted: &mut Vec<AdjustedFont>,
    used_sizes: &mut parley_engine::UsedSizes,
    rcx: &ResolveContext,
    style: &ResolvedStyle<B>,
    font: &FontInstance,
    scale: f32,
) -> fontique::Synthesis {
    let Some(adjust) = style.font_size_adjust else {
        return style.synthesis_for(font.synthesis);
    };
    let found = adjusted.iter().find(|a| {
        a.adjust == adjust
            && a.font_size.to_bits() == style.font_size.to_bits()
            && a.optical_sizing == style.font_optical_sizing
            && a.variations == style.font_variations.id()
            && a.font == *font
    });
    if let Some(found) = found {
        return found.synthesis;
    }
    let variations = rcx.variations(style.font_variations).unwrap_or(&[]);
    let (synthesis, used_size) = style.font_at(used_sizes, font, variations, scale);
    adjusted.push(AdjustedFont {
        font: font.clone(),
        font_size: style.font_size,
        adjust,
        optical_sizing: style.font_optical_sizing,
        variations: style.font_variations.id(),
        synthesis,
        used_size,
    });
    synthesis
}

/// Just query for any generic family's font from the font collection.
///
/// This sets generic families on `query`, so callers need to make sure to set families back again.
/// This returns `None` if it doesn't find any fonts, but note this only checks generic families.
///
/// This can be used to have a font at hand for shaping, in case more sophisticated font querying
/// returns no fonts.
fn any_font(query: &mut Query<'_>) -> Option<QueryFont> {
    let mut found = None;

    // Try the system's generic text families.
    //
    // At this point, the font itself doesn't really matter: we mostly just need any font to work
    // with. This has a cost, as it extends our query's candidate font families with all the generic
    // families registered on the system. A better future may be to allow users to register some
    // last resort in `fontique`, or pass it directly to `parley`.
    query.set_families([
        QueryFamily::Generic(GenericFamily::SansSerif),
        QueryFamily::Generic(GenericFamily::Serif),
        QueryFamily::Generic(GenericFamily::Monospace),
    ]);
    query.matches_with(
        #[inline]
        |font: &QueryFont| {
            found = Some(font.clone());
            fontique::QueryStatus::Stop
        },
    );

    found
}
