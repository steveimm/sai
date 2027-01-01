use std::borrow::Cow;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;

use crate::text::{plain, single_line};
use crate::tui::cell::Icon;
use crate::tui::composer::is_system_key;
use crate::tui::dialog::{SIDE_COLUMNS, TOP_ROWS, draw_frame, frame_rows, inner_width, title};
use crate::tui::draft::{Draft, Editing, paste_line, shared_edit};
use crate::tui::row::{self, truncate, wrap};
use crate::tui::theme::{accent, dim};

/// Columns between the labels and the values.
const GAP: usize = 2;
/// Rows of the text below the fields that are always there, so that the form keeps its height.
const NOTE_ROWS: usize = 2;

pub enum Input {
    /// One line of text.
    Text { draft: Draft, cursor: usize, is_secret: bool },
    /// Options that can each be on or off.
    Options { names: &'static [&'static str], on: Vec<&'static str>, at: usize },
}

pub struct Field {
    label: &'static str,
    /// What an empty field means.
    placeholder: &'static str,
    help: Cow<'static, str>,
    input: Input,
}

impl Field {
    pub fn text(label: &'static str, placeholder: &'static str, help: impl Into<Cow<'static, str>>) -> Self {
        Self { label, placeholder, help: help.into(), input: Input::Text { draft: Draft::default(), cursor: 0, is_secret: false } }
    }

    /// The text is not shown, unless it names an environment variable.
    pub fn secret(label: &'static str, placeholder: &'static str, help: &'static str) -> Self {
        Self { label, placeholder, help: help.into(), input: Input::Text { draft: Draft::default(), cursor: 0, is_secret: true } }
    }

    pub fn options(label: &'static str, names: &'static [&'static str], help: &'static str) -> Self {
        Self { label, placeholder: "", help: help.into(), input: Input::Options { names, on: Vec::new(), at: 0 } }
    }

    /// Returns whether the value has changed.
    fn key(&mut self, key: KeyEvent) -> bool {
        match &mut self.input {
            Input::Text { draft, cursor, .. } => edit(draft, cursor, key),
            Input::Options { names, on, at } => {
                match key.code {
                    KeyCode::Left => *at = at.saturating_sub(1),
                    KeyCode::Right => *at = (*at + 1).min(names.len() - 1),
                    KeyCode::Char(' ') => {
                        let name = names[*at];
                        let count = on.len();
                        on.retain(|other| *other != name);
                        if on.len() == count {
                            on.push(name);
                        }
                        return true;
                    }
                    _ => {}
                }
                false
            }
        }
    }

    /// The value in one row, and the column of the cursor.
    fn view(&self, is_focused: bool, width: usize, mut option_at: impl FnMut(usize, usize, usize)) -> (Line<'static>, Option<usize>) {
        match &self.input {
            Input::Text { draft, .. } if draft.text.is_empty() => (Line::styled(self.placeholder, dim()), Some(0)),
            Input::Text { draft, cursor, is_secret } => {
                let is_hidden = *is_secret && !draft.text.starts_with("${");
                let shown = |text: &str| if is_hidden { "•".repeat(text.graphemes(true).count()) } else { text.to_string() };
                let (before, after) = (shown(&draft.text[..*cursor]), shown(&draft.text[*cursor..]));
                if !is_focused {
                    return (truncate(&Line::raw(before + &after), width), None);
                }
                // The start gives way, so that the cursor and what was typed last stay in view.
                let room = width.saturating_sub(1);
                let mut used = 0;
                let fitting = before.grapheme_indices(true).rev().take_while(|(_, letter)| {
                    used += row::width(letter);
                    used <= room
                });
                let start = &before[fitting.last().map_or(before.len(), |(index, _)| index)..];
                (Line::raw(format!("{start}{after}")), Some(row::width(start)))
            }
            Input::Options { names, on, at } => {
                let option = |(index, name): (usize, &&'static str)| {
                    let icon = if on.contains(name) { Icon::Running } else { Icon::Waiting };
                    let style = if is_focused && index == *at { accent() } else { Style::new() };
                    vec![icon.span(), Span::styled(format!(" {name}"), style)]
                };
                let options: Vec<Vec<Span>> = names.iter().enumerate().map(option).collect();
                let line = |options: &[Vec<Span<'static>>]| Line::from(options.join(&Span::raw("  ")));
                // The options in front give way until the one with the cursor fits.
                let is_cut = |first: &usize| is_focused && first < at && line(&options[*first..=*at]).width() > width;
                let first = (0..).find(|first| !is_cut(first)).unwrap_or(0);
                let shown = line(&options[first..]);
                let visible = width.saturating_sub(usize::from(shown.width() > width));
                let mut x = 0;
                for (index, option) in options.iter().enumerate().skip(first) {
                    let size = option.iter().map(Span::width).sum::<usize>();
                    if x + size > visible {
                        break;
                    }
                    option_at(index, x, size);
                    x += size + 2;
                }
                (shown, None)
            }
        }
    }
}

/// The keys of the input box that make sense in one line. Returns whether the text has changed.
fn edit(draft: &mut Draft, cursor: &mut usize, key: KeyEvent) -> bool {
    let at = *cursor;
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let end = draft.text.len();
    let cut = match shared_edit(draft, at, key.code, ctrl, alt) {
        Some(Editing::Type(c)) => {
            draft.insert(at, Draft::plain(c));
            *cursor += c.len_utf8();
            return true;
        }
        Some(Editing::Cut { range, .. }) => range,
        Some(Editing::Move(to)) => {
            *cursor = to;
            return false;
        }
        None => match key.code {
            KeyCode::Char('w') if ctrl => draft.word(at, Draft::previous)..at,
            KeyCode::Char('d') if ctrl => at..draft.next(at),
            KeyCode::Char('u') if ctrl => 0..at,
            KeyCode::Char('k') if ctrl => at..end,
            code => {
                *cursor = match code {
                    KeyCode::Home => 0,
                    KeyCode::End => end,
                    KeyCode::Char('a') if ctrl => 0,
                    KeyCode::Char('e') if ctrl => end,
                    // Only ctrl+alt is left here, which moves by a character as ctrl does.
                    KeyCode::Char('b') if ctrl => draft.previous(at),
                    KeyCode::Char('f') if ctrl => draft.next(at),
                    _ => return false,
                };
                return false;
            }
        },
    };
    *cursor = cut.start;
    let has_changed = !cut.is_empty();
    draft.cut(cut);
    has_changed
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FieldHit {
    field: usize,
    option: Option<usize>,
}

/// Whole fields and their visible options, relative to the part of the form that was drawn.
#[derive(Default)]
pub struct FormHits {
    area: Rect,
    fields: Vec<(Rect, FieldHit)>,
}

impl FormHits {
    pub fn at(&self, at: (u16, u16)) -> Option<FieldHit> {
        if !self.area.contains(at.into()) {
            return None;
        }
        let point = (at.0 - self.area.x, at.1 - self.area.y);
        self.fields.iter().find(|(area, _)| area.contains(point.into())).map(|(_, hit)| *hit)
    }
}

/// Fields to fill in, with a text below them.
pub struct Form {
    fields: Vec<Field>,
    focus: usize,
    /// Replaces the help of the field, such as a problem with what was entered.
    note: Option<(Icon, String)>,
}

impl Form {
    pub fn new(fields: Vec<Field>) -> Self {
        Self { fields, focus: 0, note: None }
    }

    pub fn text(&self, field: usize) -> &str {
        self.exact_text(field).trim()
    }

    /// The text with the spaces around it.
    pub fn exact_text(&self, field: usize) -> &str {
        match &self.fields[field].input {
            Input::Text { draft, .. } => &draft.text,
            Input::Options { .. } => "",
        }
    }

    pub fn set_text(&mut self, field: usize, text: &str) {
        if let Input::Text { draft, cursor, .. } = &mut self.fields[field].input {
            *draft = Draft::plain(single_line(text));
            *cursor = draft.text.len();
        }
    }

    /// Turns on exactly these options.
    pub fn choose(&mut self, field: usize, chosen: &[&str]) {
        if let Input::Options { names, on, .. } = &mut self.fields[field].input {
            *on = names.iter().copied().filter(|name| chosen.contains(name)).collect();
        }
    }

    /// The options that are on, in the order of the field.
    pub fn chosen(&self, field: usize) -> Vec<&'static str> {
        match &self.fields[field].input {
            Input::Options { names, on, .. } => names.iter().copied().filter(|name| on.contains(name)).collect(),
            Input::Text { .. } => Vec::new(),
        }
    }

    /// Goes on with what was entered in another form with the same fields.
    pub fn take_over(&mut self, other: Self) {
        for (field, other) in self.fields.iter_mut().zip(other.fields) {
            field.input = other.input;
        }
        self.focus = other.focus;
    }

    pub fn focus(&self) -> usize {
        self.focus
    }

    pub fn go_to(&mut self, field: usize) {
        self.focus = field;
        self.note = None;
    }

    pub fn tell(&mut self, icon: Icon, text: impl Into<String>) {
        self.note = Some((icon, plain(&text.into())));
    }

    /// What kind of text replaces the help now.
    pub fn told(&self) -> Option<Icon> {
        self.note.as_ref().map(|(icon, _)| *icon)
    }

    /// Whether the keys ←, → and space are for options now.
    pub fn is_on_options(&self) -> bool {
        matches!(self.fields[self.focus].input, Input::Options { .. })
    }

    /// Returns whether a value has changed.
    pub fn key(&mut self, key: KeyEvent) -> bool {
        if is_system_key(key) {
            return false;
        }
        let count = self.fields.len();
        match key.code {
            KeyCode::Tab | KeyCode::Down => self.go_to((self.focus + 1) % count),
            KeyCode::BackTab | KeyCode::Up => self.go_to((self.focus + count - 1) % count),
            _ if self.fields[self.focus].key(key) => {
                self.note = None;
                return true;
            }
            _ => {}
        }
        false
    }

    /// A click on an option moves to it and does what space does.
    pub fn press(&mut self, hit: FieldHit) -> bool {
        self.go_to(hit.field);
        if let Some(option) = hit.option
            && let Input::Options { at, .. } = &mut self.fields[hit.field].input
        {
            *at = option;
            return self.key(KeyEvent::from(KeyCode::Char(' ')));
        }
        false
    }

    pub fn paste(&mut self, text: &str) -> bool {
        self.insert(&paste_line(text))
    }

    /// Puts a text without control characters at the cursor as it is. Returns whether the value has changed.
    pub fn insert(&mut self, text: &str) -> bool {
        let Input::Text { draft, cursor, .. } = &mut self.fields[self.focus].input else { return false };
        draft.insert(*cursor, Draft::plain(text));
        *cursor += text.len();
        self.note = None;
        !text.is_empty()
    }

    fn note(&self, width: usize) -> Vec<Line<'static>> {
        let (icon, text, style) = match &self.note {
            Some((icon, text)) => (Some(icon.span()), text.as_str(), icon.style_or(Style::new())),
            None => (None, self.fields[self.focus].help.as_ref(), dim()),
        };
        let indent = Span::raw(if icon.is_some() { "  " } else { "" });
        let mut first = icon.map_or(vec![indent.clone()], |icon| vec![icon, Span::raw(" ")]);
        let mut lines = Vec::new();
        for line in text.lines() {
            let line = Line::from(Span::styled(line.to_string(), style));
            lines.extend(wrap(&line, width.max(1), &first, std::slice::from_ref(&indent)).into_iter().map(|row| row.line));
            first = vec![indent.clone()];
        }
        lines.resize_with(lines.len().max(NOTE_ROWS), Line::default);
        lines
    }

    /// Where the fields with a text were drawn.
    pub fn text_areas(&self, hits: &FormHits) -> Vec<Rect> {
        let is_text = |hit: &FieldHit| hit.option.is_none() && matches!(self.fields[hit.field].input, Input::Text { .. });
        let place = |area: &Rect| Rect { x: hits.area.x + area.x, y: hits.area.y + area.y, ..*area }.intersection(hits.area);
        hits.fields.iter().filter(|(_, hit)| is_text(hit)).map(|(area, _)| place(area)).collect()
    }

    /// The rows of the dialog with the form.
    pub fn height(&self, width: u16) -> u16 {
        self.rows(inner_width(width)) + frame_rows(2)
    }

    /// Draws the dialog with the form.
    pub fn draw(&self, frame: &mut Frame, area: Rect, name: &str, hints: Line<'static>, hits: &mut FormHits) {
        // In a very low window, the text gets the row of the divider above it.
        let is_low = area.height < frame_rows(2) + 2;
        let height = area.height.saturating_sub(frame_rows(if is_low { 1 } else { 2 }));
        let ([fields, note], cursor) = self.lines(inner_width(area.width), height.into(), hits);
        hits.area = draw_frame(frame, area, title(name), vec![fields, note], hints);
        if let Some((x, y)) = cursor {
            frame.set_cursor_position((area.x + SIDE_COLUMNS + x, area.y + TOP_ROWS + y));
        }
    }

    /// The rows of the fields and of the text below them.
    fn rows(&self, width: usize) -> u16 {
        u16::try_from(self.fields.len() + self.note(width).len()).unwrap_or(u16::MAX)
    }

    /// The fields and the text below them in at most `height` rows, and the column and the row of the cursor.
    /// In a low window, the field with the cursor stays in view, and in one row what the user has to know.
    pub fn lines(&self, width: usize, height: usize, hits: &mut FormHits) -> ([Vec<Line<'static>>; 2], Option<(u16, u16)>) {
        let least = usize::from(height > 1 || self.note.is_none());
        let mut note = self.note(width);
        let hidden = note.split_off(note.len().min(height.saturating_sub(least)));
        // The empty rows that keep the height are not missing.
        if hidden.iter().any(|line| line.width() > 0)
            && let Some(last) = note.last_mut()
        {
            last.push_span(Span::styled("…", dim()));
            *last = truncate(last, width);
        }
        let shown = (height - note.len()).min(self.fields.len());
        let first = (self.focus + 1).saturating_sub(shown);

        hits.fields.clear();
        let labels = self.fields.iter().map(|field| row::width(field.label)).max().unwrap_or(0);
        let left = 2 + labels + GAP;
        let mut cursor = None;
        let mut line = |(index, field): (usize, &Field)| {
            let is_focused = index == self.focus;
            let y = (index - first) as u16;
            let mut remember = |x: usize, width: usize, option| {
                hits.fields.push((Rect::new(x as u16, y, width as u16, 1), FieldHit { field: index, option }));
            };
            let (value, column) = field.view(is_focused, width.saturating_sub(left), |option, x, size| {
                remember(left + x, size, Some(option));
            });
            remember(0, width, None);
            if is_focused {
                cursor = column.map(|column| ((left + column) as u16, y));
            }
            let style = if is_focused { accent() } else { Style::new() };
            let label = format!("{:<1$}", field.label, labels + GAP);
            let mut spans = vec![Span::styled(if is_focused { "› " } else { "  " }, accent()), Span::styled(label, style)];
            // A placeholder has its style on the line.
            spans.extend(value.spans.into_iter().map(|span| span.patch_style(value.style)));
            Line::from(spans)
        };
        let fields = self.fields.iter().enumerate().skip(first).take(shown).map(&mut line).collect();
        ([fields, note], cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form() -> Form {
        let text = |label| Field::text(label, "empty", "Help.");
        Form::new(vec![text("One"), Field::secret("Key", "none", "Help."), Field::options("Levels", &["low", "mid", "high"], "Help.")])
    }

    fn press(form: &mut Form, code: KeyCode) -> bool {
        form.key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn write(form: &mut Form, text: &str) {
        for c in text.chars() {
            press(form, KeyCode::Char(c));
        }
    }

    fn shown(form: &Form, width: usize, height: usize) -> (Vec<String>, Option<(u16, u16)>) {
        let ([fields, note], cursor) = form.lines(width, height, &mut FormHits::default());
        (fields.iter().chain(&note).map(|line| line.to_string().trim_end().to_string()).collect(), cursor)
    }

    #[test]
    fn values_are_typed_pasted_and_chosen() {
        let mut form = form();
        let empty = ["› One     empty", "  Key     none", "  Levels  ○ low  ○ mid  ○ high", "Help.", ""].map(String::from);
        assert_eq!(shown(&form, 40, 9), (empty.to_vec(), Some((10, 0))));
        write(&mut form, "a é");
        assert!(form.paste("b\r\nc\u{7}") && press(&mut form, KeyCode::Backspace) && !press(&mut form, KeyCode::Left));
        assert_eq!((form.text(0), shown(&form, 40, 9).1), ("a éb", Some((14, 0))));
        assert!(!form.key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::SUPER)), "it is a shortcut of the system");
        form.key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::ALT));
        assert!(form.key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::ALT)));
        assert_eq!(form.text(0), "a");
        form.set_text(0, "a éb");

        press(&mut form, KeyCode::Tab);
        write(&mut form, "sk-1");
        assert_eq!(shown(&form, 40, 9).0[1], "› Key     ••••");
        form.set_text(1, "${KEY}");
        assert_eq!(shown(&form, 40, 9).0[1], "› Key     ${KEY}");

        press(&mut form, KeyCode::Down);
        press(&mut form, KeyCode::Right);
        assert!(press(&mut form, KeyCode::Char(' ')) && !press(&mut form, KeyCode::Left) && press(&mut form, KeyCode::Char(' ')));
        assert_eq!(
            (form.chosen(2), shown(&form, 40, 9)),
            (vec!["low", "mid"], {
                let rows = ["  One     a éb", "  Key     ${KEY}", "› Levels  ● low  ● mid  ○ high", "Help.", ""];
                (rows.map(String::from).to_vec(), None)
            })
        );
        press(&mut form, KeyCode::Char(' '));
        assert_eq!(form.chosen(2), ["mid"]);
    }

    #[test]
    fn clicks_follow_visible_fields_and_skip_cut_options() {
        let mut form = form();
        form.go_to(2);
        press(&mut form, KeyCode::Right);
        press(&mut form, KeyCode::Right);

        let draw = |form: &Form, width| {
            let mut hits = FormHits::default();
            let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 10)).unwrap();
            terminal.draw(|frame| form.draw(frame, frame.area(), "Model", Line::default(), &mut hits)).unwrap();
            hits
        };
        // Only the last field fits, and only its last two options.
        let hits = draw(&form, 27);
        assert!(form.text_areas(&hits).is_empty());
        assert!(form.press(hits.at((12, 3)).unwrap()));
        assert_eq!(form.chosen(2), ["mid"]);
        assert!(hits.at((12, 4)).is_none());

        let hits = draw(&form, 18);
        assert!(!form.press(hits.at((12, 3)).unwrap()));
        assert_eq!(form.chosen(2), ["mid"]);
    }

    #[test]
    fn a_text_can_be_typed_only_in_the_rows_of_its_fields() {
        let mut hits = FormHits::default();
        let mut terminal = ratatui::Terminal::new(ratatui::backend::TestBackend::new(40, 14)).unwrap();
        terminal.draw(|frame| form().draw(frame, Rect::new(0, 2, 40, 12), "Model", Line::default(), &mut hits)).unwrap();
        // The third field has options.
        assert_eq!(form().text_areas(&hits), [Rect::new(2, 5, 36, 1), Rect::new(2, 6, 36, 1)]);
    }

    #[test]
    fn the_cursor_stays_in_view() {
        let mut form = form();
        write(&mut form, "0123456789");
        assert_eq!((shown(&form, 16, 9).0[0].as_str(), shown(&form, 16, 9).1), ("› One     56789", Some((15, 0))));
        form.set_text(0, "0日本語");
        assert_eq!((shown(&form, 16, 9).0[0].as_str(), shown(&form, 16, 9).1), ("› One     本語", Some((14, 0))));
        press(&mut form, KeyCode::Home);
        assert_eq!(shown(&form, 16, 9).1, Some((10, 0)));

        // The options in front give way, and so do the fields above.
        form.go_to(2);
        press(&mut form, KeyCode::Right);
        press(&mut form, KeyCode::Right);
        form.tell(Icon::Failed, "One two \u{1b}[31mthree\u{1b}[0m four five\nsix");
        assert_eq!(shown(&form, 23, 4).0, ["› Levels  ○ mid  ○ high", "✗ One two three four", "  five", "  six"]);
        assert_eq!(shown(&form, 23, 2).0, ["› Levels  ○ mid  ○ high", "✗ One two three four…"]);
        assert_eq!(shown(&form, 23, 1).0, ["✗ One two three four…"]);
        form.go_to(0);
        assert_eq!((shown(&form, 23, 1).0.len(), shown(&form, 23, 1).1), (1, Some((10, 0))));
        assert_eq!(shown(&form, 23, 0), (Vec::new(), None));
    }
}
