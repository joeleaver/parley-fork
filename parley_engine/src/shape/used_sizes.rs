// Copyright 2026 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

//! RINCH (rinch #3781): the used sizes a `font-size-adjust` gave, kept across layouts.
//!
//! Finding one ([`FontSizeAdjust::used_size`]) reads the face's metrics three times, each at a
//! new variation location, which costs far more than shaping a short run. A page of paragraphs
//! in one font and a few sizes asks for the same few answers in every layout, so a context that
//! outlives its layouts keeps the answers: one per font, synthesis, variations, size, device
//! scale, optical sizing and adjustment, the least recently used going first once
//! [`UsedSizes::CAPACITY`] are kept. A font is its blob's id, which no other data has, so an
//! answer never goes stale.

use alloc::vec::Vec;

use linebender_resource_handle::FontData;
use parlance::FontVariation;

use super::size_adjust::{FontSizeAdjust, UsedSize};

/// The used sizes found, most recently used last (module docs).
#[derive(Clone, Default)]
pub struct UsedSizes {
    entries: Vec<Entry>,
    /// The used sizes searched for, since [`Self::take_searches`].
    searches: u64,
}

#[derive(Clone)]
struct Entry {
    blob: u64,
    index: u32,
    synthesis: fontique::Synthesis,
    variations: Vec<FontVariation>,
    size: u32,
    device_scale: u32,
    optical_sizing: bool,
    adjust: FontSizeAdjust,
    used: UsedSize,
}

impl Entry {
    #[expect(
        clippy::too_many_arguments,
        reason = "the key is the search's arguments"
    )]
    fn is(
        &self,
        adjust: FontSizeAdjust,
        font: &FontData,
        synthesis: fontique::Synthesis,
        variations: &[FontVariation],
        size: f32,
        device_scale: f32,
        optical_sizing: bool,
    ) -> bool {
        self.size == size.to_bits()
            && self.blob == font.data.id()
            && self.index == font.index
            && self.device_scale == device_scale.to_bits()
            && self.optical_sizing == optical_sizing
            && same_adjust(self.adjust, adjust)
            && self.synthesis == synthesis
            && self.variations.len() == variations.len()
            && self
                .variations
                .iter()
                .zip(variations)
                .all(|(a, b)| a.tag == b.tag && a.value.to_bits() == b.value.to_bits())
    }
}

/// The same basis and factor, bit for bit (a NaN factor is one key, as it is one answer).
fn same_adjust(a: FontSizeAdjust, b: FontSizeAdjust) -> bool {
    core::mem::discriminant(&a) == core::mem::discriminant(&b)
        && a.factor().to_bits() == b.factor().to_bits()
}

impl core::fmt::Debug for UsedSizes {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("UsedSizes")
            .field("entries", &self.entries.len())
            .field("searches", &self.searches)
            .finish()
    }
}

impl UsedSizes {
    /// The answers kept.
    pub const CAPACITY: usize = 64;

    /// [`FontSizeAdjust::used_size`], answered from the kept answers when it was asked before.
    pub fn used_size(
        &mut self,
        adjust: FontSizeAdjust,
        font: &FontData,
        synthesis: fontique::Synthesis,
        variations: &[FontVariation],
        size: f32,
        device_scale: f32,
        optical_sizing: bool,
    ) -> UsedSize {
        let found = self.entries.iter().rposition(|e| {
            e.is(
                adjust,
                font,
                synthesis,
                variations,
                size,
                device_scale,
                optical_sizing,
            )
        });
        if let Some(at) = found {
            // Most recently used last.
            self.entries[at..].rotate_left(1);
            return self.entries[self.entries.len() - 1].used;
        }
        self.searches += 1;
        let used = adjust.used_size(
            font,
            synthesis,
            variations,
            size,
            device_scale,
            optical_sizing,
        );
        if self.entries.len() == Self::CAPACITY {
            self.entries.remove(0);
        }
        self.entries.push(Entry {
            blob: font.data.id(),
            index: font.index,
            synthesis,
            variations: variations.to_vec(),
            size: size.to_bits(),
            device_scale: device_scale.to_bits(),
            optical_sizing,
            adjust,
            used,
        });
        used
    }

    /// The used sizes searched for (the questions not answered from the kept answers) since the
    /// last call.
    pub fn take_searches(&mut self) -> u64 {
        core::mem::take(&mut self.searches)
    }
}
