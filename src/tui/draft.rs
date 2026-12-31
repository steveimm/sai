use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, LazyLock};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use crossterm::event::KeyCode;
use ratatui::style::Style;
use regex::Regex;
use unicode_segmentation::UnicodeSegmentation;

use crate::agent::prompt::as_typed;
use crate::llm::message::{MAX_IMAGE_BYTES, Part, image_mime, text_of};
use crate::text;
use crate::tui::complete;
use crate::tui::row::{self, Glyph};
use crate::tui::theme::accent;

/// Larger pastes are shown as a label.
const PASTE_LINES: usize = 10;
const PASTE_CHARS: usize = 1000;
pub const TAB: &str = "    ";

static IMAGE_LABEL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\[Image (\d+)\]").unwrap());

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub mime: String,
    /// Base64.
    pub data: String,
}

impl Image {
    /// None for data that is not an image.
    pub fn new(data: &[u8]) -> Option<Self> {
        Some(Self { mime: image_mime(data)?.into(), data: BASE64_STANDARD.encode(data) })
    }
}

/// What is sent, with the pastes expanded. The text has an `[Image N]` label for every image, in order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Prompt {
    pub text: String,
    pub images: Vec<Image>,
}

impl Prompt {
    /// Puts a message back into the form that the input box edits.
    pub fn from_content(content: Vec<Part>) -> Self {
        let mut prompt = Self { text: as_typed(&text_of(&content)), images: Vec::new() };
        for part in content {
            if let Part::Image { mime, data } = part {
                prompt.images.push(Image { mime, data });
            }
        }
        prompt
    }

    pub fn into_content(self) -> Vec<Part> {
        let images = self.images.into_iter().map(|Image { mime, data }| Part::Image { mime, data });
        std::iter::once(Part::text(self.text.trim())).chain(images).collect()
    }

    /// The text for a history without images, so without their labels.
    pub fn text_only(&self) -> String {
        let mut text = self.text.clone();
        if self.images.is_empty() {
            return text;
        }
        for _ in &self.images {
            let Some(label) = IMAGE_LABEL.find(&text).map(|label| label.range()) else { break };
            let space = usize::from(text[label.end..].starts_with(' '));
            text.replace_range(label.start..label.end + space, "");
        }
        // Behind a label, a `/` or `!` was only text.
        if self.text.starts_with(['/', '!']) { text } else { as_typed(&text) }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Content {
    Paste(String),
    Image(Image),
}

/// A label that the cursor skips and that is deleted as a whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element {
    pub range: Range<usize>,
    content: Arc<Content>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Draft {
    pub text: String,
    /// In text order.
    pub elements: Vec<Element>,
}

/// One screen row as byte offsets. `next` is where the following row starts, after a skipped space or line break.
#[derive(Debug, Clone, Copy)]
pub struct TextRow {
    pub start: usize,
    pub end: usize,
    pub next: usize,
}

fn image_label(number: usize) -> String {
    format!("[Image {number}]")
}

/// Pasted text without escape sequences and control characters. Terminals send line breaks as carriage returns.
pub fn clean_paste(text: &str) -> String {
    text::clean(&text::unix_lines(text))
}

/// Pasted text for what has one line, such as the filter of a list.
pub fn paste_line(text: &str) -> String {
    text::single_line(&clean_paste(text))
}

/// Reads the image when the pasted text is the path of one, as terminals send it for dropped files. The error is for the user.
pub fn pasted_image(text: &str, cwd: &Path) -> Option<Result<Image, &'static str>> {
    let text = text.trim();
    let path = complete::unquote(text).1;
    if path.contains('\n') {
        return None;
    }
    let extension = path.rsplit_once('.')?.1.to_lowercase();
    if !["png", "jpg", "jpeg", "gif", "webp"].contains(&extension.as_str()) {
        return None;
    }

    let path = complete::typed_path(text, cwd);
    let size = path.metadata().ok().filter(|file| file.is_file())?.len();
    if size > MAX_IMAGE_BYTES {
        return Some(Err("The image is larger than 10 MB, so its path was inserted."));
    }
    Image::new(&std::fs::read(path).ok()?).map(Ok)
}

impl Draft {
    pub fn plain(text: impl Into<String>) -> Self {
        Self { text: text.into(), elements: Vec::new() }
    }

    fn element(label: String, content: Content) -> Self {
        let range = 0..label.len();
        Self { text: label, elements: vec![Element { range, content: Arc::new(content) }] }
    }

    pub fn image(image: Image) -> Self {
        Self::element(image_label(1), Content::Image(image))
    }

    /// The pasted text, as a label when it is large.
    pub fn pasted(&self, text: String) -> Self {
        let large = text.lines().count() > PASTE_LINES || text.chars().count() > PASTE_CHARS;
        if large { Self::element(self.paste_label(&text), Content::Paste(text)) } else { Self::plain(text) }
    }

    /// The label that ends at `at`, when it stands for this pasted text.
    pub fn label_before(&self, at: usize, text: &str) -> Option<Range<usize>> {
        let element = self.elements.iter().find(|element| element.range.end == at)?;
        matches!(&*element.content, Content::Paste(pasted) if pasted == text).then(|| element.range.clone())
    }

    /// Images belong to the labels in their order, because joined messages repeat numbers.
    /// Images without a label in the text get one at the end.
    pub fn from_prompt(prompt: Prompt) -> Self {
        let mut draft = Self::plain(clean_paste(&prompt.text));
        let mut at = 0;
        for (number, image) in (1..).zip(prompt.images) {
            let label = IMAGE_LABEL.find_at(&draft.text, at).map(|label| label.range());
            let range = label.unwrap_or_else(|| {
                if !draft.text.is_empty() {
                    draft.text.push(' ');
                }
                let start = draft.text.len();
                draft.text.push_str(&image_label(number));
                start..draft.text.len()
            });
            at = range.end;
            draft.elements.push(Element { range, content: Arc::new(Content::Image(image)) });
        }
        draft
    }

    /// A text that was edited outside of the input box. Each label keeps the image with its number, and an image without a label is gone.
    pub fn from_edited(text: &str, images: &[Image]) -> Self {
        let mut draft = Self::plain(clean_paste(text));
        for label in IMAGE_LABEL.captures_iter(&draft.text) {
            let number = label[1].parse::<usize>().ok().and_then(|number| number.checked_sub(1));
            if let Some(image) = number.and_then(|index| images.get(index)) {
                draft.elements.push(Element { range: label.get_match().range(), content: Arc::new(Content::Image(image.clone())) });
            }
        }
        draft
    }

    pub fn expand(&self) -> Prompt {
        let mut prompt = Prompt::default();
        let mut at = 0;
        for element in &self.elements {
            prompt.text.push_str(&self.text[at..element.range.start]);
            match &*element.content {
                Content::Paste(text) => prompt.text.push_str(text),
                Content::Image(image) => {
                    prompt.text.push_str(&self.text[element.range.clone()]);
                    prompt.images.push(image.clone());
                }
            }
            at = element.range.end;
        }
        prompt.text.push_str(&self.text[at..]);
        prompt
    }

    pub fn insert(&mut self, at: usize, other: Self) {
        let index = self.elements.partition_point(|element| element.range.end <= at);
        for element in &mut self.elements[index..] {
            element.range = element.range.start + other.text.len()..element.range.end + other.text.len();
        }
        let moved = other
            .elements
            .into_iter()
            .map(|element| Element { range: element.range.start + at..element.range.end + at, content: element.content });
        self.elements.splice(index..index, moved);
        self.text.insert_str(at, &other.text);
    }

    pub fn cut(&mut self, range: Range<usize>) -> Self {
        let first = self.elements.partition_point(|element| element.range.end <= range.start);
        let last = self.elements.partition_point(|element| element.range.start < range.end);
        let text = self.text.drain(range.clone()).collect();
        let mut elements: Vec<_> = self.elements.drain(first..last).collect();
        for element in &mut elements {
            element.range = element.range.start - range.start..element.range.end - range.start;
        }
        for element in &mut self.elements[first..] {
            element.range = element.range.start - range.len()..element.range.end - range.len();
        }
        Self { text, elements }
    }

    /// Numbers the images in text order and returns where the cursor is afterwards.
    pub fn number_images(&mut self, mut cursor: usize) -> usize {
        let mut number = 0;
        for index in 0..self.elements.len() {
            if !matches!(*self.elements[index].content, Content::Image(_)) {
                continue;
            }
            number += 1;
            let range = self.elements[index].range.clone();
            let label = image_label(number);
            if self.text[range.clone()] == label {
                continue;
            }
            let mut image = self.cut(range.clone());
            if cursor >= range.end {
                cursor = cursor - range.len() + label.len();
            }
            image.elements[0].range = 0..label.len();
            image.text = label;
            self.insert(range.start, image);
        }
        cursor
    }

    /// The label of a large paste, numbered when the draft already has the same one.
    fn paste_label(&self, text: &str) -> String {
        let lines = text.lines().count();
        let size = if lines > PASTE_LINES { format!("{lines} lines") } else { format!("{} characters", text.chars().count()) };
        let taken = |label: &String| self.elements.iter().any(|element| self.text[element.range.clone()] == *label);
        let mut label = format!("[Pasted {size}]");
        let mut number = 2;
        while taken(&label) {
            label = format!("[Pasted {size} #{number}]");
            number += 1;
        }
        label
    }

    pub fn previous(&self, at: usize) -> usize {
        let before = self.elements.iter().rev().find(|element| element.range.end <= at).map(|element| element.range.clone());
        let from = match before {
            Some(range) if range.end == at => return range.start,
            Some(range) => range.end,
            None => 0,
        };
        at - self.text[from..at].graphemes(true).next_back().map_or(0, str::len)
    }

    pub fn next(&self, at: usize) -> usize {
        let after = self.elements.iter().find(|element| element.range.start >= at).map(|element| element.range.clone());
        let to = match after {
            Some(range) if range.start == at => return range.end,
            Some(range) => range.start,
            None => self.text.len(),
        };
        at + self.text[at..to].graphemes(true).next().map_or(0, str::len)
    }

    /// Whitespace, word or punctuation. An element is a word of its own.
    fn class(&self, range: Range<usize>) -> u8 {
        if self.elements.iter().any(|element| element.range == range) {
            return 3;
        }
        match self.text[range].chars().next() {
            Some(c) if c.is_whitespace() => 0,
            Some(c) if c.is_alphanumeric() || c == '_' => 1,
            _ => 2,
        }
    }

    /// Follows `step` over whitespace and then over one word.
    pub fn word(&self, from: usize, step: impl Fn(&Self, usize) -> usize) -> usize {
        let mut at = from;
        let mut found = 0;
        loop {
            let to = step(self, at);
            if to == at {
                return at;
            }
            let class = self.class(at.min(to)..at.max(to));
            if found != 0 && (class != found || class == 3) {
                return at;
            }
            found = class;
            at = to;
        }
    }

    /// The word that this character is in, or the label. None between words.
    pub fn word_around(&self, character: Range<usize>) -> Option<Range<usize>> {
        if self.class(character.clone()) == 3 {
            return Some(character);
        }
        let is_word = |range: Range<usize>| row::is_word(&self.text[range]);
        if !is_word(character.clone()) {
            return None;
        }
        let Range { mut start, mut end } = character;
        while is_word(self.previous(start)..start) {
            start = self.previous(start);
        }
        while is_word(end..self.next(end)) {
            end = self.next(end);
        }
        Some(start..end)
    }

    pub fn line_start(&self, at: usize) -> usize {
        self.text[..at].rfind('\n').map_or(0, |index| index + 1)
    }

    pub fn line_end(&self, at: usize) -> usize {
        self.text[at..].find('\n').map_or(self.text.len(), |index| at + index)
    }

    /// The parts of one line that are never split: graphemes and labels.
    pub fn glyphs(&self, range: Range<usize>) -> Vec<Glyph<'_>> {
        let mut glyphs = Vec::new();
        let mut at = range.start;
        while at < range.end {
            let end = self.next(at);
            let label = self.elements.iter().any(|element| element.range.start == at);
            let text = &self.text[at..end];
            let width = if text == "\t" { TAB.len() } else { row::width(text) };
            glyphs.push(Glyph { text, style: if label { accent() } else { Style::new() }, width });
            at = end;
        }
        glyphs
    }

    pub fn rows(&self, from: usize, width: usize) -> Vec<TextRow> {
        let mut rows = Vec::new();
        let mut start = from;
        loop {
            let line_end = self.line_end(start);
            let glyphs = self.glyphs(start..line_end);
            let mut index = 0;
            loop {
                let (end, next, _) = row::break_at(&glyphs, index, width);
                let bytes = |glyphs: &[Glyph]| glyphs.iter().map(|glyph| glyph.text.len()).sum::<usize>();
                let end_at = start + bytes(&glyphs[index..end]);
                if next >= glyphs.len() {
                    rows.push(TextRow { start, end: line_end, next: line_end + 1 });
                    break;
                }
                let next_at = end_at + bytes(&glyphs[end..next]);
                rows.push(TextRow { start, end: end_at, next: next_at });
                start = next_at;
                index = next;
            }
            if line_end == self.text.len() {
                return rows;
            }
            start = line_end + 1;
        }
    }
}

/// What a key does with the text at the cursor, for the keys that the composer and the one-line fields of a form share.
pub enum Editing {
    /// Puts a character before the cursor.
    Type(char),
    /// Removes a range. `kills` keeps what is removed for pasting it back in the composer.
    Cut { range: Range<usize>, kills: bool },
    /// Moves the cursor.
    Move(usize),
}

/// Maps the keys that both the composer and the fields of a form edit with. None for a key of only one of them.
pub fn shared_edit(draft: &Draft, at: usize, code: KeyCode, ctrl: bool, alt: bool) -> Option<Editing> {
    let word = ctrl || alt;
    let cut = |range: Range<usize>, kills| Some(Editing::Cut { range, kills });
    match code {
        KeyCode::Char(c) if !word => Some(Editing::Type(c)),
        KeyCode::Backspace if word => cut(draft.word(at, Draft::previous)..at, true),
        KeyCode::Delete if word => cut(at..draft.word(at, Draft::next), true),
        KeyCode::Backspace => cut(draft.previous(at)..at, false),
        KeyCode::Delete => cut(at..draft.next(at), false),
        KeyCode::Char('w') if ctrl && !alt => cut(draft.word(at, Draft::previous)..at, true),
        KeyCode::Char('d') if ctrl && !alt => cut(at..draft.next(at), false),
        KeyCode::Char('d') if alt && !ctrl => cut(at..draft.word(at, Draft::next), true),
        KeyCode::Left if word => Some(Editing::Move(draft.word(at, Draft::previous))),
        KeyCode::Right if word => Some(Editing::Move(draft.word(at, Draft::next))),
        KeyCode::Left => Some(Editing::Move(draft.previous(at))),
        KeyCode::Right => Some(Editing::Move(draft.next(at))),
        KeyCode::Char('b') if ctrl && !alt => Some(Editing::Move(draft.previous(at))),
        KeyCode::Char('f') if ctrl && !alt => Some(Editing::Move(draft.next(at))),
        KeyCode::Char('b') if alt && !ctrl => Some(Editing::Move(draft.word(at, Draft::previous))),
        KeyCode::Char('f') if alt && !ctrl => Some(Editing::Move(draft.word(at, Draft::next))),
        _ => None,
    }
}
