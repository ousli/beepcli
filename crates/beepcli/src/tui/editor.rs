//! Multi-line text input with a cursor, moving by grapheme and by word.

use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Editor {
    text: String,
    /// Byte offset of the cursor, always on a grapheme boundary.
    cursor: usize,
}

/// The text cut into rows that fit the width, and where the cursor falls.
#[derive(Debug, PartialEq, Eq)]
pub struct Rendered {
    pub rows: Vec<String>,
    pub cursor_row: usize,
    pub cursor_col: usize,
}

impl Editor {
    pub fn with_text(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            cursor: text.len(),
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_blank(&self) -> bool {
        self.text.trim().is_empty()
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
    }

    pub fn insert(&mut self, c: char) {
        self.text.insert(self.cursor, c);
        self.cursor += c.len_utf8();
    }

    /// Inserts pasted text; line endings become `\n` and tabs spaces.
    pub fn insert_str(&mut self, s: &str) {
        let s = s.replace("\r\n", "\n").replace('\r', "\n").replace('\t', "    ");
        self.text.insert_str(self.cursor, &s);
        self.cursor += s.len();
    }

    fn prev_boundary(&self, from: usize) -> usize {
        self.text[..from]
            .grapheme_indices(true)
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next_boundary(&self, from: usize) -> usize {
        self.text[from..]
            .graphemes(true)
            .next()
            .map_or(from, |g| from + g.len())
    }

    pub fn left(&mut self) {
        self.cursor = self.prev_boundary(self.cursor);
    }

    pub fn right(&mut self) {
        self.cursor = self.next_boundary(self.cursor);
    }

    fn line_start(&self) -> usize {
        self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self) -> usize {
        self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |i| self.cursor + i)
    }

    pub fn home(&mut self) {
        self.cursor = self.line_start();
    }

    pub fn end(&mut self) {
        self.cursor = self.line_end();
    }

    /// Start of the previous word (skipping spaces first).
    fn word_left_index(&self) -> usize {
        let before = &self.text[..self.cursor];
        let trimmed = before.trim_end();
        trimmed
            .unicode_word_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
            .min(trimmed.len())
    }

    /// End of the next word.
    fn word_right_index(&self) -> usize {
        let after = &self.text[self.cursor..];
        after
            .unicode_word_indices()
            .next()
            .map_or(self.text.len(), |(i, w)| self.cursor + i + w.len())
    }

    pub fn word_left(&mut self) {
        self.cursor = self.word_left_index();
    }

    pub fn word_right(&mut self) {
        self.cursor = self.word_right_index();
    }

    pub fn backspace(&mut self) {
        let start = self.prev_boundary(self.cursor);
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
    }

    pub fn delete(&mut self) {
        let end = self.next_boundary(self.cursor);
        self.text.replace_range(self.cursor..end, "");
    }

    pub fn delete_word_back(&mut self) {
        let start = self.word_left_index();
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
    }

    pub fn kill_to_start(&mut self) {
        let start = self.line_start();
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
    }

    pub fn kill_to_end(&mut self) {
        let end = self.line_end();
        self.text.replace_range(self.cursor..end, "");
    }

    /// Moves to the previous line, keeping the column. `false` on the first line.
    pub fn up(&mut self) -> bool {
        let start = self.line_start();
        if start == 0 {
            return false;
        }
        let column = self.text[start..self.cursor].width();
        let prev_start = self.text[..start - 1].rfind('\n').map_or(0, |i| i + 1);
        self.cursor = column_offset(&self.text, prev_start, start - 1, column);
        true
    }

    /// Moves to the next line, keeping the column. `false` on the last line.
    pub fn down(&mut self) -> bool {
        let end = self.line_end();
        if end == self.text.len() {
            return false;
        }
        let column = self.text[self.line_start()..self.cursor].width();
        let next_start = end + 1;
        let next_end = self.text[next_start..]
            .find('\n')
            .map_or(self.text.len(), |i| next_start + i);
        self.cursor = column_offset(&self.text, next_start, next_end, column);
        true
    }

    /// Cuts the text into rows of at most `width` columns (wrapping inside words if needed).
    pub fn render(&self, width: usize) -> Rendered {
        let width = width.max(2);
        let mut rows = vec![String::new()];
        let mut row_width = 0;
        let (mut cursor_row, mut cursor_col) = (0, 0);
        let mut offset = 0;
        for g in self.text.graphemes(true) {
            if offset == self.cursor {
                (cursor_row, cursor_col) = (rows.len() - 1, row_width);
            }
            offset += g.len();
            if g == "\n" {
                rows.push(String::new());
                row_width = 0;
                continue;
            }
            let w = g.width();
            if row_width + w > width {
                rows.push(String::new());
                row_width = 0;
            }
            rows.last_mut().expect("never empty").push_str(g);
            row_width += w;
        }
        if offset == self.cursor {
            if row_width >= width {
                rows.push(String::new());
                row_width = 0;
            }
            (cursor_row, cursor_col) = (rows.len() - 1, row_width);
        }
        Rendered {
            rows,
            cursor_row,
            cursor_col,
        }
    }
}

/// Byte offset in `text[start..end]` closest to `column` display columns from `start`.
fn column_offset(text: &str, start: usize, end: usize, column: usize) -> usize {
    let mut width = 0;
    for (i, g) in text[start..end].grapheme_indices(true) {
        if width >= column {
            return start + i;
        }
        width += g.width();
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(s: &str) -> Editor {
        let mut e = Editor::default();
        s.chars().for_each(|c| e.insert(c));
        e
    }

    #[test]
    fn edits_by_grapheme_and_word() {
        let mut e = typed("salut 👋🏽 toi");
        e.word_left();
        e.backspace();
        assert_eq!(e.text(), "salut 👋🏽toi");
        e.backspace();
        assert_eq!(e.text(), "salut toi", "the emoji goes with its skin tone");
        e.left();
        e.right();
        e.end();
        e.delete_word_back();
        assert_eq!(e.text(), "salut ");
        e.home();
        e.word_right();
        e.kill_to_end();
        assert_eq!(e.text(), "salut");
        e.kill_to_start();
        assert!(e.is_blank());
    }

    #[test]
    fn moves_between_lines() {
        let mut e = Editor::with_text("first line\nab\nthird");
        assert!(!e.down());
        assert!(e.up());
        e.insert('!');
        assert_eq!(e.text(), "first line\nab!\nthird", "column clamped to the shorter line");
        assert!(e.up());
        e.insert('#');
        assert_eq!(e.text(), "fir#st line\nab!\nthird");
        assert!(!e.up());
    }

    #[test]
    fn paste_normalises_line_endings() {
        let mut e = Editor::default();
        e.insert_str("a\r\nb\tc");
        assert_eq!(e.text(), "a\nb    c");
    }

    #[test]
    fn renders_wrapped_rows_with_cursor() {
        let e = Editor::with_text("abcdef\nxy");
        let r = e.render(4);
        assert_eq!(r.rows, ["abcd", "ef", "xy"]);
        assert_eq!((r.cursor_row, r.cursor_col), (2, 2));

        let mut e = Editor::with_text("abcd");
        assert_eq!(e.render(4).cursor_row, 1, "a full row moves the cursor to the next one");
        e.home();
        assert_eq!((e.render(4).cursor_row, e.render(4).cursor_col), (0, 0));
        assert_eq!(Editor::with_text("日本語").render(4).rows, ["日本", "語"]);
    }
}
