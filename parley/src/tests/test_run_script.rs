// Copyright 2026 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! RINCH (rinch #3157): [`crate::Run::script`], the script a run was shaped with.
//!
//! The script is the run's segment's, resolved over the whole text: a character with no script
//! of its own (digits, punctuation, spaces) takes the script before it, leading ones take the
//! first real script in the text, and a text with no real script is Latin. A guess from the run's
//! own characters would say Common (or Unknown) for a run of digits, which is not what the shaper
//! was given.

use std::string::String;
use std::vec::Vec;

use super::utils::ColorBrush;
use super::utils::fonts::create_font_context;
use crate::{FontFamily, LayoutContext, TextStyle};
use fontique::Script;

const LATIN: Script = Script::from_bytes(*b"Latn");
const GREEK: Script = Script::from_bytes(*b"Grek");
const ARABIC: Script = Script::from_bytes(*b"Arab");

/// Each run of `text` (laid out in `family` on one line) as its text and its script, in text
/// order.
fn run_scripts(text: &str, family: &str) -> Vec<(String, Script)> {
    let mut fcx = create_font_context();
    let root = TextStyle {
        font_family: FontFamily::from(family),
        ..TextStyle::default()
    };
    let mut lcx: LayoutContext<ColorBrush> = LayoutContext::new();
    let mut builder = lcx.tree_builder(&mut fcx, 1.0, false, &root);
    builder.push_text(text);
    let (mut layout, _) = builder.build();
    layout.break_all_lines(None);
    let mut out: Vec<(usize, String, Script)> = layout
        .lines()
        .flat_map(|line| line.runs().collect::<Vec<_>>())
        .map(|run| {
            let range = run.text_range();
            (range.start, String::from(&text[range]), run.script())
        })
        .collect();
    out.sort_by_key(|(start, ..)| *start);
    out.into_iter()
        .map(|(_, text, script)| (text, script))
        .collect()
}

#[test]
fn a_run_reports_its_segments_script() {
    assert_eq!(
        run_scripts("ab αβ", "Roboto"),
        [(String::from("ab "), LATIN), (String::from("αβ"), GREEK)],
        "the space takes the script before it"
    );
}

#[test]
fn characters_without_a_script_take_the_script_before_them() {
    // Digits and a space after Greek are one Greek segment, and so one run.
    assert_eq!(
        run_scripts("αβ 12", "Roboto"),
        [(String::from("αβ 12"), GREEK)]
    );
}

#[test]
fn leading_characters_without_a_script_take_the_first_real_script() {
    assert_eq!(
        run_scripts("12 αβ", "Roboto"),
        [(String::from("12 αβ"), GREEK)]
    );
}

#[test]
fn a_text_with_no_real_script_is_latin() {
    assert_eq!(
        run_scripts("12 34", "Roboto"),
        [(String::from("12 34"), LATIN)]
    );
}

#[test]
fn digits_after_arabic_letters_take_the_arabic_script() {
    // The digits sit at bidi level 2 in the right-to-left paragraph, a segment (and so a run) of
    // their own, and take the script before them.
    let runs = run_scripts("لا 12", "Noto Kufi Arabic");
    assert!(
        runs.iter().any(|(text, _)| text == "12"),
        "the digits are a run of their own: {runs:?}"
    );
    for (text, script) in &runs {
        assert_eq!(*script, ARABIC, "{text:?}");
    }
}
