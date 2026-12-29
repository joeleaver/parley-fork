// Copyright 2026 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

use crate::inline_edges::EdgeElements;
use crate::{Brush, Hyphens, LayoutContext, WhiteSpaceCollapse};

use parley_engine::break_overrides::LineBreakOverrideFn;

use parley_engine::{AnalysisOptions, LineBreakConfig};

use parlance::BaseDirection;

pub(crate) fn analyze_text<B: Brush>(
    lcx: &mut LayoutContext<B>,
    text: &str,
    base_direction: BaseDirection,
    line_break_override: Option<&LineBreakOverrideFn>,
    reopened_bidi_controls: &[core::ops::Range<usize>],
    edges: Option<&EdgeElements>,
) {
    let text = if text.is_empty() { " " } else { text };

    // Collect the style runs' line break configurations. Gaps use the default configuration, so
    // only non-default configurations need an entry, and adjacent equal configurations are merged.
    //
    // Separately, collect the `break-spaces` runs, which allow wrapping after each preserved space
    // or tab. Adjacent runs are merged, so that an opportunity is not created before the first
    // space of a sequence spanning a style boundary.
    lcx.line_break.clear();
    lcx.break_spaces.clear();
    lcx.no_hyphens.clear();
    for style_run in lcx.style_runs.iter() {
        let style = &lcx.style_table[style_run.style_index as usize];
        let line_break = LineBreakConfig {
            word_break: style.word_break,
            line_break: style.line_break,
            language: style.locale,
        };
        if line_break != LineBreakConfig::default() {
            match lcx.line_break.last_mut() {
                Some((range, last))
                    if range.end == style_run.range.start && *last == line_break =>
                {
                    range.end = style_run.range.end;
                }
                _ => lcx.line_break.push((style_run.range.clone(), line_break)),
            }
        }
        if style.hyphens == Hyphens::None {
            match lcx.no_hyphens.last_mut() {
                Some(last) if last.end == style_run.range.start => last.end = style_run.range.end,
                _ => lcx.no_hyphens.push(style_run.range.clone()),
            }
        }
        if style.white_space_collapse == WhiteSpaceCollapse::BreakSpaces {
            match lcx.break_spaces.last_mut() {
                Some(last) if last.end == style_run.range.start => last.end = style_run.range.end,
                _ => lcx.break_spaces.push(style_run.range.clone()),
            }
        }
    }

    // RINCH (rinch #2588): the inline boxes take part in the bidi algorithm, as object
    // replacement characters (`AnalysisOptions::inline_boxes`). They are sorted already.
    lcx.inline_box_indices.clear();
    let indices = lcx.inline_boxes.iter().map(|b| b.inline_box.index);
    match edges {
        None => lcx.inline_box_indices.extend(indices),
        // RINCH (rinch #3870): but for an element's edges.
        Some(edges) => lcx.inline_box_indices.extend(
            indices
                .enumerate()
                .filter(|(i, _)| !edges.is_edge(*i))
                .map(|(_, index)| index),
        ),
    }

    let options = AnalysisOptions {
        base_direction,
        line_break: &lcx.line_break,
        break_spaces: &lcx.break_spaces,
        no_hyphens: &lcx.no_hyphens,
        line_break_override,
        inline_boxes: &lcx.inline_box_indices,
        reopened_bidi_controls,
    };
    lcx.analyzer.analyze(text, &options, &mut lcx.analysis);
}
