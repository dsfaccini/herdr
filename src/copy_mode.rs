use crossterm::event::{KeyCode, KeyModifiers};

use crate::input::TerminalKey;

// Both line motions read columns from `text_cells`, which measures grapheme clusters
// as the terminal does with mode 2027 on; a pane that turns it off lays out other columns.

pub(crate) fn first_non_blank_col(text: &str) -> Option<u16> {
    crate::app::actions::text_cells(text)
        .into_iter()
        .find(|cell| !cell.ch.is_whitespace())
        .map(|cell| cell.start_col)
}

pub(crate) fn last_character_col(text: &str) -> Option<u16> {
    crate::app::actions::text_cells(text)
        .into_iter()
        .rev()
        .find(|cell| cell.cluster_width > 0)
        .map(|cell| cell.start_col)
}

pub(crate) fn copy_mode_page_lines(height: u16, half_page: bool) -> usize {
    if height <= 2 {
        1
    } else if half_page {
        usize::from(height / 2)
    } else {
        usize::from(height - 2)
    }
}

pub(crate) fn copy_mode_command_char(key: TerminalKey) -> Option<char> {
    if !key.modifiers.difference(KeyModifiers::SHIFT).is_empty() {
        return None;
    }
    if let Some(ch) = key.shifted_codepoint.and_then(char::from_u32) {
        return Some(ch);
    }
    let KeyCode::Char(ch) = key.code else {
        return None;
    };
    if key.modifiers.contains(KeyModifiers::SHIFT) {
        Some(shifted_ascii_char(ch).unwrap_or(ch))
    } else {
        Some(ch)
    }
}

fn shifted_ascii_char(ch: char) -> Option<char> {
    match ch {
        'a'..='z' => Some(ch.to_ascii_uppercase()),
        '1' => Some('!'),
        '2' => Some('@'),
        '3' => Some('#'),
        '4' => Some('$'),
        '5' => Some('%'),
        '6' => Some('^'),
        '7' => Some('&'),
        '8' => Some('*'),
        '9' => Some('('),
        '0' => Some(')'),
        '-' => Some('_'),
        '=' => Some('+'),
        '[' => Some('{'),
        ']' => Some('}'),
        '\\' => Some('|'),
        ';' => Some(':'),
        '\'' => Some('"'),
        ',' => Some('<'),
        '.' => Some('>'),
        '/' => Some('?'),
        '`' => Some('~'),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_character_col_skips_trailing_zero_width_clusters() {
        for (text, col) in [
            ("中\u{200B}", Some(0)),
            ("a\u{200B}", Some(0)),
            ("中\u{301}", Some(0)),
            ("\u{200B}", None),
        ] {
            assert_eq!(last_character_col(text), col, "{text:?}");
        }
    }
}
