//! Converts sqlparser locations (1-based line and column, counted in characters) to UTF-16
//! offsets, the unit the editor and JavaScript strings use.

pub(crate) struct LineIndex<'a> {
    text: &'a str,
    /// Byte offset where each line starts.
    line_starts: Vec<usize>,
}

impl<'a> LineIndex<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        let mut line_starts = vec![0];
        line_starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        Self { text, line_starts }
    }

    /// Offsets past the end of the text clamp to its length, so a span from a parser quirk can
    /// never index outside the string on the JavaScript side.
    pub(crate) fn utf16_offset(&self, (line, column): (u64, u64)) -> u32 {
        let line_index = usize::try_from(line.saturating_sub(1)).unwrap_or(usize::MAX);
        let Some(&line_start) = self.line_starts.get(line_index) else {
            return utf16_len(self.text);
        };
        let chars_into_line = usize::try_from(column.saturating_sub(1)).unwrap_or(usize::MAX);
        let prefix_end = self.text[line_start..]
            .char_indices()
            .nth(chars_into_line)
            .map_or(self.text.len(), |(i, _)| line_start + i);
        utf16_len(&self.text[..prefix_end])
    }
}

fn utf16_len(s: &str) -> u32 {
    u32::try_from(s.encode_utf16().count()).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::LineIndex;

    #[test]
    fn counts_surrogate_pairs_and_lines() {
        let index = LineIndex::new("a😀b\ncd");
        assert_eq!(index.utf16_offset((1, 1)), 0);
        assert_eq!(
            index.utf16_offset((1, 3)),
            3,
            "the emoji takes two UTF-16 units"
        );
        assert_eq!(index.utf16_offset((2, 2)), 6);
    }

    #[test]
    fn out_of_range_clamps_to_the_end() {
        let index = LineIndex::new("ab");
        assert_eq!(index.utf16_offset((5, 1)), 2);
        assert_eq!(index.utf16_offset((1, 99)), 2);
    }
}
