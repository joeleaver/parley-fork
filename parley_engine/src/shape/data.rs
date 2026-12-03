// Copyright 2026 the Parley Authors
// SPDX-License-Identifier: Apache-2.0 OR MIT

#![expect(missing_docs, reason = "Deferred")]

use core::ops::Range;

use crate::shape::Whitespace;

/// Data for a single character of the source text.
///
/// This is a character in the Unicode scalar value sense, i.e., it corresponds to a single `char`
/// of the source text.
///
/// RINCH (rinch text memory): a layout keeps one of these per character for as long as it lives,
/// so it is eight bytes: the character's [`Whitespace`] class and whether it starts a grapheme are
/// bits of [`Self::flags`] rather than fields of their own (twelve bytes before).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Character {
    pub text_byte_start: u32,
    /// Style index for this character.
    pub style_index: u16,
    /// Properties of this character, its whitespace class and whether it starts a grapheme
    /// included.
    pub flags: CharacterFlags,
}

impl Character {
    /// The byte range of this character in the source text.
    #[inline(always)]
    pub fn text_byte_range(&self) -> Range<usize> {
        self.text_byte_start as usize..self.text_byte_start as usize + self.flags.len_utf8()
    }

    /// Returns if this character is any whitespace.
    #[inline(always)]
    pub fn is_whitespace(self) -> bool {
        self.whitespace() != Whitespace::None
    }

    /// The whitespace class of this character.
    #[inline(always)]
    pub fn whitespace(self) -> Whitespace {
        self.flags.whitespace()
    }

    /// Whether this character begins a grapheme cluster.
    #[inline(always)]
    pub fn is_grapheme_start(self) -> bool {
        self.flags.is_grapheme_start()
    }

    /// Set whether this character begins a grapheme cluster.
    #[inline(always)]
    pub fn set_grapheme_start(&mut self, set: bool) {
        self.flags = self.flags.with_grapheme_start(set);
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) struct ShapedClusterFlags(u16);

impl ShapedClusterFlags {
    const GLYPH_LEN_MASK: u16 = 0x00FF;
    const INLINE_GLYPH: u16 = 1 << 8;
    const GRAPHEME_START: u16 = 1 << 9;
    const SAFE_TO_BREAK_BEFORE: u16 = 1 << 10;
    /// Whether a soft wrap opportunity exists before the cluster's first character.
    const SOFT_WRAP_BEFORE: u16 = 1 << 11;
    /// [`Whitespace`] class of the cluster's first character (3 bits).
    const WHITESPACE_SHIFT: u16 = 12;
    const WHITESPACE_MASK: u16 = 0b111 << Self::WHITESPACE_SHIFT;
    /// RINCH (rinch #2654): the cluster's first character is a soft hyphen (U+00AD).
    const SOFT_HYPHEN: u16 = 1 << 15;

    #[inline(always)]
    pub(crate) const fn new(glyph_len: u8) -> Self {
        Self(glyph_len as u16)
    }

    #[inline(always)]
    pub(crate) const fn with_inline_glyph(mut self, set: bool) -> Self {
        self.0 = self.0 & !Self::INLINE_GLYPH | if set { Self::INLINE_GLYPH } else { 0 };
        self
    }

    #[inline(always)]
    pub(crate) const fn with_grapheme_start(mut self, set: bool) -> Self {
        self.0 = self.0 & !Self::GRAPHEME_START | if set { Self::GRAPHEME_START } else { 0 };
        self
    }

    #[inline(always)]
    pub(crate) const fn with_safe_to_break_before(mut self, set: bool) -> Self {
        self.0 =
            self.0 & !Self::SAFE_TO_BREAK_BEFORE | if set { Self::SAFE_TO_BREAK_BEFORE } else { 0 };
        self
    }

    #[inline(always)]
    pub(crate) const fn with_first_char(
        mut self,
        soft_wrap_opportunity: bool,
        whitespace: Whitespace,
        soft_hyphen: bool,
    ) -> Self {
        self.0 = self.0 & !(Self::SOFT_WRAP_BEFORE | Self::WHITESPACE_MASK | Self::SOFT_HYPHEN)
            | if soft_wrap_opportunity {
                Self::SOFT_WRAP_BEFORE
            } else {
                0
            }
            | ((whitespace as u16) << Self::WHITESPACE_SHIFT)
            | if soft_hyphen { Self::SOFT_HYPHEN } else { 0 };
        self
    }

    #[inline(always)]
    const fn is_soft_hyphen(self) -> bool {
        self.0 & Self::SOFT_HYPHEN != 0
    }

    #[inline(always)]
    const fn is_soft_wrap_opportunity_before(self) -> bool {
        self.0 & Self::SOFT_WRAP_BEFORE != 0
    }

    #[inline(always)]
    const fn whitespace(self) -> Whitespace {
        Whitespace::from_bits((self.0 & Self::WHITESPACE_MASK) >> Self::WHITESPACE_SHIFT)
    }

    #[inline(always)]
    const fn glyph_len(self) -> u8 {
        (self.0 & Self::GLYPH_LEN_MASK) as u8
    }

    #[inline(always)]
    const fn has_inline_glyph(self) -> bool {
        self.0 & Self::INLINE_GLYPH != 0
    }

    #[inline(always)]
    const fn is_grapheme_start(self) -> bool {
        self.0 & Self::GRAPHEME_START != 0
    }

    #[inline(always)]
    const fn is_safe_to_break_before(self) -> bool {
        self.0 & Self::SAFE_TO_BREAK_BEFORE != 0
    }
}

/// A span of characters and the glyphs they shaped into.
///
/// Shaping may reorder, compose, decompose, etc.; there is no finer-grained correspondence between
/// characters and glyphs. For example, a base letter with a combining mark may shape into a single
/// glyph, a single character may shape into multiple glyphs, and a ligature may combine multiple
/// characters into shared glyphs.
///
/// Shaped cluster boundaries are not necessarily [`Grapheme`][crate::Grapheme] boundaries. The
/// shared boundaries are encoded by [`Atom`][crate::Atom]s.
///
/// For more information about clusters, see [HarfBuzz's documentation][harfbuzz].
///
/// [harfbuzz]: https://harfbuzz.github.io/working-with-harfbuzz-clusters.html
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ShapedCluster {
    /// The first of this cluster's characters, an index into
    /// [`ShapedText::characters`](crate::ShapedText::characters).
    ///
    /// RINCH (rinch text memory): only the start is stored. A [`ShapedText`](crate::ShapedText)'s
    /// clusters tile its characters in logical order, so a cluster's characters end where the
    /// next cluster's start (the last cluster's at the end of the characters): see
    /// [`ShapedText::cluster_chars`](crate::ShapedText::cluster_chars) and
    /// [`ShapedSlice::cluster_chars`](crate::ShapedSlice::cluster_chars). That keeps this struct
    /// at 16 bytes (20 with the end), and a layout keeps one a cluster for as long as it lives.
    pub(crate) chars_start: u32,

    /// Style index for this cluster.
    pub style_index: u16,

    /// The index into the glyph array where this cluster's glyphs start.
    ///
    /// If [`Self::has_inline_glyph`] is `true`, this is a glyph identifier instead. For more, see
    /// the documentation on that method.
    pub glyph_offset: u32,

    // /// Number of glyphs in this cluster (0xFF = single glyph stored inline)
    // pub glyph_len: u8,
    pub(crate) flags: ShapedClusterFlags,

    /// Advance width for this cluster
    pub advance: f32,
}

impl ShapedCluster {
    /// RINCH (rinch #2614): this cluster drawn as the single glyph `glyph_id`, `advance` wide and
    /// with no offset (an inline glyph, [`Self::has_inline_glyph`]). Its characters, style and
    /// break properties are kept.
    ///
    /// This is how a soft hyphen at the end of a line draws its hyphen: see
    /// [`ShapedText::set_shaped_cluster`](crate::ShapedText::set_shaped_cluster).
    #[must_use]
    pub fn with_inline_glyph(mut self, glyph_id: u32, advance: f32) -> Self {
        self.glyph_offset = glyph_id;
        self.flags = ShapedClusterFlags(self.flags.0 & !ShapedClusterFlags::GLYPH_LEN_MASK)
            .with_inline_glyph(true);
        self.advance = advance;
        self
    }

    /// The first of this cluster's characters, an index into
    /// [`ShapedText::characters`](crate::ShapedText::characters).
    ///
    /// This is also the character position in the source text (in the Unicode scalar value
    /// sense). Where its characters end is
    /// [`ShapedText::cluster_chars`](crate::ShapedText::cluster_chars)' answer.
    #[inline(always)]
    pub fn chars_start(&self) -> u32 {
        self.chars_start
    }

    /// The number of glyphs of this cluster.
    #[inline(always)]
    pub fn glyph_len(self) -> u8 {
        if self.has_inline_glyph() {
            1
        } else {
            self.flags.glyph_len()
        }
    }

    /// Whether this cluster's glyph is stored inline in [`Self::glyph_offset`].
    ///
    /// This is only possible if [`Self::glyph_len`] is one, and the glyph has no offset.
    /// [`Self::glyph_offset`] then encodes the glyph identifier rather than an index into the glyph
    /// array. The glyph's advance then is this cluster's advance.
    #[inline(always)]
    pub fn has_inline_glyph(self) -> bool {
        self.flags.has_inline_glyph()
    }

    /// Whether this shaped cluster's logical start also starts a grapheme.
    #[inline(always)]
    pub fn is_grapheme_start(self) -> bool {
        self.flags.is_grapheme_start()
    }

    /// Whether breaking logically before this shaped cluster requires reshaping.
    ///
    /// Note that if this shaped cluster does not start a grapheme (see
    /// [`Self::is_grapheme_start`]), you have to reshape regardless of this value.
    #[inline(always)]
    pub fn is_safe_to_break_before(self) -> bool {
        self.flags.is_safe_to_break_before()
    }

    /// Whether a soft wrap opportunity exists before this cluster's first character.
    ///
    /// This is [`Character::flags`]' soft-wrap bit of the cluster's first character,
    /// cached here so that measuring text does not need to touch the character array.
    #[inline(always)]
    pub fn is_soft_wrap_opportunity_before(self) -> bool {
        self.flags.is_soft_wrap_opportunity_before()
    }

    /// The [`Whitespace`] class of this cluster's first character.
    ///
    /// See [`Self::is_soft_wrap_opportunity_before`].
    #[inline(always)]
    pub fn whitespace(self) -> Whitespace {
        self.flags.whitespace()
    }

    /// RINCH (rinch #2654): whether this cluster's first character is a soft hyphen (U+00AD).
    ///
    /// See [`Self::is_soft_wrap_opportunity_before`].
    #[inline(always)]
    pub fn is_soft_hyphen(self) -> bool {
        self.flags.is_soft_hyphen()
    }

    /// The number of graphemes the cluster covering `chars` overlaps.
    pub(crate) fn graphemes_overlapped(characters: &[Character], chars: Range<u32>) -> u32 {
        let start = chars.start as usize + 1;
        let end = chars.end as usize;
        let mut graphemes = 1;
        for character in &characters[start..end] {
            graphemes += u32::from(character.is_grapheme_start());
        }
        graphemes
    }
}

/// Properties of a [`Character`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CharacterFlags(u16);

impl CharacterFlags {
    /// Bits 0..2: the UTF-8 length of the source character minus one.
    ///
    /// (Note the UTF-8 length of any character is between 1 and 4 inclusive.)
    const LEN_UTF8_MASK: u16 = 0b11;
    /// Whether the source character is an emoji.
    const EMOJI: u16 = 1 << 2;
    /// Whether there is a word boundary before the character.
    const WORD_BOUNDARY: u16 = 1 << 3;
    /// Whether there is a soft wrap opportunity before the character.
    const SOFT_WRAP_OPPORTUNITY: u16 = 1 << 4;
    /// RINCH (rinch #2654): whether the source character is a soft hyphen (U+00AD).
    const SOFT_HYPHEN: u16 = 1 << 5;
    /// RINCH (rinch text memory): bits 6..9, the [`Whitespace`] class of the source character.
    const WHITESPACE_SHIFT: u16 = 6;
    const WHITESPACE_MASK: u16 = 0b111 << Self::WHITESPACE_SHIFT;
    /// RINCH (rinch text memory): whether the character begins a grapheme cluster.
    const GRAPHEME_START: u16 = 1 << 9;

    /// The flags of `source_char`. Its [`Whitespace`] class is [`Whitespace::from_char`]'s, and
    /// it starts no grapheme until [`Self::with_grapheme_start`] says it does.
    #[inline(always)]
    pub fn new(source_char: char, is_word_boundary: bool, is_soft_wrap_opportunity: bool) -> Self {
        // TODO: Defer to ICU4X properties (see: https://docs.rs/icu/latest/icu/properties/props/struct.Emoji.html).
        let is_emoji = matches!(source_char as u32, 0x1F600..=0x1F64F | 0x1F300..=0x1F5FF | 0x1F680..=0x1F6FF | 0x2600..=0x26FF | 0x2700..=0x27BF);
        #[expect(
            clippy::cast_possible_truncation,
            reason = "`len_utf8` is between 1 and 4 inclusive"
        )]
        let len_utf8 = source_char.len_utf8() as u16;
        Self(
            (len_utf8 - 1)
                | ((Whitespace::from_char(source_char) as u16) << Self::WHITESPACE_SHIFT)
                | if is_emoji { Self::EMOJI } else { 0 }
                | if is_word_boundary {
                    Self::WORD_BOUNDARY
                } else {
                    0
                }
                | if is_soft_wrap_opportunity {
                    Self::SOFT_WRAP_OPPORTUNITY
                } else {
                    0
                }
                | if source_char == '\u{ad}' {
                    Self::SOFT_HYPHEN
                } else {
                    0
                },
        )
    }

    /// RINCH (rinch #2654): whether the source character is a soft hyphen (U+00AD).
    #[inline(always)]
    pub fn is_soft_hyphen(self) -> bool {
        self.0 & Self::SOFT_HYPHEN != 0
    }

    /// The [`Whitespace`] class of the source character.
    #[inline(always)]
    pub fn whitespace(self) -> Whitespace {
        Whitespace::from_bits((self.0 & Self::WHITESPACE_MASK) >> Self::WHITESPACE_SHIFT)
    }

    /// Whether the character begins a grapheme cluster.
    #[inline(always)]
    pub fn is_grapheme_start(self) -> bool {
        self.0 & Self::GRAPHEME_START != 0
    }

    /// These flags with the grapheme-start bit set to `set`.
    #[inline(always)]
    #[must_use]
    pub fn with_grapheme_start(self, set: bool) -> Self {
        Self(self.0 & !Self::GRAPHEME_START | if set { Self::GRAPHEME_START } else { 0 })
    }

    /// Whether there is a soft wrap opportunity before this character ([UAX #14][line-breaking]).
    ///
    /// Note mandatory breaks (like `\n`) are encoded as [`Whitespace`].
    ///
    /// [line-breaking]: https://www.unicode.org/reports/tr14/
    #[inline(always)]
    pub fn is_soft_wrap_opportunity(self) -> bool {
        self.0 & Self::SOFT_WRAP_OPPORTUNITY != 0
    }

    /// Returns if there is a word boundary before the character.
    #[inline(always)]
    pub fn is_word_boundary(self) -> bool {
        self.0 & Self::WORD_BOUNDARY != 0
    }

    /// Returns if the character is an emoji.
    #[inline(always)]
    pub fn is_emoji(self) -> bool {
        self.0 & Self::EMOJI != 0
    }

    /// Returns the number of bytes the source character would need if encoded in UTF-8.
    ///
    /// That number of bytes is always between 1 and 4, inclusive.
    #[inline(always)]
    pub fn len_utf8(self) -> usize {
        (self.0 & Self::LEN_UTF8_MASK) as usize + 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn character_flags() {
        for (ch, len, emoji) in [
            ('a', 1, false),
            (' ', 1, false),
            ('\t', 1, false),
            ('\r', 1, false),
            ('\n', 1, false),
            ('\u{00e9}', 2, false),
            ('\u{2028}', 3, false),
            ('\u{2600}', 3, true),
            ('\u{1F600}', 4, true),
            ('\u{ad}', 2, false),
        ] {
            for (is_word_boundary, is_soft_wrap_opportunity) in
                [(false, false), (true, false), (false, true), (true, true)]
            {
                let flags = CharacterFlags::new(ch, is_word_boundary, is_soft_wrap_opportunity);
                assert_eq!(flags.len_utf8(), len, "{ch:?}");
                assert_eq!(flags.is_emoji(), emoji, "{ch:?}");
                assert_eq!(flags.is_soft_hyphen(), ch == '\u{ad}', "{ch:?}");
                assert_eq!(flags.is_word_boundary(), is_word_boundary, "{ch:?}");
                assert_eq!(
                    flags.is_soft_wrap_opportunity(),
                    is_soft_wrap_opportunity,
                    "{ch:?}"
                );
            }

            let mut character = Character {
                text_byte_start: 3,
                style_index: 7,
                flags: CharacterFlags::new(ch, false, false).with_grapheme_start(true),
            };
            assert_eq!(character.text_byte_range(), 3..3 + len, "{ch:?}");
            assert_eq!(character.whitespace(), Whitespace::from_char(ch), "{ch:?}");
            assert!(character.is_grapheme_start(), "{ch:?}");
            character.set_grapheme_start(false);
            assert!(!character.is_grapheme_start(), "{ch:?}");
            assert_eq!(character.whitespace(), Whitespace::from_char(ch), "{ch:?}");
            assert_eq!(character.flags.len_utf8(), len, "{ch:?}");
        }
    }

    /// RINCH (rinch text memory): a layout keeps a `Character` per character for as long as it
    /// lives.
    #[test]
    fn per_character_records_are_compact() {
        assert_eq!(size_of::<Character>(), 8);
        assert_eq!(size_of::<ShapedCluster>(), 16);
    }

    #[test]
    fn first_char_flags_round_trip() {
        let soft_wraps = [false, true];
        let whitespaces = [
            Whitespace::None,
            Whitespace::Space,
            Whitespace::NoBreakSpace,
            Whitespace::IdeographicSpace,
            Whitespace::OtherSpaceSeparator,
            Whitespace::Tab,
            Whitespace::Newline,
            Whitespace::ControlWhitespace,
        ];
        for soft_wrap in soft_wraps {
            for (whitespace, soft_hyphen) in whitespaces
                .into_iter()
                .zip([false, true].into_iter().cycle())
            {
                let flags = ShapedClusterFlags::new(3)
                    .with_grapheme_start(true)
                    .with_first_char(soft_wrap, whitespace, soft_hyphen);
                assert_eq!(flags.is_soft_wrap_opportunity_before(), soft_wrap);
                assert_eq!(flags.whitespace(), whitespace);
                assert_eq!(flags.is_soft_hyphen(), soft_hyphen);
                assert_eq!(flags.glyph_len(), 3);
                assert!(flags.is_grapheme_start());
            }
        }
    }
}
