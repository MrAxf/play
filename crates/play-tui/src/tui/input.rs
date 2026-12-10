//! Línea de texto editable (la barra de búsqueda).

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthStr;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LineInput {
    text: String,
    /// Posición del cursor en caracteres.
    cursor: usize,
}

impl LineInput {
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Sustituye el texto y deja el cursor al final.
    pub fn set_text(&mut self, text: &str) {
        self.text = text.to_owned();
        self.cursor = self.len();
    }

    /// Columnas de pantalla que hay antes del cursor.
    pub fn cursor_width(&self) -> usize {
        self.text[..self.byte_at(self.cursor)].width()
    }

    fn len(&self) -> usize {
        self.text.chars().count()
    }

    fn byte_at(&self, char_idx: usize) -> usize {
        self.text
            .char_indices()
            .nth(char_idx)
            .map_or(self.text.len(), |(b, _)| b)
    }

    /// Aplica una tecla de edición. Devuelve si el texto ha cambiado.
    pub fn handle_key(&mut self, key: KeyEvent) -> bool {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('u') if ctrl => {
                let changed = !self.text.is_empty();
                self.text.clear();
                self.cursor = 0;
                changed
            }
            KeyCode::Char('a') if ctrl => {
                self.cursor = 0;
                false
            }
            KeyCode::Char('e') if ctrl => {
                self.cursor = self.len();
                false
            }
            KeyCode::Char(c) if !ctrl => {
                let at = self.byte_at(self.cursor);
                self.text.insert(at, c);
                self.cursor += 1;
                true
            }
            KeyCode::Backspace if self.cursor > 0 => {
                self.cursor -= 1;
                let at = self.byte_at(self.cursor);
                self.text.remove(at);
                true
            }
            KeyCode::Delete if self.cursor < self.len() => {
                let at = self.byte_at(self.cursor);
                self.text.remove(at);
                true
            }
            KeyCode::Left => {
                self.cursor = self.cursor.saturating_sub(1);
                false
            }
            KeyCode::Right => {
                self.cursor = (self.cursor + 1).min(self.len());
                false
            }
            KeyCode::Home => {
                self.cursor = 0;
                false
            }
            KeyCode::End => {
                self.cursor = self.len();
                false
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn typed(s: &str) -> LineInput {
        let mut l = LineInput::default();
        for c in s.chars() {
            l.handle_key(k(KeyCode::Char(c)));
        }
        l
    }

    #[test]
    fn edita_con_caracteres_multibyte() {
        let mut l = typed("canción");
        assert_eq!(l.cursor_width(), 7);
        assert!(l.handle_key(k(KeyCode::Backspace)));
        assert_eq!(l.text(), "canció");
        l.handle_key(k(KeyCode::Left));
        l.handle_key(k(KeyCode::Left));
        assert!(l.handle_key(k(KeyCode::Char('x'))));
        assert_eq!(l.text(), "cancxió");
        assert!(l.handle_key(k(KeyCode::Delete)));
        assert_eq!(l.text(), "cancxó");
        l.handle_key(k(KeyCode::Home));
        assert!(!l.handle_key(k(KeyCode::Backspace)));
        assert_eq!(l.cursor_width(), 0);
        l.handle_key(k(KeyCode::End));
        assert!(!l.handle_key(k(KeyCode::Delete)));
        assert!(l.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)));
        assert_eq!(l.text(), "");
    }

    #[test]
    fn ancho_del_cursor_con_caracteres_anchos() {
        assert_eq!(typed("日本").cursor_width(), 4);
    }
}
