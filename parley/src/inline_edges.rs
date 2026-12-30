// Copyright 2026 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! RINCH (rinch #3870): where an inline element's edges (the inline boxes that stand for its
//! margin, border and padding) are on a line of mixed directions.

use alloc::vec::Vec;
use core::cmp::Reverse;
use core::ops::Range;

use parlance::BidiLevel;
use parley_engine::shape::Whitespace;

use crate::inline_box::LayoutInlineBox;
use crate::layout::line_break::reorder_by_level;
use crate::layout::{LayoutData, LayoutItemKind, LineItemData};
use crate::style::Brush;
use crate::{InlineBoxKind, LayoutContext};

/// An inline element whose left or right edge takes room on its line: what it holds, and the
/// inline boxes that are its edges ([`TreeBuilder::set_inline_edges`]).
///
/// An edge box takes no part in the bidi algorithm: no character stands for it. On each line its
/// left edge is left of the leftmost thing the element holds there and its right edge right of the
/// rightmost, whatever their levels, and an inner element's edges are inside its parent's. An
/// element that holds nothing on a line has its two edges side by side, at the level of what
/// follows it on the line, or at the paragraph's where nothing but white space does. So has an
/// empty element with no edges (a [`Strut`](InlineBoxKind::Strut) box) inside another. Chrome 159
/// draws them so.
///
/// The forced break that ends a line is content of the elements that hold it, which reach to the
/// line's end in its paragraph's direction. The break itself is outside every edge of the line, at
/// that end: what follows it is on the next line, and so is its caret.
///
/// The bidi level of an edge ([`PositionedInlineBox::bidi_level`]) says which way the line runs
/// where the element starts, for the edge pushed before what it holds, or where it ends, for the
/// one after: the lower of the levels on the two sides of that place. An `is_rtl` one starts at the
/// right, or ends at the left.
///
/// [`PositionedInlineBox::bidi_level`]: crate::layout::PositionedInlineBox::bidi_level
/// [`TreeBuilder::set_inline_edges`]: crate::TreeBuilder::set_inline_edges
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineEdges {
    /// The bytes of the text the element holds.
    pub text: Range<usize>,
    /// The inline boxes the element holds, its own edges and those of the elements in it
    /// included, by the order they were pushed in.
    pub boxes: Range<usize>,
    /// Whether the element's own direction is right to left: its right edge is where it starts, and
    /// is pushed before what it holds, and its left edge is where it ends.
    pub is_rtl: bool,
    /// The box that is its left edge, by the order it was pushed in, if it has one.
    pub left: Option<usize>,
    /// The box that is its right edge, by the order it was pushed in, if it has one.
    pub right: Option<usize>,
    /// Whether white space at a line's end is the element's as other text is (CSS `white-space:
    /// pre-wrap`). Else a line removes it, and the edges are drawn around what comes before it.
    pub keeps_trailing_spaces: bool,
}

impl InlineEdges {
    fn holds(&self, other: &Self) -> bool {
        other.boxes.start >= self.boxes.start && other.boxes.start < self.boxes.end
    }

    /// Whether its edge `index` is where it starts rather than where it ends.
    fn starts_with(&self, index: usize) -> bool {
        (self.left == Some(index)) != self.is_rtl
    }
}

/// The [`InlineEdges`] of a layout, by element and by box.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct EdgeElements {
    /// In document order: an element before those in it.
    elements: Vec<InlineEdges>,
    /// The element each inline box of the layout is an edge of, or `NO_ELEMENT`.
    element_of: Vec<u32>,
}

const NO_ELEMENT: u32 = u32::MAX;

impl EdgeElements {
    /// `boxes`: how many inline boxes the layout has. An edge that is none of them is no edge, and
    /// elements out of document order are put in it.
    #[expect(clippy::cast_possible_truncation, reason = "deferred")]
    pub(crate) fn new(elements: &[InlineEdges], boxes: usize) -> Self {
        let mut elements = elements.to_vec();
        // An element before those in it, where both start at one box.
        let order = |e: &InlineEdges| (e.boxes.start, Reverse(e.boxes.end));
        if !elements.is_sorted_by_key(|e| e.boxes.start) {
            elements.sort_by_key(order);
        }
        for element in &mut elements {
            element.left = element.left.filter(|&edge| edge < boxes);
            element.right = element.right.filter(|&edge| edge < boxes);
        }
        let mut element_of = alloc::vec![NO_ELEMENT; boxes];
        for (i, element) in elements.iter().enumerate() {
            for edge in [element.left, element.right].into_iter().flatten() {
                element_of[edge] = i as u32;
            }
        }
        Self {
            elements,
            element_of,
        }
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        self.elements.capacity() * size_of::<InlineEdges>()
            + self.element_of.capacity() * size_of::<u32>()
    }

    /// Whether inline box `index` is an element's edge.
    pub(crate) fn is_edge(&self, index: usize) -> bool {
        self.element_of[index] != NO_ELEMENT
    }

    /// Whether box `index` is an edge that ends its element and stands inside the white space at
    /// its line's end that the element holds.
    pub(crate) fn is_inside_trailing(&self, index: usize) -> bool {
        let element = self.element_of[index];
        self.elements
            .get(element as usize)
            .is_some_and(|e| !e.starts_with(index) && !e.keeps_trailing_spaces)
    }

    /// Whether an element with an edge starts at its right, whatever the direction of its text.
    pub(crate) fn any_starts_right(&self) -> bool {
        self.elements
            .iter()
            .any(|e| e.is_rtl && (e.left.is_some() || e.right.is_some()))
    }

    fn element(&self, item: &LineItemData) -> Option<u32> {
        (item.kind == LayoutItemKind::InlineBox)
            .then(|| self.element_of[item.index])
            .filter(|e| *e != NO_ELEMENT)
    }

    /// Where the text must be cut into items so that each is inside an element or outside it: the
    /// start and end of each element with an edge on one side only, ascending. An edge box cuts
    /// the text itself.
    pub(crate) fn cuts(&self) -> Vec<usize> {
        let mut cuts: Vec<usize> = self
            .elements
            .iter()
            .filter(|e| e.left.is_none() || e.right.is_none())
            .flat_map(|e| [e.text.start, e.text.end])
            .collect();
        cuts.sort_unstable();
        cuts
    }
}

/// The bidi level of each inline box of `lcx`: the analysis's, which was not told of the edges, and
/// for an edge its paragraph's, until its line is reordered ([`reorder_with_edges`]).
pub(crate) fn box_levels<B: Brush>(lcx: &LayoutContext<B>, edges: &EdgeElements) -> Vec<BidiLevel> {
    let paragraphs = lcx.analysis.paragraphs();
    let mut resolved = lcx.analysis.inline_box_levels().iter().copied();
    let base = |b: &LayoutInlineBox| match paragraphs
        .partition_point(|&(start, _)| start <= b.inline_box.index)
    {
        0 => lcx.analysis.paragraph_level(),
        n => paragraphs[n - 1].1,
    };
    lcx.inline_boxes
        .iter()
        .enumerate()
        .map(|(i, b)| {
            if edges.is_edge(i) {
                base(b)
            } else {
                resolved.next().unwrap_or_else(|| base(b))
            }
        })
        .collect()
}

/// What a line's item is to the elements around it.
#[derive(Clone, Copy, PartialEq)]
enum Holds {
    /// Content: text, an in-flow box.
    Content,
    /// The forced break that ends the line: content, but outside every edge.
    Break,
    /// White space at the line's end.
    TrailingSpaces,
    /// An empty element with no edges (a `Strut` box): held by the elements around it, and like
    /// one with edges at the level of the content after it.
    Strut,
    /// A box that takes no room.
    Nothing,
}

/// What is reordered: an item that is no edge, or the edges of an element that holds nothing on
/// the line, with those of the elements in it.
struct Unit {
    level: BidiLevel,
    kind: UnitKind,
}

enum UnitKind {
    /// An index into the line's items that are no edges.
    Item(usize),
    /// Elements of the line, the outermost first.
    Empty(Range<usize>),
}

/// An element with an edge on the line.
struct OnLine {
    element: u32,
    left: Option<LineItemData>,
    right: Option<LineItemData>,
}

/// Puts one line's items, in logical order and with the levels of rule L1 of UAX #9, in visual
/// order, the edges among them by [`InlineEdges`]. `trailing` is where the line's trailing white
/// space starts in `items`, and `base` its paragraph's level. A forced break is an item of its own
/// ([`split_break`]).
pub(crate) fn reorder_with_edges<B: Brush>(
    data: &LayoutData<B>,
    edges: &EdgeElements,
    items: &mut [LineItemData],
    trailing: usize,
    base: BidiLevel,
) {
    // The edges, by element in document order, and the rest.
    let mut rest: Vec<LineItemData> = Vec::with_capacity(items.len());
    let mut found: Vec<(u32, LineItemData)> = Vec::new();
    let mut rest_trailing = 0;
    for (i, item) in items.iter().enumerate() {
        if i == trailing {
            rest_trailing = rest.len();
        }
        match edges.element(item) {
            Some(element) => found.push((element, item.clone())),
            None => rest.push(item.clone()),
        }
    }
    if trailing >= items.len() {
        rest_trailing = rest.len();
    }
    found.sort_by_key(|f| f.0);
    let mut on_line: Vec<OnLine> = Vec::with_capacity(found.len());
    for (element, item) in found {
        if on_line.last().is_none_or(|e| e.element != element) {
            on_line.push(OnLine {
                element,
                left: None,
                right: None,
            });
        }
        let of = on_line.last_mut().unwrap();
        if edges.elements[element as usize].left == Some(item.index) {
            of.left = Some(item);
        } else {
            of.right = Some(item);
        }
    }
    let element = |i: usize| &edges.elements[on_line[i].element as usize];

    let holds: Vec<Holds> = rest
        .iter()
        .enumerate()
        .map(|(i, item)| item_holds(data, item, i >= rest_trailing))
        .collect();
    let counts = |i: usize, e: &InlineEdges| match holds[i] {
        Holds::Content | Holds::Break | Holds::Strut => true,
        Holds::TrailingSpaces => e.keeps_trailing_spaces,
        Holds::Nothing => false,
    };
    // The items an element holds.
    let held = |e: &InlineEdges| {
        let before = |item: &LineItemData, text: usize, boxes: usize| match item.kind {
            LayoutItemKind::TextRun => item.text_range.start < text,
            LayoutItemKind::InlineBox => item.index < boxes,
        };
        let start = rest.partition_point(|i| before(i, e.text.start, e.boxes.start));
        let end = rest.partition_point(|i| before(i, e.text.end, e.boxes.end));
        start..end.max(start)
    };

    // The elements that hold nothing on the line, each outermost one with where it stands in
    // `rest`.
    let mut empties: Vec<(usize, Range<usize>)> = Vec::new();
    for i in 0..on_line.len() {
        let e = element(i);
        let held = held(e);
        if held.clone().any(|i| counts(i, e)) {
            continue;
        }
        match empties.last_mut() {
            Some((_, outer)) if element(outer.start).holds(e) => outer.end = i + 1,
            _ => empties.push((held.start, i..i + 1)),
        }
    }

    // The units in logical order, each empty element with the level of the content after it.
    let mut units: Vec<Unit> = Vec::with_capacity(rest.len() + empties.len());
    let mut unit_of: Vec<usize> = Vec::with_capacity(rest.len());
    let mut empty_units: Vec<usize> = Vec::with_capacity(empties.len());
    let mut next_empty = 0;
    for i in 0..=rest.len() {
        while next_empty < empties.len() && empties[next_empty].0 <= i {
            empty_units.push(units.len());
            units.push(Unit {
                level: base,
                kind: UnitKind::Empty(empties[next_empty].1.clone()),
            });
            next_empty += 1;
        }
        if let Some(item) = rest.get(i) {
            unit_of.push(units.len());
            units.push(Unit {
                level: item.bidi_level,
                kind: UnitKind::Item(i),
            });
        }
    }
    let mut next = base;
    for unit in units.iter_mut().rev() {
        match unit.kind {
            UnitKind::Item(i) => match holds[i] {
                Holds::Content | Holds::Break | Holds::TrailingSpaces => next = unit.level,
                Holds::Strut => unit.level = next,
                Holds::Nothing => {}
            },
            UnitKind::Empty(_) => unit.level = next,
        }
    }

    let mut visual: Vec<usize> = (0..units.len()).collect();
    reorder_by_level(&mut visual, |&u| units[u].level.to_u8());
    let mut place = alloc::vec![0; units.len()];
    for (at, &unit) in visual.iter().enumerate() {
        place[unit] = at;
    }

    // Everything by its place: at one unit, left edges (the outer element's first), the unit, and
    // right edges (the inner element's first).
    const LEFT: u8 = 0;
    const UNIT: u8 = 1;
    const RIGHT: u8 = 2;
    let mut placed: Vec<(usize, u8, usize, LineItemData)> = Vec::with_capacity(items.len());
    let mut is_empty = alloc::vec![false; on_line.len()];
    for (at, &unit) in visual.iter().enumerate() {
        match &units[unit].kind {
            UnitKind::Item(i) => placed.push((at, UNIT, 0, rest[*i].clone())),
            UnitKind::Empty(range) => {
                is_empty[range.clone()].fill(true);
                let mut inside = Vec::new();
                push_empty(
                    &on_line,
                    &edges.elements,
                    range.clone(),
                    units[unit].level,
                    &mut inside,
                );
                placed.extend(
                    inside
                        .into_iter()
                        .enumerate()
                        .map(|(n, item)| (at, UNIT, n, item)),
                );
            }
        }
    }
    for (i, of) in on_line.iter().enumerate() {
        if is_empty[i] {
            continue;
        }
        let e = element(i);
        let own = held(e).filter(|&i| counts(i, e)).map(|i| unit_of[i]);
        // The empty elements in it are content too.
        let from = empties.partition_point(|(_, range)| range.start < i);
        let inner = (from..empties.len())
            .take_while(|&n| e.holds(element(empties[n].1.start)))
            .map(|n| empty_units[n]);
        // From the leftmost to the rightmost, and from the first to the last in the text.
        let (mut left, mut right) = (usize::MAX, 0);
        let (mut first, mut last) = (usize::MAX, 0);
        for unit in own.chain(inner) {
            let at = place[unit];
            (left, right) = (left.min(at), right.max(at));
            (first, last) = (first.min(unit), last.max(unit));
        }
        debug_assert!(left <= right, "an element that is not empty holds an item");
        // The way the line runs where the element starts, and where it ends.
        let content = |unit: &&Unit| match unit.kind {
            UnitKind::Item(i) => holds[i] != Holds::Nothing,
            UnitKind::Empty(_) => true,
        };
        let outside = |unit: Option<&Unit>| unit.map_or(base, |u| u.level);
        let starts = outside(units[..first].iter().rev().find(content)).min(units[first].level);
        let ends = outside(units[last + 1..].iter().find(content)).min(units[last].level);
        let with_level = |edge: &LineItemData| LineItemData {
            bidi_level: match e.starts_with(edge.index) {
                true => starts,
                false => ends,
            },
            ..edge.clone()
        };
        if let Some(edge) = &of.left {
            placed.push((left, LEFT, i, with_level(edge)));
        }
        if let Some(edge) = &of.right {
            placed.push((right, RIGHT, on_line.len() - i, with_level(edge)));
        }
    }
    placed.sort_by_key(|p| (p.0, p.1, p.2));
    // The elements that hold the break reach to the line's end, but are not around it.
    let is_break = |i: &LineItemData| item_holds(data, i, true) == Holds::Break;
    if rest.last().is_some_and(is_break)
        && let Some(at) = placed.iter().position(|p| is_break(&p.3))
    {
        let item = placed.remove(at);
        let end = if base.is_rtl() { 0 } else { placed.len() };
        placed.insert(end, item);
    }
    debug_assert_eq!(placed.len(), items.len(), "every item is placed once");
    for (slot, (.., item)) in items.iter_mut().zip(placed) {
        *slot = item;
    }
}

/// The edges of the element `range.start` of the line, which holds nothing, around those of the
/// elements in it (the rest of `range`), left to right.
fn push_empty(
    on_line: &[OnLine],
    elements: &[InlineEdges],
    range: Range<usize>,
    level: BidiLevel,
    out: &mut Vec<LineItemData>,
) {
    let at_level = |edge: &LineItemData| LineItemData {
        bidi_level: level,
        ..edge.clone()
    };
    let outer = &on_line[range.start];
    out.extend(outer.left.as_ref().map(at_level));
    let mut inner: Vec<Range<usize>> = Vec::new();
    for i in range.start + 1..range.end {
        let e = &elements[on_line[i].element as usize];
        match inner.last_mut() {
            Some(last) if elements[on_line[last.start].element as usize].holds(e) => {
                last.end = i + 1;
            }
            _ => inner.push(i..i + 1),
        }
    }
    if level.is_rtl() {
        inner.reverse();
    }
    for range in inner {
        push_empty(on_line, elements, range, level, out);
    }
    out.extend(outer.right.as_ref().map(at_level));
}

/// `trailing`: `item` is in the white space at its line's end.
fn item_holds<B: Brush>(data: &LayoutData<B>, item: &LineItemData, trailing: bool) -> Holds {
    match item.kind {
        LayoutItemKind::InlineBox => match data.inline_boxes[item.index].inline_box.kind {
            InlineBoxKind::InFlow => Holds::Content,
            InlineBoxKind::Strut => Holds::Strut,
            _ => Holds::Nothing,
        },
        LayoutItemKind::TextRun if trailing => {
            let clusters = &data.shaped_text.shaped_clusters()
                [item.shaped_cluster_range.start as usize..item.shaped_cluster_range.end as usize];
            if clusters
                .iter()
                .any(|c| c.whitespace() == Whitespace::Newline)
            {
                Holds::Break
            } else {
                Holds::TrailingSpaces
            }
        }
        LayoutItemKind::TextRun => Holds::Content,
    }
}

/// Makes the forced break that ends a line (`items`, in logical order) an item of its own, where
/// white space before it is in its item: the edges of the elements of the line go between them.
#[expect(clippy::cast_possible_truncation, reason = "deferred")]
pub(crate) fn split_break<B: Brush>(
    data: &LayoutData<B>,
    items: &mut Vec<LineItemData>,
    start: usize,
) {
    let Some(at) = items[start..]
        .iter()
        .rposition(|item| item.kind == LayoutItemKind::TextRun)
    else {
        return;
    };
    let at = start + at;
    let range = items[at].shaped_cluster_range.clone();
    let clusters = &data.shaped_text.shaped_clusters()[range.start as usize..range.end as usize];
    let before = clusters
        .iter()
        .rposition(|c| c.whitespace() != Whitespace::Newline)
        .map_or(0, |last| last + 1);
    if before == 0 || before == clusters.len() {
        return;
    }
    let first = range.start + before as u32;
    let split = data
        .shaped_text
        .run_slice(items[at].index as u32)
        .narrow(range)
        .text_byte_at(clusters[before].chars_start());
    let mut tail = items[at].clone();
    let head = &mut items[at];
    head.shaped_cluster_range.end = first;
    head.text_range.end = split;
    tail.shaped_cluster_range.start = first;
    tail.text_range.start = split;
    items.insert(at + 1, tail);
}
