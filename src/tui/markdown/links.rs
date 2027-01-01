use std::ops::Range;

use ratatui::style::Style;
use ratatui::text::Span;

use crate::tui::row::push_text;

/// Punctuation that an address can be wrapped in, as in `(https://example.com)`.
fn is_leading(character: char) -> bool {
    matches!(character, '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>' | ',' | '.' | ';' | '!' | '\'' | '"')
}

/// The byte ranges of bare `http://` and `https://` addresses in text, without the punctuation around them.
pub(super) fn ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let mut search = 0;
    for token in text.split_whitespace() {
        let Some(at) = text[search..].find(token) else { continue };
        let start = search + at;
        search = start + token.len();
        let first = token.find(|character: char| !is_leading(character)).unwrap_or(token.len());
        let end = first + trailing(&token[first..]);
        if first < end && is_address(&token[first..end]) {
            ranges.push(start + first..start + end);
        }
    }
    ranges
}

/// Where the address of a token ends, without the punctuation at its end.
fn trailing(candidate: &str) -> usize {
    let mut balances = [0isize; 4];
    for character in candidate.chars() {
        match character {
            '(' => balances[0] += 1,
            ')' => balances[0] -= 1,
            '[' => balances[1] += 1,
            ']' => balances[1] -= 1,
            '{' => balances[2] += 1,
            '}' => balances[2] -= 1,
            '<' => balances[3] += 1,
            '>' => balances[3] -= 1,
            _ => {}
        }
    }

    let mut end = candidate.len();
    while let Some(character) = candidate[..end].chars().next_back() {
        let balance = match character {
            ')' => Some(&mut balances[0]),
            ']' => Some(&mut balances[1]),
            '}' => Some(&mut balances[2]),
            '>' => Some(&mut balances[3]),
            _ => None,
        };
        let trim = if let Some(balance) = balance {
            let unmatched = *balance < 0;
            *balance += 1;
            unmatched
        } else {
            matches!(character, ',' | '.' | ';' | '!' | '\'' | '"')
                || character == '?'
                    && match candidate[..end].chars().rev().nth(1) {
                        Some(')') => balances[0] < 0,
                        Some(']') => balances[1] < 0,
                        Some('}') => balances[2] < 0,
                        Some('>') => balances[3] < 0,
                        _ => false,
                    }
        };
        if !trim {
            break;
        }
        end -= character.len_utf8();
    }
    end
}

/// Whether a candidate is an `http://` or `https://` address with a host.
fn is_address(candidate: &str) -> bool {
    for scheme in ["https://", "http://"] {
        let bytes = candidate.as_bytes();
        if bytes.len() >= scheme.len() && bytes[..scheme.len()].eq_ignore_ascii_case(scheme.as_bytes()) {
            let host = candidate[scheme.len()..].split(['/', '?', '#']).next().unwrap_or_default();
            return !host.is_empty();
        }
    }
    false
}

/// Adds text to spans, coloring the bare addresses in it like links.
pub(super) fn push(spans: &mut Vec<Span<'static>>, text: &str, style: Style, link: Style) {
    let mut pushed = 0;
    for range in ranges(text) {
        if pushed < range.start {
            push_text(spans, &text[pushed..range.start], style);
        }
        push_text(spans, &text[range.start..range.end], style.patch(link));
        pushed = range.end;
    }
    if pushed < text.len() {
        push_text(spans, &text[pushed..], style);
    }
}
