//! Full-featured single-line text editor state: selection, word navigation (`Ctrl+Left/Right`,
//! `Ctrl+Backspace/Delete`), double-click word select, triple-click select-all, drag selection
//! with edge auto-scroll, clipboard Copy/Cut/Paste (`arboard`), live CJK IME pre-edit preview,
//! secret bullet masking, and non-truncating validation error border.

use crate::window::Key;
use std::time::Instant;

/// Input character filter policy for [`TextEditState`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextFilter {
    /// Any non-control Unicode character.
    #[default]
    Any,
    /// Hex color strings (`#` + ASCII hex digits).
    HexColor,
    /// Decimal numbers (`0-9`, `.`, `,`).
    Decimal,
    /// Signed/unsigned integers (`0-9`, `-`).
    Integer,
}

impl TextFilter {
    /// True if `ch` is permitted by this filter.
    #[must_use]
    pub fn allows(self, ch: char) -> bool {
        if ch.is_control() {
            return false;
        }
        match self {
            Self::Any => true,
            Self::HexColor => ch.is_ascii_hexdigit() || ch == '#',
            Self::Decimal => ch.is_ascii_digit() || matches!(ch, '.' | ','),
            Self::Integer => ch.is_ascii_digit() || ch == '-',
        }
    }
}

/// Visual options for drawing a text input field.
#[derive(Clone, Copy, Debug)]
pub struct TextInputStyle {
    pub font_size: f32,
    pub max_chars: usize,
    pub filter: TextFilter,
    pub masked: bool,
    pub invalid: bool,
}

impl Default for TextInputStyle {
    fn default() -> Self {
        Self {
            font_size: 13.0,
            max_chars: 128,
            filter: TextFilter::Any,
            masked: false,
            invalid: false,
        }
    }
}

/// Active text editing session owned by the application or UI kit.
#[derive(Clone, Debug)]
pub struct TextEditState {
    /// Caller-chosen field identifier (e.g. enum discriminant or hashed key).
    pub id: u64,
    pub text: String,
    pub original: String,
    pub cursor: usize,
    pub anchor: usize,
    pub scroll_x: f32,
    pub drag_selecting: bool,
    pub caret_blink_at: Instant,
    pub last_click_at: Option<Instant>,
    pub last_click_x: f32,
    pub click_streak: u8,
    pub max_chars: usize,
    pub filter: TextFilter,
}

/// Outcome returned by [`TextEditState::on_key`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditKeyOutcome {
    /// Key was ignored.
    Ignored,
    /// Caret, selection, or buffer changed.
    Modified,
    /// User pressed `Enter` (caller should commit).
    Commit,
    /// User pressed `Escape` (caller should cancel and restore `original`).
    Cancel,
}

impl TextEditState {
    /// Starts a new editing session on field `id` with initial text and caret position.
    #[must_use]
    pub fn begin(
        id: u64,
        initial: String,
        cursor: usize,
        click_x: f32,
        style: TextInputStyle,
        now: Instant,
    ) -> Self {
        let pos = clamp_char_boundary(&initial, cursor);
        Self {
            id,
            original: initial.clone(),
            text: initial,
            cursor: pos,
            anchor: pos,
            scroll_x: 0.0,
            drag_selecting: true,
            caret_blink_at: now,
            last_click_at: Some(now),
            last_click_x: click_x,
            click_streak: 1,
            max_chars: style.max_chars.max(1),
            filter: style.filter,
        }
    }

    /// Byte range `(lo, hi)` of the active selection (clamped to valid UTF-8 char boundaries).
    #[must_use]
    pub fn selection(&self) -> (usize, usize) {
        let a = clamp_char_boundary(&self.text, self.anchor);
        let c = clamp_char_boundary(&self.text, self.cursor);
        (a.min(c), a.max(c))
    }

    /// True if a non-empty text range is selected.
    #[must_use]
    pub fn has_selection(&self) -> bool {
        let (lo, hi) = self.selection();
        lo < hi
    }

    /// Selected slice (or full buffer if no range is selected).
    #[must_use]
    pub fn selected_text(&self) -> &str {
        let (lo, hi) = self.selection();
        if lo < hi {
            &self.text[lo..hi]
        } else {
            &self.text
        }
    }

    /// Deletes the current selection if non-empty.
    pub fn delete_selection(&mut self) -> bool {
        let (lo, hi) = self.selection();
        if lo < hi {
            self.text.drain(lo..hi);
            self.cursor = lo;
            self.anchor = lo;
            true
        } else {
            false
        }
    }

    /// Moves the caret to `pos`, optionally extending the selection anchor.
    pub fn set_cursor(&mut self, pos: usize, extend: bool, now: Instant) {
        let clamped = clamp_char_boundary(&self.text, pos);
        self.cursor = clamped;
        if !extend {
            self.anchor = clamped;
        }
        self.caret_blink_at = now;
    }

    /// Inserts a single character subject to `self.filter` and `self.max_chars`.
    pub fn insert_char(&mut self, ch: char, now: Instant) -> bool {
        if !self.filter.allows(ch) {
            return false;
        }
        self.delete_selection();
        if self.text.chars().count() < self.max_chars {
            let pos = clamp_char_boundary(&self.text, self.cursor);
            self.text.insert(pos, ch);
            let next = pos + ch.len_utf8();
            self.cursor = next;
            self.anchor = next;
            self.caret_blink_at = now;
            return true;
        }
        false
    }

    /// Inserts a pasted string subject to `self.filter` and `self.max_chars`.
    pub fn insert_str(&mut self, text: &str, now: Instant) -> bool {
        let mut changed = false;
        for ch in text.chars() {
            if self.insert_char(ch, now) {
                changed = true;
            }
        }
        changed
    }

    /// Handles navigation, selection, deletion, and clipboard (`Ctrl+A/C/X/V`) keys.
    pub fn on_key(&mut self, key: Key, now: Instant) -> EditKeyOutcome {
        match key {
            Key::Enter => EditKeyOutcome::Commit,
            Key::Escape => EditKeyOutcome::Cancel,
            Key::Left => {
                if self.has_selection() {
                    let (lo, _) = self.selection();
                    self.set_cursor(lo, false, now);
                } else {
                    let prev = prev_char_boundary(&self.text, self.cursor);
                    self.set_cursor(prev, false, now);
                }
                EditKeyOutcome::Modified
            }
            Key::Right => {
                if self.has_selection() {
                    let (_, hi) = self.selection();
                    self.set_cursor(hi, false, now);
                } else {
                    let next = next_char_boundary(&self.text, self.cursor);
                    self.set_cursor(next, false, now);
                }
                EditKeyOutcome::Modified
            }
            Key::SelectLeft => {
                let prev = prev_char_boundary(&self.text, self.cursor);
                self.set_cursor(prev, true, now);
                EditKeyOutcome::Modified
            }
            Key::SelectRight => {
                let next = next_char_boundary(&self.text, self.cursor);
                self.set_cursor(next, true, now);
                EditKeyOutcome::Modified
            }
            Key::WordLeft | Key::SelectWordLeft => {
                let prev = prev_word_boundary(&self.text, self.cursor);
                self.set_cursor(prev, key == Key::SelectWordLeft, now);
                EditKeyOutcome::Modified
            }
            Key::WordRight | Key::SelectWordRight => {
                let next = next_word_boundary(&self.text, self.cursor);
                self.set_cursor(next, key == Key::SelectWordRight, now);
                EditKeyOutcome::Modified
            }
            Key::Home | Key::SelectHome => {
                self.set_cursor(0, key == Key::SelectHome, now);
                EditKeyOutcome::Modified
            }
            Key::End | Key::SelectEnd => {
                let end = self.text.len();
                self.set_cursor(end, key == Key::SelectEnd, now);
                EditKeyOutcome::Modified
            }
            Key::SelectAll => {
                self.anchor = 0;
                self.cursor = self.text.len();
                self.caret_blink_at = now;
                EditKeyOutcome::Modified
            }
            Key::Backspace => {
                if !self.delete_selection() && self.cursor > 0 {
                    let c = clamp_char_boundary(&self.text, self.cursor);
                    let prev = prev_char_boundary(&self.text, c);
                    self.text.drain(prev..c);
                    self.cursor = prev;
                    self.anchor = prev;
                }
                self.caret_blink_at = now;
                EditKeyOutcome::Modified
            }
            Key::BackspaceWord => {
                if !self.delete_selection() && self.cursor > 0 {
                    let c = clamp_char_boundary(&self.text, self.cursor);
                    let prev = prev_word_boundary(&self.text, c);
                    self.text.drain(prev..c);
                    self.cursor = prev;
                    self.anchor = prev;
                }
                self.caret_blink_at = now;
                EditKeyOutcome::Modified
            }
            Key::Delete => {
                if !self.delete_selection() && self.cursor < self.text.len() {
                    let c = clamp_char_boundary(&self.text, self.cursor);
                    let next = next_char_boundary(&self.text, c);
                    self.text.drain(c..next);
                }
                self.caret_blink_at = now;
                EditKeyOutcome::Modified
            }
            Key::DeleteWord => {
                if !self.delete_selection() && self.cursor < self.text.len() {
                    let c = clamp_char_boundary(&self.text, self.cursor);
                    let next = next_word_boundary(&self.text, c);
                    self.text.drain(c..next);
                }
                self.caret_blink_at = now;
                EditKeyOutcome::Modified
            }
            Key::Copy => {
                let txt = self.selected_text().to_owned();
                if !txt.is_empty()
                    && let Ok(mut cb) = arboard::Clipboard::new()
                {
                    let _ = cb.set_text(txt);
                }
                EditKeyOutcome::Modified
            }
            Key::Cut => {
                let txt = self.selected_text().to_owned();
                if !txt.is_empty()
                    && let Ok(mut cb) = arboard::Clipboard::new()
                {
                    let _ = cb.set_text(txt);
                }
                if !self.delete_selection() {
                    self.text.clear();
                    self.cursor = 0;
                    self.anchor = 0;
                }
                self.caret_blink_at = now;
                EditKeyOutcome::Modified
            }
            Key::Paste => {
                if let Ok(mut cb) = arboard::Clipboard::new()
                    && let Ok(pasted) = cb.get_text()
                {
                    let _ = self.insert_str(&pasted, now);
                }
                EditKeyOutcome::Modified
            }
            _ => EditKeyOutcome::Ignored,
        }
    }
}

/// Clamps `idx` down to the nearest valid UTF-8 character boundary in `s`.
#[must_use]
pub fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut c = idx.min(s.len());
    while c > 0 && !s.is_char_boundary(c) {
        c -= 1;
    }
    c
}

/// Previous UTF-8 character boundary strictly before `idx` (or `0`).
#[must_use]
pub fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let c = clamp_char_boundary(s, idx);
    s[..c].char_indices().next_back().map_or(0, |(i, _)| i)
}

/// Next UTF-8 character boundary strictly after `idx` (or `s.len()`).
#[must_use]
pub fn next_char_boundary(s: &str, idx: usize) -> usize {
    let c = clamp_char_boundary(s, idx);
    s[c..]
        .chars()
        .next()
        .map_or(s.len(), |ch| c + ch.len_utf8())
}

fn char_class(ch: char) -> u8 {
    if ch.is_whitespace() {
        0
    } else if ch.is_alphanumeric() || ch == '_' {
        1
    } else {
        2
    }
}

/// Previous word boundary for `Ctrl+Left` / `Ctrl+Backspace`.
#[must_use]
pub fn prev_word_boundary(s: &str, idx: usize) -> usize {
    let mut c = clamp_char_boundary(s, idx);
    if c == 0 {
        return 0;
    }
    while c > 0 {
        let p = prev_char_boundary(s, c);
        if s[p..c].chars().next().is_some_and(char::is_whitespace) {
            c = p;
        } else {
            break;
        }
    }
    if c == 0 {
        return 0;
    }
    let p0 = prev_char_boundary(s, c);
    let cls = s[p0..c].chars().next().map_or(0, char_class);
    c = p0;
    while c > 0 {
        let p = prev_char_boundary(s, c);
        if s[p..c].chars().next().map_or(0, char_class) == cls {
            c = p;
        } else {
            break;
        }
    }
    c
}

/// Next word boundary for `Ctrl+Right` / `Ctrl+Delete`.
#[must_use]
pub fn next_word_boundary(s: &str, idx: usize) -> usize {
    let mut c = clamp_char_boundary(s, idx);
    if c >= s.len() {
        return s.len();
    }
    let first_cls = s[c..].chars().next().map_or(0, char_class);
    while c < s.len() {
        let Some(ch) = s[c..].chars().next() else {
            break;
        };
        if char_class(ch) != first_cls {
            break;
        }
        c += ch.len_utf8();
    }
    while c < s.len() {
        let Some(ch) = s[c..].chars().next() else {
            break;
        };
        if !ch.is_whitespace() {
            break;
        }
        c += ch.len_utf8();
    }
    c
}

/// Word range `(lo, hi)` surrounding byte offset `idx` (used for double-click selection).
#[must_use]
pub fn word_bounds_at(s: &str, idx: usize) -> (usize, usize) {
    if s.is_empty() {
        return (0, 0);
    }
    let c = clamp_char_boundary(s, idx);
    let probe = if c < s.len() {
        c
    } else {
        prev_char_boundary(s, c)
    };
    let cls = s[probe..].chars().next().map_or(0, char_class);
    let mut lo = probe;
    while lo > 0 {
        let p = prev_char_boundary(s, lo);
        if s[p..lo].chars().next().map_or(0, char_class) == cls {
            lo = p;
        } else {
            break;
        }
    }
    let mut hi = probe;
    while hi < s.len() {
        let Some(ch) = s[hi..].chars().next() else {
            break;
        };
        if char_class(ch) != cls {
            break;
        }
        hi += ch.len_utf8();
    }
    (lo, hi)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn word_navigation_and_unicode_selection_work_cleanly() {
        let now = Instant::now();
        let mut ed = TextEditState::begin(
            1,
            "Привет liquid_glass 日本語".into(),
            0,
            0.0,
            TextInputStyle::default(),
            now,
        );
        let _ = ed.on_key(Key::End, now);
        assert_eq!(ed.cursor, ed.text.len());
        let _ = ed.on_key(Key::BackspaceWord, now);
        assert_eq!(ed.text, "Привет liquid_glass ");
        let _ = ed.on_key(Key::SelectWordLeft, now);
        assert_eq!(ed.selected_text(), "liquid_glass ");
        assert!(ed.delete_selection());
        assert_eq!(ed.text, "Привет ");
    }

    #[test]
    fn hex_filter_rejects_non_hex_characters() {
        let now = Instant::now();
        let style = TextInputStyle {
            max_chars: 7,
            filter: TextFilter::HexColor,
            ..Default::default()
        };
        let mut ed = TextEditState::begin(2, "#".into(), 1, 0.0, style, now);
        assert!(!ed.insert_char('Z', now));
        assert!(ed.insert_str("78B7FF99", now));
        assert_eq!(ed.text, "#78B7FF");
    }
}
