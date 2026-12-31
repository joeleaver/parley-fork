// Copyright 2026 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! rinch-patch (rinch #3870): where an inline element's edge boxes are on a line of mixed
//! directions (`TreeBuilder::set_inline_edges`), against Chrome 159's lines of the same markup.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::utils::ColorBrush;
use super::utils::fonts::{FONT_FAMILY_LIST, create_font_context};
use crate::editing::Cursor;
use crate::layout::LineItem;
use crate::{
    Affinity, BaseDirection, FontFamily, InlineBox, InlineBoxKind, InlineEdges, Layout,
    LayoutContext, LineHeight, PositionedLayoutItem, TextStyle, VerticalAlign, WhiteSpaceCollapse,
};

use BaseDirection::{Ltr, Rtl};

/// The Hebrew letter a Greek one of the markup stands for, so that a line reads in this file in
/// the order it is written in.
fn hebrew(c: char) -> char {
    match c {
        'α'..='θ' => char::from_u32(c as u32 - 'α' as u32 + 0x5d0).unwrap(),
        c => c,
    }
}

fn inline_box(id: usize, kind: InlineBoxKind, width: f32) -> InlineBox {
    InlineBox {
        id: id as u64,
        kind,
        index: 0,
        width,
        height: 0.,
        baseline: None,
        vertical_align: VerticalAlign::BASELINE,
    }
}

/// `markup` laid out, each line in visual order. In the markup `[a` and `a]` are the left and
/// right edges of element `a`, the first of the two starting it, `(a` and `a)` its start and end
/// where it has no edge, `#` an atomic inline, `~` a float and `^`
/// an empty element with no edges. A line reads the same way, without
/// the edgeless ends, floats, empty elements and bidi controls, `_` for a space and `|` between lines.
fn lines(base: BaseDirection, keeps_trailing_spaces: bool, markup: &str) -> String {
    let (layout, names, text) = build(base, keeps_trailing_spaces, markup);
    let mut out = String::new();
    for (n, line) in layout.lines().enumerate() {
        if n > 0 {
            out.push('|');
        }
        let mut run_at = None;
        let mut x = None;
        for item in line.items() {
            match item {
                PositionedLayoutItem::InlineBox(b) => {
                    if b.kind == InlineBoxKind::InFlow {
                        assert!(
                            x.is_none_or(|x: f32| (b.x - x).abs() < 0.01),
                            "a box where the item before it ends"
                        );
                        x = Some(b.x + b.width);
                    }
                    out.push_str(&names[b.id as usize]);
                }
                PositionedLayoutItem::GlyphRun(run) => {
                    x = Some(run.offset() + run.advance());
                    if run_at == Some(run.run().index()) {
                        continue;
                    }
                    run_at = Some(run.run().index());
                    for cluster in run.run().visual_clusters() {
                        for c in text[cluster.text_range()].chars() {
                            out.push(match c {
                                ' ' => '_',
                                '\n' | '\u{2066}'..='\u{2069}' | '\u{202a}'..='\u{202e}' => {
                                    continue;
                                }
                                '\u{5d0}'..='\u{5d7}' => {
                                    char::from_u32(c as u32 - 0x5d0 + 'α' as u32).unwrap()
                                }
                                c => c,
                            });
                        }
                    }
                }
            }
        }
    }
    out
}

/// The layout of `markup`, what each inline box is written as, and the text.
fn build(
    base: BaseDirection,
    keeps_trailing_spaces: bool,
    markup: &str,
) -> (Layout<ColorBrush>, Vec<String>, String) {
    let mut fcx = create_font_context();
    let mut lcx: LayoutContext<ColorBrush> = LayoutContext::new();
    let root = TextStyle {
        font_family: FontFamily::from(FONT_FAMILY_LIST),
        font_size: 20.,
        line_height: LineHeight::Absolute(30.),
        white_space_collapse: WhiteSpaceCollapse::Preserve,
        ..TextStyle::default()
    };
    let mut builder = lcx.tree_builder(&mut fcx, 1., false, &root);
    builder.set_base_direction(base);
    let mut names: Vec<String> = Vec::new();
    let mut edges: Vec<InlineEdges> = Vec::new();
    let mut open: Vec<(char, usize)> = Vec::new();
    let mut len = 0;
    let mut chars = markup.chars().peekable();
    while let Some(c) = chars.next() {
        // `(edge, left, element)`.
        let end = match c {
            '[' | '(' => Some((c == '[', true, chars.next().unwrap())),
            c if matches!(chars.peek(), Some(']' | ')')) => {
                Some((chars.next() == Some(']'), false, c))
            }
            _ => None,
        };
        let Some((edge, left, name)) = end else {
            if matches!(c, '#' | '~' | '^') {
                let (kind, name) = match c {
                    '#' => (InlineBoxKind::InFlow, "#"),
                    '^' => (InlineBoxKind::Strut, ""),
                    _ => (InlineBoxKind::OutOfFlow, ""),
                };
                builder.push_inline_box(inline_box(names.len(), kind, 10.));
                names.push(name.into());
            } else {
                let c = hebrew(c);
                builder.push_text(c.encode_utf8(&mut [0; 4]));
                len += c.len_utf8();
            }
            continue;
        };
        let index = edge.then_some(names.len());
        let closes = open.last().is_some_and(|o| o.0 == name);
        let of = if closes {
            open.pop().unwrap().1
        } else {
            open.push((name, edges.len()));
            edges.push(InlineEdges {
                text: len..len,
                boxes: names.len()..names.len(),
                is_rtl: !left,
                left: None,
                right: None,
                keeps_trailing_spaces,
            });
            edges.len() - 1
        };
        if edge {
            builder.push_inline_box(inline_box(names.len(), InlineBoxKind::InFlow, 7.));
            names.push(match left {
                true => ['[', name].iter().collect(),
                false => [name, ']'].iter().collect(),
            });
            if left {
                edges[of].left = index;
            } else {
                edges[of].right = index;
            }
        }
        if closes {
            edges[of].text.end = len;
            edges[of].boxes.end = names.len();
        }
    }
    builder.set_inline_edges(&edges);
    let (mut layout, text) = builder.build();
    layout.break_all_lines(None);
    (layout, names, text)
}

#[track_caller]
fn check(cases: &[(BaseDirection, &str, &str)]) {
    for &(base, markup, expected) in cases {
        assert_eq!(lines(base, true, markup), expected, "{base:?} {markup}");
    }
}

#[test]
fn an_edge_is_beside_what_its_element_holds() {
    check(&[
        (Rtl, "a[AbA]", "a[AbA]"),
        (Rtl, "a[AbA]c", "a[AbA]c"),
        (Ltr, "abc [AαβγA]", "abc_[AγβαA]"),
        (Rtl, "abc [AαβγA]", "[AγβαA]_abc"),
        (Ltr, "αβγ[AδεζA]", "[AζεδA]γβα"),
        // Content of two directions, and content the line splits.
        (Ltr, "x [Aabc αβγA] y", "x_[Aabc_γβαA]_y"),
        (Rtl, "[Aabc αβγA]", "[Aγβα_abcA]"),
        (Ltr, "δε [Aabc αβγA] δε", "εδ_[Aabc_εδ_γβαA]"),
        (Rtl, "x [Aabc αβγA] y", "y_[Aγβα_x_abcA]"),
        // A right-to-left element starts at its right edge.
        (Ltr, "x A]ab\ncd[A y", "x_abA]|[Acd_y"),
        (Ltr, "x A]ab(A y", "x_abA]_y"),
        // An atomic inline is content.
        (Ltr, "αβγ [A#A] δε", "εδ_[A#A]_γβα"),
        (Ltr, "ab[Aαβγ#A]", "ab[Aγβα#A]"),
    ]);
}

#[test]
fn an_inner_elements_edges_are_inside_its_parents() {
    check(&[
        (Rtl, "a[Ab[BcB]A]", "a[Ab[BcB]A]"),
        (Ltr, "αβγ[Aδ[BεB]A]", "[A[BεB]δA]γβα"),
        (Ltr, "δε [Ax [Babc αβγB]A] ζη", "εδ_[Ax_[Babc_ηζ_γβαB]A]"),
        (Ltr, "αβγ[AδεA][BζηB]", "[BηζB][AεδA]γβα"),
    ]);
}

#[test]
fn an_edge_is_no_character_to_the_bidi_algorithm() {
    check(&[
        // A separator and a terminator beside a number, across an edge.
        (Ltr, "αβγ 1,[A2A]", "1,[A2A]_γβα"),
        (Ltr, "αβγ $[A12A] x", "$[A12A]_γβα_x"),
        (Ltr, "αβγ [A12A]% δε", "εδ_[A12A]%_γβα"),
        // Isolates, embeddings and overrides.
        (
            Ltr,
            "αβγ \u{2066}[Aδε ab!A]\u{2069} ζη",
            "ηζ_[Aεδ_ab!A]_γβα",
        ),
        (Ltr, "ab \u{202e}[Acd[BefB]A]\u{202c}", "ab_[A[BfeB]dcA]"),
        // The control that ends an embedding is with what follows it (rinch #3983).
        (Rtl, "ab [Ax\u{202b}c\u{202c}A] d", "d_[Aab_xcA]"),
        (Rtl, "ab [A\u{202b}c\u{202c}xA] d", "[AcxA]_d_ab"),
    ]);
}

#[test]
fn an_empty_elements_edges_stand_together() {
    check(&[
        (Ltr, "αβγ[AA]ab", "γβα[AA]ab"),
        (Ltr, "ab[AA]αβγ", "abγβα[AA]"),
        (Ltr, "αβγ[AA]δε", "εδ[AA]γβα"),
        (Ltr, "αβγ[A~A]δε", "εδ[AA]γβα"),
        (Rtl, "[AA]", "[AA]"),
        (Ltr, "αβγ[AA][BB]δε", "εδ[BB][AA]γβα"),
        (Ltr, "αβγ[A[BB][CC]A]δε", "εδ[A[CC][BB]A]γβα"),
        // It is content of its parent.
        (Ltr, "αβγ[Aδε[BB]A]ab", "[Aεδγβα[BB]A]ab"),
        // At a line's end it is at the paragraph's level.
        (Ltr, "αβγ[AA]", "γβα[AA]"),
        (Ltr, "αβγ[AA][BB]", "γβα[AA][BB]"),
        (Ltr, "αβγ[AA] ", "γβα[AA]_"),
        (Rtl, "abc[AA] ", "_[AA]abc"),
        (Ltr, "αβγ[AA]\nδε", "γβα[AA]|εδ"),
    ]);
}

#[test]
fn an_edge_on_one_side_cuts_the_text_at_the_other() {
    check(&[
        (Ltr, "[AαβγA)δε", "εδ[Aγβα"),
        (Ltr, "δε(AαβγA]ζη", "ηζγβαA]εδ"),
        (Ltr, "δε [Aabc αβγA) δε z", "εδ_[Aabc_εδ_γβα_z"),
        (Ltr, "δε (Aαβγ abcA] δε z", "γβα_εδ_abcA]_εδ_z"),
        (Ltr, "ab[AA)αβγ", "abγβα[A"),
    ]);
}

#[test]
fn trailing_white_space_is_the_elements_only_where_it_is_kept() {
    check(&[
        (Ltr, "ab [Aαβγ  A]", "ab_[Aγβα__A]"),
        (Ltr, "ab [AαβγA]  ", "ab_[AγβαA]__"),
        (Rtl, "αβγ [Aab  A]", "[A__abA]_γβα"),
    ]);
    assert_eq!(lines(Ltr, false, "ab αβγ [Aδε A]"), "ab_[AεδA]_γβα_");
    // A forced break is the element's.
    assert_eq!(lines(Ltr, false, "αβγ [Aδε\nA]x"), "[Aεδ_γβα|A]x");
}

/// A forced break is outside the edges of the elements that hold it, last on its line in the
/// paragraph's direction: the last thing on a left-to-right line, as the caret after it asks.
#[test]
fn a_forced_break_is_outside_every_edge() {
    let order = |base, markup| -> Vec<String> {
        let (layout, names, text) = build(base, true, markup);
        let line = layout.lines().next().unwrap();
        let mut out: Vec<String> = Vec::new();
        for item in line.items_nonpositioned() {
            match item {
                LineItem::InlineBox(b) => out.push(names[b.id as usize].clone()),
                LineItem::Run(run) => out.push(text[run.text_range()].into()),
            }
        }
        out
    };
    // The edge that ends the element is pushed before the break the element holds.
    assert_eq!(order(Ltr, "a[AbA]\nc α"), ["a", "[A", "b", "A]", "\n"]);
    // One that starts it, right to left: the break is after it, in one run with the text.
    assert_eq!(order(Ltr, "aA]b\nc[A"), ["a", "b", "A]", "\n"]);
    assert_eq!(order(Ltr, "aA]b  \nc[A"), ["a", "b  ", "A]", "\n"]);
    assert_eq!(order(Rtl, "α[Aβ\nA]γ")[..2], ["\n", "[A"]);
    assert_eq!(order(Rtl, "αA]β\nγ[A"), ["\n", "ב", "A]", "א"]);
}

/// An edge that is no box of the layout is no edge, and elements out of order are put in order.
#[test]
fn edges_that_do_not_fit_the_layout_do_not_panic() {
    let mut fcx = create_font_context();
    let mut lcx: LayoutContext<ColorBrush> = LayoutContext::new();
    let root = TextStyle::default();
    let element = |text, boxes, left, right| InlineEdges {
        text,
        boxes,
        is_rtl: false,
        left,
        right,
        keeps_trailing_spaces: false,
    };
    let mut order = |edges: &[InlineEdges]| -> Vec<u64> {
        let mut builder = lcx.tree_builder(&mut fcx, 1., false, &root);
        builder.set_base_direction(Rtl);
        for (id, c) in "abcd".chars().enumerate() {
            builder.push_inline_box(inline_box(id, InlineBoxKind::InFlow, 7.));
            builder.push_text(c.encode_utf8(&mut [0; 4]));
        }
        builder.set_inline_edges(edges);
        let (mut layout, _) = builder.build();
        layout.break_all_lines(None);
        let line = layout.lines().next().unwrap();
        line.items()
            .filter_map(|item| match item {
                PositionedLayoutItem::InlineBox(b) => Some(b.id),
                PositionedLayoutItem::GlyphRun(_) => None,
            })
            .collect()
    };
    let outer = element(0..3, 0..4, Some(0), Some(3));
    let inner = element(1..2, 1..3, Some(1), Some(2));
    assert_eq!(order(&[outer.clone(), inner.clone()]), [0, 1, 2, 3]);
    assert_eq!(order(&[inner, outer]), [0, 1, 2, 3]);
    // Past the boxes, and past the text.
    order(&[element(0..9, 0..9, Some(4), Some(usize::MAX))]);
    order(&[element(9..99, 7..8, Some(7), None)]);
    order(&[]);
}

#[test]
fn left_to_right_text_does_not_keep_its_edges() {
    let (layout, ..) = build(Ltr, true, "ab[AcA]");
    assert!(layout.data.inline_edges.is_none());
    let (layout, ..) = build(Ltr, true, "ab[AαA]");
    assert!(layout.data.inline_edges.is_some());
    // One edge, before the forced break the element holds, or of an empty element.
    let (layout, ..) = build(Ltr, true, "ab(AcA]\nd");
    assert!(layout.data.inline_edges.is_none());
    let (layout, ..) = build(Ltr, true, "ab[AA)cd");
    assert!(layout.data.inline_edges.is_none());
    // A right-to-left element's start is its right edge.
    let (layout, ..) = build(Ltr, true, "abA]c[A");
    assert!(layout.data.inline_edges.is_some());
}

#[test]
fn an_edges_level_says_which_way_the_line_runs_there() {
    let rtl = |base, markup| -> Vec<bool> {
        let (layout, ..) = build(base, true, markup);
        let mut edges: Vec<(u64, bool)> = Vec::new();
        for item in layout.lines().next().unwrap().items() {
            if let PositionedLayoutItem::InlineBox(b) = item {
                edges.push((b.id, b.is_rtl()));
            }
        }
        edges.sort_unstable();
        edges.into_iter().map(|e| e.1).collect()
    };
    // Hebrew in Hebrew starts at the right and ends at the left, whatever the paragraph.
    assert_eq!(rtl(Ltr, "αβγ [AδεA] ζη"), [true, true]);
    // Between Latin it is one left-to-right thing.
    assert_eq!(rtl(Ltr, "ab [AδεA] cd"), [false, false]);
    assert_eq!(rtl(Ltr, "αβγ [AδεA] cd"), [true, false]);
    // The mirror: Latin in a right-to-left paragraph.
    assert_eq!(rtl(Rtl, "αβγ [AabA] cd"), [true, false]);
    assert_eq!(rtl(Rtl, "ab [AcdA]"), [false, true]);
}

#[test]
fn an_empty_element_with_no_edges_is_held_at_the_level_of_what_follows_it() {
    check(&[
        (Rtl, "xαβγ[A^A]ab", "[AA]abγβαx"),
        (Rtl, "x[AαβγA]y", "y[AγβαA]x"),
        (Rtl, "x[Aαβγ^A]y", "[AyγβαA]x"),
        (Rtl, "x[A^αβγA]y", "y[AγβαA]x"),
        (Rtl, "[Aαβγ^A]ab", "[AabγβαA]"),
        (Ltr, "xαβγ[A^A]ab", "xγβα[AA]ab"),
        (Ltr, "αβγ[Aab^A]δεζ", "γβα[AabζεδA]"),
        (Ltr, "αβγ[A^abA]δεζ", "γβα[AabA]ζεδ"),
        (Ltr, "ab[Aαβγ^A]", "ab[AγβαA]"),
    ]);
}

/// A caret is on the line of the text it belongs to, and a point at it selects a position drawn
/// there: beside edges at a line's end, after a forced break, where a line starts with text that
/// runs against the paragraph.
#[test]
fn a_caret_beside_edges_maps_back_to_itself() {
    for base in [Ltr, Rtl] {
        for markup in [
            "a[Am αA]β",
            "a[Aα mA]d",
            "one [Atwo\nA]three",
            "αβ [Aγδ\nA]εζ",
            "α[Ab\nA]cα",
            "a[A[Bα\nB]A]\n[Cb αC]\nαβ",
            "\n[AαA]\n",
            "αβ[Aγ A]b[Bαβ ab 12B]",
            "#12 αβ [Aγ\nA]12 b#",
        ] {
            let (layout, _, text) = build(base, false, markup);
            for at in text.char_indices().map(|(i, _)| i).chain([text.len()]) {
                for affinity in [Affinity::Downstream, Affinity::Upstream] {
                    let caret = |at, affinity| {
                        Cursor::from_byte_index(&layout, at, affinity).geometry(&layout, 0.)
                    };
                    let drawn = caret(at, affinity);
                    let line = text[..at].matches('\n').count();
                    let what = format!("{base:?} {markup:?} {at} {affinity:?} {drawn:?}");
                    assert_eq!((drawn.y0 / 30.).round() as usize, line, "{what}");
                    let (x, y) = (drawn.x0 as f32, drawn.y0 as f32 + 15.);
                    let hit = Cursor::from_point(&layout, x, y);
                    let back = [Affinity::Downstream, Affinity::Upstream]
                        .into_iter()
                        .map(|a| caret(hit.index(), a))
                        .any(|b| (b.x0 - drawn.x0).abs() < 0.1 && b.y0 == drawn.y0);
                    assert!(back, "{what}: {hit:?}");
                }
            }
        }
    }
}
