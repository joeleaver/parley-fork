// Copyright 2026 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Data structures to store the result of shaping.

use core::ops::Range;

use alloc::vec::Vec;
use parlance::{BidiLevel, NormalizedCoord, Script};
use skrifa::MetadataProvider;

use crate::{
    CharInfo, FontInstance, Glyph,
    itemize::{Segment, TextRange},
};

use super::{
    Character, CharacterFlags, ShapedCluster, ShapedClusterFlags, Whitespace, atom::ShapedSlice,
    shaper::ShapeOptions,
};

/// Metrics that apply to the glyphs of a font.
///
/// These metrics are scaled by the font size.
///
/// The `underline_*` and `strikethrough_*` fields are derived if not set by the font.
///
// TODO: Perhaps it'd be nicer if we exposed unscaled metrics (design units) instead. This currently
// just follows what `parley` used to do in its `RunMetrics`. If we go unscaled, we should then
// either also store units per em, or em-normalize the values like CSS does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontMetrics {
    /// Distance from the baseline to the top of the alignment box.
    pub ascent: f32,
    /// Distance from the baseline to the bottom of the alignment box.
    pub descent: f32,
    /// Recommended additional spacing between lines.
    pub leading: f32,
    /// Offset of the top of underline decoration from the baseline.
    pub underline_offset: f32,
    /// Thickness of the underline decoration.
    pub underline_size: f32,
    /// Offset of the top of strikethrough decoration from the baseline.
    pub strikethrough_offset: f32,
    /// Thickness of the strikethrough decoration.
    pub strikethrough_size: f32,
    /// Distance from the baseline to the top of a typical English capital.
    pub cap_height: Option<f32>,
    /// Distance from the baseline to the top of the lowercase "x" or
    /// similar character.
    pub x_height: Option<f32>,
}

impl FontMetrics {
    /// Metrics to use when no font is available at all.
    ///
    /// These roughly match common Latin fonts, so that a layout without fonts still has plausible
    /// line heights.
    pub const fn fallback(font_size: f32) -> Self {
        Self {
            ascent: font_size * 0.8,
            descent: font_size * 0.2,
            leading: 0.,
            underline_offset: 0.,
            underline_size: 0.,
            strikethrough_offset: 0.,
            strikethrough_size: 0.,
            cap_height: None,
            x_height: None,
        }
    }

    /// Compute the metrics of `font` at `font_size`, positioned at the variable font location
    /// given by the `synthesis` and `variations` axis settings.
    ///
    /// Returns `None` if the font data cannot be parsed.
    pub fn from_font_instance(
        font: &FontInstance,
        font_size: f32,
        variations: &[parlance::FontVariation],
    ) -> Option<Self> {
        let font_ref =
            skrifa::FontRef::from_index(font.font.data.as_ref(), font.font.index).ok()?;
        let location = font_ref.axes().location(
            font.synthesis
                .variation_settings()
                .iter()
                .map(|(tag, value)| (skrifa::Tag::new(&tag.to_be_bytes()), *value))
                .chain(
                    variations
                        .iter()
                        .map(|v| (skrifa::Tag::new(&v.tag.to_bytes()), v.value)),
                ),
        );
        Some(Self::from_skrifa_metrics(
            &skrifa::metrics::Metrics::new(
                &font_ref,
                skrifa::prelude::Size::new(font_size),
                &location,
            ),
            font_size,
        ))
    }

    fn from_skrifa_metrics(metrics: &skrifa::metrics::Metrics, font_size: f32) -> Self {
        // Default values from HarfBuzz: https://github.com/harfbuzz/harfbuzz/blob/12ee77ee00514c442bcd28f9aa9d56b708c37382/src/hb-ot-metrics.cc#L355-L372
        let fallback_decoration_size = font_size / 18.0;

        let (underline_offset, underline_size) = if let Some(underline) = metrics.underline {
            (underline.offset, underline.thickness)
        } else {
            (-fallback_decoration_size, fallback_decoration_size)
        };
        let (strikethrough_offset, strikethrough_size) = if let Some(strikeout) = metrics.strikeout
        {
            (strikeout.offset, strikeout.thickness)
        } else {
            (metrics.ascent / 2.0, fallback_decoration_size)
        };

        Self {
            ascent: metrics.ascent,
            descent: -metrics.descent,
            leading: metrics.leading,
            underline_offset,
            underline_size,
            strikethrough_offset,
            strikethrough_size,
            x_height: metrics.x_height,
            cap_height: metrics.cap_height,
        }
    }
}

/// The result of shaping.
///
/// After [analyzing][crate::Analysis] your text, [shape the text][crate::Shaper::shape_text],
/// writing the result into this [`ShapedText`]. This then holds your shaped paragraph of text.
///
/// This shaped text holds spans of the source text's characters that were shaped into
/// [`ShapedCluster`]s. Note that the boundaries of shaped clusters and graphemes need not coincide;
/// see [`ShapedCluster`]s documentation for more information.
///
/// Use [`Self::run_slice`] to get a run's [`ShapedSlice`]. From there, you can interact with slices
/// of shaped text, such as walking [atoms](crate::Atom) (e.g., [`ShapedSlice::atoms_start`]) and
/// [graphemes](crate::Grapheme) (e.g., [`ShapedSlice::graphemes_start`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShapedText {
    runs: Vec<ShapedRun>,
    characters: Vec<Character>,
    shaped_clusters: Vec<ShapedCluster>,
    glyphs: Vec<Glyph>,
    fonts: Vec<FontInstance>,
    normalized_coords: Vec<NormalizedCoord>,
    /// RINCH (rinch #2381): the clusters that span a soft wrap opportunity, split there.
    ligature_splits: Vec<LigatureSplit>,
    /// RINCH (rinch #2381): each [`LigatureSplit`]'s pieces, joined and then broken.
    ligature_forms: Vec<ShapedCluster>,
}

/// RINCH (rinch #2381): a shaped cluster spanning a soft wrap opportunity, such as Inter's `->`
/// arrow (its `calt` ligature) where Chrome's line breaker has an opportunity between `-` and `>`.
///
/// Such a cluster is stored split at each opportunity inside it into pieces, one shaped cluster
/// each, so that a line can end between them. Joined (as shaped, the default) the piece drawn
/// first (the logically first, or the last in a right-to-left run) draws the cluster's glyphs and
/// the others draw nothing; the cluster's advance is shared over the pieces by their graphemes.
/// Broken (a line ends inside it) each piece draws its characters shaped on their own,
/// as Blink reshapes both sides of a break inside a ligature: `a->b` broken after `-` draws `a-`
/// and `>b`. [`ShapedText::set_ligature_broken`] swaps between the two.
#[derive(Clone, Debug, PartialEq)]
pub struct LigatureSplit {
    /// The run, an index into [`ShapedText::runs`].
    pub run: u32,
    /// The pieces' shaped clusters, a range into [`ShapedText::shaped_clusters`].
    pub clusters: Range<u32>,
    /// Where the pieces' forms start in `ShapedText::ligature_forms`.
    forms: u32,
    /// Whether the pieces are broken.
    broken: bool,
}

impl LigatureSplit {
    /// Whether the pieces draw their broken forms.
    #[inline(always)]
    pub fn is_broken(&self) -> bool {
        self.broken
    }

    #[inline(always)]
    fn len(&self) -> u32 {
        self.clusters.end - self.clusters.start
    }
}

impl ShapedText {
    /// Create a reusable [`ShapedText`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Reserve capacity for at least `additional_chars` more characters.
    ///
    /// This also reserves capacity for `additional_chars` more clusters, an upper bound: a cluster
    /// holds at least one character. It reserves no glyphs: most clusters store their one glyph
    /// inline ([`ShapedCluster::has_inline_glyph`]), so the glyph array is usually a small
    /// fraction of the character count, and reserving one per character left it mostly capacity
    /// (RINCH, rinch text memory: 16 unused bytes a character of Latin text, kept as long as a
    /// layout lives).
    #[inline]
    pub(crate) fn reserve(&mut self, additional_chars: usize) {
        self.characters.reserve(additional_chars);
        self.shaped_clusters.reserve(additional_chars);
    }

    /// RINCH (rinch text memory): release the capacity this result does not use.
    ///
    /// For a result that is kept, such as a layout's, after shaping it: the cluster array is
    /// reserved for one cluster a character, and the glyph array grows by doubling. A buffer
    /// reused for shaping again should not call this; it would only grow back.
    pub fn shrink_to_fit(&mut self) {
        self.runs.shrink_to_fit();
        self.characters.shrink_to_fit();
        self.shaped_clusters.shrink_to_fit();
        self.glyphs.shrink_to_fit();
        self.fonts.shrink_to_fit();
        self.normalized_coords.shrink_to_fit();
        self.ligature_splits.shrink_to_fit();
        self.ligature_forms.shrink_to_fit();
    }

    /// RINCH (rinch text memory): the heap bytes this result holds, capacity included (the font
    /// instances' own data, shared with the font collection, not counted).
    pub fn heap_bytes(&self) -> usize {
        use core::mem::size_of;
        self.runs.capacity() * size_of::<ShapedRun>()
            + self.characters.capacity() * size_of::<Character>()
            + self.shaped_clusters.capacity() * size_of::<ShapedCluster>()
            + self.glyphs.capacity() * size_of::<Glyph>()
            + self.fonts.capacity() * size_of::<FontInstance>()
            + self.normalized_coords.capacity() * size_of::<NormalizedCoord>()
            + self.ligature_splits.capacity() * size_of::<LigatureSplit>()
            + self.ligature_forms.capacity() * size_of::<ShapedCluster>()
    }

    /// Clear the result while retaining capacity.
    #[inline]
    pub fn clear(&mut self) {
        self.runs.clear();
        self.characters.clear();
        self.shaped_clusters.clear();
        self.glyphs.clear();
        self.fonts.clear();
        self.normalized_coords.clear();
        self.ligature_splits.clear();
        self.ligature_forms.clear();
    }

    /// Get a [`ShapedSlice`] of the run at `run_index`.
    pub fn run_slice(&self, run_index: u32) -> ShapedSlice<'_> {
        let run = &self.runs[run_index as usize];
        ShapedSlice {
            characters: &self.characters,

            shaped_clusters: &self.shaped_clusters,
            glyphs: &self.glyphs,

            clusters: (
                run.shaped_clusters_range.start,
                run.shaped_clusters_range.end,
            ),
        }
    }

    /// The shaped runs.
    ///
    /// Each run contains glyphs that can be rendered with a single font.
    #[inline(always)]
    pub fn runs(&self) -> &[ShapedRun] {
        &self.runs
    }

    /// Escape hatch for `parley` tests that remap style indices to check whether layouts are
    /// otherwise identical. This is not for public consumption!
    #[doc(hidden)]
    #[inline(always)]
    pub fn remap_styles(&mut self, remap: &[u16]) {
        for character in self.characters.iter_mut() {
            character.style_index = remap[character.style_index as usize];
        }
        for shaped_cluster in self.shaped_clusters.iter_mut() {
            shaped_cluster.style_index = remap[shaped_cluster.style_index as usize];
        }
    }

    /// The character data of the text, in logical order.
    ///
    /// [`ShapedRun::characters_range`] indexes into this. The nth [`Character`] corresponds exactly
    /// to the nth character of the source text (in the Unicode scalar value sense). This contains
    /// every character of the source text unless shaping was aborted due to
    /// [`FontSelector::select_font`][crate::FontSelector::select_font] failing to return a font.
    #[inline(always)]
    pub fn characters(&self) -> &[Character] {
        &self.characters
    }

    /// The shaped clusters.
    ///
    /// [`ShapedRun::shaped_clusters_range`] indexes into this.
    #[inline(always)]
    pub fn shaped_clusters(&self) -> &[ShapedCluster] {
        &self.shaped_clusters
    }

    /// RINCH (rinch text memory): the characters of shaped cluster `cluster`, a range into
    /// [`Self::characters`]. A cluster stores only where its characters start
    /// ([`ShapedCluster::chars_start`]); they end where the next cluster's start, as the
    /// clusters tile the characters in logical order.
    #[inline(always)]
    pub fn cluster_chars(&self, cluster: u32) -> Range<u32> {
        self.shaped_clusters[cluster as usize].chars_start
            ..super::atom::cluster_chars_end(&self.shaped_clusters, &self.characters, cluster)
    }

    /// The shaped glyphs.
    ///
    /// [`ShapedRun::glyphs_range`] indexes into this.
    #[inline(always)]
    pub fn glyphs(&self) -> &[Glyph] {
        &self.glyphs
    }

    /// The fonts.
    ///
    /// [`ShapedRun::font_index`] indexes into this.
    #[inline(always)]
    pub fn fonts(&self) -> &[FontInstance] {
        &self.fonts
    }

    /// The normalized font coordinates used by runs in this shaped text.
    ///
    /// [`ShapedRun::normalized_coords_range`] splits this into per-run slices.
    #[inline(always)]
    pub fn normalized_coords(&self) -> &[NormalizedCoord] {
        &self.normalized_coords
    }

    /// RINCH (rinch #2614): the glyph of the hyphen drawn at a hyphenation break in run
    /// `run_index`, and its advance at the run's size and variation coordinates.
    ///
    /// The hyphen is U+2010 HYPHEN when the run's font has it, else U+002D HYPHEN-MINUS, as
    /// Blink's `ComputedStyle::HyphenString` picks it (from the primary font; here the run's).
    /// `None` when the font has neither.
    pub fn hyphen_glyph(&self, run_index: u32) -> Option<(u32, f32)> {
        let run = self.runs.get(run_index as usize)?;
        let font = &self.fonts.get(run.font_index)?.font;
        let font_ref = skrifa::FontRef::from_index(font.data.as_ref(), font.index).ok()?;
        let charmap = font_ref.charmap();
        let glyph = charmap.map('\u{2010}').or_else(|| charmap.map('-'))?;
        let coords: Vec<skrifa::raw::types::F2Dot14> = self
            .normalized_coords
            .get(run.normalized_coords_range.clone())
            .unwrap_or(&[])
            .iter()
            .map(|c| skrifa::raw::types::F2Dot14::from_bits(c.to_bits()))
            .collect();
        let advance = font_ref
            .glyph_metrics(
                skrifa::prelude::Size::new(run.font_size),
                skrifa::prelude::LocationRef::new(&coords),
            )
            .advance_width(glyph)?;
        Some((glyph.to_u32(), advance))
    }

    /// RINCH (rinch #2614): replace shaped cluster `index` of run `run_index` with `cluster`,
    /// which must cover the same characters, and update the run's advance.
    ///
    /// The line breaker draws a hyphen at a soft hyphen it ends a line at this way
    /// ([`ShapedCluster::with_inline_glyph`]), and puts the soft hyphen back when the line is
    /// broken again.
    #[doc(hidden)]
    pub fn set_shaped_cluster(&mut self, run_index: u32, index: u32, cluster: ShapedCluster) {
        let Some(slot) = self.shaped_clusters.get_mut(index as usize) else {
            return;
        };
        debug_assert_eq!(
            slot.chars_start, cluster.chars_start,
            "a replacement cluster covers the same characters"
        );
        *slot = cluster;
        if let Some(run) = self.runs.get_mut(run_index as usize) {
            let range =
                run.shaped_clusters_range.start as usize..run.shaped_clusters_range.end as usize;
            run.advance = self.shaped_clusters[range].iter().map(|c| c.advance).sum();
        }
    }

    /// RINCH (rinch #2381): the clusters split at the soft wrap opportunities inside them, in
    /// logical order.
    #[inline(always)]
    pub fn ligature_splits(&self) -> &[LigatureSplit] {
        &self.ligature_splits
    }

    /// RINCH (rinch #2381): the [`LigatureSplit`] shaped cluster `cluster` is a piece of, if any.
    #[inline]
    pub fn ligature_split_at(&self, cluster: u32) -> Option<usize> {
        if self.ligature_splits.is_empty() {
            return None;
        }
        let i = self
            .ligature_splits
            .partition_point(|s| s.clusters.end <= cluster);
        self.ligature_splits
            .get(i)
            .filter(|s| s.clusters.contains(&cluster))
            .map(|_| i)
    }

    /// RINCH (rinch #2381): split `index`'s pieces as shaped together, the first holding the
    /// glyphs and the whole advance.
    pub fn ligature_joined(&self, index: usize) -> &[ShapedCluster] {
        let s = &self.ligature_splits[index];
        let start = s.forms as usize;
        &self.ligature_forms[start..start + s.len() as usize]
    }

    /// RINCH (rinch #2381): split `index`'s pieces, each shaped on its own.
    pub fn ligature_broken(&self, index: usize) -> &[ShapedCluster] {
        let s = &self.ligature_splits[index];
        let start = (s.forms + s.len()) as usize;
        &self.ligature_forms[start..start + s.len() as usize]
    }

    /// RINCH (rinch #2381): draw split `index`'s pieces broken (each shaped on its own) or joined
    /// (as shaped), and update its run's advance.
    #[doc(hidden)]
    pub fn set_ligature_broken(&mut self, index: usize, broken: bool) {
        let Some(s) = self.ligature_splits.get_mut(index) else {
            return;
        };
        if s.broken == broken {
            return;
        }
        s.broken = broken;
        let (run, clusters, len) = (s.run, s.clusters.clone(), s.len());
        let forms = s.forms + if broken { len } else { 0 };
        let forms = forms as usize..(forms + len) as usize;
        self.shaped_clusters[clusters.start as usize..clusters.end as usize]
            .copy_from_slice(&self.ligature_forms[forms]);
        if let Some(run) = self.runs.get_mut(run as usize) {
            let range =
                run.shaped_clusters_range.start as usize..run.shaped_clusters_range.end as usize;
            run.advance = self.shaped_clusters[range].iter().map(|c| c.advance).sum();
        }
    }

    /// RINCH (rinch #2470): split run `run_index` in two before its shaped cluster `cluster`,
    /// which must be one of its clusters other than its first and start an atom (a grapheme)
    /// that is not a piece of a [`LigatureSplit`] other than its first.
    ///
    /// The clusters keep their glyphs and advances as shaped together, so kerning and
    /// ligatures across the split stay. A caller that shaped across a place that must be a run
    /// boundary (an out-of-flow inline box) splits there afterwards. Runs (and ligature
    /// splits) after `run_index` move up by one.
    #[doc(hidden)]
    pub fn split_run(&mut self, run_index: usize, cluster: u32) {
        let run = &self.runs[run_index];
        debug_assert!(
            run.shaped_clusters_range.start < cluster && cluster < run.shaped_clusters_range.end,
            "a run splits before one of its clusters other than its first"
        );
        let first_char = self.shaped_clusters[cluster as usize].chars_start;
        let byte = self.characters[first_char as usize].text_byte_start as usize;
        // The first glyph in the glyph array the second half's clusters use, if any.
        let glyph = self.shaped_clusters[cluster as usize..run.shaped_clusters_range.end as usize]
            .iter()
            .filter(|c| !c.has_inline_glyph() && c.glyph_len() > 0)
            .map(|c| c.glyph_offset as usize)
            .min()
            .unwrap_or(run.glyphs_range.end)
            .clamp(run.glyphs_range.start, run.glyphs_range.end);
        let mut second = run.clone();
        let first = &mut self.runs[run_index];
        let char_offset = first_char as usize - first.characters_range.start as usize;
        first.range.byte_range.end = byte;
        first.range.char_range.end = first.range.char_range.start + char_offset;
        first.characters_range.end = first_char;
        first.shaped_clusters_range.end = cluster;
        first.glyphs_range.end = glyph;
        second.range.byte_range.start = byte;
        second.range.char_range.start = first.range.char_range.end;
        second.characters_range.start = first_char;
        second.shaped_clusters_range.start = cluster;
        second.glyphs_range.start = glyph;
        let advance = |clusters: &[ShapedCluster], range: &Range<u32>| -> f32 {
            clusters[range.start as usize..range.end as usize]
                .iter()
                .map(|c| c.advance)
                .sum()
        };
        first.advance = advance(&self.shaped_clusters, &first.shaped_clusters_range);
        second.advance = advance(&self.shaped_clusters, &second.shaped_clusters_range);
        self.runs.insert(run_index + 1, second);
        for split in &mut self.ligature_splits {
            if split.run as usize > run_index
                || (split.run as usize == run_index && split.clusters.start >= cluster)
            {
                split.run += 1;
            }
        }
    }

    /// RINCH (rinch #2381): the clusters of the last run pushed that span a soft wrap
    /// opportunity, with the character offsets the opportunities inside each split it into:
    /// `(cluster, [start, opportunity.., end])`. Empty (no allocation) in the common case.
    pub(crate) fn last_run_ligature_pieces(&self) -> Vec<(u32, Vec<u32>)> {
        let mut found = Vec::new();
        let Some(run) = self.runs.last() else {
            return found;
        };
        let range = run.shaped_clusters_range.clone();
        for i in 0..range.end - range.start {
            let chars = self.cluster_chars(range.start + i);
            if chars.end - chars.start < 2 {
                continue;
            }
            // An opportunity inside a grapheme (a cluster split by itemization) is not one a
            // line can end at: the pieces are atoms, which are graphemes.
            let is_inner = |c: &u32| {
                let ch = &self.characters[*c as usize];
                ch.is_grapheme_start() && ch.flags.is_soft_wrap_opportunity()
            };
            if !(chars.start + 1..chars.end).any(|c| is_inner(&c)) {
                continue;
            }
            let mut bounds: Vec<u32> = core::iter::once(chars.start)
                .chain((chars.start + 1..chars.end).filter(is_inner))
                .collect();
            bounds.push(chars.end);
            found.push((range.start + i, bounds));
        }
        found
    }

    /// RINCH (rinch #2381): split cluster `cluster` of the last run pushed at the character
    /// offsets `bounds` (`[start, opportunity.., end]`). `broken` holds each piece's glyphs, shaped
    /// on its own, in paint order. Splits must be applied from the run's end backwards.
    #[expect(clippy::cast_possible_truncation, reason = "Deferred")]
    pub(crate) fn split_ligature(&mut self, cluster: u32, bounds: &[u32], broken: &[Vec<Glyph>]) {
        debug_assert_eq!(
            bounds.len(),
            broken.len() + 1,
            "one shaped piece between each two bounds"
        );
        let run_index = self.runs.len() as u32 - 1;
        let original = self.shaped_clusters[cluster as usize];
        let piece_flags = |chars_start: u32, glyph_len: u8, inline: bool| {
            let first = &self.characters[chars_start as usize];
            ShapedClusterFlags::new(glyph_len)
                .with_grapheme_start(first.is_grapheme_start())
                .with_safe_to_break_before(false)
                .with_inline_glyph(inline)
                .with_first_char(
                    first.flags.is_soft_wrap_opportunity(),
                    first.whitespace(),
                    first.flags.is_soft_hyphen(),
                )
        };
        // Joined: the piece drawn first (the logically first, or last right to left) draws the
        // cluster's glyphs, and the cluster's advance is shared over the pieces by their
        // graphemes, as over the graphemes of an unsplit cluster, so that a caret between them
        // stands inside the ligature (Chrome 157 puts the one in Inter's `->` at its middle).
        // A glyph run moves past a piece without glyphs by its advance.
        let rtl = self.runs.last().unwrap().bidi_level.is_rtl();
        let drawn = if rtl { broken.len() - 1 } else { 0 };
        let graphemes: Vec<u32> = bounds
            .windows(2)
            .map(|w| {
                (w[0]..w[1])
                    .filter(|&c| c == w[0] || self.characters[c as usize].is_grapheme_start())
                    .count() as u32
            })
            .collect();
        let total: u32 = graphemes.iter().sum();
        // The cluster's glyphs, in the glyph array: an inline glyph's advance is its cluster's,
        // which is the drawn piece's share now, so it moves into the array with its own.
        let (glyph_offset, glyph_len) = if original.has_inline_glyph() {
            self.glyphs.push(Glyph {
                id: original.glyph_offset,
                x: 0.,
                y: 0.,
                advance: original.advance,
            });
            (self.glyphs.len() as u32 - 1, 1)
        } else {
            (original.glyph_offset, original.glyph_len())
        };
        let mut joined = Vec::with_capacity(broken.len());
        for (k, w) in bounds.windows(2).enumerate() {
            let start = w[0];
            let share = original.advance * graphemes[k] as f32 / total as f32;
            joined.push(if k == drawn {
                ShapedCluster {
                    chars_start: start,
                    style_index: self.characters[start as usize].style_index,
                    glyph_offset,
                    flags: piece_flags(start, glyph_len, false),
                    advance: share,
                }
            } else {
                ShapedCluster {
                    chars_start: start,
                    style_index: self.characters[start as usize].style_index,
                    // No glyphs: any index in bounds.
                    glyph_offset: 0,
                    flags: piece_flags(start, 0, false),
                    advance: share,
                }
            });
        }
        // Broken: each piece's own glyphs.
        let mut pieces = Vec::with_capacity(broken.len());
        for (w, glyphs) in bounds.windows(2).zip(broken) {
            let start = w[0];
            let advance: f32 = glyphs.iter().map(|g| g.advance).sum();
            let style_index = self.characters[start as usize].style_index;
            let piece = match glyphs.as_slice() {
                [g] if g.x == 0. && g.y == 0. => ShapedCluster {
                    chars_start: start,
                    style_index,
                    glyph_offset: g.id,
                    flags: piece_flags(start, 1, true),
                    advance,
                },
                _ => {
                    let glyph_offset = self.glyphs.len() as u32;
                    let glyph_len = glyphs.len().min(usize::from(u8::MAX));
                    self.glyphs.extend_from_slice(&glyphs[..glyph_len]);
                    ShapedCluster {
                        chars_start: start,
                        style_index,
                        glyph_offset,
                        flags: piece_flags(start, glyph_len as u8, false),
                        advance,
                    }
                }
            };
            pieces.push(piece);
        }
        let n = joined.len() as u32;
        self.shaped_clusters.splice(
            cluster as usize..cluster as usize + 1,
            joined.iter().copied(),
        );
        let run = self.runs.last_mut().unwrap();
        run.shaped_clusters_range.end += n - 1;
        run.glyphs_range.end = self.glyphs.len();
        // Splits later in the run were applied first: move them past the new pieces.
        let at = self
            .ligature_splits
            .partition_point(|s| s.clusters.start < cluster);
        for later in &mut self.ligature_splits[at..] {
            later.clusters.start += n - 1;
            later.clusters.end += n - 1;
        }
        let forms = self.ligature_forms.len() as u32;
        self.ligature_forms.extend(joined);
        self.ligature_forms.extend(pieces);
        self.ligature_splits.insert(
            at,
            LigatureSplit {
                run: run_index,
                clusters: cluster..cluster + n,
                forms,
                broken: false,
            },
        );
    }

    #[expect(clippy::cast_possible_truncation, reason = "Deferred")]
    pub(crate) fn push_run(
        &mut self,
        text: &str,
        range: TextRange,
        segment: &Segment,
        options: &ShapeOptions<'_>,
        metrics_size: f32,
        char_info: &[CharInfo],
        char_style_indices: &[u16],
        font: &FontInstance,
        glyph_buffer: &harfrust::GlyphBuffer,
        normalized_coords: &[harfrust::NormalizedCoord],
    ) {
        debug_assert_eq!(
            range.char_range.len(),
            text[range.byte_range.clone()].chars().count(),
            "The claimed character range and the text's covered byte range should agree"
        );

        let glyph_infos = glyph_buffer.glyph_infos();

        let normalized_coords_range = {
            let start = self.normalized_coords.len();
            self.normalized_coords.extend(
                normalized_coords
                    .iter()
                    .map(|c| NormalizedCoord::from_bits(c.to_bits())),
            );
            start..self.normalized_coords.len()
        };

        let font_index = self
            .fonts
            .iter()
            .position(|f| f == font)
            .unwrap_or_else(|| {
                let index = self.fonts.len();
                self.fonts.push(font.clone());
                index
            });

        let metrics = {
            let font = &self.fonts[font_index];
            let font_ref =
                skrifa::FontRef::from_index(font.font.data.as_ref(), font.font.index).unwrap();
            skrifa::metrics::Metrics::new(
                &font_ref,
                skrifa::prelude::Size::new(metrics_size),
                normalized_coords,
            )
        };
        let units_per_em = metrics.units_per_em as f32;
        let font_metrics = FontMetrics::from_skrifa_metrics(&metrics, metrics_size);

        // `HarfRust` returns glyphs in visual order, so we need to process them as such while
        // maintaining logical ordering of clusters.

        let glyph_positions = glyph_buffer.glyph_positions();
        let scale_factor = options.font_size / units_per_em;
        let shaped_clusters_start = self.shaped_clusters.len();

        // Push all characters.
        let characters_start = self.characters.len();
        for (((byte_offset, ch), info), style_index) in text[range.byte_range.clone()]
            .char_indices()
            .zip(&char_info[range.char_range.clone()])
            .zip(&char_style_indices[range.char_range.clone()])
        {
            self.characters.push(Character {
                text_byte_start: (range.byte_range.start + byte_offset) as u32,
                style_index: *style_index,
                flags: CharacterFlags::new(
                    ch,
                    info.is_word_boundary(),
                    info.is_soft_wrap_opportunity(),
                )
                .with_grapheme_start(info.is_grapheme_start()),
            });
        }
        // TODO: we force a grapheme break at the start of the run, as itemization could have split
        // a grapheme into two. Ideally, grapheme segmentation should be performed after
        // itemization, at which case this will always be true.
        self.characters[characters_start].set_grapheme_start(true);

        let glyphs_start = self.glyphs.len();
        if segment.bidi_level.is_ltr() {
            process_shaped_clusters(
                &mut self.shaped_clusters,
                &mut self.glyphs,
                scale_factor,
                glyph_infos.iter(),
                glyph_positions.iter(),
                &self.characters,
                characters_start,
            );
        } else {
            process_shaped_clusters(
                &mut self.shaped_clusters,
                &mut self.glyphs,
                scale_factor,
                glyph_infos.iter().rev(),
                glyph_positions.iter().rev(),
                &self.characters,
                characters_start,
            );
            // Reverse each cluster's glyphs, such that they are in paint order.
            //
            // TODO: could this become a single `reverse` over the range?
            for cluster in &self.shaped_clusters[shaped_clusters_start..] {
                if !cluster.has_inline_glyph() && cluster.glyph_len() > 1 {
                    let start = cluster.glyph_offset as usize;
                    self.glyphs[start..start + cluster.glyph_len() as usize].reverse();
                }
            }
        }

        debug_assert_eq!(
            self.shaped_clusters
                .get(shaped_clusters_start)
                .map(|c| c.chars_start as usize),
            Some(characters_start),
            "a run's clusters start at its first character, so that clusters tile the characters"
        );
        let shaped_clusters_range = shaped_clusters_start as u32..self.shaped_clusters.len() as u32;
        let run_advance = self.shaped_clusters[shaped_clusters_start..]
            .iter()
            .map(|cluster| cluster.advance)
            .sum();

        self.runs.push(ShapedRun {
            range,
            font_size: options.font_size,
            font_index,
            characters_range: characters_start as u32..self.characters.len() as u32,
            shaped_clusters_range,
            glyphs_range: glyphs_start..self.glyphs.len(),
            normalized_coords_range,
            bidi_level: segment.bidi_level,
            script: segment.script,
            advance: run_advance,
            font_metrics,
        });
    }
}

/// One shaped run, belonging to a [`ShapedText`].
#[derive(Clone, Debug, PartialEq)]
pub struct ShapedRun {
    /// The range of text this run corresponds to.
    pub range: TextRange,
    /// Font size.
    pub font_size: f32,
    /// This run's font, as an index into [`ShapedText::fonts`].
    //
    // Note: We carry the font index instead of having `ShapedRun` carry `Arc<FontInstance>`,
    // meaning `ShapedRun` could become `Copy` once we have access to `core::range::Range`.
    pub font_index: usize,
    /// This run's characters, as a range into [`ShapedText::characters`].
    pub characters_range: Range<u32>,
    /// This run's shaped clusters, as a range into [`ShapedText::shaped_clusters`].
    pub shaped_clusters_range: Range<u32>,
    /// This run's glyphs, as a range into [`ShapedText::glyphs`].
    pub glyphs_range: Range<usize>,
    /// The normalized variation coords of this run, as a range into [`ShapedText::normalized_coords`].
    pub normalized_coords_range: Range<usize>,
    /// The bidi level of the run.
    pub bidi_level: BidiLevel,
    /// RINCH (rinch #3157): the script the run was shaped with: its segment's
    /// ([`Segment::script`](crate::itemize::Segment::script)), resolved over the whole text, so a
    /// run of characters with no script of their own has the script before them.
    pub script: Script,
    /// Total advance of the run.
    pub advance: f32,
    /// The font metrics of this run.
    pub font_metrics: FontMetrics,
}

/// Processes shaped glyphs from `HarfRust` and converts them into `ShapedCluster` and `Glyph`.
///
/// # Parameters
///
/// ## Output Parameters (mutated by this function):
/// * `shaped_clusters` - Vector where new `ShapedCluster` entries will be pushed.
/// * `glyphs` - Vector where new `Glyph` entries will be pushed. Note: single-glyph clusters
///   with zero offsets are inlined directly into `ShapedCluster`.
///
/// ## Input Parameters:
/// * `scale_factor` - Scaling factor used to convert font units to the target size.
/// * `glyph_infos` - `HarfRust` glyph information in logical order (i.e., reversed for RTL runs).
/// * `glyph_positions` - `HarfRust` glyph positioning data in logical order (i.e., reversed for RTL
///   runs).
/// * `characters` must contain the shaped characters whose clusters we're now processing, starting at
///   index `characters_start`.
/// * `characters_start` - See `characters`.
fn process_shaped_clusters<'a>(
    shaped_clusters: &mut Vec<ShapedCluster>,
    glyphs: &mut Vec<Glyph>,
    scale_factor: f32,
    glyph_infos: impl Iterator<Item = &'a harfrust::GlyphInfo>,
    glyph_positions: impl Iterator<Item = &'a harfrust::GlyphPosition>,
    characters: &[Character],
    characters_start: usize,
) {
    struct Cluster {
        id: u32,
        characters_start: usize,
        glyphs_start: usize,
        glyphs: u32,
        inline_glyph: Option<Glyph>,
        advance: f32,
    }

    /// Flush `cluster` onto `shaped_clusters`. Its characters end where the next cluster's start
    /// (or at the end of the characters), so only their start is stored.
    #[expect(clippy::cast_possible_truncation, reason = "Deferred")]
    fn flush(
        cluster: &mut Cluster,
        characters: &[Character],
        shaped_clusters: &mut Vec<ShapedCluster>,
    ) {
        let first_character = &characters[cluster.characters_start];
        let is_newline = first_character.whitespace() == Whitespace::Newline;
        let (glyph_offset, glyph_len, inline_glyph, advance) = if is_newline {
            // Elide glyphs of newlines.
            (cluster.glyphs_start as u32, 0, false, 0.)
        } else if let Some(inline_glyph) = cluster.inline_glyph.take() {
            (inline_glyph.id, 1, true, cluster.advance)
        } else {
            (
                cluster.glyphs_start as u32,
                cluster.glyphs as u8,
                false,
                cluster.advance,
            )
        };

        shaped_clusters.push(ShapedCluster {
            chars_start: cluster.characters_start as u32,
            style_index: first_character.style_index,
            flags: ShapedClusterFlags::new(glyph_len)
                .with_grapheme_start(first_character.is_grapheme_start())
                // TODO: fill with actual shaping data (`parley` currently just ignores this)
                .with_safe_to_break_before(false)
                .with_inline_glyph(inline_glyph)
                .with_first_char(
                    first_character.flags.is_soft_wrap_opportunity(),
                    first_character.whitespace(),
                    first_character.flags.is_soft_hyphen(),
                ),
            glyph_offset,
            advance,
        });
    }

    let mut cluster = Cluster {
        id: 0,
        characters_start,
        glyphs_start: glyphs.len(),
        glyphs: 0,
        inline_glyph: None,
        advance: 0.,
    };

    for (glyph_info, glyph_pos) in glyph_infos.zip(glyph_positions) {
        if glyph_info.cluster != cluster.id {
            let char_end = characters_start + glyph_info.cluster as usize;
            flush(&mut cluster, characters, shaped_clusters);

            cluster = Cluster {
                id: glyph_info.cluster,
                characters_start: char_end,
                glyphs_start: glyphs.len(),
                glyphs: 0,
                inline_glyph: None,
                advance: 0.,
            };
        }

        let glyph = Glyph {
            id: glyph_info.glyph_id,
            x: (glyph_pos.x_offset as f32) * scale_factor,
            // Convert from font space (Y-up) to layout space (Y-down)
            y: -(glyph_pos.y_offset as f32) * scale_factor,
            advance: (glyph_pos.x_advance as f32) * scale_factor,
        };
        if cluster.glyphs == 0 && glyph.x == 0. && glyph.y == 0. {
            // Defer this potential zero-offset, single glyph cluster
            cluster.inline_glyph = Some(glyph);
        } else {
            if let Some(pending_glyph) = cluster.inline_glyph.take() {
                glyphs.push(pending_glyph);
            }
            glyphs.push(glyph);
        }
        cluster.advance += glyph.advance;
        cluster.glyphs += 1;
    }

    // Flush the final cluster.
    flush(&mut cluster, characters, shaped_clusters);
}

#[cfg(test)]
mod tests {
    use alloc::{sync::Arc, vec, vec::Vec};

    use fontique::Synthesis;
    use linebender_resource_handle::{Blob, FontData};

    use crate::{
        Analysis, AnalysisOptions, Analyzer, FontInstance, FontInstanceRef, FontSelector,
        ShapeOptions, Shaper,
        itemize::{Item, Segment},
        shape::CharCluster,
    };

    use super::ShapedText;

    const ROBOTO: &[u8] =
        include_bytes!("../../../parley_dev/assets/fonts/roboto_fonts/Roboto-Regular.ttf");
    const NOTO_KUFI_ARABIC: &[u8] =
        include_bytes!("../../../parley_dev/assets/fonts/noto_fonts/NotoKufiArabic-Regular.otf");
    const NOTO_COLOR_EMOJI: &[u8] = include_bytes!(
        "../../../parley_dev/assets/fonts/noto_color_emoji/NotoColorEmoji-Subset.ttf"
    );

    /// A [`FontSelector`] shaping everything with a single font.
    struct SingleFont(FontInstance);

    impl FontSelector for SingleFont {
        fn select_font(
            &mut self,
            _item: &Segment,
            _options: &ShapeOptions<'_>,
            _cluster: &mut CharCluster,
        ) -> Option<FontInstanceRef<'_>> {
            Some(self.0.as_ref())
        }
    }

    /// A [`FontSelector`] shaping clusters starting with a particular character with one font, and
    /// all other clusters with another, to split the text into runs at that character.
    struct FontForChar {
        ch: char,
        font: FontInstance,
        other_font: FontInstance,
    }

    impl FontSelector for FontForChar {
        fn select_font(
            &mut self,
            _segment: &Segment,
            _options: &ShapeOptions<'_>,
            cluster: &mut CharCluster,
        ) -> Option<FontInstanceRef<'_>> {
            if cluster.chars()[0].ch == self.ch {
                Some(self.font.as_ref())
            } else {
                Some(self.other_font.as_ref())
            }
        }
    }

    fn analyze(text: &str) -> Analysis {
        let mut analysis = Analysis::new();
        Analyzer::new().analyze(
            text,
            &AnalysisOptions {
                line_break: &[],
                line_break_override: None,
                ..AnalysisOptions::default()
            },
            &mut analysis,
        );
        analysis
    }

    fn font_instance(font_data: &'static [u8]) -> FontInstance {
        FontInstance {
            font: FontData::new(Blob::new(Arc::new(font_data)), 0),
            synthesis: Synthesis::default(),
        }
    }

    fn shape_with_font(text: &str, font_data: &'static [u8]) -> ShapedText {
        shape_with_font_selector(text, SingleFont(font_instance(font_data)))
    }

    fn shape_with_font_selector(text: &str, select_font: impl FontSelector) -> ShapedText {
        let analysis = analyze(text);
        let mut shaper = Shaper::default();
        let mut shaped = ShapedText::new();

        let char_style_indices = vec![0; text.chars().count()];
        let items = [Item {
            char_end: text.chars().count().try_into().unwrap(),
            options: ShapeOptions {
                font_size: 32.0,
                language: None,
                features: &[],
                variations: &[],
            },
        }];
        shaper.shape_text(
            text,
            &analysis,
            &char_style_indices,
            items,
            select_font,
            &mut shaped,
        );
        shaped
    }

    /// A run can shape into no glyphs at all: `HarfRust` normally shapes `default-ignorable`
    /// characters (like a soft-hyphen) into a space glyph with zero advance, but if the space glyph
    /// is not available, it just deletes the character.
    ///
    /// This checks whether we handle that.
    #[test]
    fn run_without_glyphs_is_kept() {
        // The soft hyphen is `default-ignorable`, and is a grapheme of its own, so font selection
        // gives it a run of its own.
        let shaped = shape_with_font_selector(
            "a\u{00AD}b",
            FontForChar {
                ch: '\u{00AD}',
                // Our Noto Color Emoji subset has no space character.
                font: font_instance(NOTO_COLOR_EMOJI),
                other_font: font_instance(ROBOTO),
            },
        );

        assert_eq!(
            shaped.characters().iter().count(),
            3,
            "the characters of a run without glyphs are shaped"
        );
        let [a, soft_hyphen, b] = shaped.runs() else {
            panic!("expected three runs, got {}", shaped.runs().len());
        };
        assert_eq!(a.characters_range, 0..1);
        assert_eq!(soft_hyphen.characters_range, 1..2);
        assert_eq!(b.characters_range, 2..3);

        assert!(soft_hyphen.glyphs_range.is_empty());
        assert_eq!(soft_hyphen.advance, 0.);

        // The soft-hyphen's run should have a single cluster, and it must be without glyphs.
        let clusters = shaped.run_slice(1).shaped_clusters();
        assert_eq!(clusters.len(), 1);
        assert_eq!(clusters[0].glyph_len(), 0);
        assert_eq!(
            shaped.cluster_chars(shaped.runs()[1].shaped_clusters_range.start),
            1..2
        );
    }

    #[test]
    fn single_cluster_run_advance_matches_its_cluster() {
        let shaped = shape_with_font("A", ROBOTO);
        let run = &shaped.runs()[0];
        let cluster = &shaped.shaped_clusters()[run.shaped_clusters_range.start as usize];

        assert!(cluster.advance > 0.0);
        assert_eq!(run.advance, cluster.advance);
    }

    /// [U+0600 U+0623 U+064F] is a single grapheme in text-wide segmentation, but U+0600 has
    /// bidi class AN while the following characters resolve to a different bidi level, so
    /// itemization splits the grapheme into the items [U+0600] [U+0623 U+064F]. The item
    /// boundary forces a grapheme start on U+0623.
    #[test]
    fn one_grapheme_split_across_items() {
        let shaped = shape_with_font("\u{0600}\u{0623}\u{064F}", NOTO_KUFI_ARABIC);

        let grapheme_starts: Vec<bool> = shaped
            .characters
            .iter()
            .map(|c| c.is_grapheme_start())
            .collect();
        assert_eq!(grapheme_starts, [true, true, false]);

        let clusters: Vec<(u32, u32, bool)> = (0..u32::try_from(shaped.shaped_clusters.len())
            .unwrap())
            .map(|i| {
                let chars = shaped.cluster_chars(i);
                (
                    chars.start,
                    chars.end,
                    shaped.shaped_clusters[i as usize].is_grapheme_start(),
                )
            })
            .collect();
        assert_eq!(clusters, [(0, 1, true), (1, 3, true)]);
    }

    /// "ffi" is three graphemes but shapes into one cluster.
    #[test]
    fn three_graphemes_one_cluster() {
        let shaped = shape_with_font("ffi", ROBOTO);

        let grapheme_starts: Vec<bool> = shaped
            .characters
            .iter()
            .map(|c| c.is_grapheme_start())
            .collect();
        assert_eq!(grapheme_starts, [true, true, true]);

        let clusters: Vec<(u32, u32, bool)> = (0..u32::try_from(shaped.shaped_clusters.len())
            .unwrap())
            .map(|i| {
                let chars = shaped.cluster_chars(i);
                (
                    chars.start,
                    chars.end,
                    shaped.shaped_clusters[i as usize].is_grapheme_start(),
                )
            })
            .collect();
        assert_eq!(clusters, [(0, 3, true)]);
    }

    #[test]
    fn newlines_removed() {
        for newline in ["\n", "\r", "\u{2028}", "\u{2029}"] {
            let shaped = shape_with_font(&alloc::format!("a{newline}b"), ROBOTO);

            let index = shaped
                .shaped_clusters
                .iter()
                .position(|cluster| cluster.chars_start() == 1)
                .unwrap();
            let newline_cluster = &shaped.shaped_clusters[index];
            assert_eq!(newline_cluster.glyph_len(), 0, "newline glyphs are removed");
            assert_eq!(newline_cluster.advance, 0., "newline advance is set to 0");
        }
    }

    /// An itemization boundary forces a cluster break in shaping, and must force a grapheme start.
    #[test]
    fn item_boundaries_force_grapheme_start() {
        // Two regional indicators forming a single flag grapheme...
        let text = "\u{1F1E6}\u{1F1E7}";
        let char_style_indices = vec![0; text.chars().count()];
        let analysis = analyze(text);
        assert_eq!(
            analysis
                .char_info()
                .iter()
                .map(|info| info.is_grapheme_start())
                .collect::<Vec<_>>(),
            [true, false]
        );

        let font = font_instance(ROBOTO);
        let mut shaper = Shaper::default();
        let mut shaped = ShapedText::new();

        // ...split over two items.
        let items = [
            Item {
                char_end: 1,
                options: ShapeOptions {
                    font_size: 32.0,
                    language: None,
                    features: &[],
                    variations: &[],
                },
            },
            Item {
                char_end: text.chars().count().try_into().unwrap(),
                options: ShapeOptions {
                    font_size: 32.0,
                    language: None,
                    features: &[],
                    variations: &[],
                },
            },
        ];
        shaper.shape_text(
            text,
            &analysis,
            &char_style_indices,
            items,
            SingleFont(font),
            &mut shaped,
        );

        let grapheme_starts: Vec<bool> = shaped
            .characters
            .iter()
            .map(|c| c.is_grapheme_start())
            .collect();
        assert_eq!(grapheme_starts, [true, true]);

        // But note that, had we had three regional indicator symbols, like `[R0 R1 R2]` itemized as
        // `[R0] [R1 R2]`, the last pair should form a single grapheme. We don't do that currently.
    }
}
