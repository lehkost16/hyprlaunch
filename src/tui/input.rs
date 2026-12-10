use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::text::Span;
use std::borrow::Cow;

/// UTF-8 safe single-line text input with character-indexed cursor.
#[derive(Debug, Clone, Default)]
pub struct TextInput {
    pub value: String,
    pub cursor: usize, // character index, always <= value.chars().count()
    pub digits_only: bool,
}

impl TextInput {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn new(value: impl Into<String>) -> Self {
        let value = value.into();
        let cursor = value.chars().count();
        Self {
            value,
            cursor,
            digits_only: false,
        }
    }

    pub fn digits(value: impl Into<String>) -> Self {
        let mut input = Self::new(value);
        input.digits_only = true;
        input
    }

    pub fn trimmed(&self) -> &str {
        self.value.trim()
    }

    pub fn non_empty_trimmed(&self) -> Option<String> {
        let t = self.value.trim();
        (!t.is_empty()).then(|| t.to_string())
    }

    pub fn move_end(&mut self) {
        self.cursor = self.value.chars().count();
    }

    pub fn byte_index(&self) -> usize {
        self.value
            .char_indices()
            .nth(self.cursor)
            .map_or(self.value.len(), |(idx, _)| idx)
    }

    /// Display column width before cursor (accurate for ASCII and CJK/wide chars).
    pub fn cursor_display_width(&self) -> u16 {
        Span::raw(&self.value[..self.byte_index()]).width() as u16
    }

    /// Handles editing/navigation keys. Returns `true` if text content changed.
    pub fn handle_key(&mut self, key: KeyEvent) -> bool {
        if key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return false;
        }
        match key.code {
            KeyCode::Left => {
                self.cursor = self.cursor.saturating_sub(1);
                false
            }
            KeyCode::Right => {
                let max = self.value.chars().count();
                if self.cursor < max {
                    self.cursor += 1;
                }
                false
            }
            KeyCode::Home => {
                self.cursor = 0;
                false
            }
            KeyCode::End => {
                self.move_end();
                false
            }
            KeyCode::Backspace => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                    let idx = self.byte_index();
                    self.value.remove(idx);
                    true
                } else {
                    false
                }
            }
            KeyCode::Delete => {
                let idx = self.byte_index();
                if idx < self.value.len() {
                    self.value.remove(idx);
                    true
                } else {
                    false
                }
            }
            KeyCode::Char(c) => {
                if self.digits_only && !c.is_ascii_digit() {
                    return false;
                }
                let idx = self.byte_index();
                self.value.insert(idx, c);
                self.cursor += 1;
                true
            }
            _ => false,
        }
    }
}

/// Declarative field used by all popup forms.
pub enum FormField {
    Text {
        label: &'static str,
        input: TextInput,
    },
    Toggle {
        label: &'static str,
        value: bool,
    },
    Cycle {
        label: &'static str,
        options: Vec<String>,
        idx: usize,
    },
}

impl FormField {
    pub fn text(label: &'static str, value: impl Into<String>) -> Self {
        Self::Text {
            label,
            input: TextInput::new(value),
        }
    }

    pub fn digits(label: &'static str, value: impl Into<String>) -> Self {
        Self::Text {
            label,
            input: TextInput::digits(value),
        }
    }

    pub fn toggle(label: &'static str, value: bool) -> Self {
        Self::Toggle { label, value }
    }

    pub fn cycle(label: &'static str, options: Vec<String>, idx: usize) -> Self {
        Self::Cycle {
            label,
            options,
            idx,
        }
    }

    pub fn as_text(&self) -> &TextInput {
        match self {
            Self::Text { input, .. } => input,
            _ => unreachable!("expected FormField::Text"),
        }
    }

    pub fn as_bool(&self) -> bool {
        match self {
            Self::Toggle { value, .. } => *value,
            _ => unreachable!("expected FormField::Toggle"),
        }
    }

    pub fn as_cycle(&self) -> (usize, &str) {
        match self {
            Self::Cycle { options, idx, .. } => {
                (*idx, options.get(*idx).map(String::as_str).unwrap_or(""))
            }
            _ => unreachable!("expected FormField::Cycle"),
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        match self {
            Self::Text { input, .. } => {
                input.handle_key(key);
            }
            Self::Toggle { value, .. } => {
                if matches!(key.code, KeyCode::Char(' ') | KeyCode::Left | KeyCode::Right) {
                    *value = !*value;
                }
            }
            Self::Cycle { options, idx, .. } if !options.is_empty() => match key.code {
                KeyCode::Char(' ') | KeyCode::Right => *idx = (*idx + 1) % options.len(),
                KeyCode::Left => *idx = (*idx + options.len() - 1) % options.len(),
                _ => {}
            },
            Self::Cycle { .. } => {}
        }
    }
}

/// Truncates `s` to at most `max_chars` characters, appending `…` when shortened.
pub fn truncate_chars(s: &str, max_chars: usize) -> Cow<'_, str> {
    let mut iter = s.char_indices();
    if let Some((cut, _)) = iter.nth(max_chars) {
        let keep = max_chars.saturating_sub(1);
        let prefix_end = s.char_indices().nth(keep).map_or(cut, |(i, _)| i);
        Cow::Owned(format!("{}…", &s[..prefix_end]))
    } else {
        Cow::Borrowed(s)
    }
}
