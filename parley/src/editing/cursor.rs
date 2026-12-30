// Copyright 2025 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use crate::BoundingBox;
use crate::InlineBoxKind;
use crate::layout::{Affinity, BreakReason, Cluster, ClusterSide, Layout, Line, LineItem};
use crate::style::Brush;

/// Defines a position with a text layout.
#[derive(Copy, Clone, PartialEq, Eq, Default, Debug)]
pub struct Cursor {
    pub(crate) index: usize,
    pub(crate) affinity: Affinity,
}

impl Cursor {
    /// Creates a new cursor from the given byte index and affinity.
    pub fn from_byte_index<B: Brush>(layout: &Layout<B>, index: usize, affinity: Affinity) -> Self {
        if let Some(cluster) = Cluster::from_byte_index(layout, index) {
            let index = cluster.text_range().start;
            Self {
                index,
                affinity: if index != 0 {
                    affinity
                } else {
                    // There is no Upstream cluster of the 0 position so we force Downstream affinity.
                    Affinity::Downstream
                },
            }
        } else {
            Self {
                index: layout.data.text_len,
                affinity: Affinity::Upstream,
            }
        }
    }

    /// Creates a new cursor from the given coordinates.
    pub fn from_point<B: Brush>(layout: &Layout<B>, x: f32, y: f32) -> Self {
        let (index, affinity) = if let Some((cluster, side)) = Cluster::from_point(layout, x, y) {
            position_at_cluster(&cluster, side, x)
        } else {
            (layout.data.text_len, Affinity::Downstream)
        };
        Self { index, affinity }
    }

    pub(crate) fn from_cluster<B: Brush>(
        layout: &Layout<B>,
        cluster: Cluster<'_, B>,
        moving_right: bool,
    ) -> Self {
        Self::from_byte_index(
            layout,
            cluster.text_range().start,
            affinity_for_dir(cluster.is_rtl(), moving_right),
        )
    }

    /// Returns the logical text index of the cursor.
    pub fn index(&self) -> usize {
        self.index
    }

    /// Returns the affinity of the cursor.
    ///
    /// This defines the direction from which the cursor entered its current
    /// position and affects the visual location of the rendered cursor.
    pub fn affinity(&self) -> Affinity {
        self.affinity
    }

    /// Returns a new cursor that is guaranteed to be within the bounds of the
    /// given layout.
    #[must_use]
    pub fn refresh<B: Brush>(&self, layout: &Layout<B>) -> Self {
        Self::from_byte_index(layout, self.index, self.affinity)
    }

    /// Returns a new cursor that is positioned at the previous cluster boundary
    /// in visual order.
    #[must_use]
    pub fn previous_visual<B: Brush>(&self, layout: &Layout<B>) -> Self {
        let [left, right] = self.visual_clusters(layout);
        if let (Some(left), Some(right)) = (&left, &right)
            && left.is_soft_line_break()
        {
            if left.is_rtl() && self.affinity == Affinity::Upstream {
                let index = if right.is_rtl() {
                    left.text_range().start
                } else {
                    left.text_range().end
                };
                return Self::from_byte_index(layout, index, Affinity::Downstream);
            } else if !left.is_rtl() && self.affinity == Affinity::Downstream {
                let index = if right.is_rtl() {
                    right.text_range().end
                } else {
                    right.text_range().start
                };
                return Self::from_byte_index(layout, index, Affinity::Upstream);
            }
        }
        if let Some(left) = left {
            let index = if left.is_rtl() {
                left.text_range().end
            } else {
                left.text_range().start
            };
            return Self::from_byte_index(layout, index, affinity_for_dir(left.is_rtl(), false));
        }
        *self
    }

    /// Returns a new cursor that is positioned at the next cluster boundary
    /// in visual order.
    #[must_use]
    pub fn next_visual<B: Brush>(&self, layout: &Layout<B>) -> Self {
        let [left, right] = self.visual_clusters(layout);
        if let (Some(left), Some(right)) = (&left, &right) {
            if left.is_soft_line_break() {
                if left.is_rtl() && self.affinity == Affinity::Downstream {
                    let index = if right.is_rtl() {
                        right.text_range().end
                    } else {
                        right.text_range().start
                    };
                    return Self::from_byte_index(layout, index, Affinity::Upstream);
                } else if !left.is_rtl() && self.affinity == Affinity::Upstream {
                    let index = if right.is_rtl() {
                        right.text_range().end
                    } else {
                        right.text_range().start
                    };
                    return Self::from_byte_index(layout, index, Affinity::Downstream);
                }
            }
            let index = if right.is_rtl() {
                right.text_range().start
            } else {
                right.text_range().end
            };
            return Self::from_byte_index(layout, index, affinity_for_dir(right.is_rtl(), true));
        }
        if let Some(right) = right {
            let index = if right.is_rtl() {
                right.text_range().start
            } else {
                right.text_range().end
            };
            return Self::from_byte_index(layout, index, affinity_for_dir(right.is_rtl(), true));
        }
        *self
    }

    /// Returns a new cursor that is positioned at the next word boundary
    /// in visual order.
    #[must_use]
    pub fn next_visual_word<B: Brush>(&self, layout: &Layout<B>) -> Self {
        let mut cur = *self;
        loop {
            let next = cur.next_visual(layout);
            if next == cur {
                break;
            }
            cur = next;
            let [Some(left), Some(right)] = cur.visual_clusters(layout) else {
                break;
            };
            if left.is_rtl() {
                if left.is_word_boundary() && !left.is_space_or_nbsp() {
                    break;
                }
            } else if right.is_word_boundary() && !left.is_space_or_nbsp() {
                break;
            }
        }
        cur
    }

    /// Returns a new cursor that is positioned at the previous word boundary
    /// in visual order.
    #[must_use]
    pub fn previous_visual_word<B: Brush>(&self, layout: &Layout<B>) -> Self {
        let mut cur = *self;
        loop {
            let next = cur.previous_visual(layout);
            if next == cur {
                break;
            }
            cur = next;
            let [Some(left), Some(right)] = cur.visual_clusters(layout) else {
                break;
            };
            if left.is_rtl() {
                if left.is_word_boundary()
                    && (left.is_space_or_nbsp()
                        || (right.is_word_boundary() && !right.is_space_or_nbsp()))
                {
                    break;
                }
            } else if right.is_word_boundary() && !right.is_space_or_nbsp() {
                break;
            }
        }
        cur
    }

    /// Returns a new cursor that is positioned at the next logical start of a word, skipping over
    /// whitespace.
    ///
    /// If there's no next word, the cursor lands at the end of the text.
    #[must_use]
    pub fn next_logical_word<B: Brush>(&self, layout: &Layout<B>) -> Self {
        let [upstream, downstream] = self.logical_clusters(layout);
        if let Some(mut cluster) = downstream.or(upstream) {
            // `Cluster::next_logical_word` stops at the nearest next cluster marked as word
            // boundary, which can be whitespace. We keep hopping over whitespace boundaries to land
            // on the start of the next "actual" word.
            loop {
                let Some(next) = cluster.next_logical_word() else {
                    return Self::from_byte_index(layout, usize::MAX, Affinity::Downstream);
                };
                cluster = next;
                if !cluster.first_character().is_whitespace() {
                    break;
                }
            }
            // Affine towards the word we land on (e.g., in case of jumping across a soft break, the
            // cursor is attached to the word on the next line).
            return Self::from_byte_index(layout, cluster.text_range().start, Affinity::Downstream);
        }
        *self
    }

    /// Returns a new cursor that is positioned at the previous logical start of a word, skipping
    /// over whitespace.
    ///
    /// If the cursor is currently inside a word, it lands at that word's logical start.
    #[must_use]
    pub fn previous_logical_word<B: Brush>(&self, layout: &Layout<B>) -> Self {
        let [upstream, downstream] = self.logical_clusters(layout);
        if let Some(mut cluster) = downstream.or(upstream) {
            // `Cluster::previous_logical_word` stops at the nearest previous cluster marked as word
            // boundary, which can be whitespace. We keep hopping over whitespace boundaries to land
            // on the start of the preceding "actual" word.
            while let Some(prev) = cluster.previous_logical_word() {
                cluster = prev;
                if !cluster.first_character().is_whitespace() {
                    break;
                }
            }
            // Affine towards the word we land on (e.g., in case of jumping to a soft break, the
            // cursor is attached to the word on the current line).
            return Self::from_byte_index(layout, cluster.text_range().start, Affinity::Downstream);
        }
        *self
    }

    /// Returns a rectangle that represents the visual geometry of the cursor
    /// in layout space.
    ///
    /// The `width` parameter defines the width of the resulting rectangle.
    pub fn geometry<B: Brush>(&self, layout: &Layout<B>, width: f32) -> BoundingBox {
        match self.anchor(layout) {
            Some(CaretAnchor::LineEdge(line, end)) => {
                line_rect(&line, line_edge_x(&line, end), width)
            }
            Some(CaretAnchor::Cluster(cluster, right)) => cursor_rect(&cluster, right, width),
            None => last_line_cursor_rect(layout, width),
        }
    }

    /// RINCH (rinch #3870): the index of the line [`Self::geometry`] draws the cursor on. Line
    /// boxes can overlap, so its y does not name one.
    pub fn line_index<B: Brush>(&self, layout: &Layout<B>) -> Option<usize> {
        match self.anchor(layout) {
            Some(CaretAnchor::LineEdge(line, _)) => Some(line.index as usize),
            Some(CaretAnchor::Cluster(cluster, _)) => Some(cluster.path().line_index()),
            None => layout.len().checked_sub(1),
        }
    }

    /// RINCH (rinch #3870): what the cursor is drawn against: the text it belongs to, on that
    /// text's line, whichever items stand at the ends of the lines. After a hard break that is the
    /// line below it. `None` in a layout with no text.
    fn anchor<'a, B: Brush>(self, layout: &'a Layout<B>) -> Option<CaretAnchor<'a, B>> {
        // RINCH (rinch #2950): at a line's logical edge, beside text of another direction.
        if let Some((line, end)) = line_edge_caret(self, layout) {
            return Some(CaretAnchor::LineEdge(line, end));
        }
        let before = self.upstream_cluster(layout);
        let down = self.downstream_cluster(layout);
        if let Some(hard_break) = before.filter(Cluster::is_hard_line_break) {
            match &down {
                Some(down) if self.affinity == Affinity::Upstream => {
                    return Some(CaretAnchor::Cluster(*down, down.is_rtl()));
                }
                Some(_) => {}
                None => {
                    let last = layout.get(layout.len().checked_sub(1)?)?;
                    if hard_break.path().line_index() != last.index as usize {
                        return Some(CaretAnchor::LineEdge(last, false));
                    }
                    // A break that starts no line, as a paragraph's last `<br>`, has the caret
                    // before it.
                    let index = hard_break.text_range().start;
                    let affinity = Affinity::Downstream;
                    return Self { index, affinity }.anchor(layout);
                }
            }
        }
        let on_one_line =
            |a: &Cluster<'_, B>, b: &Cluster<'_, B>| a.path().line_index() == b.path().line_index();
        let level = |c: &Cluster<'_, B>| c.run().bidi_level();
        // Edges of inline elements can be between the two clusters, or beside them. Where the text
        // runs on in one direction both affinities are one place, after the first.
        let (cluster, trailing) = match (before, down) {
            (Some(up), Some(down)) if on_one_line(&up, &down) && level(&up) == level(&down) => {
                (up, true)
            }
            // Text of a higher level, and the hard break after it.
            (Some(up), Some(down))
                if on_one_line(&up, &down)
                    && level(&up) > level(&down)
                    && is_against_break(&up, Some(&down)) =>
            {
                (down, false)
            }
            // Past an element's edge after text of a higher level, or before the white space a line
            // ends with: against that text.
            (Some(up), Some(down))
                if self.affinity == Affinity::Downstream
                    && on_one_line(&up, &down)
                    && level(&up) > level(&down)
                    && (has_edge_at(layout, self.index) || ends_in_space(&down)) =>
            {
                let is_rtl = down.is_rtl();
                let beside = if is_rtl {
                    down.next_visual()
                } else {
                    down.previous_visual()
                };
                return Some(match beside.filter(|c| on_one_line(c, &down)) {
                    Some(beside) => CaretAnchor::Cluster(beside, !is_rtl),
                    None => CaretAnchor::Cluster(down, is_rtl),
                });
            }
            (Some(up), _) if self.affinity == Affinity::Upstream => (up, true),
            (_, Some(down)) => (down, false),
            (Some(up), None) => (up, true),
            (None, None) => return None,
        };
        let right = trailing != cluster.is_rtl();
        Some(CaretAnchor::Cluster(cluster, right))
    }

    /// Returns the pair of clusters that logically bound the cursor
    /// position.
    ///
    /// The order in the array is upstream followed by downstream.
    pub fn logical_clusters<'a, B: Brush>(
        &self,
        layout: &'a Layout<B>,
    ) -> [Option<Cluster<'a, B>>; 2] {
        let upstream = self
            .index
            .checked_sub(1)
            .and_then(|index| Cluster::from_byte_index(layout, index));
        let downstream = Cluster::from_byte_index(layout, self.index);
        [upstream, downstream]
    }

    /// Returns the pair of clusters that visually bound the cursor
    /// position.
    ///
    /// The order in the array is left followed by right.
    pub fn visual_clusters<'a, B: Brush>(
        &self,
        layout: &'a Layout<B>,
    ) -> [Option<Cluster<'a, B>>; 2] {
        if self.affinity == Affinity::Upstream {
            if let Some(cluster) = self.upstream_cluster(layout) {
                if cluster.is_rtl() {
                    [cluster.previous_visual(), Some(cluster)]
                } else {
                    [Some(cluster), cluster.next_visual()]
                }
            } else if let Some(cluster) = self.downstream_cluster(layout) {
                if cluster.is_rtl() {
                    [None, Some(cluster)]
                } else {
                    [Some(cluster), None]
                }
            } else {
                [None, None]
            }
        } else if let Some(cluster) = self.downstream_cluster(layout) {
            if cluster.is_rtl() {
                [Some(cluster), cluster.next_visual()]
            } else {
                [cluster.previous_visual(), Some(cluster)]
            }
        } else if let Some(cluster) = self.upstream_cluster(layout) {
            if cluster.is_rtl() {
                [None, Some(cluster)]
            } else {
                [Some(cluster), None]
            }
        } else {
            [None, None]
        }
    }

    pub(crate) fn line<B: Brush>(self, layout: &Layout<B>) -> Option<(usize, Line<'_, B>)> {
        // TODO: we're determining the line for the cursor through its rendered position. In case of
        // extreme geometry (like zero line height), this won't work.
        let geometry = self.geometry(layout, 0.0);
        layout.line_for_offset(((geometry.y0 + geometry.y1) / 2.) as f32)
    }

    /// Returns the cluster that logically precedes this cursor, if any.
    pub fn upstream_cluster<B: Brush>(self, layout: &Layout<B>) -> Option<Cluster<'_, B>> {
        self.index
            .checked_sub(1)
            .and_then(|index| Cluster::from_byte_index(layout, index))
    }

    /// Returns the cluster that logically follows this cursor, if any.
    pub fn downstream_cluster<B: Brush>(self, layout: &Layout<B>) -> Option<Cluster<'_, B>> {
        Cluster::from_byte_index(layout, self.index)
    }
}

// ---

/// RINCH (rinch #3870): what a cursor is drawn against.
enum CaretAnchor<'a, B: Brush> {
    /// The start or end (`true`) of the line, in its paragraph's direction.
    LineEdge(Line<'a, B>, bool),
    /// The left or right (`true`) side of the cluster.
    Cluster(Cluster<'a, B>, bool),
}

fn affinity_for_dir(is_rtl: bool, moving_right: bool) -> Affinity {
    match (is_rtl, moving_right) {
        (true, true) | (false, false) => Affinity::Downstream,
        _ => Affinity::Upstream,
    }
}

fn cursor_rect<B: Brush>(cluster: &Cluster<'_, B>, at_end: bool, size: f32) -> BoundingBox {
    let line = cluster.line();
    let mut line_x = cluster.visual_offset().unwrap_or_default();
    if at_end {
        line_x += cluster.advance();
    }
    line_rect(&line, line_x, size)
}

fn line_rect<B: Brush>(line: &Line<'_, B>, line_x: f32, size: f32) -> BoundingBox {
    let metrics = line.metrics();
    BoundingBox::new(
        line_x as f64,
        f32::min(metrics.block_min_coord, metrics.content_block_min_coord) as f64,
        (line_x + size) as f64,
        f32::max(metrics.block_max_coord, metrics.content_block_max_coord) as f64,
    )
}

/// RINCH (rinch #2950): the end of `line`'s text before the hard break that ends it, if one does.
pub(crate) fn line_content_end<B: Brush>(line: &Line<'_, B>) -> usize {
    let range = line.text_range();
    if line.break_reason() == BreakReason::Explicit
        && range.end > range.start
        && let Some(cluster) = Cluster::from_byte_index(line.layout, range.end - 1)
        && cluster.is_hard_line_break()
    {
        return cluster.text_range().start.max(range.start);
    }
    range.end
}

/// RINCH (rinch #2950): `line`'s visual start or end edge (`end`) in its paragraph's direction:
/// where the line's content begins or ends, excluding whitespace that hangs and, unless they are
/// all the line holds, the edges of inline elements there ([`crate::InlineEdges`], rinch #3870):
/// Blink draws the caret at a line's end against the outermost letter, inside its element's
/// padding.
pub(crate) fn line_edge_x<B: Brush>(line: &Line<'_, B>, end: bool) -> f32 {
    let m = line.metrics();
    // The line's advance is that before it is justified.
    let justified = line.data.justification.amount_per_opportunity
        * line.data.num_justification_opportunities as f32;
    let advance = m.advance + justified;
    let at_right = end != line.is_rtl();
    let mut hanging = if end { m.hanging_advance } else { 0. };
    let edge = match (at_right, end) {
        (false, false) => m.offset,
        (true, true) => m.offset + advance - hanging,
        (true, false) => m.offset + advance,
        (false, true) => m.offset + hanging,
    };
    let mut edges = 0.;
    let count = line.len();
    for i in 0..count {
        let index = if at_right { count - 1 - i } else { i };
        match line.item(index) {
            Some(LineItem::InlineBox(b)) if line.is_edge_item(index) => edges += b.width,
            // Out-of-flow boxes and struts take no room.
            Some(LineItem::InlineBox(b)) if b.kind != InlineBoxKind::InFlow => {}
            Some(LineItem::Run(run)) if run.clusters().all(|c| c.is_hard_line_break()) => {}
            Some(LineItem::Run(run))
                if hanging > 0. && run.clusters().all(|c| c.is_space_or_nbsp()) =>
            {
                hanging -= run.advance();
            }
            _ => return if at_right { edge - edges } else { edge + edges },
        }
    }
    edge
}

/// RINCH (rinch #3870): whether an inline element starts or ends at `byte`, with an edge box there.
fn has_edge_at<B: Brush>(layout: &Layout<B>, byte: usize) -> bool {
    layout.data.inline_edges.as_deref().is_some_and(|edges| {
        layout
            .inline_boxes()
            .enumerate()
            .any(|(i, b)| b.index == byte && edges.is_edge(i))
    })
}

/// RINCH (rinch #3870): whether `line`'s text from `cluster` on is white space, which the line ends
/// with.
fn ends_in_space<B: Brush>(cluster: &Cluster<'_, B>) -> bool {
    let line = cluster.path().line_index();
    core::iter::successors(Some(*cluster), Cluster::next_logical)
        .take_while(|c| c.path().line_index() == line)
        .all(|c| c.is_space_or_nbsp())
}

/// RINCH (rinch #3870): whether a caret after `last` is against the hard break `next`, past the
/// edges between, and not against `last`: where `last` runs the paragraph's way at a higher level
/// (digits after right-to-left text, in a left-to-right paragraph) and the line's text ends with it
/// visually too, as Blink draws it.
fn is_against_break<B: Brush>(last: &Cluster<'_, B>, next: Option<&Cluster<'_, B>>) -> bool {
    let line = last.line();
    let is_rtl = line.is_rtl();
    let x = |c: &Cluster<'_, B>| {
        let at = c.visual_offset().unwrap_or_default();
        if is_rtl { at } else { at + c.advance() }
    };
    next.is_some_and(Cluster::is_hard_line_break)
        && last.is_rtl() == is_rtl
        && (x(last) - line_edge_x(&line, true)).abs() < 0.05
}

/// RINCH (rinch #2950): the line `cursor` stands at the logical start or end of, and which, when the
/// text beside it there has a bidi level other than the line's paragraph's. Such a caret is drawn
/// at the line's edge in the paragraph's direction, as Blink draws it: in a right-to-left paragraph
/// a caret before the first letter of `abc` (or of `abc אב`) is at the line's right, its start, not
/// at the `a`'s left, and one after the `c` at its left. Where the levels agree the two are the
/// same place. A caret at a soft wrap goes by its affinity, as everywhere: upstream it ends the
/// line above, downstream it starts the line below. See
/// [`is_against_break`] for a line that ends in a hard break.
pub(crate) fn line_edge_caret<'a, B: Brush>(
    cursor: Cursor,
    layout: &'a Layout<B>,
) -> Option<(Line<'a, B>, bool)> {
    let up = cursor.upstream_cluster(layout);
    let down = cursor.downstream_cluster(layout);
    let other_level = |c: &Cluster<'_, B>| c.run().bidi_level() != c.line().base_level();
    let breaks = |c: &Option<Cluster<'_, B>>| c.as_ref().is_none_or(|c| c.is_hard_line_break());
    if let Some(d) = &down
        && !d.is_hard_line_break()
        && cursor.index == d.line().text_range().start
        && (cursor.affinity == Affinity::Downstream || breaks(&up))
        && other_level(d)
    {
        return Some((d.line(), false));
    }
    if let Some(u) = &up
        && !u.is_hard_line_break()
        && !is_against_break(u, down.as_ref())
        && cursor.index == line_content_end(&u.line())
        && (cursor.affinity == Affinity::Upstream || breaks(&down))
        && other_level(u)
    {
        return Some((u.line(), true));
    }
    None
}

/// RINCH (rinch #2950, #3870): the position a point at `x` on `side` of `cluster` selects, where
/// `cluster` is the one of its line under or nearest the point: the cluster's start or end, by its
/// own direction, but
///
/// - never after a hard break, which is on the next line;
/// - on the outer half of the cluster at either visual end of the line's text (or past it), where
///   its bidi level is not the paragraph's, the line's logical start or end, which is drawn at that
///   edge, as in Blink: left of `abc` in a right-to-left paragraph is after the `c`, and on the
///   `c`'s right half is before the `a`. Edges of inline elements ([`crate::InlineEdges`]) between
///   the text and the line's edge change nothing;
/// - at or past the cluster's side, where that position is drawn elsewhere, the one beside the next
///   cluster, if it is drawn here: past edges of inline elements a caret can be against either.
pub fn position_at_cluster<B: Brush>(
    cluster: &Cluster<'_, B>,
    side: ClusterSide,
    x: f32,
) -> (usize, Affinity) {
    let is_left = side == ClusterSide::Left;
    let own = own_position(cluster, is_left, x);
    let Some((neighbour, at)) = beyond(cluster, is_left, x) else {
        return own;
    };
    let layout = cluster.line().layout;
    let is_drawn_here = |(index, affinity): (usize, Affinity)| {
        let drawn = Cursor { index, affinity }.geometry(layout, 0.);
        (drawn.x0 as f32 - at).abs() < 0.1
    };
    let other = own_position(&neighbour, !is_left, x);
    if !is_drawn_here(own) && is_drawn_here(other) {
        other
    } else {
        own
    }
}

/// The position at the left or right side of `cluster`, or at its line's edge.
fn own_position<B: Brush>(cluster: &Cluster<'_, B>, is_left: bool, x: f32) -> (usize, Affinity) {
    let range = cluster.text_range();
    if let Some(at) = line_edge_hit(cluster, is_left, x) {
        at
    } else if cluster.is_hard_line_break()
        || is_left != cluster.is_rtl()
        || !cluster.is_rtl() && cluster.is_line_break() == Some(BreakReason::Explicit)
    {
        (range.start, Affinity::Downstream)
    } else {
        (range.end, Affinity::Upstream)
    }
}

/// RINCH (rinch #2950, #3870): whether the position at the `right` (or left) side of `cluster` is
/// its line's logical start or end and drawn at that edge of the line, away from the cluster, as
/// the cluster's bidi level is not the paragraph's.
pub(crate) fn is_drawn_at_line_edge<B: Brush>(cluster: &Cluster<'_, B>, right: bool) -> bool {
    let line = cluster.line();
    if cluster.run().bidi_level() == line.base_level() {
        return false;
    }
    let range = cluster.text_range();
    if right == cluster.is_rtl() {
        range.start == line.text_range().start
    } else {
        range.end == line_content_end(&line)
    }
}

/// RINCH (rinch #3870): the cluster beyond the side of `cluster` that `x` is at or past, on the same
/// line, and where that side is.
fn beyond<'a, B: Brush>(
    cluster: &Cluster<'a, B>,
    is_left: bool,
    x: f32,
) -> Option<(Cluster<'a, B>, f32)> {
    let left = cluster.visual_offset()? + cluster.line().metrics().inline_min_coord;
    let (at, is_past, neighbour) = if is_left {
        (left, x <= left + 0.01, cluster.previous_visual())
    } else {
        let right = left + cluster.advance();
        (right, x >= right - 0.01, cluster.next_visual())
    };
    neighbour
        .filter(|n| is_past && n.path().line_index() == cluster.path().line_index())
        .map(|n| (n, at))
}

fn line_edge_hit<B: Brush>(
    cluster: &Cluster<'_, B>,
    is_left: bool,
    x: f32,
) -> Option<(usize, Affinity)> {
    let line = cluster.line();
    if cluster.run().bidi_level() == line.base_level() {
        return None;
    }
    // The left edge is the line's start in a left-to-right paragraph, its end in a right-to-left one.
    let is_end = is_left == line.is_rtl();
    // A line beside a float starts at `inline_min_coord`, which no x here counts.
    let float = line.metrics().inline_min_coord;
    let edge = line_edge_x(&line, is_end) + float;
    let is_past = |at: f32| is_left && x <= at + 0.01 || !is_left && x >= at - 0.01;
    if !cluster.is_outermost(!is_left, is_past(edge)) {
        return None;
    }
    Some(if is_end {
        (line_content_end(&line), Affinity::Upstream)
    } else {
        (line.text_range().start, Affinity::Downstream)
    })
}

fn last_line_cursor_rect<B: Brush>(layout: &Layout<B>, size: f32) -> BoundingBox {
    if let Some(line) = layout.get(layout.len().saturating_sub(1)) {
        let metrics = line.metrics();
        BoundingBox::new(
            metrics.offset as f64,
            f32::min(metrics.block_min_coord, metrics.content_block_min_coord) as f64,
            (metrics.offset + size) as f64,
            f32::max(metrics.block_max_coord, metrics.content_block_max_coord) as f64,
        )
    } else {
        BoundingBox::default()
    }
}
