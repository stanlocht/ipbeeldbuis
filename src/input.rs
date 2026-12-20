//! A single-line text input with a cursor, for the TUI forms.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    style::{Color, Modifier, Style},
    text::{Line, Span},
};

#[derive(Debug, Default, Clone)]
pub struct TextInput {
    value: String,
    /// Cursor position in chars (0..=len).
    cursor: usize,
}

impl TextInput {
    pub fn new(value: &str) -> Self {
        Self {
            value: value.to_string(),
            cursor: value.chars().count(),
        }
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    fn len(&self) -> usize {
        self.value.chars().count()
    }

    fn byte_idx(&self, char_idx: usize) -> usize {
        self.value
            .char_indices()
            .nth(char_idx)
            .map_or(self.value.len(), |(i, _)| i)
    }

    pub fn insert_str(&mut self, s: &str) {
        // Pasted text may end with a newline; inputs are single-line.
        let clean: String = s.chars().filter(|c| !c.is_control()).collect();
        let at = self.byte_idx(self.cursor);
        self.value.insert_str(at, &clean);
        self.cursor += clean.chars().count();
    }

    /// Apply a key press. Returns true if the key was handled.
    pub fn handle_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('u') if ctrl => {
                let at = self.byte_idx(self.cursor);
                self.value.drain(..at);
                self.cursor = 0;
            }
            KeyCode::Char('w') if ctrl => self.delete_word_back(),
            KeyCode::Char('a') if ctrl => self.cursor = 0,
            KeyCode::Char('e') if ctrl => self.cursor = self.len(),
            KeyCode::Char(c) if !ctrl => self.insert_str(&c.to_string()),
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    let at = self.byte_idx(self.cursor - 1);
                    self.value.remove(at);
                    self.cursor -= 1;
                }
            }
            KeyCode::Delete => {
                if self.cursor < self.len() {
                    let at = self.byte_idx(self.cursor);
                    self.value.remove(at);
                }
            }
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(self.len()),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.len(),
            _ => return false,
        }
        true
    }

    fn delete_word_back(&mut self) {
        let chars: Vec<char> = self.value.chars().collect();
        let mut start = self.cursor;
        while start > 0 && chars[start - 1].is_whitespace() {
            start -= 1;
        }
        while start > 0 && !is_word_break(chars[start - 1]) {
            start -= 1;
        }
        if start == self.cursor && start > 0 {
            start -= 1; // delete a lone separator
        }
        let (a, b) = (self.byte_idx(start), self.byte_idx(self.cursor));
        self.value.drain(a..b);
        self.cursor = start;
    }

    /// Render into `width` columns, scrolling horizontally to keep the cursor
    /// visible. When `display` is given (e.g. a redacted URL) and the input is
    /// not focused, that text is shown instead of the value.
    pub fn render(&self, width: usize, focused: bool, display: Option<&str>) -> Line<'static> {
        let text_style = Style::default().fg(Color::White);
        if !focused {
            let shown = display.unwrap_or(&self.value);
            return Line::from(Span::styled(fit(shown, width), text_style));
        }
        let chars: Vec<char> = self.value.chars().collect();
        let width = width.max(2);
        // Keep one column for the cursor at the end.
        let start = (self.cursor + 1).saturating_sub(width);
        let end = (start + width).min(chars.len());
        let before: String = chars[start..self.cursor].iter().collect();
        let at: String = chars
            .get(self.cursor)
            .map_or(" ".to_string(), |c| c.to_string());
        let after: String = if self.cursor < end {
            chars[self.cursor + 1..end].iter().collect()
        } else {
            String::new()
        };
        Line::from(vec![
            Span::styled(before, text_style),
            Span::styled(
                at,
                Style::default()
                    .fg(Color::Black)
                    .bg(Color::Rgb(120, 200, 255))
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(after, text_style),
        ])
    }
}

fn is_word_break(c: char) -> bool {
    c.is_whitespace() || matches!(c, '/' | '?' | '&' | '=' | ':' | '.' | '-' | '_')
}

fn fit(s: &str, width: usize) -> String {
    if s.chars().count() <= width {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(width.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    #[test]
    fn typing_appends_at_cursor() {
        let mut t = TextInput::new("ac");
        t.handle_key(key(KeyCode::Left));
        t.handle_key(key(KeyCode::Char('b')));
        assert_eq!(t.value(), "abc");
    }

    #[test]
    fn backspace_and_delete() {
        let mut t = TextInput::new("abc");
        t.handle_key(key(KeyCode::Backspace));
        assert_eq!(t.value(), "ab");
        t.handle_key(key(KeyCode::Home));
        t.handle_key(key(KeyCode::Delete));
        assert_eq!(t.value(), "b");
    }

    #[test]
    fn ctrl_u_clears_before_cursor() {
        let mut t = TextInput::new("hello");
        t.handle_key(ctrl('u'));
        assert_eq!(t.value(), "");
    }

    #[test]
    fn ctrl_w_deletes_url_segment() {
        let mut t = TextInput::new("http://host/path");
        t.handle_key(ctrl('w'));
        assert_eq!(t.value(), "http://host/");
    }

    #[test]
    fn paste_strips_newlines() {
        let mut t = TextInput::new("");
        t.insert_str("http://x/y.m3u\n");
        assert_eq!(t.value(), "http://x/y.m3u");
    }

    #[test]
    fn unicode_is_handled_by_char() {
        let mut t = TextInput::new("é");
        t.handle_key(key(KeyCode::Backspace));
        assert_eq!(t.value(), "");
    }
}
