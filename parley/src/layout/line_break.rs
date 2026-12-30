// Copyright 2021 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! Greedy line breaking.

use alloc::vec::Vec;

#[cfg(feature = "libm")]
#[allow(unused_imports)]
use core_maths::CoreFloat;
use parlance::BidiLevel;

use crate::inline_edges::{EdgeElements, reorder_with_edges, split_break};
use crate::layout::Style;
use crate::layout::data::{AlignedSubtreeOffset, run_box_metrics};
use crate::layout::spacing::{EffectiveSpacing, Justification, is_word_separator};
use crate::layout::style_metrics::{
    BoxMetrics, InlineBoxPlacement, StyleMetrics, inline_box_placement,
};
use crate::layout::whitespace::{atom_hanging_advance, whitespace_hangs};
use crate::layout::{
    BreakReason, Layout, LayoutData, LayoutItem, LayoutItemKind, LineData, LineItemData,
    LineMetrics, Run,
};
use crate::style::Brush;
use crate::{
    BaselineShift, Hyphens, InlineBox, InlineBoxKind, OverflowWrap, TextWrapMode, VerticalAlign,
    WhiteSpaceCollapse,
};

use core::ops::Range;
use parley_engine::Atom;
use parley_engine::shape::{Character, Whitespace};
use smallvec::SmallVec;

#[derive(Default)]
struct LineLayout {
    lines: Vec<LineData>,
    line_items: Vec<LineItemData>,
    aligned_subtree_offsets: Vec<AlignedSubtreeOffset>,
}

impl LineLayout {
    fn swap<B: Brush>(&mut self, layout: &mut LayoutData<B>) {
        core::mem::swap(&mut self.lines, &mut layout.lines);
        core::mem::swap(&mut self.line_items, &mut layout.line_items);
        core::mem::swap(
            &mut self.aligned_subtree_offsets,
            &mut layout.aligned_subtree_offsets,
        );
    }

    /// Drops the lines from `len` onwards, along with their aligned subtree offsets.
    fn truncate(&mut self, len: usize) {
        self.lines.truncate(len);
        let offsets = self
            .lines
            .last()
            .map_or(0, |line| line.aligned_subtree_offsets.end as usize);
        self.aligned_subtree_offsets.truncate(offsets);
    }
}

#[derive(Clone, Default)]
struct LineState {
    x: f32,
    items: Range<usize>,
    /// The line's shaped clusters, as a range into [`parley_engine::ShapedText::shaped_clusters`].
    /// The bounds are atom-aligned.
    clusters: Range<u32>,
    box_metrics: LineBoxMetrics,
    /// This is set to true if we encounter something on the line (either a glyph or an inline box)
    /// that is taller than the `line_max_height`. When in this state `break_next` should yield control
    /// flow to the caller to handle the constraint violation.
    ///
    /// This never happens when calling `break_all_lines` as it never sets `line_max_height`, and it defaults to `f32::MAX`.
    max_height_exceeded: bool,

    /// We lag the text-wrap-mode by one cluster due to line-breaking boundaries only
    /// being triggered on the cluster after the linebreak.
    text_wrap_mode: TextWrapMode,

    /// The number of word separators appended to the line so far.
    ///
    /// These are the line's justification opportunities, before subtracting those that end up in
    /// the line's hanging whitespace.
    num_word_separators: u32,

    /// RINCH (rinch #2614): the advance of the hyphen the line would draw if it ended here, when
    /// the last thing appended to it is a soft hyphen that can draw one, or (rinch #2654) such a
    /// soft hyphen and then white space of its style that hangs.
    soft_hyphen: Option<f32>,

    /// RINCH (rinch #2654): the advance of the hanging white space appended after
    /// [`Self::soft_hyphen`], which the line does not have to fit.
    soft_hyphen_hang: f32,

    /// RINCH (rinch #2654): the style of [`Self::soft_hyphen`]'s soft hyphen.
    soft_hyphen_style: u16,

    /// RINCH (rinch #2381): when the line, ended here, would end inside a ligature (a cluster
    /// split at a soft wrap opportunity, [`parley_engine::LigatureSplit`]): how much wider the
    /// line is with the ligature's pieces drawn on their own (negative when narrower).
    ligature_end: Option<f32>,

    /// RINCH (rinch #2944): whether a text atom has been appended to the line, of any advance. A
    /// line whose advance is still 0 but that holds one (a zero width space, a `<wbr>`, a soft
    /// hyphen) has content to end at a soft wrap opportunity: Chrome 158 lays `<wbr>aaaa` out in
    /// a 1px box as an empty line, then `aaaa`.
    holds_atoms: bool,

    /// RINCH (rinch #2944): whether content that does not fit has been appended to the line, and
    /// if so which way Chrome would end the line ([`Overflow`]).
    overflow: Overflow,

    /// RINCH (rinch #2944): whether the line ends at the opportunity after the inline box that
    /// overflowed it at its start, before anything but a `<wbr>` that stays on it
    /// ([`Overflow::wbr_stays`]). Chrome 158 keeps such `<wbr>`s on the box's line, but nothing
    /// else, not even white space that would hang: `x <inline-block 300px>  \n` under
    /// `white-space: pre-wrap` gives the spaces and the newline a line of their own.
    ends_after_box: bool,
}

/// RINCH (rinch #2944): whether a line already overflows, and if it does, which `<wbr>`s after
/// the first soft wrap opportunity past the overflow stay on the line when it ends there
/// ([`crate::TextStyle::wbr`]).
///
/// Blink notices that a line overflows only when it adds text that wraps to it, or when text that
/// wraps does not fit. Text that does not wrap and overflows is noticed at the next text
/// after it: if `<wbr>`s come first, the line ends at the first opportunity among them, and only
/// the `<wbr>`s that wrap stay on it (`RewindOverflow`); the line after starts with the first that
/// does not, and holding nothing else that fits, ends after them (`HandleOverflow`). Noticed
/// before the `<wbr>`s, the line ends at the first opportunity and every `<wbr>` after it stays on
/// it (the `kTrailing` state). Chrome 158, each box 1px wide: `aaaa<wbr><wbr>bbbb` is `aaaa` / an
/// empty line / `bbbb` under `white-space: nowrap`, two lines under `normal` (the overflow is
/// noticed in `aaaa`) and two lines in a `normal` box whose `aaaa` alone is `nowrap` (the second
/// `<wbr>` wraps).
///
/// Blink's items are per DOM text node, which a layout does not know: text that does not wrap,
/// split over two elements, has its overflow noticed at the second (`aa<span>aa</span><wbr><wbr>`
/// under `nowrap` is two lines in Chrome 158), where here it is one text.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Overflow {
    /// Everything on the line fits.
    #[default]
    None,
    /// Text that does not wrap, or an inline box, overflowed, and nothing since has made Blink
    /// notice: only white space that hangs, more text that does not wrap, inline boxes and
    /// `<wbr>`s were appended.
    Unnoticed,
    /// The overflow is noticed: text that wraps overflowed, or text that wraps (other than white
    /// space that hangs) was appended after the overflow.
    Noticed,
}

impl Overflow {
    /// The line's overflow after text that `wraps` is appended past the line's end. White space
    /// that hangs is not appended here, and white space that does not (`break-spaces`) is text to
    /// Blink. An inline box is text that does not wrap here: Chrome 158 lays
    /// `<span style="white-space: normal"><inline-block 20px></span><wbr><wbr>bbbb` out in 1px as
    /// two lines, the `<wbr>`s on the first, and as three when either `<wbr>` is `nowrap`.
    fn after_overflowing(self, wraps: bool) -> Self {
        match self {
            Self::None if wraps => Self::Noticed,
            Self::None => Self::Unnoticed,
            Self::Unnoticed if wraps => Self::Noticed,
            unchanged => unchanged,
        }
    }

    /// Whether a `<wbr>` whose own mode is `own` stays on the line, ending at an opportunity
    /// before it, rather than starting the next line: the opportunity before it is then no place
    /// to end the line.
    fn wbr_stays(self, own: TextWrapMode) -> bool {
        match self {
            Self::None => false,
            Self::Unnoticed => own == TextWrapMode::Wrap,
            Self::Noticed => true,
        }
    }
}

impl LineState {
    /// Reset the per-line running state in preparation for building a new line.
    fn reset(&mut self) {
        self.x = 0.0;
        self.box_metrics.reset();
        self.num_word_separators = 0;
        self.soft_hyphen = None;
        self.soft_hyphen_hang = 0.0;
        self.ligature_end = None;
        self.holds_atoms = false;
        self.overflow = Overflow::None;
        self.ends_after_box = false;
    }

    /// RINCH (rinch #2614): whether the line, ended here, fits `max_advance` with the hyphen it
    /// would draw; the white space that hangs after the soft hyphen is not fitted (rinch #2654:
    /// Chrome 157 keeps `123 Extra&shy; ordinary`'s `123 Extra- ` on one line in 76px, 75.3px
    /// less its space, and moves `Extra` down in 75px).
    ///
    /// RINCH (rinch #3249): each comparison is recorded in `fit`.
    fn fits_soft_hyphen(&self, max_advance: f32, indent: f32, fit: &mut FitRange) -> bool {
        self.soft_hyphen
            .is_none_or(|h| fit.le(self.x - self.soft_hyphen_hang + h, max_advance, indent))
            // RINCH (rinch #2381): and with a ligature it ends inside drawn as two pieces.
            && self
                .ligature_end
                .is_none_or(|d| fit.le(self.x + d, max_advance, indent))
    }
}

/// RINCH (rinch #2654): whether white space `whitespace` of `style` after a soft hyphen of the
/// same style keeps the soft hyphen at the line's end: a space or tab that hangs. Chrome 157 draws
/// the hyphen of `Extra&shy; ordinary` broken after the space (`Extra- ` / `ordinary`), and of
/// `Extra&shy;\tordinary` under `pre-wrap`; not of `Extra&shy;<b> </b>ordinary`, whose space is
/// another element's.
fn hangs_after_soft_hyphen<B: Brush>(whitespace: Whitespace, style: &Style<B>) -> bool {
    whitespace != Whitespace::Newline && whitespace_hangs(whitespace, style)
}

/// The metrics of a line box.
///
/// Note a line box is distinct from an *inline* box. A line box is a single line within the layout,
/// and can hold multiple text runs and inline boxes.
///
/// Following CSS 2.2 § 10.8 (line height calculations in "Visual formatting model details"), line
/// boxes are sized to fit the line's inline content. Span boxes and inline boxes with a
/// parent-relative `vertical-align` are first aligned to each other relative to the baseline of
/// their parent span; the boxes aligned to each other in this way form an
/// [independent aligned subtree], rooted at the root span box or at a box with
/// `vertical-align: top | bottom`. Each subtree's extents are tracked relative to its own
/// baseline: the root aligned subtree's in [`Self::root`], those rooted at a `top`/`bottom` span
/// in [`SubtreeHistory`]. The subtrees are only positioned against each other once the line is
/// complete (see `BreakLines::finish_line`).
/// See <https://www.w3.org/TR/CSS22/visudet.html#line-height>.
///
/// [independent aligned subtree]: crate::layout::style_metrics#aligned-subtrees
#[derive(Clone, Copy, Debug)]
struct LineBoxMetrics {
    /// Extents of the root aligned subtree.
    root: SubtreeExtents,
    /// Height of the tallest aligned subtree rooted at a `top`/`bottom` span (see
    /// [`SubtreeHistory`]).
    non_root_height: f32,
    /// Height of the tallest `vertical-align: top` inline box, which is positioned against the
    /// line box rather than a baseline.
    line_relative_top_height: f32,
    /// Height of the tallest `vertical-align: bottom` inline box.
    line_relative_bottom_height: f32,
    /// Whether the line has any text or in-flow inline box. A line with neither is treated as
    /// having zero height (an "invisible" line box).
    ///
    /// rinch-patch: an in-flow box is content whatever its size. CSS 2.2 § 9.4.2 counts "other
    /// in-flow content (such as images, inline blocks or inline tables)" with no size condition,
    /// and Chrome gives a line holding only a 0x0 image or inline-block the strut's height
    /// (Blink's `InlineItem::ComputeBoxProperties` leaves an atomic inline non-empty). Upstream
    /// treats a zero-size in-flow box as empty. A caller that wants a box which is not content
    /// pushes it out of flow.
    has_content: bool,
    /// The layout item and style of the last text atom added, whose boxes are already on the line.
    last_text: (usize, u16),
}

/// Extents of one [independent aligned subtree] on the current line, measured from the subtree's
/// own baseline.
///
/// [independent aligned subtree]: crate::layout::style_metrics#aligned-subtrees
#[derive(Clone, Copy, Debug, PartialEq)]
struct SubtreeExtents {
    /// Style index of the subtree root: `0` for the root span box, otherwise a style with
    /// `vertical-align: top | bottom`.
    root: u16,
    /// The line-height expanded extents.
    ///
    /// The extents are in block flow direction; i.e., for horizontal text, these are vertical, and
    /// for vertical text, these are horizontal.
    line_box: Extents,
    /// The content extents.
    ///
    /// This covers, roughly, the glyphs and inline boxes. This does not take into account
    /// typographic leading, but only the typographic ascent and descent. In case of negative
    /// leading, this can be larger than [`Self::line_box`].
    ///
    /// Like [`Self::line_box`], these are in block flow direction.
    content_box: Extents,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Extents {
    /// The space over the baseline.
    over: f32,
    /// The space under the baseline.
    under: f32,
}

impl Default for Extents {
    fn default() -> Self {
        // Content with small line heights and/or with inline boxes sitting entirely above or
        // below the baseline can cause the baseline to fall outside the line box; i.e., extents
        // can be negative. Hence, we initialize the space over and under the baseline to negative
        // infinity. Lines with no contributing content resolve to zero via [`Self::or_zero`],
        // keeping the sentinel internal.
        Self {
            over: f32::NEG_INFINITY,
            under: f32::NEG_INFINITY,
        }
    }
}

impl Extents {
    /// Resolve unset (default) extents to zero.
    fn or_zero(self) -> Self {
        if self.over == f32::NEG_INFINITY && self.under == f32::NEG_INFINITY {
            Self {
                over: 0.,
                under: 0.,
            }
        } else {
            self
        }
    }

    /// Grow to include a box extending `over` above and `under` below a baseline that is itself
    /// `baseline_offset` above the extents' baseline.
    #[inline(always)]
    fn add(&mut self, baseline_offset: f32, over: f32, under: f32) {
        self.over = self.over.max(baseline_offset + over);
        self.under = self.under.max(under - baseline_offset);
    }

    fn height(self) -> f32 {
        let this = self.or_zero();
        this.over + this.under
    }
}

impl SubtreeExtents {
    fn new(root: u16) -> Self {
        Self {
            root,
            line_box: Extents::default(),
            content_box: Extents::default(),
        }
    }

    /// Grow to include a box whose baseline is `baseline_offset` above the subtree's baseline.
    #[inline(always)]
    fn add(&mut self, baseline_offset: f32, metrics: BoxMetrics) {
        self.line_box
            .add(baseline_offset, metrics.over, metrics.under);
        self.content_box
            .add(baseline_offset, metrics.ascent, metrics.descent);
    }
}

/// The extents of every [independent aligned subtree] on the current line other than the root
/// one (which is in [`LineBoxMetrics::root`]), i.e. those rooted at a span with
/// `vertical-align: top | bottom`. Empty for lines without such spans.
///
/// Reverting to a saved line-breaking opportunity has to restore these extents to what they were
/// at that opportunity. So that saving an opportunity doesn't have to copy them, this is a
/// history: [saving](Self::save) freezes the entries pushed so far, and growing a subtree whose
/// entry is frozen pushes its new extents instead of overwriting the old ones. Hence:
///
/// - the current extents of a subtree are the *last* entry with its root, and
/// - [restoring](Self::restore) a save drops every entry pushed since, leaving the frozen
///   entries as they were at that save.
///
/// [independent aligned subtree]: crate::layout::style_metrics#aligned-subtrees
#[derive(Clone, Default)]
struct SubtreeHistory {
    entries: Vec<SubtreeExtents>,
    /// The first `frozen_count` entries may be needed by a save, so are never modified.
    frozen_count: usize,
}

impl SubtreeHistory {
    /// The current extents of every subtree with content on the line, in no particular order.
    fn current(&self) -> SmallVec<[SubtreeExtents; 4]> {
        let mut current = SmallVec::<[SubtreeExtents; 4]>::new();
        for entry in self.entries.iter().rev() {
            if current.iter().rev().all(|s| s.root != entry.root) {
                current.push(*entry);
            }
        }
        current
    }

    /// Grow the subtree rooted at `root` to include a box whose baseline is `baseline_offset`
    /// above the subtree's baseline. Returns the subtree's new extents.
    fn grow(&mut self, root: u16, baseline_offset: f32, metrics: BoxMetrics) -> SubtreeExtents {
        let index = self.entries.iter().rposition(|s| s.root == root);
        let old = index.map(|i| self.entries[i]);
        let mut new = old.unwrap_or(SubtreeExtents::new(root));
        new.add(baseline_offset, metrics);
        if old != Some(new) {
            match index {
                Some(i) if i >= self.frozen_count => self.entries[i] = new,
                _ => self.entries.push(new),
            }
        }
        new
    }

    /// Save the current extents of every subtree, returning the length of the history to pass
    /// to [`Self::restore`].
    fn save(&mut self) -> usize {
        self.frozen_count = self.entries.len();
        self.frozen_count
    }

    /// Restore the extents of every subtree to what they were at the save that returned `len`.
    /// Earlier saves can still be restored afterwards; later ones can't.
    fn restore(&mut self, len: usize) {
        self.entries.truncate(len);
        self.frozen_count = len;
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.frozen_count = 0;
    }
}

impl Default for LineBoxMetrics {
    /// An empty line containing only the root aligned subtree, without a strut.
    fn default() -> Self {
        Self {
            root: SubtreeExtents::new(0),
            non_root_height: 0.,
            line_relative_top_height: 0.,
            line_relative_bottom_height: 0.,
            has_content: false,
            last_text: (usize::MAX, 0),
        }
    }
}

impl LineBoxMetrics {
    /// Reset to an empty line.
    fn reset(&mut self) {
        *self = Self::default();
    }

    /// Add a box whose baseline is `baseline_offset` above the baseline of the aligned subtree
    /// rooted at `aligned_subtree_root`.
    #[inline]
    fn add_box(
        &mut self,
        aligned_subtree_root: u16,
        baseline_offset: f32,
        metrics: BoxMetrics,
        subtrees: &mut SubtreeHistory,
    ) {
        if aligned_subtree_root == 0 {
            self.root.add(baseline_offset, metrics);
        } else {
            let subtree = subtrees.grow(aligned_subtree_root, baseline_offset, metrics);
            self.non_root_height = self.non_root_height.max(subtree.line_box.height());
        }
    }

    /// The line height seen so far.
    #[inline]
    fn line_height(&self) -> f32 {
        self.root
            .line_box
            .height()
            .max(self.non_root_height)
            .max(self.line_relative_top_height)
            .max(self.line_relative_bottom_height)
    }

    /// Add the span box generated by `style_index`, and those of any of its ancestors that are
    /// not yet on the line.
    fn add_style(
        &mut self,
        style_index: u16,
        style_metrics: &[StyleMetrics],
        contributed: &mut Vec<u16>,
        subtrees: &mut SubtreeHistory,
    ) {
        let mut index = style_index;
        while !contributed.contains(&index) {
            contributed.push(index);
            let Some(metrics) = style_metrics.get(usize::from(index)) else {
                return;
            };
            let span_box = BoxMetrics {
                ascent: metrics.ascent,
                descent: metrics.descent,
                over: metrics.over,
                under: metrics.under,
            };
            self.add_box(
                metrics.aligned_subtree_root,
                metrics.baseline_offset,
                span_box,
                subtrees,
            );
            if index == 0 {
                return;
            }
            index = metrics.parent;
        }
    }

    /// Add the glyphs of a text atom of `style_index` in layout item `item_idx` and text run
    /// `run_idx`. The atom's characters are `characters`, the first of which has style
    /// `style_index`.
    ///
    /// This adds the span boxes of the atom's styles together with its ancestors. When the first
    /// style's line height is [`LineHeight::MetricsRelative`] (which corresponds to CSS
    /// `line-height: normal`), it also adds the run's box, which matters when the run was shaped
    /// with a fallback font whose metrics differ from the style's first available font, the font
    /// the span box is built from. See [`run_box_metrics`]
    ///
    /// [`LineHeight::MetricsRelative`]: crate::LineHeight::MetricsRelative
    #[inline]
    fn add_text<B: Brush>(
        &mut self,
        item_idx: usize,
        run_idx: usize,
        style_index: u16,
        characters: &[Character],
        data: &LayoutData<B>,
        contributed: &mut Vec<u16>,
        subtrees: &mut SubtreeHistory,
    ) {
        self.has_content = true;
        // Consecutive atoms almost always come from the same run and style, whose boxes are then
        // already on the line, so we can exit early. In case the run has atoms with mixed styles,
        // new boxes may still be added.
        if self.last_text == (item_idx, style_index) && !data.runs[run_idx].has_mixed_style_atoms {
            return;
        }
        self.add_text_boxes(
            item_idx,
            run_idx,
            style_index,
            characters,
            data,
            contributed,
            subtrees,
        );
    }

    /// The part of [`Self::add_text`] for atoms whose boxes may not be on the line yet.
    ///
    /// Note we mark this `inline(never)`, to keep the common case fast.
    #[inline(never)]
    fn add_text_boxes<B: Brush>(
        &mut self,
        item_idx: usize,
        run_idx: usize,
        style_index: u16,
        characters: &[Character],
        data: &LayoutData<B>,
        contributed: &mut Vec<u16>,
        subtrees: &mut SubtreeHistory,
    ) {
        self.last_text = (item_idx, style_index);
        if contributed.last() != Some(&style_index) {
            self.add_style(style_index, &data.style_metrics, contributed, subtrees);
        }
        if data.runs[run_idx].has_mixed_style_atoms {
            // Add the spans of all the atom's other styles.
            for character in characters.iter().skip(1) {
                if character.style_index != style_index {
                    self.add_style(
                        character.style_index,
                        &data.style_metrics,
                        contributed,
                        subtrees,
                    );
                }
            }
        }
        let style = usize::from(style_index);
        let shaped_run = &data.shaped_text.runs()[run_idx];
        let Some(run_box) = data.runs[run_idx]
            .run_box
            .or_else(|| run_box_metrics(&data.styles[style], shaped_run, data.quantize))
        else {
            return;
        };
        let (baseline_offset, aligned_subtree_root) = data
            .style_metrics
            .get(style)
            .map_or((0., 0), |m| (m.baseline_offset, m.aligned_subtree_root));
        self.add_box(aligned_subtree_root, baseline_offset, run_box, subtrees);
    }

    /// Add an inline box extending `ascent` above and `descent` below a baseline that is
    /// `baseline_offset` above the baseline of the aligned subtree rooted at
    /// `aligned_subtree_root`.
    ///
    /// `in_flow` is whether the box is one of the layout's in-flow boxes, which is content
    /// whatever its size (see `has_content`). A box a caller places through
    /// [`BreakerState::append_inline_box_to_line`] (a `CustomOutOfFlow` box, such as a float)
    /// is content only when it has extents.
    fn add_inline_box(
        &mut self,
        aligned_subtree_root: u16,
        baseline_offset: f32,
        ascent: f32,
        descent: f32,
        in_flow: bool,
        subtrees: &mut SubtreeHistory,
    ) {
        // Inline box extents are exact box sizes supplied by the caller, not font metrics;
        // rounding them would change the space the box reserves relative to its height.
        // Negative margins can make the reserved space negative; the box is still content.
        // Out-of-flow boxes have infinitely negative extents and are not.
        if (in_flow || ascent != 0. || descent != 0.) && ascent.is_finite() && descent.is_finite() {
            self.has_content = true;
        }
        let inline_box = BoxMetrics {
            ascent,
            descent,
            over: ascent,
            under: descent,
        };
        self.add_box(aligned_subtree_root, baseline_offset, inline_box, subtrees);
    }

    /// Add an inline box with `vertical-align: top | bottom`, which only constrains the line
    /// box's height.
    fn add_line_relative_inline_box(&mut self, align: VerticalAlign, height: f32, quantize: bool) {
        let height = if quantize { height.round() } else { height };
        // In flow, so content whatever its height (see `has_content`).
        self.has_content = true;
        let slot = match align.shift {
            BaselineShift::Bottom => &mut self.line_relative_bottom_height,
            _ => &mut self.line_relative_top_height,
        };
        *slot = slot.max(height);
    }
}

#[derive(Clone)]
struct PrevBoundaryState {
    item_idx: usize,
    run_idx: usize,
    cluster_idx: u32,
    state: LineState,
    /// Length of [`BreakerState::contributed`] at this opportunity.
    contributed_len: usize,
    /// Length of [`BreakerState::subtrees`] at this opportunity, as [saved](SubtreeHistory::save).
    subtrees_len: usize,
}

/// Reason that the line breaker has yielded control flow
#[derive(Clone, Debug)]
pub enum YieldData {
    /// Control flow was yielded because a line break occurred.
    /// The `reason` field of the [`LineBreakData`] contains a specific reason about what caused a
    /// line break at this location.
    LineBreak(LineBreakData),
    /// Control flow was yielded because content on the line caused the line to exceed the max height
    ///
    /// The caller is responsible for finding a new location for the line with a greater available height
    /// adjusting the line geometry to the new position and resuming iteration.
    ///
    /// Note: that by default no max height is set (and one is not required for laying out text into
    /// rectangular regions), so you will only encounter this if you explicitly set a max height
    /// using [`BreakerState::set_line_max_height`].
    MaxHeightExceeded(MaxHeightBreakData),
    /// Control flow was yielded because an inline box with kind [`InlineBoxKind::CustomOutOfFlow`]
    /// was encountered.
    ///
    /// Parley does not position these boxes itself. The caller is responsible for
    /// placing the box (e.g. via a caller-owned algorithm), adjusting the line geometry through
    /// [`BreakerState`], and then resuming iteration.
    InlineBoxBreak(BoxBreakData),
}

#[derive(Clone, Debug)]
/// Information about a line break
pub struct LineBreakData {
    /// The reason for the line break (see [`BreakReason`] for details)
    pub reason: BreakReason,
    /// The metrics of the line.
    ///
    /// As the line isn't aligned yet, [`LineMetrics::offset`] is 0.
    pub metrics: LineMetrics,
    /// The position of the top of the line
    pub line_y_start: f64,
    /// The position of the bottom of the line
    pub line_y_end: f64,
}

#[derive(Clone, Debug)]
/// Information about a "max height break" (where control flow has been yielded due to the
/// line's configured max height being exceeded by content by laid out into the line).
pub struct MaxHeightBreakData {
    /// The current advance of the in-progress line
    pub advance: f32,
    /// The current line height of the in-progress line
    pub line_height: f32,
}

#[derive(Clone, Debug)]
/// Information about a "box break" (where control flow has been yielded due to an inline box
/// with kind [`InlineBoxKind::CustomOutOfFlow`] being encountered during layout.
pub struct BoxBreakData {
    /// The user-supplied ID for the inline box
    pub inline_box_id: u64,
    /// The index of the inline box within `Layout::inline_boxes()`
    pub inline_box_index: usize,
    /// The current advance of the line (up to but *not* including the `CustomOutOfFlow` box)
    pub advance: f32,
}

/// RINCH (rinch #3249): the line max advances at which a line breaker makes every decision that
/// reads the max advance as it made it: where an atom or a box fits, where a line fits with the
/// hyphen or the split ligature it would end in, and how much of a line's conditionally hanging
/// white space hangs. Each of those compares a value the breaker has summed from the content with
/// the line's max advance (less its indent), so a breaker given any max advance strictly between
/// [`Self::lo`] and [`Self::hi`] takes every branch it took, and commits the same lines with the
/// same advances; only what is the max advance itself follows it (each line's
/// [`LineMetrics::inline_max_coord`], the alignment free space read from it, and
/// [`Layout::layout_max_advance`]).
///
/// A value is recorded in line max advance terms (the value plus the line's indent), rounded
/// once in `f32`: a caller with a `text-indent` leaves a margin.
///
/// **What a text atom records.** Only whether it is appended: it may fit as it is, with a
/// ligature split at its end (rinch #2381), or as white space that hangs, which append it alike,
/// so it records the least max advance any of them appends it from ([`Self::atom_fits`]), or,
/// when none does, that the max advance stays below that least ([`Self::overflows`]).
///
/// **The atoms a line gives back.** A line that takes the break opportunity it last marked
/// (`prev_boundary`) gives back the text atoms appended since, and that they were appended
/// decided nothing: at a smaller max advance one of them would not be, and the line would go
/// back to the same opportunity. So their fits wait in [`Self::pending`] until the breaker marks
/// an opportunity or commits a line, and are dropped when the line goes back
/// ([`Self::give_back`]). It is the same opportunity at a smaller max advance because each
/// decision that marks one is `value <= max advance` (recorded), which holds at a smaller max
/// advance only if it held here, so none is marked after it that was not. Not dropped: an inline
/// box's fit (a box that does not fit ends the line before it), and anything on a line that has
/// overflowed already (`Overflow`: a `<wbr>` there may move the opportunity past it).
///
/// [`Layout::layout_max_advance`]: crate::Layout::layout_max_advance
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FitRange {
    /// Every value found to fit: the max advance must stay above it.
    pub(crate) lo: f32,
    /// Every value found not to fit: the max advance must stay below it.
    pub(crate) hi: f32,
    /// The text atoms' fits since the last opportunity marked or line committed, which the line
    /// may give back.
    pending: f32,
    /// Off while the breaker ignores the max advance (an empty layout), and in [`Self::NONE`],
    /// whose bounds no value recorded after it could move anyway.
    on: bool,
}

impl FitRange {
    /// No decision read the max advance yet.
    pub(crate) const ANY: Self = Self {
        lo: f32::NEG_INFINITY,
        hi: f32::INFINITY,
        pending: f32::NEG_INFINITY,
        on: true,
    };

    /// No width: a breaking that compared no max advance for its lines
    /// ([`BreakLines::break_next_with_length`]) holds at none.
    pub(crate) const NONE: Self = Self {
        lo: f32::INFINITY,
        hi: f32::NEG_INFINITY,
        pending: f32::NEG_INFINITY,
        on: false,
    };

    /// A text atom is appended at every max advance from `value` on: that waits in
    /// [`Self::pending`].
    #[inline(always)]
    fn atom_fits(&mut self, value: f32, indent: f32) {
        if self.on {
            self.pending = self.pending.max(value + indent);
        }
    }

    /// A text atom is appended at no max advance from `value` on, and was not.
    #[inline(always)]
    fn overflows(&mut self, value: f32, indent: f32) {
        if self.on {
            self.hi = self.hi.min(value + indent);
        }
    }

    /// The pending fits decided something: an opportunity is marked after them, or the line is
    /// committed with them.
    fn commit(&mut self) {
        self.lo = self.lo.max(self.pending);
        self.pending = f32::NEG_INFINITY;
    }

    /// The line goes back to the opportunity marked last, giving back the atoms whose fits are
    /// pending.
    fn give_back(&mut self) {
        self.pending = f32::NEG_INFINITY;
    }

    /// `value <= max_advance`, recorded. `indent` is the line's, taken off its max advance.
    #[inline(always)]
    fn le(&mut self, value: f32, max_advance: f32, indent: f32) -> bool {
        let fits = value <= max_advance;
        if self.on {
            let at = value + indent;
            if fits {
                self.lo = self.lo.max(at);
            } else {
                self.hi = self.hi.min(at);
            }
        }
        fits
    }

    /// No max advance gives these decisions but the one they were made at: one that a value
    /// follows continuously (white space that hangs only as far as it overflows).
    fn pin(&mut self, max_advance: f32, indent: f32) {
        if self.on {
            let at = max_advance + indent;
            self.lo = self.lo.max(at);
            self.hi = self.hi.min(at);
        }
    }
}

#[derive(Clone)]
/// The mutable state of the line breaker.
///
/// This is exposed so that callers using [`BreakLines`] directly can inspect and
/// adjust line geometry between calls to [`BreakLines::break_next`].
///
/// A `BreakerState` can be cloned and later passed to [`BreakLines::revert_to`]
/// to retry layout from a saved checkpoint.
pub struct BreakerState {
    /// The number of items that have been processed (used to revert state)
    items: usize,
    /// The number of lines that have been processed (used to revert state)
    lines: usize,

    /// Iteration state: the current item (within the layout)
    item_idx: usize,
    /// Iteration state: the current run (within the layout)
    run_idx: usize,
    /// Iteration state: the current shaped cluster.
    ///
    /// This indexes into [`parley_engine::ShapedText::shaped_clusters`]. It's atom-aligned, pointing
    /// at the start of the next atom to consume.
    //
    // TODO: rename this `shaped_cluster_idx`
    cluster_idx: u32,

    /// The x coordinate of the left/start of the current line
    line_x: f32,
    /// The y coordinate of the top/start of the current line
    /// Use of f64 here is important. f32 causes test failures due to accumulated error
    line_y: f64,

    /// The max advance of the entire layout.
    layout_max_advance: f32,
    /// The max advance (max width) of the current line. This must be <= the `layout_max_advance`.
    line_max_advance: f32,
    /// The max height available to the current line.
    line_max_height: f32,

    /// The state of the current line
    line: LineState,
    /// Style indices whose span box has already been added to the current line (see
    /// [`LineBoxMetrics::add_style`]). Lives here rather than in [`LineState`] so that saving a
    /// line-breaking opportunity only records its length; reverting truncates it back.
    contributed: Vec<u16>,
    /// Extents of the aligned subtrees rooted at `top`/`bottom` spans on the current line. Like
    /// [`Self::contributed`], saving a line-breaking opportunity only records its length.
    subtrees: SubtreeHistory,

    // Saved breaker states for reverting to a previously encountered line-breaking opportunity
    /// Saved breaker state for the last non-emergency line-breaking opportunity
    prev_boundary: Option<PrevBoundaryState>,
    /// Saved breaker state for the last emergency line-breaking opportunity
    emergency_boundary: Option<PrevBoundaryState>,
    /// RINCH (rinch #3249): the decisions made so far that read the max advance. Not part of the
    /// line state a break opportunity saves: the decisions that took a line back to one were
    /// made all the same. Reverting to a saved `BreakerState` takes back what was decided since.
    fit: FitRange,
}

impl Default for BreakerState {
    fn default() -> Self {
        Self {
            items: 0,
            lines: 0,
            item_idx: 0,
            run_idx: 0,
            cluster_idx: 0,
            line_x: 0.0,
            line_y: 0.0,
            layout_max_advance: 0.0,
            line_max_advance: 0.0,
            line_max_height: f32::MAX,
            line: LineState::default(),
            contributed: Vec::new(),
            subtrees: SubtreeHistory::default(),
            prev_boundary: None,
            emergency_boundary: None,
            fit: FitRange::ANY,
        }
    }
}

impl BreakerState {
    /// Add the atom currently being evaluated to the current line.
    ///
    /// `style_index` is the style of the atom's first character. The span boxes of the atom's
    /// styles (and those of their ancestors) are added to the line too, as is the box of the atom's
    /// run, see [`LineBoxMetrics::add_text`]. `is_word_separator` is `true` iff the atom is a
    /// [word separator](`is_word_separator`), i.e., a justification opportunity.
    #[inline]
    fn append_atom_to_line<B: Brush>(
        &mut self,
        atom: &Atom<'_>,
        next_x: f32,
        style_index: u16,
        data: &LayoutData<B>,
        is_word_separator: bool,
    ) {
        self.line.items.end = self.item_idx + 1;
        self.line.clusters.end = atom.shaped_clusters_range().end;
        self.cluster_idx = atom.shaped_clusters_range().end;
        self.line.ligature_end = data
            .ligature_end_at(atom.shaped_clusters_range().end)
            .map(|(_, delta)| delta);
        let x = core::mem::replace(&mut self.line.x, next_x);
        self.line.holds_atoms = true;
        self.line.num_word_separators += u32::from(is_word_separator);
        if let Some(i) = data.soft_hyphen_at(atom.shaped_clusters_range().start) {
            self.line.soft_hyphen = Some(data.soft_hyphens[i].hyphen.advance);
            self.line.soft_hyphen_hang = 0.0;
            self.line.soft_hyphen_style = style_index;
        } else if self.line.soft_hyphen.is_some()
            && style_index == self.line.soft_hyphen_style
            && atom.characters().iter().all(|c| {
                c.style_index == style_index
                    && hangs_after_soft_hyphen(
                        c.whitespace(),
                        &data.styles[usize::from(style_index)],
                    )
            })
        {
            // RINCH (rinch #2654): white space after a soft hyphen keeps it at the line's end.
            self.line.soft_hyphen_hang += next_x - x;
        } else {
            self.line.soft_hyphen = None;
        }
        self.line.box_metrics.add_text(
            self.item_idx,
            self.run_idx,
            style_index,
            atom.characters(),
            data,
            &mut self.contributed,
            &mut self.subtrees,
        );
        self.update_max_height_exceeded();
    }

    /// Add an inline box to the line.
    ///
    /// `ascent` and `descent` are the distances the box extends above and below the line's root
    /// baseline respectively. A box with its bottom aligned to the baseline is simply one with a
    /// zero descent. The box grows the line only insofar as it extends beyond the text.
    pub fn append_inline_box_to_line(&mut self, next_x: f32, ascent: f32, descent: f32) {
        self.item_idx += 1;
        self.line.items.end += 1;
        self.line.x = next_x;
        self.line.ligature_end = None;
        self.line
            .box_metrics
            .add_inline_box(0, 0., ascent, descent, false, &mut self.subtrees);
        self.update_max_height_exceeded();
    }

    /// Add an in-flow inline box to the line at its resolved `placement` (ignored for
    /// `vertical-align: top | bottom`, which only constrains the line box).
    fn append_aligned_inline_box_to_line(
        &mut self,
        next_x: f32,
        inline_box: &InlineBox,
        placement: InlineBoxPlacement,
        quantize: bool,
    ) {
        self.item_idx += 1;
        self.line.items.end += 1;
        self.line.x = next_x;
        self.line.ligature_end = None;
        // RINCH (rinch #2614): a zero-height box (an inline element's end padding, border or
        // margin, which rinch hands over as one) does not end a soft hyphen's piece: the hyphen
        // is drawn inside the element, before it.
        if inline_box.height != 0.0 {
            self.line.soft_hyphen = None;
        }
        if inline_box.vertical_align.is_line_relative() {
            self.line.box_metrics.add_line_relative_inline_box(
                inline_box.vertical_align,
                inline_box.height,
                quantize,
            );
        } else {
            self.line.box_metrics.add_inline_box(
                placement.aligned_subtree_root,
                placement.baseline_offset,
                placement.ascent,
                placement.descent,
                true,
                &mut self.subtrees,
            );
        }
        self.update_max_height_exceeded();
    }

    /// Store the current iteration state so that we can revert to it if we later want to take
    /// the line breaking opportunity at this point.
    fn mark_line_break_opportunity(&mut self) {
        // RINCH (rinch #3249): the atoms before an opportunity are never given back to it.
        self.fit.commit();
        self.prev_boundary = Some(PrevBoundaryState {
            item_idx: self.item_idx,
            run_idx: self.run_idx,
            cluster_idx: self.cluster_idx,
            state: self.line.clone(),
            contributed_len: self.contributed.len(),
            subtrees_len: self.subtrees.save(),
        });
    }

    /// Store the current iteration state so that we can revert to it if we later want to take
    /// an *emergency* line breaking opportunity at this point.
    fn mark_emergency_break_opportunity(&mut self) {
        self.emergency_boundary = Some(PrevBoundaryState {
            item_idx: self.item_idx,
            run_idx: self.run_idx,
            cluster_idx: self.cluster_idx,
            state: self.line.clone(),
            contributed_len: self.contributed.len(),
            subtrees_len: self.subtrees.save(),
        });
    }

    /// Revert boundary state to prev state
    fn reset_to(&mut self, prev_state: PrevBoundaryState) {
        self.item_idx = prev_state.item_idx;
        self.run_idx = prev_state.run_idx;
        self.cluster_idx = prev_state.cluster_idx;
        self.line = prev_state.state;
        self.contributed.truncate(prev_state.contributed_len);
        self.subtrees.restore(prev_state.subtrees_len);
    }

    #[inline(always)]
    fn update_max_height_exceeded(&mut self) {
        self.line.max_height_exceeded = self.line_max_height != f32::MAX
            && self.line.box_metrics.line_height() > self.line_max_height;
    }

    /// Get the max-advance of the entire layout
    #[inline(always)]
    pub fn layout_max_advance(&self) -> f32 {
        self.layout_max_advance
    }
    /// Set the max-advance of the entire layout
    #[inline(always)]
    pub fn set_layout_max_advance(&mut self, advance: f32) {
        self.layout_max_advance = advance;
    }

    /// Get the max-advance of the current line
    #[inline(always)]
    pub fn line_max_advance(&self) -> f32 {
        self.line_max_advance
    }
    /// Set the max-advance of the current line
    #[inline(always)]
    pub fn set_line_max_advance(&mut self, advance: f32) {
        self.line_max_advance = advance;
    }

    /// Get the max-height of the current line
    #[inline(always)]
    pub fn line_max_height(&self) -> f32 {
        self.line_max_height
    }
    /// Set the max-height of the current line.
    #[inline(always)]
    pub fn set_line_max_height(&mut self, height: f32) {
        self.line_max_height = height;
        self.update_max_height_exceeded();
    }

    /// Get the x-offset of the current line
    #[inline(always)]
    pub fn line_x(&self) -> f32 {
        self.line_x
    }
    /// Set the x-offset for the current line.
    #[inline(always)]
    pub fn set_line_x(&mut self, x: f32) {
        self.line_x = x;
    }

    /// Get the y-offset of the current line
    #[inline(always)]
    pub fn line_y(&self) -> f64 {
        self.line_y
    }
    /// Set the y-offset for the current line.
    #[inline(always)]
    pub fn set_line_y(&mut self, y: f64) {
        self.line_y = y;
    }
}

/// Line breaking support for a paragraph.
pub struct BreakLines<'a, B: Brush> {
    layout: &'a mut Layout<B>,
    lines: LineLayout,
    state: BreakerState,
    prev_state: Option<BreakerState>,
    done: bool,
}

impl<'a, B: Brush> BreakLines<'a, B> {
    pub(crate) fn new(layout: &'a mut Layout<B>) -> Self {
        layout.data.width = 0.;
        layout.data.height = 0.;
        // RINCH (rinch #2614): no line ends at a soft hyphen yet.
        for i in 0..layout.data.soft_hyphens.len() {
            layout.data.set_soft_hyphen(i, None);
        }
        // RINCH (rinch #2381): nor inside a ligature.
        for i in 0..layout.data.ligature_lines.len() {
            layout.data.set_ligature(i, None);
        }
        let mut lines = LineLayout::default();
        lines.swap(&mut layout.data);
        lines.lines.clear();
        lines.line_items.clear();
        lines.aligned_subtree_offsets.clear();
        let mut this = Self {
            layout,
            lines,
            state: BreakerState::default(),
            prev_state: None,
            done: false,
        };
        this.reset_line();
        // RINCH (rinch #2944): the content before the paragraph's first item is none: the
        // opportunity after an inline box that starts it is the root's to give, with the box's
        // own parent (Chrome 158 keeps `<div style="white-space:nowrap"><inline-block>bbbb</div>`
        // on one line in 1px). It was `Wrap` whatever the root.
        if let Some(root) = this.layout.data.styles.first() {
            this.state.line.text_wrap_mode = root.text_wrap_mode;
        }
        this
    }

    /// Reset the per-line running state in preparation for building a new line.
    ///
    /// The line starts out containing the root span box (the "strut", CSS 2 §10.8).
    fn reset_line(&mut self) {
        let state = &mut self.state;
        state.line.reset();
        state.contributed.clear();
        state.subtrees.clear();
        state.line.box_metrics.add_style(
            0,
            &self.layout.data.style_metrics,
            &mut state.contributed,
            &mut state.subtrees,
        );
        state.update_max_height_exceeded();
    }

    /// Add the layout's inline box `index` to the current line. Out-of-flow boxes contribute
    /// nothing to the line's metrics of their own.
    ///
    /// rinch-patch: the span box of the span holding an in-flow or out-of-flow box (and those of
    /// its ancestors) is on the line too, as a text atom's are. CSS 2.2 § 10.8.1 gives every
    /// inline box on the line its own strut, whether or not it holds a glyph: Chrome makes a line
    /// holding `<span style="line-height: 60px"><img></span>` 60px tall, and an empty span in a
    /// larger font lowers its line's baseline. Upstream adds a span box only from a text atom. A
    /// span box does not make the line content (`has_content`), so a line of only out-of-flow
    /// boxes stays invisible.
    fn append_layout_inline_box(&mut self, index: usize, next_x: f32) {
        let quantize = self.layout.data.quantize;
        let layout_box = &self.layout.data.inline_boxes[index];
        if layout_box.inline_box.kind != InlineBoxKind::CustomOutOfFlow {
            let parent = layout_box.parent_style_index;
            let state = &mut self.state;
            state.line.box_metrics.add_style(
                parent,
                &self.layout.data.style_metrics,
                &mut state.contributed,
                &mut state.subtrees,
            );
        }
        let layout_box = &mut self.layout.data.inline_boxes[index];
        let inline_box = &layout_box.inline_box;
        if inline_box.kind == InlineBoxKind::InFlow {
            let placement = inline_box_placement(
                inline_box,
                layout_box.parent_style_index,
                &self.layout.data.style_metrics,
                quantize,
            );
            layout_box.baseline_offset = placement.baseline_offset;
            self.state
                .append_aligned_inline_box_to_line(next_x, inline_box, placement, quantize);
        } else {
            self.state
                .append_inline_box_to_line(next_x, f32::NEG_INFINITY, f32::NEG_INFINITY);
        }
    }

    /// Reset state when a line has been committed
    fn start_new_line(
        &mut self,
        reason: BreakReason,
        max_advance: f32,
        line_indent: f32,
    ) -> Option<YieldData> {
        // RINCH (rinch #3249): the atoms the line is committed with fitted (`FitRange`).
        self.state.fit.commit();
        // RINCH (rinch #2614): a line that ends at a soft hyphen draws a hyphen there, which is
        // part of its advance (and so of its alignment).
        if let Some(index) = self.line_end_soft_hyphen(reason) {
            let line = self.lines.lines.len() as u32;
            self.layout.data.set_soft_hyphen(index, Some(line));
            self.state.line.x += self.layout.data.soft_hyphens[index].hyphen.advance;
        }
        // RINCH (rinch #2381): a line that ends inside a ligature breaks it: both sides draw
        // their characters shaped on their own, this line's end and the next line's start.
        if let Some((index, delta)) = self.line_end_ligature(reason) {
            let line = self.lines.lines.len() as u32;
            self.layout.data.set_ligature(index, Some(line));
            self.state.line.x += delta;
        }
        commit_line(
            self.layout,
            &mut self.lines,
            &mut self.state.line,
            max_advance,
            reason,
            line_indent,
            &mut self.state.fit,
        );

        // A line containing no text and no in-flow inline box (only out-of-flow ones) is an
        // invisible line box with zero height; the strut only applies once the line has content. The trailing empty line
        // after a final newline has no items and keeps the strut so the cursor has a position.
        let invisible = !self.state.line.box_metrics.has_content
            && !self.lines.lines.last().unwrap().item_range.is_empty();
        let line_height = if invisible {
            0.
        } else {
            self.state.line.box_metrics.line_height()
        };
        let line_y_start = self.state.line_y;

        self.state.items = self.lines.line_items.len();
        self.state.lines = self.lines.lines.len();
        self.state.prev_boundary = None;
        self.state.emergency_boundary = None;

        // `finish_line` reads the line's accumulated vertical metrics from `self.state.line`, so
        // it must run before we reset the per-line running state. It may grow the line (e.g. the
        // trailing line after a final newline), so use the returned height.
        let line_height = self.finish_line(self.lines.lines.len() - 1, line_height, invisible);
        self.reset_line();

        self.state.line_y += line_height as f64;

        Some(YieldData::LineBreak(
            self.last_line_data(reason, line_y_start),
        ))
    }

    #[inline(always)]
    fn last_line_data(&self, reason: BreakReason, line_y_start: f64) -> LineBreakData {
        LineBreakData {
            reason,
            metrics: self.lines.lines.last().unwrap().metrics,
            line_y_start,
            line_y_end: self.state.line_y,
        }
    }

    #[inline(always)]
    fn max_height_break_data(&self, line_height: f32) -> Option<YieldData> {
        Some(YieldData::MaxHeightExceeded(MaxHeightBreakData {
            advance: self.state.line.x,
            line_height,
        }))
    }

    #[inline(always)]
    pub fn state(&self) -> &BreakerState {
        &self.state
    }

    #[inline(always)]
    pub fn state_mut(&mut self) -> &mut BreakerState {
        &mut self.state
    }

    /// Set the max-advance of the previous line.
    ///
    /// This is an escape-hatch for allowing a custom width for
    /// alignment on each line, which is different to the breaking width.
    ///
    /// Should be used in combination with [`AlignmentOptions`](crate::AlignmentOptions::align_when_overflowing).
    ///
    /// This method changes a line's reported [`inline_max_coord`](LineMetrics::inline_max_coord), so
    /// if you use this method and read that value, you should be cautious.
    // This escape hatch has not been carefully evaluated for unexpected consequences.
    // It's current motivation is cases where Parley gives different line breaking results
    // than blink, for reasons which haven't been fully understood.
    #[doc(hidden)]
    pub fn set_prior_line_width(&mut self, advance: f32) {
        if let Some(line) = self.lines.lines.last_mut() {
            line.metrics.inline_max_coord = line.metrics.inline_min_coord + advance;
        }
    }

    /// RINCH (rinch #3831): set the previous line's alignment width, as
    /// [`Self::set_prior_line_width`] does, and align it to that width even where its content is
    /// wider: end and center alignment apply as to a line that fits, and justification shrinks
    /// its gaps to the width. Other lines keep [`AlignmentOptions`](crate::AlignmentOptions)'
    /// treatment of overflow (start-aligned, unless `align_when_overflowing`).
    ///
    /// For a line known to fit its width whose content measures a little wider: a layout at a
    /// device scale broken where the same text's layout at scale 1 breaks, whose line fits at 1x
    /// and overflows the scaled width only by the drift between the two layouts' measures.
    #[doc(hidden)]
    pub fn set_prior_line_fit_width(&mut self, advance: f32) {
        self.set_prior_line_width(advance);
        if let Some(line) = self.lines.lines.last_mut() {
            line.fits_width = true;
        }
    }

    /// The range of the source text the last committed line holds, `None` before the first
    /// line is committed or when that line holds no text (only inline boxes).
    ///
    /// RINCH (rinch #2604): a caller that commits lines of its own by length
    /// ([`Self::break_next_with_length`]) counts from where the breaker's last line ended. That
    /// line's advance alone cannot place a zero-width character at its end (a soft hyphen, a
    /// zero-width space): this says on which side of the break it is.
    pub fn prior_line_text_range(&self) -> Option<Range<usize>> {
        self.lines
            .lines
            .last()
            .map(|line| line.text_range.clone())
            .filter(|range| range.start <= range.end)
    }

    /// RINCH (rinch #2614): the advance of the hyphen the last committed line draws at its end (a
    /// soft hyphen it ends at), 0 when it draws none. It is part of the line's advance.
    pub fn prior_line_hyphen(&self) -> f32 {
        let Some(last) = self.lines.lines.len().checked_sub(1) else {
            return 0.;
        };
        self.layout
            .data
            .soft_hyphens
            .iter()
            .find(|s| s.line == Some(last as u32))
            .map_or(0., |s| s.hyphen.advance)
    }

    /// RINCH (rinch #2628): the `text-indent` ([`Layout::set_text_indent`]) the next line is
    /// broken with: the first line's, a line's after a forced break, or a line's after a soft
    /// wrap, as the last committed line ended. A caller that judges a line against its room
    /// itself (a line it commits by length, an inline box it places beside the line's content)
    /// takes it off the room, as [`Self::break_next`] does.
    ///
    /// [`Layout::set_text_indent`]: crate::Layout::set_text_indent
    pub fn line_indent(&self) -> f32 {
        self.resolve_indent()
    }

    /// Reverts the to an externally saved state.
    pub fn revert_to(&mut self, state: BreakerState) {
        self.state = state;
        self.lines.truncate(self.state.lines);
        self.lines.line_items.truncate(self.state.items);
        self.done = false;
        // RINCH (rinch #2614): the soft hyphens of the lines dropped draw no hyphen.
        let kept = self.lines.lines.len();
        for i in 0..self.layout.data.soft_hyphens.len() {
            if self.layout.data.soft_hyphens[i]
                .line
                .is_some_and(|line| line as usize >= kept)
            {
                self.layout.data.set_soft_hyphen(i, None);
            }
        }
        // RINCH (rinch #2381): the ligatures the lines dropped ended inside are joined again.
        for i in 0..self.layout.data.ligature_lines.len() {
            if self.layout.data.ligature_lines[i].is_some_and(|line| line as usize >= kept) {
                self.layout.data.set_ligature(i, None);
            }
        }
    }

    /// RINCH (rinch #2381): the joined ligature split the line being committed ends inside, for
    /// a line broken by `reason`, and how much wider the line is with it broken.
    fn line_end_ligature(&self, reason: BreakReason) -> Option<(usize, f32)> {
        if !matches!(reason, BreakReason::Regular | BreakReason::Emergency)
            || self.layout.data.ligature_lines.is_empty()
        {
            return None;
        }
        let line = &self.state.line;
        let items = &self.layout.data.items;
        let last = items
            .get(line.items.start..line.items.end.min(items.len()))?
            .last()?;
        if last.kind != LayoutItemKind::TextRun || line.clusters.end <= line.clusters.start {
            return None;
        }
        let (index, delta) = self.layout.data.ligature_end_at(line.clusters.end)?;
        (self.layout.data.shaped_text.ligature_splits()[index].run as usize == last.index)
            .then_some((index, delta))
    }

    /// RINCH (rinch #2614): the soft hyphen the line being committed ends at, for a line broken
    /// by `reason`, when it draws a hyphen there: the last text or in-flow box on the line is a
    /// soft hyphen whose text wraps and has `hyphens` other than `none`. The last line of the
    /// paragraph and a line ended by a forced break draw none.
    fn line_end_soft_hyphen(&self, reason: BreakReason) -> Option<usize> {
        if !matches!(reason, BreakReason::Regular | BreakReason::Emergency)
            || self.layout.data.soft_hyphens.is_empty()
        {
            return None;
        }
        let line = &self.state.line;
        let items = &self.layout.data.items;
        let last = items
            .get(line.items.start..line.items.end.min(items.len()))?
            .iter()
            .rev()
            .find(|item| {
                item.kind == LayoutItemKind::TextRun || {
                    let b = &self.layout.data.inline_boxes[item.index].inline_box;
                    // A zero-height in-flow box (an element's end edge) is looked past.
                    b.kind == InlineBoxKind::InFlow && b.height != 0.0
                }
            })?;
        if last.kind != LayoutItemKind::TextRun || line.clusters.end <= line.clusters.start {
            return None;
        }
        // RINCH (rinch #2654): a line broken at the white space right after a soft hyphen ends at
        // the soft hyphen too, when that white space hangs and is of the soft hyphen's style.
        let data = &self.layout.data;
        let clusters = data.shaped_text.shaped_clusters();
        let mut cluster = line.clusters.end - 1;
        while cluster > line.clusters.start
            && data.soft_hyphen_at(cluster).is_none()
            && clusters.get(cluster as usize).is_some_and(|c| {
                hangs_after_soft_hyphen(c.whitespace(), &data.styles[usize::from(c.style_index)])
            })
        {
            cluster -= 1;
        }
        let index = data.soft_hyphen_at(cluster)?;
        let soft_hyphen = &data.soft_hyphens[index];
        if soft_hyphen.run as usize != last.index {
            return None;
        }
        let shy_style = soft_hyphen.plain.style_index;
        let style = &data.styles[usize::from(shy_style)];
        let spaces = &clusters[cluster as usize + 1..line.clusters.end as usize];
        if !spaces.is_empty() {
            // The break is the white space's, which `hyphens: none` does not take away, and
            // Chrome 157 draws the hyphen there under `hyphens: none` too.
            return (style.text_wrap_mode == TextWrapMode::Wrap
                && spaces.iter().all(|c| c.style_index == shy_style))
            .then_some(index);
        }
        (style.hyphens != Hyphens::None && style.text_wrap_mode == TextWrapMode::Wrap)
            .then_some(index)
    }

    /// Reverts the last computed line, returning to the previous state.
    #[inline(always)]
    pub fn revert(&mut self) -> bool {
        if let Some(state) = self.prev_state.take() {
            self.revert_to(state);
            true
        } else {
            false
        }
    }

    /// Returns the y-coordinate of the top of the current line
    #[inline(always)]
    pub fn committed_y(&self) -> f64 {
        self.state.line_y
    }

    /// Returns true if all the text has been placed into lines.
    #[inline(always)]
    pub fn is_done(&self) -> bool {
        self.done
    }

    /// Computes the next line in the paragraph. Returns the advance and size
    /// (width and height for horizontal layouts) of the line.
    pub fn break_next(&mut self) -> Option<YieldData> {
        assert!(
            self.state.layout_max_advance == f32::INFINITY
                || self.state.line_max_advance - self.state.layout_max_advance < 1.0
        );

        // Maintain iterator state
        if self.done {
            return None;
        }
        match &mut self.prev_state {
            Some(prev_state) => prev_state.clone_from(&self.state),
            None => self.prev_state = Some(self.state.clone()),
        }

        // HACK: ignore max_advance for empty layouts
        // Prevents crash when width is too small (https://github.com/linebender/parley/issues/186)
        let ignores_max_advance =
            self.layout.data.text_len == 0 && self.layout.data.inline_boxes.is_empty();
        let max_advance = if ignores_max_advance {
            f32::MAX
        } else {
            self.state.line_max_advance
        };
        // RINCH (rinch #3249): nothing such a layout decides reads the max advance.
        self.state.fit.on = !ignores_max_advance;

        let line_indent = self.resolve_indent();

        let max_advance = max_advance - line_indent;

        // Iterate over remaining runs in the Layout
        let item_count = self.layout.data.items.len();
        while self.state.item_idx < item_count {
            let item = &self.layout.data.items[self.state.item_idx];

            match item.kind {
                LayoutItemKind::InlineBox => {
                    let inline_box = &self.layout.data.inline_boxes[item.index].inline_box;

                    // In-flow boxes are aligned relative to their containing style's span box
                    // (see `append_aligned_inline_box_to_line`). Out-of-flow boxes are not in-flow
                    // content: unlike an atomic inline they neither contribute to the line's
                    // extents nor introduce a line break opportunity, so they are appended to the
                    // line and otherwise skipped.
                    let (width_contribution, height_contribution) = match inline_box.kind {
                        InlineBoxKind::InFlow => (inline_box.width, inline_box.height),
                        InlineBoxKind::OutOfFlow | InlineBoxKind::Strut => {
                            self.append_layout_inline_box(item.index, self.state.line.x);
                            continue;
                        }
                        // If the box is a `CustomOutOfFlow` box then we yield control flow back to the caller.
                        // It is then the caller's responsibility to handle placement of the box.
                        InlineBoxKind::CustomOutOfFlow => {
                            return Some(YieldData::InlineBoxBreak(BoxBreakData {
                                inline_box_id: inline_box.id,
                                inline_box_index: item.index,
                                advance: self.state.line.x,
                            }));
                        }
                    };

                    // Compute the x position of the content being currently processed
                    let next_x = self.state.line.x + width_contribution;

                    // RINCH (rinch #3249): every comparison with the max advance is recorded
                    // (`FitRange`).
                    let box_will_be_appended = self.state.fit.le(next_x, max_advance, line_indent)
                        || self.state.line.x == 0.0;
                    if height_contribution > self.state.line_max_height && box_will_be_appended {
                        return self.max_height_break_data(height_contribution);
                    }

                    // Whether a box that does not fit may start the next line. The soft wrap
                    // opportunity before an atomic inline is controlled by the nearest common
                    // ancestor of it and the content before it (CSS Text 3 § 5.1), which wraps
                    // when the content before does, or when the box's own parent does (Chrome:
                    // `<span style="white-space:pre-wrap">r<span style="white-space:pre">e f
                    // g</span><img></span>` breaks before the image).
                    let parent_style_index =
                        usize::from(self.layout.data.inline_boxes[item.index].parent_style_index);
                    let box_wraps = self
                        .layout
                        .data
                        .styles
                        .get(parent_style_index)
                        .is_some_and(|style| style.text_wrap_mode == TextWrapMode::Wrap);

                    // If the box fits on the current line, or we are at the start of the current
                    // line (where it will never fit, so it is consumed and the overflow accepted),
                    // then simply move on to the next item.
                    //
                    // RINCH (rinch #2944): a box that overflows at the start of a line does not end
                    // the line at once: the `<wbr>`s after it that stay on an overflowing line
                    // (`Overflow`) go on its line first (`LineState::ends_after_box`).
                    if self.state.fit.le(next_x, max_advance, line_indent)
                        || self.state.line.x == 0.0
                        || (self.state.line.text_wrap_mode != TextWrapMode::Wrap && !box_wraps)
                    {
                        // RINCH (rinch #2944): see `Overflow`. A wrapping box that overflows at
                        // the start of the line keeps the line break it always had after it.
                        let overflows = !self.state.fit.le(next_x, max_advance, line_indent);
                        let breaks_after = overflows
                            && (self.state.line.text_wrap_mode == TextWrapMode::Wrap || box_wraps);
                        if overflows {
                            self.state.line.overflow =
                                self.state.line.overflow.after_overflowing(false);
                        }
                        self.state.line.ends_after_box = breaks_after;
                        self.append_layout_inline_box(item.index, next_x);

                        // There is a soft wrap opportunity after an inline box, unless wrapping
                        // is disabled. RINCH (rinch #2614): after a zero-height box that follows a
                        // soft hyphen (an element's end edge) the line draws the hyphen, and must
                        // fit with it, as at the opportunity after the soft hyphen itself.
                        let fits_hyphen = self.state.line.fits_soft_hyphen(
                            max_advance,
                            line_indent,
                            &mut self.state.fit,
                        );
                        if breaks_after
                            || (self.state.line.text_wrap_mode == TextWrapMode::Wrap
                                && (fits_hyphen || self.state.prev_boundary.is_none()))
                        {
                            self.state.mark_line_break_opportunity();
                        }
                    } else {
                        return self.start_new_line(BreakReason::Regular, max_advance, line_indent);
                    }
                }
                LayoutItemKind::TextRun => {
                    let run_idx = item.index;
                    let run = Run::new(self.layout, 0, 0, run_idx, None);
                    let slice = run.full_slice();

                    // Additional spacing to apply between atoms.
                    let spacing = EffectiveSpacing::new(run.data.spacing, Justification::NONE);

                    let line_height = run.data.line_height;

                    // Iterate over the remaining atoms in the Run
                    for atom in slice.atoms_from(self.state.cluster_idx) {
                        // Retrieve metadata about the atom
                        let first_character = &atom.characters()[0];
                        let whitespace = first_character.whitespace();
                        let is_newline = whitespace == Whitespace::Newline;
                        // Whether this atom is a justification opportunity.
                        let is_separator = is_word_separator(whitespace);
                        let is_soft_wrap_opportunity =
                            first_character.flags.is_soft_wrap_opportunity();
                        let max_height_exceeded = self.state.line.max_height_exceeded;
                        let style_index = first_character.style_index;
                        let style = &self.layout.data.styles[style_index as usize];

                        // Lag text_wrap_mode style by one atom
                        let text_wrap_mode = self.state.line.text_wrap_mode;
                        self.state.line.text_wrap_mode = style.text_wrap_mode;

                        // RINCH (rinch #2944): a `<wbr>` that stays on the line if it ends at the
                        // opportunity before it, which is then no place to end the line.
                        let wbr_stays = style
                            .wbr
                            .is_some_and(|own| self.state.line.overflow.wbr_stays(own));
                        // RINCH (rinch #2944): see `LineState::ends_after_box`.
                        if self.state.line.ends_after_box
                            && !wbr_stays
                            && let Some(prev) = self.state.prev_boundary.take()
                        {
                            self.state.reset_to(prev);
                            return self.start_new_line(
                                BreakReason::Emergency,
                                max_advance,
                                line_indent,
                            );
                        }

                        // Take mandatory line breaks before checking for line wrapping.
                        if is_newline {
                            if max_height_exceeded {
                                return self.max_height_break_data(line_height);
                            }

                            self.state.append_atom_to_line(
                                &atom,
                                self.state.line.x,
                                style_index,
                                &self.layout.data,
                                is_separator,
                            );

                            return self.start_new_line(
                                BreakReason::Explicit,
                                max_advance,
                                line_indent,
                            );
                        } else if is_soft_wrap_opportunity && text_wrap_mode == TextWrapMode::Wrap {
                            // We don't record boundaries when the advance is 0. As we do not want overflowing content to cause extra consecutive
                            // line breaks. We should accept the overflowing fragment in that scenario.
                            // RINCH (rinch #2614): a line that ends after a soft hyphen draws a
                            // hyphen, and must fit with it (CSS Text 3 § 6.1): a break there that
                            // does not is no better than the opportunity before it, if there is
                            // one. With none, it is the first opportunity of an overflowing line
                            // (Chrome 157: `Extra&shy;ordinary` in 40px is `Extra-`, 44.64px).
                            //
                            // RINCH (rinch #2944): a line that holds only zero-advance atoms has
                            // content to end too (see `LineState::holds_atoms`); it is never the
                            // empty line the guard is against, and holds no atom twice.
                            let fits_hyphen = self.state.line.fits_soft_hyphen(
                                max_advance,
                                line_indent,
                                &mut self.state.fit,
                            );
                            if (self.state.line.x != 0.0 || self.state.line.holds_atoms)
                                && (fits_hyphen || self.state.prev_boundary.is_none())
                            {
                                self.state.mark_line_break_opportunity();
                                // break_opportunity = true;
                            }
                        } else if
                        // This text can contribute "emergency" line breaks.
                        style.overflow_wrap != OverflowWrap::Normal
                        && text_wrap_mode == TextWrapMode::Wrap
                        // If we're at the start of the line, this particular atom will never fit, so it's not a valid emergency break opportunity.
                        && self.state.line.x != 0.0
                        // RINCH (rinch #2944): see `wbr_stays`.
                        && !wbr_stays
                        {
                            self.state.mark_emergency_break_opportunity();
                        }

                        // Breaking an atom requires reshaping, which we don't do here, so it is
                        // consumed as a whole (this includes all clusters of a ligature).
                        let advance = spacing.atom_advance(&atom);

                        // Compute the x position of the content being currently processed
                        let next_x = self.state.line.x + advance;

                        // RINCH (rinch #2381): an atom right before a soft wrap opportunity inside
                        // a ligature fits when the line fits ended there, the ligature drawn as
                        // two pieces (Chrome 157 breaks `a->b` as `a-` / `>b` in 20px, where the
                        // arrow does not fit after `a`). The next atom then breaks the line there.
                        //
                        // RINCH (rinch #3249): the line ending there fits from `ligature_at` on.
                        let fits = next_x <= max_advance;
                        let ligature_at = if !fits && style.text_wrap_mode == TextWrapMode::Wrap {
                            let end = atom.shaped_clusters_range().end;
                            self.layout
                                .data
                                .ligature_end_at(end)
                                .filter(|_| {
                                    self.layout.data.shaped_text.shaped_clusters()[end as usize]
                                        .is_soft_wrap_opportunity_before()
                                })
                                .map(|(_, d)| next_x + d)
                        } else {
                            None
                        };
                        let ligature_fits = ligature_at.is_some_and(|at| at <= max_advance);

                        // If the content fits (the x position does NOT exceed max_advance)
                        //
                        // We simply append the atom to the current line
                        //
                        // RINCH (rinch #3249): recorded as `FitRange` says, by whether the atom is
                        // appended (here, or below as white space that hangs).
                        if fits || ligature_fits {
                            // White space that fits would hang, as below, where it did not.
                            let at = if !fits {
                                ligature_at
                            } else if whitespace != Whitespace::None {
                                let (hanging, all_hang) = atom_hanging_advance(
                                    slice,
                                    &atom,
                                    &self.layout.data.styles,
                                    spacing,
                                    item.bidi_level.is_rtl(),
                                );
                                (!all_hang).then_some(next_x - hanging)
                            } else {
                                Some(next_x)
                            };
                            if let Some(at) = at {
                                self.state.fit.atom_fits(at, line_indent);
                            }
                            if max_height_exceeded {
                                return self.max_height_break_data(line_height);
                            }
                            self.state.append_atom_to_line(
                                &atom,
                                next_x,
                                style_index,
                                &self.layout.data,
                                is_separator,
                            );
                        }
                        // Else we attempt to line break:
                        //
                        // This will only succeed if there is an available line-break opportunity that has been marked earlier
                        // in the line. If there is no such line-breaking opportunity (such as if wrapping is disabled), then
                        // we fall back to appending the content to the line anyway.
                        else {
                            // Case: the atom fits once its hanging whitespace is excluded.
                            //
                            // We append it to the line, with the whitespace hanging past the end.
                            let (hanging, all_hang) = atom_hanging_advance(
                                slice,
                                &atom,
                                &self.layout.data.styles,
                                spacing,
                                item.bidi_level.is_rtl(),
                            );
                            let hang_at = (!all_hang).then_some(next_x - hanging);
                            let hangs = hang_at.is_none_or(|at| at <= max_advance);
                            let fit = &mut self.state.fit;
                            match hang_at {
                                // It hangs whatever the max advance.
                                None => {}
                                Some(at) if hangs => fit.atom_fits(at, line_indent),
                                // Appended from none of them: the max advance stays below all.
                                Some(at) => fit.overflows(
                                    ligature_at.map_or(at, |l| l.min(at)).min(next_x),
                                    line_indent,
                                ),
                            }
                            if hangs {
                                if max_height_exceeded {
                                    return self.max_height_break_data(line_height);
                                }
                                self.state.append_atom_to_line(
                                    &atom,
                                    next_x,
                                    style_index,
                                    &self.layout.data,
                                    is_separator,
                                );
                            }
                            // Case: we have previously encountered a REGULAR line-breaking opportunity in the current line
                            //
                            // We "take" the line-breaking opportunity by starting a new line and resetting our
                            // item/run/cluster iteration state back to how it was when the line-breaking opportunity was encountered
                            //
                            // RINCH (rinch #2944): unless the atom is a `<wbr>` that stays on the
                            // line ending there ([`Overflow`]): the opportunity moves past it.
                            else if wbr_stays
                                && self.state.prev_boundary.as_ref().is_some_and(|prev| {
                                    prev.item_idx == self.state.item_idx
                                        && prev.state.clusters.end == self.state.line.clusters.end
                                })
                            {
                                if max_height_exceeded {
                                    return self.max_height_break_data(line_height);
                                }
                                self.state.append_atom_to_line(
                                    &atom,
                                    next_x,
                                    style_index,
                                    &self.layout.data,
                                    is_separator,
                                );
                                self.state.mark_line_break_opportunity();
                            } else if let Some(prev) = self.state.prev_boundary.take() {
                                // RINCH (rinch #3249): the atoms since the opportunity are given
                                // back with their fits (`FitRange`), on a line that has not
                                // overflowed.
                                if self.state.line.overflow == Overflow::None {
                                    self.state.fit.give_back();
                                }
                                self.state.reset_to(prev);
                                return self.start_new_line(
                                    BreakReason::Regular,
                                    max_advance,
                                    line_indent,
                                );
                            }
                            // Case: we have previously encountered an EMERGENCY line-breaking opportunity in the current line
                            //
                            // We "take" the line-breaking opportunity by starting a new line and resetting our
                            // item/run/cluster iteration state back to how it was when the line-breaking opportunity was encountered
                            else if let Some(prev_emergency) =
                                self.state.emergency_boundary.take()
                            {
                                self.state.reset_to(prev_emergency);
                                return self.start_new_line(
                                    BreakReason::Emergency,
                                    max_advance,
                                    line_indent,
                                );
                            }
                            // Case: no line-breaking opportunities available
                            //
                            // This can happen when wrapping is disabled (TextWrapMode::NoWrap) or when no wrapping opportunities
                            // (according to our `OverflowWrap` and `WordBreak` styles) have yet been encountered.
                            //
                            // We fall back to appending the content to the line.
                            else {
                                if max_height_exceeded {
                                    return self.max_height_break_data(line_height);
                                }
                                // RINCH (rinch #2944): see `Overflow`. A `<wbr>` adds nothing.
                                if style.wbr.is_none() {
                                    self.state.line.overflow =
                                        self.state.line.overflow.after_overflowing(
                                            style.text_wrap_mode == TextWrapMode::Wrap,
                                        );
                                }
                                self.state.append_atom_to_line(
                                    &atom,
                                    next_x,
                                    style_index,
                                    &self.layout.data,
                                    is_separator,
                                );
                            }
                        }
                    }
                    self.state.run_idx += 1;
                    self.state.item_idx += 1;
                }
            }
        }

        if self.state.line.items.end == 0 {
            self.state.line.items.end = 1;
        }
        self.done = true;
        self.start_new_line(BreakReason::None, max_advance, line_indent)
    }

    /// Computes the next line in the paragraph by character count.
    ///
    /// This method breaks lines based on the number of characters rather than advance width.
    /// Each character of text (including whitespace and newlines) counts as 1.
    /// Each inline box also counts as 1 character.
    ///
    /// Unlike `break_next`, this method does not respect normal line break opportunities and
    /// will break when the character limit is reached. It does not break on newlines, for example.
    ///
    /// Breaks do fall on atom boundaries, however: when the limit is reached inside an atom (e.g. a
    /// ligature or a multi-character grapheme), the whole atom is placed on the line before
    /// breaking.
    pub fn break_next_with_length(&mut self, max_chars: u32) -> Option<()> {
        if self.done {
            return None;
        }

        let line_indent = self.resolve_indent();
        // Lines counted in characters, not fitted to a width.
        self.state.fit = FitRange::NONE;

        // Track cluster count for this line
        let mut char_count: u32 = 0;

        let item_count = self.layout.data.items.len();
        while self.state.item_idx < item_count {
            let item = &self.layout.data.items[self.state.item_idx];

            match item.kind {
                LayoutItemKind::InlineBox => {
                    let inline_box = &self.layout.data.inline_boxes[item.index].inline_box;

                    if inline_box.kind != InlineBoxKind::InFlow {
                        self.append_layout_inline_box(item.index, self.state.line.x);
                        continue;
                    }

                    // Check if adding this box would exceed the limit
                    if char_count >= max_chars && max_chars != 0 {
                        // Break before this box
                        self.start_new_line(BreakReason::Regular, f32::MAX, line_indent);
                        return Some(());
                    }

                    // Compute the x position for the line width tracking
                    let next_x = self.state.line.x + inline_box.width;
                    self.append_layout_inline_box(item.index, next_x);
                    char_count += 1;

                    // Check if we've reached the limit after adding this box
                    if char_count >= max_chars {
                        // Check if we've consumed all content (this is the last line).
                        let is_last_item = self.state.item_idx >= self.layout.data.items.len();
                        let break_reason = if is_last_item {
                            BreakReason::None
                        } else {
                            BreakReason::Regular
                        };

                        if break_reason == BreakReason::None {
                            self.done = true;
                        }
                        self.start_new_line(break_reason, f32::MAX, line_indent);
                        return Some(());
                    }
                }
                LayoutItemKind::TextRun => {
                    let run_idx = item.index;
                    let shaped_run = &self.layout.data.shaped_text.runs()[run_idx];
                    let run = Run::new(self.layout, 0, 0, run_idx, None);
                    let slice = run.full_slice();
                    let spacing = run.line_spacing();
                    let cluster_end = shaped_run.shaped_clusters_range.end;

                    for atom in slice.atoms_from(self.state.cluster_idx) {
                        // Check if we should break before this atom
                        if char_count >= max_chars && max_chars != 0 {
                            self.start_new_line(BreakReason::Regular, f32::MAX, line_indent);
                            return Some(());
                        }

                        let first_character = &atom.characters()[0];
                        let whitespace = first_character.whitespace();
                        let is_newline = whitespace == Whitespace::Newline;
                        let is_separator = is_word_separator(whitespace);
                        let advance = spacing.atom_advance(&atom);

                        // Compute the x position.
                        // Newlines don't contribute to line width (matching break_next behavior).
                        let next_x = if is_newline {
                            self.state.line.x
                        } else {
                            self.state.line.x + advance
                        };
                        self.state.append_atom_to_line(
                            &atom,
                            next_x,
                            first_character.style_index,
                            &self.layout.data,
                            is_separator,
                        );
                        char_count += atom.char_range().len() as u32;

                        // Check if we've reached the limit after adding this atom
                        if char_count >= max_chars {
                            // Determine the break reason:
                            // - BreakReason::None for the last line (end of content)
                            // - BreakReason::Explicit if this line ends with a newline
                            // - BreakReason::Regular for soft wraps
                            let is_last_cluster_of_run = self.state.cluster_idx >= cluster_end;
                            let is_last_item =
                                self.state.item_idx + 1 >= self.layout.data.items.len();
                            let break_reason = if is_last_cluster_of_run && is_last_item {
                                BreakReason::None
                            } else if is_newline {
                                BreakReason::Explicit
                            } else {
                                BreakReason::Regular
                            };

                            if break_reason == BreakReason::None {
                                self.done = true;
                            }
                            self.start_new_line(break_reason, f32::MAX, line_indent);
                            return Some(());
                        }
                    }
                    self.state.run_idx += 1;
                    self.state.item_idx += 1;
                }
            }
        }

        // Commit the final line (only reached if content remains after all break_next_with_length calls)
        if self.state.line.items.end == 0 {
            self.state.line.items.end = 1;
        }
        self.done = true;
        self.start_new_line(BreakReason::None, f32::MAX, line_indent);
        Some(())
    }

    /// Breaks all remaining lines with the specified maximum advance. This
    /// consumes the line breaker.
    pub fn break_remaining(mut self, max_advance: f32) {
        self.state.layout_max_advance = max_advance;
        self.state.line_max_advance = max_advance;
        while let Some(yield_data) = self.break_next() {
            // When `break_next` encounters a `CustomOutOfFlow`, it yields a `YieldData::InlineBoxBreak`
            // without advancing the item iteration past the box. This allows embedders to implement custom
            // placement logic to place the box. However, it means that we must also handle placing the box
            // and advancing the iteration here to avoid an infinite loop.
            //
            // So we place the box as a zero-sized out-of-flow box to guarantee progress.
            if let YieldData::InlineBoxBreak(_) = yield_data {
                self.state
                    .append_inline_box_to_line(self.state.line.x, 0.0, 0.0);
            }
        }
        self.finish();
    }

    /// Consumes the line breaker and finalizes all line computations.
    pub fn finish(mut self) {
        if self.layout.data.text_len == 0
            && let Some(line) = self.lines.line_items.first_mut()
        {
            line.text_range = 0..0;
            line.shaped_cluster_range = 0..0;
        }
    }

    #[inline]
    fn resolve_indent(&self) -> f32 {
        let options = self.layout.data.indent_options;
        let amount = self.layout.data.indent_amount;
        match self.lines.lines.last().map(|line| line.break_reason) {
            None => options.indent_for_first_line(amount),
            Some(BreakReason::Explicit) => options.indent_following_forced_line_break(amount),
            Some(_) => options.indent_following_soft_wrap_break(amount),
        }
    }

    fn finish_line(&mut self, line_idx: usize, line_height: f32, invisible: bool) -> f32 {
        let line = &mut self.lines.lines[line_idx];

        // Reset metrics for line
        line.metrics.offset = 0.;

        line.metrics.line_height = line_height;

        if line.item_range.is_empty() {
            line.text_range = self.layout.data.text_len..self.layout.data.text_len;
            // RINCH (rinch #2940): the empty last line after a separator is in its own paragraph.
            line.base_level = self.layout.data.base_level_at(self.layout.data.text_len);
        }

        // Whether metrics should be quantized to pixel boundaries
        let quantize = self.layout.data.quantize;

        if line.item_range.is_empty() && line_idx > 0 {
            // If we have no items on this line, it must be the last (empty)
            // line in a layout following a newline. Commit an empty run so
            // that consumers, such as accessibility integrations, have
            // something with which to identify the visual cursor position.
            if let Some((index, run)) = self
                .layout
                .data
                .shaped_text
                .runs()
                .iter()
                .enumerate()
                .rfind(|(_, run)| !run.range.byte_range.is_empty())
            {
                let run_index = self.lines.line_items.len();
                let cluster = run.shaped_clusters_range.end;
                let text = run.range.byte_range.end;
                // The empty run carries the style of the newline that produced this line, so the
                // line is sized by that style's span box (and its ancestors), not just the strut.
                let style_index = self.layout.data.shaped_text.shaped_clusters()
                    [cluster as usize - 1]
                    .style_index;
                self.state.line.box_metrics.add_text(
                    index,
                    index,
                    style_index,
                    &[],
                    &self.layout.data,
                    &mut self.state.contributed,
                    &mut self.state.subtrees,
                );
                line.metrics.line_height = self.state.line.box_metrics.line_height();
                self.lines.line_items.push(LineItemData {
                    kind: LayoutItemKind::TextRun,
                    index,
                    bidi_level: BidiLevel::new(0),
                    shaped_cluster_range: cluster..cluster,
                    text_range: text..text,
                });
                line.item_range = run_index..run_index + 1;
            }
        }

        // Position the independent aligned subtrees against each other (CSS 2.2 §10.8.1).
        //
        // The root aligned subtree determines the line's baseline. Those rooted at a `top`/`bottom`
        // span sit flush with the line box's top/bottom edge. If taller than the root aligned
        // subtree then top-aligned subtrees grow the line box downwards and bottom-aligned subtrees
        // grow it upwards.
        let box_metrics = &self.state.line.box_metrics;
        let (mut line_box_extents, mut content_box_extents) = if invisible {
            (Extents::default().or_zero(), Extents::default().or_zero())
        } else {
            (
                box_metrics.root.line_box.or_zero(),
                box_metrics.root.content_box.or_zero(),
            )
        };

        let subtrees = self.state.subtrees.current();
        let mut top_height = box_metrics.line_relative_top_height;
        let mut bottom_height = box_metrics.line_relative_bottom_height;
        for subtree in &subtrees {
            let height = subtree.line_box.height();
            match self.layout.data.styles[usize::from(subtree.root)]
                .vertical_align
                .shift
            {
                BaselineShift::Bottom => bottom_height = bottom_height.max(height),
                _ => top_height = top_height.max(height),
            }
        }
        let root_height = line_box_extents.over + line_box_extents.under;
        if top_height > root_height {
            line_box_extents.under += top_height - root_height;
        }
        let root_height = line_box_extents.over + line_box_extents.under;
        if bottom_height > root_height {
            line_box_extents.over += bottom_height - root_height;
        }

        let offsets = &mut self.lines.aligned_subtree_offsets;
        line.aligned_subtree_offsets.start = offsets.len() as u32;
        for subtree in &subtrees {
            let extents = subtree.line_box.or_zero();
            let offset = match self.layout.data.styles[usize::from(subtree.root)]
                .vertical_align
                .shift
            {
                BaselineShift::Bottom => extents.under - line_box_extents.under,
                _ => line_box_extents.over - extents.over,
            };
            let offset = if quantize { offset.round() } else { offset };
            offsets.push(AlignedSubtreeOffset {
                root: subtree.root,
                baseline_offset: offset,
            });
            let content = subtree.content_box.or_zero();
            content_box_extents.add(offset, content.over, content.under);
        }
        line.aligned_subtree_offsets.end = offsets.len() as u32;
        if box_metrics.line_relative_top_height > 0. {
            content_box_extents.add(
                0.,
                line_box_extents.over,
                box_metrics.line_relative_top_height - line_box_extents.over,
            );
        }
        if box_metrics.line_relative_bottom_height > 0. {
            content_box_extents.add(
                0.,
                box_metrics.line_relative_bottom_height - line_box_extents.under,
                line_box_extents.under,
            );
        }

        let top = if quantize {
            self.state.line_y.round() as f32
        } else {
            self.state.line_y as f32
        };
        line.metrics.baseline = top + line_box_extents.over;
        line.metrics.block_min_coord = top;
        line.metrics.block_max_coord = if quantize {
            // TODO: perhaps this should be something like the following, to ensure quantized line
            // boxes tile exactly without gaps or overlap. However, that would cause some
            // line height asserts to fail in the tests.
            // ```
            // (self.state.line_y as f32 + self.state.line.box_metrics.line_height()).round()
            // ```
            (line.metrics.baseline + line_box_extents.under).round()
        } else {
            line.metrics.baseline + line_box_extents.under
        };
        line.metrics.content_block_min_coord = line.metrics.baseline - content_box_extents.over;
        line.metrics.content_block_max_coord = line.metrics.baseline + content_box_extents.under;

        line.metrics.inline_min_coord = self.state.line_x;
        line.metrics.inline_max_coord = self.state.line_x + self.state.line_max_advance;
        line.metrics.line_height
    }
}

impl<B: Brush> Drop for BreakLines<'_, B> {
    fn drop(&mut self) {
        // Compute the overall width and height of the entire layout
        // The "width" excludes hanging whitespace. The "full_width" includes it.
        let mut layout_width = 0_f32;
        let mut layout_full_width = 0_f32;
        let mut height = 0_f64; // f32 causes test failures due to accumulated error
        for line in &self.lines.lines {
            let indent_extra = line.metrics.indent.max(0.0);
            let line_max = line.metrics.inline_min_coord + line.metrics.advance + indent_extra;
            layout_full_width = layout_full_width.max(line_max);
            layout_width = layout_width.max(line_max - line.metrics.hanging_advance);
            height += line.metrics.line_height as f64;
        }

        // If laying out with infinite width constraint, then set all lines' "max_width"
        // to the measured width of the longest line.
        if self.state.layout_max_advance >= f32::MAX {
            for line in &mut self.lines.lines {
                if line.metrics.inline_max_coord >= f32::MAX {
                    line.metrics.inline_max_coord = layout_width;
                }
            }
        }

        // Don't include the last line's line_height in the layout's height if the last line is empty
        if let Some(last_line) = self.lines.lines.last()
            && last_line.item_range.is_empty()
        {
            height -= last_line.metrics.line_height as f64;
        }

        // Save the computed widths/height to the layout
        self.layout.data.width = layout_width;
        self.layout.data.full_width = layout_full_width;
        self.layout.data.height = height as f32;
        self.layout.data.layout_max_advance = self.state.layout_max_advance;
        self.state.fit.commit();
        self.layout.data.fit_range = (self.state.fit.lo, self.state.fit.hi);

        // Save the computed lines to the layout
        self.lines.swap(&mut self.layout.data);
    }
}

#[expect(clippy::cast_possible_truncation, reason = "deferred")]
fn commit_line<B: Brush>(
    layout: &Layout<B>,
    lines: &mut LineLayout,
    state: &mut LineState,
    max_advance: f32,
    break_reason: BreakReason,
    line_indent: f32,
    fit: &mut FitRange,
) {
    let shaped_text = &layout.data.shaped_text;
    let shaped_clusters = shaped_text.shaped_clusters();

    // Ensure that the cluster and item endpoints are within range
    state.clusters.end = state.clusters.end.min(shaped_clusters.len() as u32);
    state.items.end = state.items.end.min(layout.data.items.len());

    let start_item_idx = lines.line_items.len();

    let items_to_commit = &layout.data.items[state.items.clone()];

    // Compute first and last run index
    let is_text_run = |item: &LayoutItem| item.kind == LayoutItemKind::TextRun;
    let first_run_pos = items_to_commit.iter().position(is_text_run).unwrap_or(0);
    let last_run_pos = items_to_commit.iter().rposition(is_text_run).unwrap_or(0);

    // Iterate over the items to commit
    let mut last_item_kind = LayoutItemKind::TextRun;
    let mut committed_text_run = false;
    // The line's source text range, as the union of the ranges of the text runs committed to it.
    let mut text_start = usize::MAX;
    let mut text_end = 0;
    // Mark line as needing bidi re-ordering if it contains any runs with non-zero bidi level
    // (zero is the default level, so this is equivalent to marking lines that have multiple levels)
    // RINCH (rinch #2940): where the line starts in the text, which names its paragraph.
    let mut line_start = None;
    let mut needs_reorder = false;
    for (i, item) in items_to_commit.iter().enumerate() {
        match item.kind {
            LayoutItemKind::InlineBox => {
                line_start.get_or_insert(layout.data.inline_boxes[item.index].inline_box.index);
                lines.line_items.push(LineItemData {
                    kind: LayoutItemKind::InlineBox,
                    index: item.index,
                    bidi_level: item.bidi_level,

                    // These properties are ignored for inline boxes. So we just put a dummy value.
                    shaped_cluster_range: 0..0,
                    text_range: 0..0,
                });
                // RINCH (rinch #2542): a box in a right-to-left paragraph is reordered too, and
                // (rinch #3870) an inline element's edge box, whose side is not its place in the
                // text's order.
                needs_reorder |= item.bidi_level != BidiLevel::new(0)
                    || layout
                        .data
                        .inline_edges
                        .as_ref()
                        .is_some_and(|edges| edges.is_edge(item.index));

                last_item_kind = item.kind;
            }
            LayoutItemKind::TextRun => {
                let shaped_run = &shaped_text.runs()[item.index];

                // Compute cluster range
                // The first and last ranges have overrides to account for line-breaks within runs
                let mut cluster_range = shaped_run.shaped_clusters_range.clone();
                if i == first_run_pos {
                    cluster_range.start = state.clusters.start;
                }
                if i == last_run_pos {
                    cluster_range.end = state.clusters.end;
                }

                if cluster_range.start >= shaped_run.shaped_clusters_range.end {
                    continue;
                }

                last_item_kind = item.kind;
                committed_text_run = true;

                // Map the cluster range to the source-text range. Line boundaries are always
                // aligned to `Atom`s, i.e., line bounds are always grapheme bounds.
                let slice = shaped_text.run_slice(item.index as u32);
                let item_text_range = if cluster_range.is_empty() {
                    let char_pos = shaped_clusters[cluster_range.start as usize].chars_start();
                    let text_pos = slice.text_byte_at(char_pos);
                    text_pos..text_pos
                } else {
                    let char_range = shaped_clusters[cluster_range.start as usize].chars_start()
                        ..shaped_text.cluster_chars(cluster_range.end - 1).end;
                    slice.text_byte_range(char_range)
                };

                // Compute the text range for the line
                // Q: Can we not simplify this computation by assuming that items are in order?
                line_start.get_or_insert(item_text_range.start);
                text_start = text_start.min(item_text_range.start);
                text_end = text_end.max(item_text_range.end);
                needs_reorder |= shaped_run.bidi_level != BidiLevel::new(0);

                lines.line_items.push(LineItemData {
                    kind: LayoutItemKind::TextRun,
                    index: item.index,
                    bidi_level: shaped_run.bidi_level,
                    shaped_cluster_range: cluster_range,
                    text_range: item_text_range,
                });
            }
        }
    }
    // Trailing whitespace under `WhiteSpaceCollapse::Preserve` directly preceding a forced break
    // hangs conditionally (CSS Text 4 § 4.3.2): only the part that doesn't fit hangs. Whitespace
    // that fits, stays inside the line box, and counts towards alignment and the layout width. The
    // end of the layout is considered to be a forced line break as well (CSS Text 4 § 5). Other
    // trailing whitespace hangs unconditionally.
    //
    // When a line wrapped (i.e., not because of a forced line break), whitespace always hangs
    // unconditionally. That's equivalent to considering that whitespace to be overflowing fully.
    // Hence an `overflow` of `f32::INFINITY` can be used to model that case.
    let overflow = match break_reason {
        BreakReason::Regular | BreakReason::Emergency => f32::INFINITY,
        BreakReason::Explicit | BreakReason::None => state.x - max_advance,
    };
    // RINCH (rinch #2594): UAX #9 L1, before the whitespace hangs: it hangs only at the paragraph's
    // level.
    let base_level = line_start.map_or(layout.data.base_level, |at| layout.data.base_level_at(at));
    let trailing =
        reset_trailing_whitespace_levels(layout, base_level, &mut lines.line_items, start_item_idx);
    // RINCH (rinch #3870): the edges of inline elements stand around what the elements hold.
    let edges = layout.data.inline_edges.as_deref().filter(|edges| {
        lines.line_items[start_item_idx..]
            .iter()
            .any(|i| i.kind == LayoutItemKind::InlineBox && edges.is_edge(i.index))
    });
    if edges.is_some() {
        split_break(&layout.data, &mut lines.line_items, start_item_idx);
    }
    let end_item_idx = lines.line_items.len();
    let (hanging_advance, justification_end_cluster, hanging_opportunities, conditional) =
        hanging_whitespace(
            layout,
            base_level,
            &lines.line_items[start_item_idx..end_item_idx],
            overflow,
        );
    // RINCH (rinch #3249): conditionally hanging white space, `conditional` wide, hangs as far as
    // the line overflows: nothing of it while the line fits (`x <= max_advance`), all of it once
    // the overflow is that wide (`x - conditional >= max_advance`), and in between a part that
    // follows the max advance.
    if overflow.is_finite()
        && let Some(conditional) = conditional.filter(|a| *a > 0.)
        && !fit.le(state.x, max_advance, line_indent)
        && fit.le(state.x - conditional, max_advance, line_indent)
    {
        fit.pin(max_advance, line_indent);
    }
    // The word separators counted as the line was built include the line's hanging whitespace, and
    // hanging whitespace is not stretched by justification.
    let num_justification_opportunities = state.num_word_separators - hanging_opportunities;

    // Reorder the items within the line (if required). Reordering is required if the line contains
    // a mix of bidi levels (a mix of LTR and RTL text)
    if needs_reorder && end_item_idx - start_item_idx > 1 {
        let items = &mut lines.line_items[start_item_idx..end_item_idx];
        match edges {
            Some(edges) => reorder_with_edges(
                &layout.data,
                edges,
                items,
                trailing - start_item_idx,
                base_level,
            ),
            None => reorder_by_level(items, |item| item.bidi_level.to_u8()),
        }
    }

    lines.lines.push(LineData {
        item_range: start_item_idx..end_item_idx,
        base_level,
        text_range: text_start..text_end,
        max_advance,
        break_reason,
        num_justification_opportunities,
        justification: Justification {
            justification_end_cluster,
            ..Justification::NONE
        },
        metrics: LineMetrics {
            indent: line_indent,
            advance: state.x,
            hanging_advance,
            ..Default::default()
        },
        aligned_subtree_offsets: 0..0,
        fits_width: false,
    });

    // Reset state for the new line
    if committed_text_run {
        state.clusters.start = state.clusters.end;
    }

    state.items.start = match last_item_kind {
        // For text runs, the first item of line N+1 needs to be the SAME as
        // the last item for line N. This is because the item (if it a text run
        // may be split across the two lines with some clusters in line N and some
        // in line N+1). The item is later filtered out (see `continue` in loop above)
        // if there are not actually any clusters in line N+1.
        LayoutItemKind::TextRun => state.items.end.saturating_sub(1),
        // Inline boxes cannot be spread across multiple lines, so we should set
        // the first item of line N+1 to be the item AFTER the last item in line N.
        LayoutItemKind::InlineBox => state.items.end,
    };
}

/// Returns the advance of the whitespace hanging past the end of the line made up of `line_items`,
/// the index one past its logically last shaped cluster that's eligible for justification (see
/// [`Justification::justification_end_cluster`]), and the number of justification opportunities
/// that are no longer eligible, as they are at or beyond that cluster.
///
/// `line_items` must be in logical order.
///
/// `overflow` is the advance by which the line's content overflows the available width (including
/// all of its trailing whitespace). Following CSS Text 4 § 9.2, conditionally hanging whitespace
/// only hangs as far as it overflows the available width. Pass [`f32::INFINITY`] to hang
/// conditional whitespace in full.
///
/// See the module-level docs of [`crate::layout::whitespace`] for an explanation of how
/// conditionally and unconditionally hanging whitespace are determined; in short, we can treat the
/// trailing whitespace as being a suffix of conditionally hanging whitespace preceded by
/// unconditionally hanging whitespace (and either can be empty). If the conditionally hanging
/// suffix hangs in full, the unconditionally hanging whitespace hangs in full.
///
/// RINCH (rinch #3249): and, last, the advance of that conditionally hanging suffix, `None`
/// when the line ends in none: what of the result depends on `overflow`.
//
// Note: This runs once per line, but it called in the line breaker's per-atom loop. The compiler
// sometimes decides to inline it, which (as of writing) makes the line breaker 5-10% slower.
#[inline(never)]
fn hanging_whitespace<B: Brush>(
    layout: &Layout<B>,
    base_level: BidiLevel,
    line_items: &[LineItemData],
    overflow: f32,
) -> (f32, u32, u32, Option<f32>) {
    let mut hanging_whitespace_advance = 0.;
    // Atoms with shaped clusters before this index may be stretched by justification.
    let mut justification_end_cluster = u32::MAX;
    let mut hanging_opportunities = 0;
    // Following CSS Text 4 § 4.3.2, a sequence of whitespace with `WhiteSpaceCollapse::Preserve`
    // directly preceding a forced line break hangs conditionally. All other whitespace hangs
    // unconditionally. Note that, in particular, a sequence of `WhiteSpaceCollapse::Preserve`
    // preceding a sequence of unconditionally hanging whitespace, also hangs unconditionally.
    //
    // Conditionally hanging whitespace hangs only as far as it overflows.
    //
    // Following CSS Text 4 § 9.2, unconditionally hanging whitespace before conditionally hanging
    // whitespace, hangs only if the conditionally hanging whitespace hangs in full.
    let mut in_conditional_suffix = true;
    let mut conditional_advance: Option<f32> = None;

    'items: for line_item in line_items.iter().rev() {
        match line_item.kind {
            LayoutItemKind::InlineBox => {
                let item = &layout.data.inline_boxes[line_item.index].inline_box;

                // RINCH (rinch #3870): on a line whose edges stand around what their elements hold,
                // white space at the line's end is outside an end edge pushed after it.
                let is_inside = |edges: &EdgeElements| edges.is_inside_trailing(line_item.index);
                if layout.data.inline_edges.as_deref().is_some_and(is_inside) {
                    continue;
                }

                // Inline boxes don't hang.
                if item.kind == InlineBoxKind::InFlow {
                    break;
                }
            }
            LayoutItemKind::TextRun => {
                // Trailing whitespace can only hang if it ends up at the line's end edge after bidi
                // reordering. RINCH (rinch #2594): `reset_trailing_whitespace_levels` (UAX #9 L1)
                // has put the line's trailing whitespace at the paragraph's level, so an item at
                // another level ends in something that is not whitespace.
                if line_item.bidi_level != base_level {
                    break;
                }

                let effective_spacing = EffectiveSpacing::new(
                    layout.data.runs[line_item.index].spacing,
                    Justification::NONE,
                );
                let slice = layout
                    .data
                    .shaped_text
                    .run_slice(line_item.index as u32)
                    .narrow(line_item.shaped_cluster_range.clone());

                for atom in slice.atoms_end().rev() {
                    let (hanging, all_hang) = atom_hanging_advance(
                        slice,
                        &atom,
                        &layout.data.styles,
                        effective_spacing,
                        line_item.is_rtl(),
                    );
                    let whitespace = atom.characters()[0].whitespace();
                    if in_conditional_suffix && whitespace != Whitespace::Newline {
                        // The atom hangs from its logical end, so use the last cluster's style to
                        // decide whether it hangs conditionally.
                        let last_cluster = atom.shaped_clusters().last().unwrap();
                        if layout.data.styles[last_cluster.style_index as usize]
                            .white_space_collapse
                            == WhiteSpaceCollapse::Preserve
                        {
                            *conditional_advance.get_or_insert(0.) += hanging;
                        } else {
                            in_conditional_suffix = false;
                            // A conditionally hanging atom that fits (including one with a
                            // non-positive advance) doesn't hang, and so whitespace before it isn't
                            // at the line's end.
                            if conditional_advance
                                .is_some_and(|advance| advance <= 0. || advance > overflow)
                            {
                                break 'items;
                            }
                        }
                    }
                    hanging_whitespace_advance += hanging;
                    // Justification can't stretch within an atom, so it stops at the start of the
                    // last atom that hangs in its entirety or only partially.
                    justification_end_cluster = atom.shaped_clusters_range().start;
                    if is_word_separator(whitespace) {
                        hanging_opportunities += 1;
                    }
                    if !all_hang {
                        break 'items;
                    }
                }
            }
        }
    }

    if let Some(advance) = conditional_advance {
        hanging_whitespace_advance -= advance - advance.min(overflow).max(0.);
    }

    (
        hanging_whitespace_advance,
        justification_end_cluster,
        hanging_opportunities,
        conditional_advance,
    )
}

/// RINCH (rinch #2594): UAX #9 rule L1 for the line whose items are `line_items[start..]`, in
/// logical order: the whitespace at the line's end — spaces, tabs and other space separators (not a
/// no-break space, class CS), with the zero-width atoms among them (bidi controls, which X9
/// removed and which take a neighbour's level) — is reset to the paragraph's level, splitting the
/// text item it ends. A line of Hebrew in a left-to-right paragraph then ends in its own spaces at
/// the right, where they hang (`hanging_whitespace` hangs only items at the paragraph's level),
/// rather than at the Hebrew's visual left, inside the line; Chrome applies L1 too.
///
/// An inline element's edge boxes among the whitespace do not end it (rinch #3870). Returns where
/// the items that are only trailing whitespace, and boxes among it, start.
fn reset_trailing_whitespace_levels<B: Brush>(
    layout: &Layout<B>,
    base: BidiLevel,
    line_items: &mut Vec<LineItemData>,
    start: usize,
) -> usize {
    let shaped_text = &layout.data.shaped_text;
    let trailing = |atom: &Atom<'_>| match atom.characters()[0].whitespace() {
        Whitespace::Space
        | Whitespace::IdeographicSpace
        | Whitespace::OtherSpaceSeparator
        | Whitespace::Tab
        | Whitespace::Newline => true,
        Whitespace::None => atom.advance() == 0.,
        Whitespace::NoBreakSpace | Whitespace::ControlWhitespace => false,
    };
    let mut idx = line_items.len();
    while idx > start {
        idx -= 1;
        let item = &line_items[idx];
        if item.kind == LayoutItemKind::InlineBox {
            let edges = layout.data.inline_edges.as_deref();
            if layout.data.inline_boxes[item.index].inline_box.kind == InlineBoxKind::InFlow
                && !edges.is_some_and(|edges| edges.is_edge(item.index))
            {
                return idx + 1;
            }
            continue;
        }
        if item.shaped_cluster_range.is_empty() {
            continue;
        }
        let slice = shaped_text
            .run_slice(item.index as u32)
            .narrow(item.shaped_cluster_range.clone());
        // The first cluster of the item's trailing whitespace.
        let mut from = item.shaped_cluster_range.end;
        for atom in slice.atoms_end().rev() {
            if !trailing(&atom) {
                break;
            }
            from = atom.shaped_clusters_range().start;
        }
        if from == item.shaped_cluster_range.end {
            return idx + 1;
        }
        if item.bidi_level != base {
            if from == item.shaped_cluster_range.start {
                line_items[idx].bidi_level = base;
            } else {
                let char_at =
                    |cluster: u32| shaped_text.shaped_clusters()[cluster as usize].chars_start();
                let split = slice.text_byte_at(char_at(from));
                let mut tail = line_items[idx].clone();
                let head = &mut line_items[idx];
                head.shaped_cluster_range.end = from;
                head.text_range.end = split;
                tail.shaped_cluster_range.start = from;
                tail.text_range.start = split;
                tail.bidi_level = base;
                line_items.insert(idx + 1, tail);
                return idx + 1;
            }
        } else if from != item.shaped_cluster_range.start {
            return idx + 1;
        }
    }
    start
}

/// Reorder items within line according to the bidi levels of the items
pub(crate) fn reorder_by_level<T>(runs: &mut [T], level_of: impl Fn(&T) -> u8) {
    let run_count = runs.len();

    // Find the max level and the min *odd* level
    let mut max_level = 0;
    let mut lowest_odd_level = 255;
    for run in runs.iter() {
        let level = level_of(run);
        let is_odd = level & 1 != 0;

        // Update max level
        if level > max_level {
            max_level = level;
        }

        // Update min odd level
        if is_odd && level < lowest_odd_level {
            lowest_odd_level = level;
        }
    }

    // Iterate over bidi levels
    for level in (lowest_odd_level..=max_level).rev() {
        // Iterate over text runs
        let mut i = 0;
        while i < run_count {
            if level_of(&runs[i]) >= level {
                let mut end = i + 1;
                while end < run_count && level_of(&runs[end]) >= level {
                    end += 1;
                }

                runs[i..end].reverse();
                i = end;
            }
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{BoxMetrics, BreakerState};

    #[test]
    fn subtree_extents_restored_at_break_opportunities() {
        let metrics = BoxMetrics {
            ascent: 6.,
            descent: 2.,
            over: 6.,
            under: 2.,
        };
        for emergency in [false, true] {
            let mut state = BreakerState::default();
            let add_box = |state: &mut BreakerState, baseline_offset| {
                state
                    .line
                    .box_metrics
                    .add_box(1, baseline_offset, metrics, &mut state.subtrees);
            };
            let subtree_height =
                |state: &BreakerState| state.subtrees.current()[0].line_box.height();

            add_box(&mut state, 0.);
            add_box(&mut state, 1.);
            state.mark_line_break_opportunity();
            add_box(&mut state, 4.);
            state.mark_emergency_break_opportunity();
            add_box(&mut state, -4.);
            assert_eq!(state.line.box_metrics.line_height(), 16.);
            assert_eq!(subtree_height(&state), 16.);
            assert_eq!(state.subtrees.current().len(), 1);

            let boundary = if emergency {
                state.emergency_boundary.take().unwrap()
            } else {
                state.prev_boundary.take().unwrap()
            };
            state.reset_to(boundary);
            let expected = if emergency { 12. } else { 9. };
            assert_eq!(state.line.box_metrics.line_height(), expected);
            assert_eq!(subtree_height(&state), expected);
            assert_eq!(state.subtrees.current().len(), 1);
        }
    }
}
