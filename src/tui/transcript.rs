use std::mem::{Discriminant, discriminant};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;

use crate::agent::prompt::{shorten_skill, used_skills};
use crate::llm::message::{
    Assistant, Message, NO_RESULT, Part, SHELL, Stop, SubagentResult, ToolResult, ToolStatus, shell_result, text_of,
};
use crate::process::background::Update;
use crate::session::{Entry, Session};
use crate::text::{count_freed, format_duration, plain, plural, single_line};
use crate::tui::cell::{self, Cell, FROM_MAIN, Icon, Tool, skill_title};
use crate::tui::click::Click;
use crate::tui::markdown::Stream;
use crate::tui::row::{self, Hint, Join, Row};
use crate::tui::scrollbar::ScrollBar;
use crate::tui::theme::{bold, dim, reversed, theme};

/// A row of the transcript, counted inside its block so that it stays valid while other blocks change.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Position {
    block: usize,
    row: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Point {
    at: Position,
    /// `BELOW` when the pointer was below the last row.
    column: usize,
}

const BELOW: usize = usize::MAX;

/// Selected text between two points. The end is not included.
#[derive(Debug, Clone, Copy)]
struct Selection {
    anchor: Point,
    head: Point,
}

/// What was there before a click on details. The second click of a double click brings it back.
#[derive(Debug, Clone, Copy)]
struct Before {
    top: Option<Position>,
    open: Option<bool>,
}

/// Which details are shown in blocks that the user has not clicked.
#[derive(Debug, Clone, Copy, Default)]
struct Details {
    all: bool,
    thoughts: bool,
}

/// How a finished call or thought is shown once something else follows it.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
enum Fold {
    #[default]
    None,
    /// One line for this many blocks. The block itself follows when the group is open.
    Start {
        count: usize,
        open: bool,
    },
    Hidden,
}

struct Block {
    cell: Cell,
    /// Part of the response that is still arriving. The finished response replaces it.
    live: bool,
    /// Set when the user clicked this block. Otherwise `Details` decides.
    expanded: Option<bool>,
    fold: Fold,
    /// Whether the group of this block stays open. Set when the user clicked this block or the line of the group.
    open: Option<bool>,
    /// Rows for a width and expansion.
    layout: Option<(usize, bool, Vec<Row>)>,
    /// How many rows the last layout had, or an estimate before that, for a width and expansion.
    height: Option<(usize, bool, usize)>,
}

impl Block {
    fn new(cell: Cell, live: bool) -> Self {
        Self { cell, live, expanded: None, fold: Fold::None, open: None, layout: None, height: None }
    }

    fn is_expanded(&self, details: Details) -> bool {
        self.expanded.unwrap_or(details.all || (details.thoughts && self.cell.is_thought()))
    }

    /// The number of rows, which is an estimate until the block was laid out.
    fn height(&mut self, width: usize, details: Details) -> usize {
        let expanded = self.is_expanded(details);
        if let Some((of_width, of_expanded, rows)) = self.height
            && of_width == width
            && of_expanded == expanded
        {
            return rows;
        }
        let rows = match self.fold {
            Fold::Hidden => 0,
            Fold::Start { open: false, .. } => 2,
            Fold::Start { .. } => 3 + self.cell.estimate(width, expanded),
            Fold::None => 1 + self.cell.estimate(width, expanded),
        };
        self.height = Some((width, expanded, rows));
        rows
    }
}

/// The file and the name of each skill.
pub type Skills = Arc<Vec<(PathBuf, String)>>;

#[derive(Debug, Clone, PartialEq)]
pub enum TranscriptHit {
    Help,
    Expand(usize),
    Background(String),
}

/// A scrollable list of cells. Only the cells on screen are laid out.
#[derive(Default)]
pub struct Transcript {
    blocks: Vec<Block>,
    /// Whether some of them are live. Looking for these in every response would make a long session slow to load.
    has_live: bool,
    /// Entries before this index are already shown.
    next: usize,
    /// Paths in it are shown without it.
    cwd: PathBuf,
    /// The files of all skills, to tell the use of one from other calls.
    skills: Skills,
    /// The ID and the title of each subagent, to name the one that a call is about.
    titles: Vec<(String, String)>,
    details: Details,
    /// Whether the icons of what runs are left out in this frame, so that they blink.
    is_icon_off: bool,
    /// The first row on screen. `None` follows the end.
    top: Option<Position>,
    /// Never follows the end, as for a pinned message.
    fixed: bool,
    /// Where the text is. The scroll bar is in the column after it.
    area: Rect,
    bar: ScrollBar,
    /// The transcript row at each screen row of the last frame.
    visible: Vec<Position>,
    /// Whether the prompt that stays in view covers the first of these rows.
    is_covered: bool,
    selection: Option<Selection>,
    click: Option<Click<Point>>,
    /// Set when this click showed or hid details.
    before: Option<Before>,
}

impl Transcript {
    pub fn in_folder(cwd: &Path) -> Self {
        Self { cwd: cwd.into(), ..Self::default() }
    }

    pub fn set_cwd(&mut self, cwd: &Path) {
        self.cwd = cwd.into();
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// Shows which calls have used a skill. What was one stays one, also when the skills are others now, such as in another folder.
    pub fn set_skills(&mut self, skills: &Skills) {
        if Arc::ptr_eq(&self.skills, skills) {
            return;
        }
        self.skills = skills.clone();
        for block in &mut self.blocks {
            if let Cell::Tool(tool) = &mut block.cell
                && tool.skill.is_none()
                && let Some(skill) = skill_of(tool, skills)
            {
                // `fold` leaves alone what is not in a group any more.
                (tool.skill, block.fold, block.layout, block.height) = (Some(skill), Fold::None, None, None);
            }
        }
    }

    /// Shows the title of a subagent in the calls that have only its ID.
    pub fn set_titles(&mut self, titles: Vec<(String, String)>) {
        if self.titles == titles {
            return;
        }
        self.titles = titles;
        for block in &mut self.blocks {
            if let Cell::Tool(tool) = &mut block.cell
                && tool.subagent.is_none()
                && let Some(title) = title_of(tool, &self.titles)
            {
                (tool.subagent, block.layout, block.height) = (Some(title), None, None);
            }
        }
    }

    /// Lays out everything again, for other colors. The heights stay, and with them the place on screen.
    pub fn recolor(&mut self) {
        for block in &mut self.blocks {
            block.cell.recolor();
            block.layout = None;
        }
    }

    fn call(&self, id: &str, name: &str, arguments: &str) -> Cell {
        let mut tool = Tool::new(id, name, arguments, &self.cwd);
        tool.skill = skill_of(&tool, &self.skills);
        tool.subagent = title_of(&tool, &self.titles);
        Cell::Tool(Box::new(tool))
    }

    pub fn load(session: &Session) -> Self {
        Self::load_first(session, session.entries().len())
    }

    /// Shows only this many entries of a session, because events bring the others.
    pub fn load_first(session: &Session, count: usize) -> Self {
        let mut transcript = Self::default();
        for (index, entry) in session.visible().into_iter().take_while(|(index, _)| *index < count) {
            transcript.add(index, entry);
        }
        transcript.next = count;
        transcript.end_open_calls();
        transcript
    }

    /// A single cell that is read from its start.
    pub fn of_cell(cell: Cell) -> Self {
        let mut transcript = Self { fixed: true, top: Some(Position::default()), ..Self::default() };
        transcript.push(cell);
        transcript
    }

    /// Shows the start of the conversation, in place of an earlier version of it.
    /// The first one has to be there before anything is drawn, because positions count blocks.
    pub fn set_header(&mut self, lines: Vec<Line<'static>>) {
        // The model list can arrive between a press on the help hint and its release.
        if matches!(self.blocks.first().map(|block| &block.cell), Some(Cell::Header(current)) if *current == lines) {
            return;
        }
        let header = Block::new(Cell::Header(lines), false);
        match self.blocks.first_mut() {
            Some(first) if matches!(first.cell, Cell::Header(_)) => *first = header,
            _ => self.blocks.insert(0, header),
        }
    }

    /// Replaces the line of the header that starts like this.
    pub fn set_header_line(&mut self, start: &str, line: Line<'static>) {
        let Some(Cell::Header(lines)) = self.blocks.first().map(|block| &block.cell) else { return };
        let mut lines = lines.clone();
        lines.iter_mut().filter(|old| old.to_string().starts_with(start)).for_each(|old| *old = line.clone());
        self.set_header(lines);
    }

    pub fn push(&mut self, cell: Cell) {
        self.blocks.push(Block::new(cell, false));
    }

    /// Shows a session entry, unless it is already shown.
    pub fn add(&mut self, index: usize, entry: &Entry) {
        if index < self.next {
            return;
        }
        self.next = index + 1;
        match entry {
            Entry::Message { message } => self.add_message(message),
            Entry::Compaction { summary, tokens_freed, .. } => {
                // The window can fill up during a response, which is then requested again.
                self.discard_live();
                let mut title = vec![Span::styled("Compacted the conversation", bold())];
                let freed = count_freed(*tokens_freed);
                if !freed.is_empty() {
                    title.push(Span::styled(format!(" · {freed}"), dim()));
                }
                self.push(Cell::Event { icon: Icon::Done, title: title.into(), details: summary.clone() });
            }
            // Below a response that is arriving, because it could be off the screen above a long one.
            Entry::Recap { text, .. } => self.push(Cell::Note(format!("Recap: {}", single_line(text)))),
            Entry::Timing { duration_ms, finished, interrupted } => {
                let word = if *interrupted { "Interrupted after" } else { "Worked for" };
                let duration = format_duration(Duration::from_millis(*duration_ms));
                self.push(Cell::Timing(format!("{word} {duration} · {}", finished.format("%-I:%M %p"))));
            }
            Entry::Session { cwd, .. } | Entry::Cwd { cwd } => self.cwd.clone_from(cwd),
            Entry::Pin { .. } | Entry::Model { .. } | Entry::Usage { .. } | Entry::Resumed | Entry::Closed | Entry::Unknown => {}
            Entry::Branch { .. } | Entry::Rewind { .. } | Entry::Name { .. } | Entry::Loaded { .. } | Entry::Waiting { .. } => {}
        }
    }

    fn add_message(&mut self, message: &Message) {
        match message {
            Message::User { content } => {
                self.push(Cell::Prompt(prompt_text(content)));
                used_skills(&text_of(content)).0.iter().for_each(|(name, text)| self.push(Cell::skill(skill_title(name), text)));
            }
            Message::Task { text } => self.push(Cell::Task(text.clone())),
            Message::Assistant(message) => self.finish_response(message),
            Message::Tool(result) => self.finish_tool(result.clone()),
            Message::Updates { updates } => updates.iter().for_each(|update| self.push(update_cell(update))),
            Message::Subagents { results } => results.iter().for_each(|result| self.push(subagent_cell(result))),
            Message::Shell { id, command, output, exit_code, moved_to, duration_ms, .. } => {
                match self.blocks.iter().rposition(|block| matches!(&block.cell, Cell::Tool(tool) if tool.id == *id)) {
                    Some(index) => self.move_to_end(index),
                    None => self.push(self.call(id, SHELL, &Tool::shell_arguments(command))),
                }
                self.finish_tool(shell_result(id, output, *exit_code, moved_to.as_deref(), *duration_ms));
            }
            Message::Memory { memory, .. } => {
                let (icon, state) = match memory {
                    Some(memory) => (Icon::Done, plural(memory.notes.len() + memory.left_out, "note", "notes")),
                    None => (Icon::Waiting, "off".into()),
                };
                let title = vec![Span::styled("Memory", bold()), Span::styled(format!(" · {state}"), dim())];
                self.push(Cell::Event { icon, title: title.into(), details: message.untagged_text().unwrap_or_default() });
            }
            Message::Note { .. } | Message::Servers { .. } | Message::Skills { .. } => {
                self.push(Cell::Note(message.untagged_text().unwrap_or_default()));
            }
            // The lines with the duration and of the compaction say it.
            Message::Interrupted | Message::Summary { .. } => {}
        }
    }

    /// A command of the user stands where it was typed until the model sees it, which is where a loaded session shows it.
    fn move_to_end(&mut self, index: usize) {
        if index + 1 == self.blocks.len() {
            return;
        }
        let block = self.blocks.remove(index);
        self.blocks.push(block);
        self.forget_pointer(index);
        match &mut self.top {
            Some(top) if top.block == index => top.block = self.blocks.len() - 1,
            Some(top) if top.block > index => top.block -= 1,
            _ => {}
        }
    }

    /// Ends what the pointer selected or clicked, unless it is above this block. The blocks from there on have moved.
    fn forget_pointer(&mut self, block: usize) {
        self.selection.take_if(|selection| selection.anchor.max(selection.head).at.block >= block);
        self.click.take_if(|click| click.point.at.block >= block);
    }

    // The response that is arriving.

    pub fn text(&mut self, delta: &str) {
        let last = self.blocks.iter_mut().rfind(|block| block.live);
        if let Some(Block { cell: Cell::Answer { live: Some(stream), .. }, layout, .. }) = last {
            stream.push(delta);
            *layout = None;
        } else if !delta.trim().is_empty() {
            let mut stream = Stream::new();
            stream.push(delta.trim_start());
            self.push_live(Cell::Answer { source: String::new(), live: Some(Box::new(stream)) });
        }
    }

    pub fn reasoning(&mut self, delta: &str) {
        let last = self.blocks.iter_mut().rfind(|block| block.live);
        if let Some(Block { cell: Cell::Thinking { text, live: true, .. }, layout, .. }) = last {
            text.push_str(delta);
            *layout = None;
        } else if !delta.trim().is_empty() {
            self.push_live(Cell::Thinking { text: delta.trim_start().into(), tokens: None, live: true, cleaned: Default::default() });
        }
    }

    pub fn draft(&mut self, index: usize, name: &str, arguments: &str) {
        let id = format!("draft-{index}");
        let cell = self.call(&id, name, arguments);
        let draft = self.blocks.iter_mut().rfind(|block| block.live && matches!(&block.cell, Cell::Tool(tool) if tool.id == id));
        match draft {
            Some(block) => {
                block.cell = cell;
                block.layout = None;
            }
            None => self.push_live(cell),
        }
    }

    pub fn push_live(&mut self, cell: Cell) {
        for block in self.blocks.iter_mut().filter(|block| block.live) {
            if let Cell::Thinking { live, .. } = &mut block.cell {
                *live = false;
                block.layout = None;
            }
        }
        let at = self.blocks.iter().rposition(|block| block.live).map_or(self.blocks.len(), |index| index + 1);
        // A command of the user can stand below the response.
        if at < self.blocks.len() {
            self.forget_pointer(at);
            if let Some(top) = self.top.as_mut().filter(|top| top.block >= at) {
                top.block += 1;
            }
        }
        self.blocks.insert(at, Block::new(cell, true));
        self.has_live = true;
    }

    /// Removes the unfinished response, for example before a retry.
    pub fn discard_live(&mut self) {
        self.replace_live(Vec::new());
    }

    pub fn is_thinking(&self) -> bool {
        self.blocks.iter().rfind(|block| block.live).is_some_and(|block| block.cell.is_thought())
    }

    fn finish_response(&mut self, message: &Assistant) {
        let mut cells = Vec::new();
        if let Some(reasoning) = message.reasoning.as_ref().filter(|reasoning| !reasoning.text.trim().is_empty()) {
            // Some servers report zero when they do not count it.
            let tokens = message.usage.and_then(|usage| usage.reasoning).filter(|count| *count > 0);
            cells.push(Cell::Thinking { text: reasoning.text.clone(), tokens, live: false, cleaned: Default::default() });
        }
        if !message.text.trim().is_empty() {
            cells.push(Cell::answer(message.text.trim()));
        }
        cells.extend(message.tool_calls.iter().map(|call| self.call(&call.id, &call.name, &call.arguments)));
        if let Some(error) = &message.error {
            cells.push(Cell::Problem { text: error.clone(), severe: true });
        }
        if message.stop == Stop::Length {
            cells.push(Cell::Problem { text: "The answer was cut by the output limit.".into(), severe: false });
        }
        if message.is_empty() && message.stop == Stop::End {
            cells.push(Cell::Problem { text: "The model returned an empty response.".into(), severe: true });
        }

        self.replace_live(cells);
    }

    /// Puts cells in the place of the response that is arriving. What the user reads stays at the top.
    fn replace_live(&mut self, cells: Vec<Cell>) {
        if !std::mem::take(&mut self.has_live) {
            self.blocks.extend(cells.into_iter().map(|cell| Block::new(cell, false)));
            return;
        }

        let start = self.blocks.iter().position(|block| block.live).unwrap_or(self.blocks.len());
        let end = self.blocks.iter().rposition(|block| block.live).map_or(start, |last| last + 1);
        let new_end = start + cells.len();
        let kinds = |blocks: &[Block]| blocks.iter().map(|block| discriminant(&block.cell)).collect::<Vec<_>>();
        let old_kinds = kinds(&self.blocks[start..end]);
        let reading = self.top.filter(|top| (start..end).contains(&top.block)).and_then(|top| {
            let block = &self.blocks[top.block];
            // A closed thought has no text to stay at, but what follows it has.
            let is_closed = block.cell.is_thought() && !block.is_expanded(self.details);
            let top = if is_closed { Position { block: top.block + 1, row: 0 } } else { top };
            let kind = *old_kinds.get(top.block - start)?;
            Some((kind, self.place_in_text(&self.of_kind(start..end, kind), top)))
        });

        let mut live: Vec<Block> = self.blocks.drain(start..end).collect();
        // Several thoughts become one, which is open when one of them was.
        live.sort_by_key(|block| !(block.cell.is_thought() && block.is_expanded(self.details)));

        // Each cell takes the place of the live one that it finishes, with what the user opened or closed there.
        let blocks = cells.into_iter().map(|cell| match live.iter().position(|block| discriminant(&block.cell) == discriminant(&cell)) {
            Some(index) => Block { cell, live: false, layout: None, ..live.remove(index) },
            None => Block::new(cell, false),
        });
        self.blocks.splice(start..start, blocks);

        let new_kinds = kinds(&self.blocks[start..new_end]);
        if new_kinds == old_kinds {
            return;
        }
        let kept = old_kinds.iter().zip(&new_kinds).take_while(|(old, new)| old == new).count();
        self.forget_pointer(start + kept);
        match self.top {
            Some(top) if top.block >= end => self.top = Some(Position { block: top.block - end + new_end, ..top }),
            // A place at the end stays as it is, because the same text can arrive again, as in a retry.
            Some(top) if top.block >= start + kept && start < self.blocks.len() => {
                let row = reading.and_then(|(kind, place)| self.row_at(&self.of_kind(start..new_end, kind), place));
                self.top = Some(row.unwrap_or(Position { block: new_end, row: 0 }));
            }
            _ => {}
        }
    }

    fn of_kind(&self, blocks: Range<usize>, kind: Discriminant<Cell>) -> Vec<usize> {
        blocks.filter(|&block| discriminant(&self.blocks[block].cell) == kind).collect()
    }

    // Tool calls.

    /// The last open call with this ID, which is then laid out again.
    fn tool(&mut self, id: &str) -> Option<&mut Tool> {
        self.blocks.iter_mut().rev().find_map(|block| match &mut block.cell {
            Cell::Tool(tool) if tool.id == id && tool.result.is_none() => {
                block.layout = None;
                Some(&mut **tool)
            }
            _ => None,
        })
    }

    pub fn finish_tool(&mut self, result: ToolResult) {
        if let Some(tool) = self.tool(&result.call_id) {
            tool.output.clear();
            tool.result = Some(result);
        }
    }

    /// Calls that were running when sai was killed never get a result.
    fn end_open_calls(&mut self) {
        for block in &mut self.blocks {
            let Cell::Tool(tool) = &mut block.cell else { continue };
            if tool.result.is_some() {
                continue;
            }
            block.layout = None;
            tool.result = Some(ToolResult::new(&tool.id, &tool.name, ToolStatus::NotRun, vec![Part::text(NO_RESULT)]));
        }
    }

    pub fn start_shell(&mut self, id: &str, command: &str) {
        self.push(self.call(id, SHELL, &Tool::shell_arguments(command)));
        self.start_tool(id);
    }

    pub fn start_tool(&mut self, id: &str) {
        if let Some(tool) = self.tool(id) {
            tool.started = Some(Instant::now());
        }
    }

    pub fn set_output(&mut self, id: &str, output: String) {
        if let Some(tool) = self.tool(id) {
            tool.output = output;
        }
    }

    pub fn set_note(&mut self, id: &str, note: String) {
        if let Some(tool) = self.tool(id) {
            tool.note = Some(note);
        }
    }

    /// Only the command that alt+b would move has the hint, even if two calls started out of order.
    pub fn set_movable(&mut self, job: Option<(&str, &str)>) {
        for block in &mut self.blocks {
            if let Cell::Tool(tool) = &mut block.cell {
                let id = job.filter(|(call, _)| *call == tool.id && tool.is_running()).map(|(_, id)| id);
                if tool.movable.as_deref() != id {
                    tool.movable = id.map(String::from);
                }
            }
        }
    }

    /// Icons blink together when this gets the same clock for all transcripts.
    pub fn set_blink(&mut self, is_icon_off: bool) {
        self.is_icon_off = is_icon_off;
    }

    // Layout and scrolling.

    /// Folds finished calls and the thoughts between them into one line, once something else follows them.
    fn fold(&mut self) {
        let Details { all, thoughts } = self.details;
        let is_step = |block: &Block| block.cell.is_step() && !(thoughts && block.cell.is_thought());
        let mut start = 0;
        while let Some(others) = self.blocks[start..].iter().position(is_step) {
            start += others;
            let rest = &self.blocks[start..];
            let count = rest.iter().take_while(|block| is_step(block)).count();
            let is_done = count < rest.len() && rest[..count].iter().all(|block| !block.cell.is_unfinished());
            let is_group = is_done && rest[..count].iter().any(|block| matches!(block.cell, Cell::Tool(_)));
            // What the user opened stays in view, and a group that the user closed stays closed when more joins it.
            let open = rest[..count].iter().filter_map(|block| block.open).max().unwrap_or(all);

            for (offset, block) in self.blocks[start..start + count].iter_mut().enumerate() {
                let fold = match offset {
                    _ if !is_group => Fold::None,
                    0 => Fold::Start { count, open },
                    _ if open => Fold::None,
                    _ => Fold::Hidden,
                };
                if block.fold != fold {
                    block.fold = fold;
                    (block.layout, block.height) = (None, None);
                }
            }
            start += count;
        }
    }

    fn rows(&mut self, index: usize) -> &[Row] {
        let width = usize::from(self.area.width);
        let block = &self.blocks[index];
        let expanded = block.is_expanded(self.details);
        let is_current = block.layout.as_ref().is_some_and(|layout| (layout.0, layout.1) == (width, expanded));
        if !is_current {
            let mut parts = Vec::new();
            if let Fold::Start { count, .. } = block.fold {
                // While the user reads, groups are not updated, and a response that broke off can have left this one.
                parts.push(vec![cell::fold_row(self.blocks[index..].iter().take(count).map(|block| &block.cell))]);
            }
            if !matches!(block.fold, Fold::Hidden | Fold::Start { open: false, .. }) {
                let mut rows = self.blocks[index].cell.rows(width, expanded);
                // Open details are closed from everywhere in them.
                if expanded && rows.first().is_some_and(|row| row.toggles) {
                    rows.iter_mut().for_each(|row| row.toggles = true);
                }
                parts.push(rows);
            }

            let mut rows = Vec::new();
            for part in parts.into_iter().filter(|part| !part.is_empty()) {
                if index > 0 || !rows.is_empty() {
                    rows.push(Row::blank());
                }
                rows.extend(part);
            }
            self.blocks[index].height = Some((width, expanded, rows.len()));
            self.blocks[index].layout = Some((width, expanded, rows));
        }
        &self.blocks[index].layout.as_ref().unwrap().2
    }

    fn row(&mut self, at: Position) -> Option<&Row> {
        if at.block < self.blocks.len() { self.rows(at.block).get(at.row) } else { None }
    }

    /// The first row on screen when the end is in view.
    fn last_top(&mut self) -> Position {
        let mut left = usize::from(self.area.height);
        for block in (0..self.blocks.len()).rev() {
            let count = self.rows(block).len();
            if count >= left {
                return Position { block, row: count - left };
            }
            left -= count;
        }
        Position::default()
    }

    fn step(&mut self, at: Position, rows: isize) -> Position {
        // The blocks at the top can be gone since the last frame.
        let mut at = at.min(Position { block: self.blocks.len(), row: 0 });
        let mut left = rows.unsigned_abs();
        while rows < 0 && left > at.row {
            if at.block == 0 {
                return Position::default();
            }
            left -= at.row;
            at.block -= 1;
            at.row = self.rows(at.block).len();
        }
        if rows < 0 {
            return Position { row: at.row - left, ..at };
        }
        while at.block < self.blocks.len() {
            let after = self.rows(at.block).len().saturating_sub(at.row);
            if left < after {
                return Position { row: at.row + left, ..at };
            }
            left -= after;
            at = Position { block: at.block + 1, row: 0 };
        }
        at
    }

    fn scroll_to(&mut self, at: Position) {
        let last = self.last_top();
        self.top = if self.fixed { Some(at.min(last)) } else { (at < last).then_some(at) };
    }

    pub fn scroll(&mut self, rows: isize) {
        let from = self.top.unwrap_or_else(|| self.last_top());
        let to = self.step(from, rows);
        self.scroll_to(to);
    }

    /// Scrolls until about this many rows are above the screen.
    fn scroll_below(&mut self, rows: usize) {
        let mut at = Position { block: 0, row: rows };
        let width = self.area.width.into();
        for block in &mut self.blocks {
            let height = block.height(width, self.details);
            if at.row < height {
                break;
            }
            at = Position { block: at.block + 1, row: at.row - height };
        }
        if at.block < self.blocks.len() {
            // The block can have fewer rows than its estimate.
            at.row = at.row.min(self.rows(at.block).len().saturating_sub(1));
        }
        self.scroll_to(at);
    }

    /// Two rows stay in view, one of them below the sticky prompt.
    pub fn page(&self) -> isize {
        isize::try_from(self.area.height.saturating_sub(2).max(1)).unwrap_or(1)
    }

    pub fn scroll_to_start(&mut self) {
        self.scroll_to(Position::default());
    }

    pub fn follow(&mut self) {
        self.top = None;
        // Finished calls do not fold while text is selected.
        self.clear_selection();
    }

    pub fn is_following(&self) -> bool {
        self.top.is_none()
    }

    /// Scrolls to the start of the previous or next answer.
    pub fn jump(&mut self, forward: bool) {
        let from = self.top.unwrap_or_else(|| self.last_top());
        let answers = self.blocks.iter().enumerate().filter(|(_, block)| matches!(block.cell, Cell::Answer { .. }));
        let mut starts = answers.map(|(block, _)| Position { block, row: 0 });
        let found = if forward { starts.find(|start| *start > from) } else { starts.rfind(|start| *start < from) };
        match found {
            Some(start) => self.scroll_to(start),
            None if forward => self.follow(),
            None => {}
        }
    }

    /// Shows or hides the details of all cells.
    pub fn toggle_details(&mut self) {
        self.details.all = !self.details.all;
        self.blocks.iter_mut().for_each(|block| (block.expanded, block.open) = (None, None));
        self.selection = None;
        self.fold();
    }

    /// Shows the text of all thoughts, which then do not fold together with calls.
    pub fn set_thoughts(&mut self, shown: bool) {
        if self.details.thoughts == shown {
            return;
        }
        self.details.thoughts = shown;
        for block in self.blocks.iter_mut().filter(|block| block.cell.is_thought()) {
            (block.expanded, block.open, block.fold) = (None, None, Fold::None);
            (block.layout, block.height) = (None, None);
        }
        self.selection = None;
        self.fold();
    }

    /// Keeps the text at the top in view when the width changes.
    fn resize(&mut self, area: Rect) {
        if area.width == self.area.width {
            self.area = area;
            return;
        }
        let top = self.top.filter(|top| top.row > 0 && top.block < self.blocks.len());
        let place = top.map(|top| (top.block, self.place_in_text(&[top.block], top)));
        self.area = area;
        self.selection = None;
        if let Some((block, place)) = place {
            self.top = self.row_at(&[block], place).or(self.top);
        }
    }

    /// How much text of these blocks is above a row, and how many rows without text follow from there.
    fn place_in_text(&mut self, blocks: &[usize], at: Position) -> (usize, usize) {
        let mut above = 0;
        for &block in blocks.iter().filter(|&&block| block < at.block) {
            above += match &self.blocks[block].cell {
                // All of it, also when it is closed.
                Cell::Thinking { text, .. } => text_length(&plain(text)),
                _ => self.text_lengths(block).iter().sum(),
            };
        }
        let lengths = self.text_lengths(at.block);
        let (passed, rest) = lengths.split_at(at.row.min(lengths.len()));
        (above + passed.iter().sum::<usize>(), rest.iter().take_while(|&&length| length == 0).count())
    }

    /// The row at this place in the text of these blocks, or else their last one.
    fn row_at(&mut self, blocks: &[usize], (above, blank): (usize, usize)) -> Option<Position> {
        let mut rows = Vec::new();
        for &block in blocks {
            rows.extend(self.text_lengths(block).into_iter().enumerate().map(|(row, length)| (Position { block, row }, length)));
        }
        let mut passed = 0;
        let next = rows.iter().position(|(_, length)| {
            passed += length;
            passed > above
        });
        let row = next.unwrap_or(rows.len()).saturating_sub(blank);
        rows.get(row).or(rows.last()).map(|&(at, _)| at)
    }

    /// How much text is in each row of a block. The label of a thought is none.
    fn text_lengths(&mut self, block: usize) -> Vec<usize> {
        let label = self.blocks[block].cell.is_thought().then(|| self.title_row(block));
        let text = |row: &Row| text_length(&row::slice(&row.line, row.gutter, usize::MAX));
        self.rows(block).iter().enumerate().map(|(index, row)| if Some(index) == label { 0 } else { text(row) }).collect()
    }

    /// A panel or the input can take the whole window. The last rows no longer answer clicks.
    pub fn hide(&mut self) {
        self.area.height = 0;
        self.visible.clear();
    }

    pub fn draw(&mut self, buffer: &mut Buffer, area: Rect) {
        // The column of the scroll bar is always reserved, so that nothing is laid out again when it appears.
        let column = Rect { x: area.right().saturating_sub(1), width: area.width.min(1), ..area };
        let text = row::inset(Rect { width: area.width - column.width, ..area });
        // A pinned message whose end is in view keeps it there when the window or the input box changes.
        let was_at_end = self.fixed && self.area != text && self.top > Some(Position::default()) && Some(self.last_top()) == self.top;
        self.resize(text);
        if was_at_end {
            self.top = Some(self.last_top());
        }
        // The time in these cells changes. Once per frame is enough, because their output can be long.
        self.blocks.iter_mut().filter(|block| block.cell.is_running()).for_each(|block| block.layout = None);
        // What the user reads or selects stays as it is, and so does what a second click may take back.
        let is_clicking = self.before.is_some() && self.click.as_ref().is_some_and(Click::is_recent);
        if self.top.is_none() && self.selection.is_none() && !is_clicking {
            self.fold();
        }
        if let Some(top) = self.top {
            self.scroll_to(top);
        }
        let mut at = self.top.unwrap_or_else(|| self.last_top());
        self.visible.clear();
        let selected = self.selected_range();
        for y in area.y..area.bottom() {
            while at.block < self.blocks.len() && at.row >= self.rows(at.block).len() {
                at = Position { block: at.block + 1, row: 0 };
            }
            let Some(row) = self.row(at) else { break };
            buffer.set_style(Rect { y, height: 1, ..area }, row.line.style);
            buffer.set_line(text.x, y, &row::truncate(&row.line, text.width.into()), text.width);
            if let Some((start, end)) = selected
                && let Some((from, to)) = columns(row, at, start, end)
            {
                let to = to.min(row::line_width(&row.line)).min(text.width.into()) as u16;
                let from = (from as u16).min(to);
                let marked = Rect { x: text.x + from, y, width: to - from, height: 1 };
                buffer.set_style(marked, reversed());
            }
            // Only on screen, so that the rows and the text copied from them stay the same.
            if self.is_icon_off && at.row == self.title_row(at.block) && self.blocks[at.block].cell.blinks() {
                buffer[(text.x, y)].set_symbol(" ");
            }
            self.visible.push(at);
            at.row += 1;
        }
        self.is_covered = self.draw_sticky_prompt(buffer, area);
        self.draw_bar(buffer, column);
    }

    fn draw_bar(&mut self, buffer: &mut Buffer, column: Rect) {
        let first = self.visible.first().copied().unwrap_or_default();
        let (width, details) = (self.area.width.into(), self.details);
        // This goes through all blocks in every frame, so it only adds numbers.
        let sum = |blocks: &mut [Block]| {
            let mut rows = 0;
            for block in blocks {
                rows += block.height(width, details);
            }
            rows
        };
        let above = sum(&mut self.blocks[..first.block]);
        let rest = sum(&mut self.blocks[first.block..]);
        self.bar.draw(buffer, column, above + first.row, above + rest);
    }

    /// Shows the prompt that the text at the top belongs to, when it is scrolled out of view. Returns whether it is.
    fn draw_sticky_prompt(&self, buffer: &mut Buffer, area: Rect) -> bool {
        let Some(top) = self.visible.first().map(|at| at.block) else { return false };
        let prompt = self.blocks[..=top].iter().enumerate().rev().find_map(|(index, block)| match &block.cell {
            Cell::Prompt(text) => Some((index, text, "")),
            Cell::Task(text) => Some((index, text, FROM_MAIN)),
            _ => None,
        });
        let Some((index, text, author)) = prompt else { return false };
        if index == top || area.height < 5 {
            return false;
        }
        let author = if author.is_empty() { String::new() } else { format!("{author} · ") };
        let line = Line::from(vec![Span::styled("› ", bold().patch(dim())), Span::styled(author, dim()), Span::raw(single_line(text))]);
        let row = Rect { height: 1, ..area };
        buffer.set_string(area.x, area.y, " ".repeat(area.width.into()), Style::reset());
        if let Some(tint) = theme().prompt_bg {
            buffer.set_style(row, Style::new().bg(tint));
        }
        let text = row::inset(Rect { width: area.width.saturating_sub(1), ..row });
        buffer.set_line(text.x, text.y, &row::truncate(&line, text.width.into()), text.width);
        true
    }

    // Mouse.

    pub fn contains(&self, x: u16, y: u16) -> bool {
        // With the margin and the scroll bar.
        Rect { x: self.area.x.saturating_sub(row::MARGIN), width: self.area.width + row::MARGIN + 1, ..self.area }.contains((x, y).into())
    }

    fn point(&self, x: u16, y: u16) -> Option<Point> {
        let index = usize::from(y.saturating_sub(self.area.y));
        let column = usize::from(x.saturating_sub(self.area.x));
        match self.visible.get(index) {
            Some(&at) if y >= self.area.y => Some(Point { at, column }),
            Some(&at) => Some(Point { at, column: 0 }),
            None => self.visible.last().map(|&at| Point { at, column: BELOW }),
        }
    }

    /// Look only at the layout of the last frame. A replaced block can no longer answer a click.
    pub fn hint_at(&self, (x, y): (u16, u16)) -> Option<TranscriptHit> {
        if !self.area.contains((x, y).into()) || self.is_covered && y == self.area.y {
            return None;
        }
        let at = self.visible.get(usize::from(y - self.area.y))?;
        let block = self.blocks.get(at.block)?;
        let (width, _, rows) = block.layout.as_ref()?;
        match rows.get(at.row)?.hint_at(usize::from(x - self.area.x), *width)? {
            Hint::Help => Some(TranscriptHit::Help),
            Hint::Expand => Some(TranscriptHit::Expand(at.block)),
            Hint::Background => match &block.cell {
                Cell::Tool(tool) if tool.is_running() => tool.movable.clone().map(TranscriptHit::Background),
                _ => None,
            },
        }
    }

    pub fn press(&mut self, x: u16, y: u16) {
        self.selection = None;
        if self.bar.press(x, y) {
            return self.drag(x, y);
        }
        let last = self.click.take();
        let before = self.before.take();
        let repeated = last.filter(|last| last.is_followed_by((x, y)));
        let point = match (repeated, before) {
            (Some(Click { point, .. }), Some(before)) if point.at.block < self.blocks.len() => {
                self.toggle(point.at);
                self.blocks[point.at.block].open = before.open;
                self.top = before.top;
                // The rows on screen are those that the first click led to.
                self.visible.clear();
                Some(point)
            }
            // The prompt that stays in view hides the row that is there.
            _ if self.is_covered && y == self.area.y => None,
            _ => self.point(x, y),
        };
        let Some(point) = point else { return };
        let click = Click::after(last, (x, y), point);
        self.click = Some(click);
        self.selection = match click.count {
            _ if point.column == BELOW => None,
            2 => self.word_at(point),
            3 => self.line_at(point),
            _ => None,
        };
    }

    pub fn drag(&mut self, x: u16, y: u16) {
        if self.bar.is_held() {
            if let Some(rows) = self.bar.drag(y) {
                self.scroll_below(rows);
            }
            return;
        }
        let Some(click) = self.click else { return };
        let anchor = click.point;
        // The transcript can start at the top of the window, where the pointer cannot go above it.
        let began_below = self.visible.first().is_some_and(|first| anchor.at > *first);
        if y < self.area.y || (y == self.area.y && began_below) {
            self.scroll(-1);
        } else if y >= self.area.bottom() {
            self.scroll(1);
        }
        let Some(head) = self.point(x, y) else { return };
        if click.selects_to((x, y), self.selection.is_some()) {
            // The character under the pointer is part of the selection in both directions.
            let after = |point: Point| Point { column: point.column.saturating_add(1), ..point };
            let (anchor, head) = if head < anchor { (after(anchor), head) } else { (anchor, after(head)) };
            self.selection = Some(Selection { anchor, head });
        }
    }

    /// Ends a click or drag and returns the selected text.
    pub fn release(&mut self) -> Option<String> {
        if self.bar.release() {
            return None;
        }
        if self.selection.is_some() {
            return self.selected_text().filter(|text| !text.is_empty());
        }
        let Click { point: Point { at, column }, count, .. } = self.click?;
        // The second click of a double click only takes back what the first one did.
        if count > 1 || column == BELOW || !self.row(at)?.toggles {
            return None;
        }
        let before = Before { top: self.top, open: self.blocks[at.block].open };
        self.before = Some(before);
        self.toggle(at);

        // The clicked cell stays in place, but the title of a long one that closes can be above the screen.
        let mut top = *self.visible.first()?;
        let title = Position { row: self.title_row(at.block), ..at };
        let covered = usize::from(self.is_covered);
        let is_closed = !self.blocks[at.block].is_expanded(self.details);
        if is_closed && self.visible.get(covered).is_some_and(|first| title < *first) {
            top = Position { row: title.row.saturating_sub(covered), ..title };
        }
        self.scroll_to(top);
        None
    }

    /// The row of a block where its cell starts, below the line of a group.
    fn title_row(&self, block: usize) -> usize {
        let line = if matches!(self.blocks[block].fold, Fold::Start { .. }) { 2 } else { 0 };
        line + usize::from(block > 0)
    }

    /// Shows or hides the calls of a group from its line, or else the details of a cell.
    fn toggle(&mut self, at: Position) {
        match self.blocks[at.block].fold {
            Fold::Start { count, open } if at.row < self.title_row(at.block) => {
                self.blocks[at.block..].iter_mut().take(count).for_each(|block| block.open = Some(!open));
                self.fold();
            }
            _ => {
                let block = &mut self.blocks[at.block];
                block.expanded = Some(!block.is_expanded(self.details));
                block.open = Some(true);
            }
        }
    }

    pub fn clear_selection(&mut self) -> bool {
        self.selection.take().is_some()
    }

    fn selected_range(&self) -> Option<(Point, Point)> {
        self.selection.map(|Selection { anchor, head }| (anchor.min(head), anchor.max(head)))
    }

    fn selected_text(&mut self) -> Option<String> {
        let (start, end) = self.selected_range()?;
        let mut text = String::new();
        let mut at = start.at;
        while at <= end.at && at.block < self.blocks.len() {
            let Some(row) = self.row(at) else {
                at = Position { block: at.block + 1, row: 0 };
                continue;
            };
            if let Some((from, to)) = columns(row, at, start, end) {
                if !text.is_empty() {
                    match row.join {
                        Join::Newline => {
                            text.truncate(text.trim_end_matches(' ').len());
                            text.push('\n');
                        }
                        Join::Space => text.push(' '),
                        Join::Nothing | Join::Decoration => {}
                    }
                }
                text.push_str(&row::slice(&row.line, from, to));
            }
            at.row += 1;
        }
        Some(text.trim_end().into())
    }

    /// The word under the pointer, also when it was wrapped.
    fn word_at(&mut self, point: Point) -> Option<Selection> {
        self.row(point.at)?;
        let rows = self.rows(point.at.block);
        let first = (0..=point.at.row).rev().find(|&row| rows[row].join != Join::Nothing)?;
        let end = (point.at.row + 1..rows.len()).find(|&row| rows[row].join != Join::Nothing).unwrap_or(rows.len());

        let mut word: Option<Selection> = None;
        let mut is_hit = false;
        for (index, row) in (first..).zip(&rows[first..end]) {
            let mut column = 0;
            for letter in row.line.to_string().graphemes(true) {
                let select = |column| Point { at: Position { row: index, ..point.at }, column };
                let start = select(column);
                column += row::width(letter);
                let end = select(column);
                if start.column < row.gutter {
                    continue;
                }
                if row::is_word(letter) {
                    word.get_or_insert(Selection { anchor: start, head: end }).head = end;
                    is_hit |= (start..end).contains(&point);
                } else if is_hit {
                    return word;
                } else {
                    word = None;
                }
            }
        }
        word.filter(|_| is_hit)
    }

    /// The whole line of the source, also when it was wrapped.
    fn line_at(&mut self, point: Point) -> Option<Selection> {
        self.row(point.at)?;
        let rows = self.rows(point.at.block);
        let first = (0..=point.at.row).rev().find(|&row| rows[row].join == Join::Newline)?;
        let last = (point.at.row + 1..rows.len()).find(|&row| rows[row].join == Join::Newline).unwrap_or(rows.len()) - 1;
        let select = |row, column| Point { at: Position { row, ..point.at }, column };
        Some(Selection { anchor: select(first, 0), head: select(last, usize::MAX) })
    }
}

/// The number of characters that are there at every width. Rules and the lines and padding of tables are not.
fn text_length(text: &str) -> usize {
    text.chars().filter(|&c| !c.is_whitespace() && !matches!(c, '─' | '━')).count()
}

/// The selected columns of a row, without its decoration.
fn columns(row: &Row, at: Position, start: Point, end: Point) -> Option<(usize, usize)> {
    if at < start.at || at > end.at || row.join == Join::Decoration {
        return None;
    }
    let from = if at == start.at { row::glyph_start(&row.line, start.column).max(row.gutter) } else { row.gutter };
    let to = if at == end.at { end.column } else { usize::MAX };
    Some((from, to.max(from)))
}

/// The name of the skill whose file a call reads.
fn skill_of(tool: &Tool, skills: &Skills) -> Option<String> {
    let path = tool.read_path()?;
    skills.iter().find(|(file, _)| *file == path).map(|(_, name)| name.clone())
}

/// The title of the subagent that a call resumes, pauses or stops.
fn title_of(tool: &Tool, titles: &[(String, String)]) -> Option<String> {
    let (_, id) = tool.subagent_call()?;
    titles.iter().find(|(known, _)| *known == id).map(|(_, title)| title.clone())
}

/// What the user typed. Images are named by labels in the text.
pub fn prompt_text(content: &[Part]) -> String {
    shorten_skill(&text_of(content)).into_owned()
}

fn event_title(what: String, name: &str) -> Line<'static> {
    vec![Span::styled(what, bold()), Span::raw(format!(" {}", single_line(name)))].into()
}

fn code_block(output: &str) -> String {
    if output.trim().is_empty() { String::new() } else { format!("````\n{}\n````", output.trim_end()) }
}

fn update_cell(update: &Update) -> Cell {
    let failed = update.error.is_some() || (update.kind == "process" && update.exit_code != Some(0));
    let error = update.error.as_ref().map(|error| format!("{error}\n\n")).unwrap_or_default();
    let text = update.label.as_deref().or(update.command.as_deref()).or(update.instruction.as_deref()).unwrap_or_default();
    Cell::Event {
        icon: match () {
            _ if update.event == "gave_up" => Icon::Stopped,
            _ if failed => Icon::Failed,
            _ => Icon::Done,
        },
        title: event_title(format!("{} {}", update.id, update.event.replace('_', " ")), text),
        details: code_block(&(error + &update.output)),
    }
}

fn subagent_cell(result: &SubagentResult) -> Cell {
    let mut title = event_title(format!("subagent {}", result.status.name()), &result.title);
    title.push_span(Span::styled(format!(" · {}", format_duration(Duration::from_millis(result.duration_ms))), dim()));
    Cell::Event { icon: cell::status_icon(result.status), title, details: result.answer.clone() }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::llm::message::{Reasoning, ToolCall};

    fn draw(transcript: &mut Transcript, height: u16) -> Vec<String> {
        draw_at(transcript, 41, height)
    }

    fn draw_at(transcript: &mut Transcript, width: u16, height: u16) -> Vec<String> {
        let area = Rect::new(0, 0, width, height);
        let mut buffer = Buffer::empty(area);
        transcript.draw(&mut buffer, area);
        // The first column is the margin and the last one that of the scroll bar.
        let text = |row: &[ratatui::buffer::Cell]| row[1..row.len() - 1].iter().map(|cell| cell.symbol()).collect::<String>();
        buffer.content.chunks(width.into()).map(|row| text(row).trim_end().to_string()).collect()
    }

    /// A press that the next one follows as fast as in a double click, also on a slow computer.
    fn press(transcript: &mut Transcript, x: u16, y: u16) {
        transcript.press(x, y);
        transcript.click.as_mut().unwrap().time += Duration::from_secs(60);
    }

    fn lines(count: usize) -> Cell {
        Cell::Note((0..count).map(|line| format!("line {line}")).collect::<Vec<_>>().join("\n"))
    }

    #[test]
    fn a_pinned_message_stays_at_its_start() {
        let mut pinned = Transcript::of_cell(lines(10));
        assert_eq!(draw(&mut pinned, 20)[0], "  line 0");
        assert_eq!(draw(&mut pinned, 5)[0], "  line 0");
        pinned.scroll(3);
        assert_eq!(draw(&mut pinned, 5)[0], "  line 3");
    }

    #[test]
    fn a_background_command_that_failed_says_why() {
        let update = json!({
            "id": "process-1", "kind": "process", "event": "failed", "command": "make", "cwd": "/",
            "error": "Timed out after 1 second.", "output": "part", "output_truncated": false,
        });
        let mut transcript = Transcript::of_cell(update_cell(&serde_json::from_value(update).unwrap()));
        transcript.toggle_details();
        let shown = draw(&mut transcript, 9).join("\n");
        assert!(shown.contains("Timed out after 1 second.") && shown.contains("part"), "{shown}");
    }

    #[test]
    fn a_new_header_does_not_move_what_the_user_reads() {
        let header = |count: usize| (0..count).map(|fact| Line::raw(format!("fact {fact}"))).collect::<Vec<_>>();
        let mut transcript = Transcript::default();
        transcript.push(lines(30));
        transcript.set_header(header(5));
        draw(&mut transcript, 8);
        transcript.scroll(-4);
        let shown = draw(&mut transcript, 8);
        transcript.press(3, 1);
        transcript.drag(8, 2);

        for count in [9, 4] {
            transcript.set_header(header(count));
            assert_eq!(draw(&mut transcript, 8), shown);
        }
        assert_eq!(transcript.release().as_deref(), Some("line 19\nline 2"));

        transcript.scroll_to_start();
        assert_eq!(draw(&mut transcript, 13)[10..], ["  fact 3", "", "  line 0"]);
    }

    #[test]
    fn the_text_at_the_top_stays_when_the_width_changes() {
        let paragraphs = (0..20).map(|number| format!("Paragraph {number} with some more words.\n\n")).collect::<String>();
        let mut transcript = Transcript::default();
        transcript.push(lines(1));
        transcript.push(Cell::answer(paragraphs.as_str()));
        transcript.push(Cell::Note((100..300).map(|number| format!("w{number} ")).collect()));
        transcript.push(lines(30));
        draw(&mut transcript, 8);

        // The blank row above an answer.
        transcript.scroll_to_start();
        transcript.jump(true);
        for width in [30, 41] {
            let shown = draw_at(&mut transcript, width, 8);
            assert!(shown[0].is_empty() && shown[1].starts_with("• Paragraph 0"), "{shown:#?}");
        }

        // The last row of a long line.
        transcript.top = Some(Position { block: 2, row: transcript.rows(2).len() - 1 });
        for width in [41, 23] {
            assert_eq!(draw_at(&mut transcript, width, 8)[0], "  w296 w297 w298 w299");
        }

        // An answer that has grown since the last frame.
        transcript.text(&paragraphs);
        transcript.follow();
        draw(&mut transcript, 8);
        transcript.scroll(-20);
        let shown = draw(&mut transcript, 8);
        transcript.text("More.");
        assert_eq!(draw_at(&mut transcript, 40, 8), shown);

        // Below rules and tables, which have other rows at each width.
        let table = "| Name | What it is for |\n| --- | --- |\n| one | some words that wrap when it is narrow |\n| two | short |\n";
        let mut transcript = Transcript::default();
        transcript.push(Cell::answer(
            (0..20).map(|number| format!("## Part {number}\n\nSome words of this part.\n\n---\n\n{table}\n")).collect::<String>(),
        ));
        let shown = draw_at(&mut transcript, 80, 2000);
        let row = shown.iter().position(|row| row.contains("Part 8")).unwrap() - 1;
        transcript.top = Some(Position { block: 0, row });
        for width in [40, 24, 80] {
            assert_eq!(draw_at(&mut transcript, width, 8)[..2], ["", "  Part 8"], "width {width}");
        }
    }

    #[test]
    fn what_the_user_reads_stays_when_the_same_text_arrives_again() {
        let paragraphs = (0..40).map(|number| format!("Paragraph {number}\n\n")).collect::<String>();
        let stream = |transcript: &mut Transcript| {
            transcript.reasoning("Hm");
            transcript.text(&paragraphs);
        };
        let mut transcript = Transcript::default();
        transcript.push(lines(1));
        stream(&mut transcript);
        draw(&mut transcript, 8);
        transcript.scroll(-30);
        let shown = draw(&mut transcript, 8);
        transcript.discard_live();
        stream(&mut transcript);
        assert_eq!(draw(&mut transcript, 8), shown);

        // The task of a subagent, once it starts.
        let prompt = || Cell::Prompt(paragraphs.clone());
        let mut transcript = Transcript::default();
        transcript.push_live(prompt());
        draw(&mut transcript, 8);
        transcript.scroll(-30);
        let shown = draw(&mut transcript, 8);
        transcript.discard_live();
        transcript.push(prompt());
        assert_eq!(draw(&mut transcript, 8), shown);
    }

    #[test]
    fn what_the_main_agent_writes_to_a_subagent_says_so() {
        let mut transcript = Transcript::default();
        transcript.add_message(&Message::Task { text: "Look in src".into() });
        transcript.push(lines(9));
        transcript.add_message(&Message::User { content: vec![Part::text("And in docs")] });
        transcript.push(lines(9));
        let shown = draw(&mut transcript, 40);
        assert_eq!(shown[..2], ["  From Main", "› Look in src"]);
        assert_eq!(shown.iter().filter(|row| row.contains("Main")).count(), 1);

        // The prompt stays at the top while its answer is read.
        draw(&mut transcript, 8);
        transcript.scroll_to_start();
        transcript.scroll(4);
        assert_eq!(draw(&mut transcript, 8)[0], "› From Main · Look in src");
        transcript.follow();
        assert_eq!(draw(&mut transcript, 8)[0], "› And in docs");
    }

    #[test]
    fn a_note_of_sai_is_shown_without_its_tag() {
        let mut transcript = Transcript::default();
        transcript.add_message(&Message::Note { text: "The session was closed.".into() });
        transcript.add_message(&Message::Servers { servers: vec!["notes".into()] });
        let shown = draw_at(&mut transcript, 100, 12).join("\n");
        assert!(shown.contains("The session was closed.") && shown.contains("- notes") && !shown.contains("sai>"), "{shown}");
    }

    #[test]
    fn rows_that_do_not_fit_end_in_an_ellipsis() {
        let mut transcript = Transcript::default();
        transcript.start_shell("id", "seq 30");
        transcript.set_output("id", "1\n".repeat(30));
        transcript.push(Cell::Timing("Worked for 1s · 11:00 PM".into()));
        let shown = draw_at(&mut transcript, 26, 15);
        assert_eq!((shown[1].as_str(), shown[14].as_str()), ("│ … 20 earlier lines · …", "  Worked for 1s · 11:00…"));
    }

    #[test]
    fn dragging_to_the_first_row_scrolls_up() {
        let mut transcript = Transcript::default();
        transcript.push(lines(30));
        assert_eq!(draw(&mut transcript, 5)[0], "  line 25");
        transcript.press(6, 0);
        transcript.drag(10, 0);
        assert_eq!(draw(&mut transcript, 5)[0], "  line 25");

        transcript.press(6, 3);
        for row in ["  line 24", "  line 23"] {
            transcript.drag(3, 0);
            assert_eq!(draw(&mut transcript, 5)[0], row);
        }
        assert!(transcript.release().unwrap().ends_with("line 27\nline"));
    }

    #[test]
    fn the_scroll_bar_leads_to_text_that_was_never_laid_out() {
        let mut transcript = Transcript::default();
        for number in 0..200 {
            transcript.push(Cell::answer(format!("Answer {number}\n\n{}", "- item\n".repeat(number % 30))));
        }
        let thumb = |transcript: &mut Transcript| {
            let area = Rect::new(0, 0, 41, 20);
            let mut buffer = Buffer::empty(area);
            transcript.draw(&mut buffer, area);
            (0..20).filter(|&y| buffer[(40, y)].symbol() != " ").collect::<Vec<u16>>()
        };
        assert_eq!(thumb(&mut transcript), [18, 19]);
        for _ in 0..50 {
            transcript.text("More words of an answer.\n\n");
            assert_eq!(thumb(&mut transcript), [18, 19]);
        }

        // The thumb stays under the pointer, also where the estimates were wrong.
        transcript.press(40, 18);
        for y in (1..18).rev() {
            transcript.drag(40, y);
            assert_eq!(thumb(&mut transcript), [y, y + 1]);
        }
        transcript.drag(1, 0);
        assert_eq!(transcript.release(), None);
        assert_eq!(draw(&mut transcript, 20)[0], "• Answer 0");
        transcript.press(40, 19);
        assert!(transcript.is_following());
    }

    #[test]
    fn text_of_a_tool_can_be_clicked_without_moving_it() {
        let mut transcript = Transcript::default();
        transcript.start_shell("id", "seq 30");
        transcript.set_output("id", (0..30).map(|line| format!("line-{line}\n")).collect());
        let shown = draw(&mut transcript, 20);
        assert_eq!((shown[1].as_str(), shown[7].as_str()), ("│ … 20 earlier lines · ctrl+o expand", "│ line-25"));

        assert_eq!(transcript.hint_at((25, 1)), Some(TranscriptHit::Expand(0)));
        for _ in 0..2 {
            press(&mut transcript, 5, 7);
            transcript.drag(5, 7);
            draw(&mut transcript, 20);
        }
        assert_eq!(transcript.release().as_deref(), Some("line-25"));
        transcript.press(5, 1);
        transcript.release();
        assert_eq!(draw(&mut transcript, 20)[1], "│ line-0");
    }

    /// Presses the button this many times at one place and returns what the last release copies.
    fn clicks(transcript: &mut Transcript, count: usize, (x, y): (u16, u16)) -> Option<String> {
        transcript.click = None;
        let mut copied = None;
        for _ in 0..count {
            transcript.press(x, y);
            copied = transcript.release();
        }
        copied
    }

    /// Presses at the first place, moves to the second one and returns what the release copies.
    fn dragged(transcript: &mut Transcript, from: (u16, u16), to: (u16, u16)) -> Option<String> {
        transcript.click = None;
        transcript.press(from.0, from.1);
        transcript.drag(to.0, to.1);
        transcript.release()
    }

    #[test]
    fn a_double_click_selects_the_word_under_the_pointer_also_when_it_was_wrapped() {
        let mut transcript = Transcript::default();
        transcript.push(Cell::answer("See https://example.com/a/path/that/does/not/fit/one/row/of/the/window, or (日本語) here"));
        let shown = draw(&mut transcript, 10);
        assert_eq!(shown[1..4], ["  https://example.com/a/path/that/does/", "  not/fit/one/row/of/the/window, or (日", "  本 語 ) here"]);

        let address = Some("https://example.com/a/path/that/does/not/fit/one/row/of/the/window");
        for place in [(3, 1), (39, 1), (3, 2), (31, 2)] {
            assert_eq!(clicks(&mut transcript, 2, place).as_deref(), address);
        }
        assert_eq!(clicks(&mut transcript, 2, (34, 2)).as_deref(), Some("or"));
        for place in [(38, 2), (3, 3), (6, 3)] {
            assert_eq!(clicks(&mut transcript, 2, place).as_deref(), Some("日本語"));
        }
        // Beside a word there is nothing to select.
        for place in [(1, 0), (20, 0), (1, 2), (32, 2), (33, 2), (7, 3), (20, 3)] {
            assert_eq!(clicks(&mut transcript, 2, place), None);
        }

        // A row can also end early inside a word.
        let mut transcript = Transcript::default();
        transcript.push(Cell::answer("設定はhttps://example.com/a/path/that/ok/"));
        assert_eq!(draw(&mut transcript, 10)[..2], ["• 設 定", "  は https://example.com/a/path/that/ok/"]);
        assert_eq!(clicks(&mut transcript, 2, (6, 0)).as_deref(), Some("設定はhttps://example.com/a/path/that/ok/"));
        for place in [(7, 0), (30, 0), (1, 1), (2, 1)] {
            assert_eq!(clicks(&mut transcript, 2, place), None);
        }
    }

    #[test]
    fn a_double_click_selects_words_whose_letters_have_accents_or_vowel_signs() {
        for word in ["Re\u{301}sume\u{301}.pdf", "ที่นี่", "हिन्दी", "ﾃﾞｰﾀ"] {
            let mut transcript = Transcript::default();
            transcript.push(Cell::answer(format!("see {word} here")));
            draw(&mut transcript, 5);
            for x in [7, 8] {
                assert_eq!(clicks(&mut transcript, 2, (x, 0)).as_deref(), Some(word));
            }
        }
    }

    #[test]
    fn the_whole_character_under_the_pointer_is_selected() {
        let mut transcript = Transcript::default();
        transcript.push(Cell::answer("日本語テキスト"));
        draw(&mut transcript, 5);
        for (from, to) in [(3, 8), (4, 8), (8, 4), (8, 3)] {
            assert_eq!(dragged(&mut transcript, (from, 0), (to, 0)).as_deref(), Some("日本語"));
        }
    }

    #[test]
    fn a_line_that_is_cut_at_its_start_is_not_joined_to_the_title() {
        let mut transcript = Transcript::default();
        transcript.start_shell("id", "words");
        transcript.set_output("id", (0..200).map(|word| format!("word{word} ")).collect());
        let shown = draw(&mut transcript, 20);
        let first = shown[2].trim_start_matches("│ ");
        assert_eq!(shown[1], "│ … start of the line · ctrl+o expand");
        assert!(clicks(&mut transcript, 3, (5, 4)).unwrap().starts_with(first));
        assert_eq!(dragged(&mut transcript, (5, 0), (40, 2)), Some(format!("words\n{first}")));
    }

    #[test]
    fn a_click_on_the_prompt_at_the_top_or_below_the_text_does_not_reach_what_is_there() {
        let mut transcript = Transcript::default();
        transcript.push(Cell::Prompt("Count".into()));
        transcript.start_shell("id", "seq 30");
        transcript.set_output("id", (0..30).map(|line| format!("line-{line}\n")).collect());
        let shown = draw(&mut transcript, 24);
        let last = shown.iter().rposition(|row| !row.is_empty()).unwrap() as u16;
        for count in 1..=3 {
            assert_eq!(clicks(&mut transcript, count, (5, last + 3)), None);
            assert_eq!(draw(&mut transcript, 24), shown);
        }
        // A drag can still start there.
        assert!(dragged(&mut transcript, (5, last + 3), (3, last - 1)).unwrap().starts_with("line-29\n"));

        transcript.follow();
        draw(&mut transcript, 8);
        transcript.scroll(-1);
        let shown = draw(&mut transcript, 8);
        assert_eq!((shown[0].as_str(), shown[1].as_str()), ("› Count", "│ line-23"));
        for count in 1..=3 {
            assert_eq!(clicks(&mut transcript, count, (5, 0)), None);
        }
        assert_eq!(dragged(&mut transcript, (3, 0), (8, 0)), None);
        assert_eq!(draw(&mut transcript, 8), shown);
    }

    fn finished(id: &str, name: &str, status: ToolStatus) -> ToolResult {
        let content = vec![Part::text("output")];
        ToolResult { duration_ms: 1, ..ToolResult::new(id, name, status, content) }
    }

    #[test]
    fn a_response_that_breaks_off_while_the_user_reads_leaves_a_valid_transcript() {
        let mut transcript = Transcript::default();
        transcript.push(lines(10));
        transcript.push(Cell::Tool(Box::new(Tool::new("1", "read", r#"{"path":"a"}"#, Path::new("")))));
        transcript.finish_tool(finished("1", "read", ToolStatus::Completed));
        let stream = |transcript: &mut Transcript| {
            transcript.reasoning("Hm");
            transcript.text(&"word\n\n".repeat(20));
            draw(transcript, 5);
        };

        // The group that the thought belonged to is laid out again at another width.
        stream(&mut transcript);
        transcript.scroll_to_start();
        transcript.discard_live();
        transcript.draw(&mut Buffer::empty(Rect::new(0, 0, 30, 20)), Rect::new(0, 0, 30, 20));

        // The row at the top is gone before the next frame.
        stream(&mut transcript);
        transcript.scroll(-1);
        transcript.discard_live();
        transcript.scroll(-1);
        assert_eq!(draw(&mut transcript, 5)[4], "╰ 1 line · Took 0.0s");
    }

    #[test]
    fn a_response_that_filled_the_window_is_replaced_by_the_next_one() {
        let mut transcript = Transcript::default();
        transcript.text("Half of");
        transcript.add(0, &Entry::Compaction { summary: "Summary".into(), first_kept: 0, tokens_freed: 1000 });
        transcript.text("All");
        assert_eq!(draw(&mut transcript, 20)[..4], ["✓ Compacted the conversation · 1.0k", "  tokens freed", "", "• All"]);

        // Sessions of earlier versions do not have the number.
        transcript.add(1, &Entry::Compaction { summary: "Summary".into(), first_kept: 0, tokens_freed: 0 });
        assert!(draw(&mut transcript, 60).contains(&"✓ Compacted the conversation".to_string()));
    }

    #[test]
    fn a_running_command_is_laid_out_once_per_frame() {
        let mut transcript = Transcript::default();
        transcript.start_shell("id", "seq 3");
        transcript.set_output("id", "1\n2\n3".into());
        draw(&mut transcript, 20);
        let rows = transcript.rows(0).as_ptr();
        assert_eq!(transcript.rows(0).as_ptr(), rows);
        transcript.set_output("id", "4".into());
        assert_eq!(draw(&mut transcript, 20)[1], "│ 4");
    }

    #[test]
    fn output_of_one_call_does_not_lay_out_the_others_again() {
        let mut transcript = Transcript::default();
        transcript.start_shell("id", "seq 3");
        bash(&mut transcript, "a", 3);
        draw(&mut transcript, 20);
        transcript.set_output("id", "1".into());
        transcript.finish_tool(finished("a", "bash", ToolStatus::Completed));
        assert!(transcript.blocks[0].layout.is_none() && transcript.blocks[1].layout.is_some());
    }

    #[test]
    fn only_the_hints_sai_drew_are_clickable() {
        let mut transcript = Transcript::default();
        transcript.set_header(vec![cell::help_hint()]);
        transcript.push(Cell::Prompt("/help show keys and commands".into()));
        transcript.start_shell("mine", "sleep 1");
        transcript.set_output("mine", "ctrl+o expand\nsend to background".into());
        transcript.set_movable(Some(("mine", "process-1")));
        let rows = draw_at(&mut transcript, 80, 30);
        let at = |text: &str| {
            rows.iter()
                .enumerate()
                .find_map(|(y, line)| {
                    let x = line.find(text)?;
                    Some((row::width(&line[..x]) as u16 + 1, y as u16))
                })
                .unwrap()
        };
        let help = at("show keys");
        assert_eq!(transcript.hint_at(help), Some(TranscriptHit::Help));
        assert_eq!(transcript.hint_at((1, help.1)), None);
        assert_eq!(transcript.hint_at(at("› /help")), None);
        assert_eq!(transcript.hint_at(at("ctrl+o")), None);
        assert_eq!(transcript.hint_at(at("send to background")), None);

        let move_it = at(&format!("{}+b", crate::tui::theme::ALT));
        assert_eq!(transcript.hint_at(move_it), Some(TranscriptHit::Background("process-1".into())));
        transcript.finish_tool(finished("mine", "!", ToolStatus::Completed));
        assert_eq!(transcript.hint_at(move_it), None);
        transcript.hide();
        assert_eq!(transcript.hint_at(help), None);
    }

    #[test]
    fn the_command_that_was_started_last_can_move_to_the_background() {
        let mut transcript = Transcript::default();
        transcript.text("I will build it.");
        transcript.start_shell("mine", "sleep 1");
        let call = ToolCall {
            id: "call".into(),
            name: "bash".into(),
            arguments: Tool::shell_arguments("make"),
            extra_content: None,
            refusal: None,
        };
        transcript.finish_response(&Assistant { text: "I will build it.".into(), tool_calls: vec![call], ..Assistant::default() });
        transcript.start_tool("call");

        transcript.set_movable(Some(("mine", "process-1")));
        assert_eq!(transcript.tool("mine").unwrap().movable.as_deref(), Some("process-1"));
        assert!(transcript.tool("call").unwrap().movable.is_none());
        transcript.set_movable(Some(("call", "process-2")));
        assert_eq!(transcript.tool("call").unwrap().movable.as_deref(), Some("process-2"));
        assert!(transcript.tool("mine").unwrap().movable.is_none());
        transcript.finish_tool(finished("call", "bash", ToolStatus::Completed));
        transcript.set_movable(Some(("mine", "process-1")));
        assert_eq!(transcript.tool("mine").unwrap().movable.as_deref(), Some("process-1"));
        transcript.set_movable(None);
        assert!(transcript.tool("mine").unwrap().movable.is_none());
    }

    #[test]
    fn an_approved_call_that_did_not_run_has_no_approval() {
        let mut transcript = Transcript::default();
        transcript.push(Cell::Tool(Box::new(Tool::new("1", "bash", &Tool::shell_arguments("ls"), Path::new("")))));
        transcript.set_note("1", "approved by user".into());
        assert_eq!(draw(&mut transcript, 5)[1], "╰ approved by user");
        transcript.finish_tool(finished("1", "bash", ToolStatus::NotRun));
        assert_eq!(draw(&mut transcript, 5)[..3], ["■ bash ls", "╰ output", ""]);
    }

    #[test]
    fn a_watcher_that_gave_up_has_not_succeeded() {
        let icon = |event: &str, error: Option<&str>| {
            let update = json!({
                "id": "watch-1", "kind": "watcher", "event": event, "error": error, "exit_code": 7,
                "cwd": "/", "output": "", "output_truncated": false, "log_path": "/log",
            });
            let cell = update_cell(&serde_json::from_value(update).unwrap());
            draw(&mut Transcript::of_cell(cell), 1).remove(0)
        };
        assert_eq!([icon("gave_up", None), icon("gave_up", Some("Timed out."))], ["■ watch-1 gave up"; 2]);
        assert_eq!([icon("matched", None), icon("check_failed", Some("Broken."))], ["✓ watch-1 matched", "✗ watch-1 check failed"]);
    }

    #[test]
    fn only_the_icon_of_a_running_call_blinks() {
        let mut transcript = Transcript::default();
        for id in ["a", "b"] {
            transcript.start_shell(id, "make");
            transcript.set_output(id, "built".into());
        }
        transcript.finish_tool(shell_result("a", "built", Some(0), None, 0));
        // The time that it has run stays zero, however slow the computer is.
        transcript.tool("b").unwrap().started = Some(Instant::now() + Duration::from_secs(60));
        transcript.push(Cell::Tool(Box::new(Tool::new("c", "bash", r#"{"command":"ls"}"#, Path::new("")))));

        let shown = draw(&mut transcript, 20);
        assert_eq!((shown[0].as_str(), shown[4].as_str(), shown[8].as_str()), ("✓ ! make", "● ! make", "○ bash ls"));
        transcript.set_blink(true);
        let mut expected = shown.clone();
        expected[4] = "  ! make".into();
        assert_eq!(draw(&mut transcript, 20), expected);
    }

    #[test]
    fn commands_of_the_user_end_at_once_and_stand_where_a_loaded_session_shows_them() {
        let mut transcript = Transcript::default();
        transcript.push(lines(1));
        transcript.start_shell("a", "make");
        transcript.start_shell("b", "make");
        transcript.finish_tool(shell_result("a", "built", Some(0), None, 0));
        assert_eq!(draw(&mut transcript, 20)[2..7], ["✓ ! make", "│ built", "╰ Took 0.0s", "", "● ! make"]);
        transcript.push(Cell::answer("Done."));

        let entry = |id: &str, output: &str, exit_code| {
            let (id, command, output) = (id.into(), "make".into(), output.into());
            Entry::Message { message: Message::Shell { id, command, cwd: "/".into(), output, exit_code, moved_to: None, duration_ms: 0 } }
        };
        let mut loaded = Transcript::default();
        loaded.push(lines(1));
        loaded.push(Cell::answer("Done."));
        for (index, entry) in [entry("a", "built", Some(0)), entry("b", "", None)].iter().enumerate() {
            transcript.add(index, entry);
            loaded.add(index, entry);
        }
        let shown = draw(&mut transcript, 20);
        assert_eq!(shown, draw(&mut loaded, 20));
        assert_eq!(shown[2..10], ["• Done.", "", "✓ ! make", "│ built", "╰ Took 0.0s", "", "■ ! make", "╰ Took 0.0s · stopped"]);
    }

    #[test]
    fn a_recap_stays_below_the_response_and_the_call_that_it_arrives_in() {
        let mut transcript = Transcript::default();
        transcript.text("I will");
        transcript.add(1, &Entry::Recap { text: "You wanted\na build.".into(), after: 1 });
        transcript.text(" build it.");
        transcript.draft(0, "bash", r#"{"command":"ma"#);
        let shown = draw(&mut transcript, 20);
        assert_eq!(shown[..5], ["• I will build it.", "", "○ bash ma", "", "  Recap: You wanted a build."]);

        let (id, name, arguments) = ("a".into(), "bash".into(), r#"{"command":"make"}"#.into());
        let call = ToolCall { id, name, arguments, extra_content: None, refusal: None };
        let response = Assistant { text: "I will build it.".into(), tool_calls: vec![call], ..Assistant::default() };
        transcript.add(2, &Entry::Message { message: Message::Assistant(response) });
        transcript.start_tool("a");
        assert_eq!(draw(&mut transcript, 20)[2], "● bash make");
        transcript.add(3, &Entry::Message { message: Message::Tool(finished("a", "bash", ToolStatus::Completed)) });
        transcript.text("Built.");
        let shown = draw(&mut transcript, 20);
        assert_eq!(shown[1..7], ["", "  Ran 1 command", "", "  Recap: You wanted a build.", "", "• Built."]);
    }

    #[test]
    fn a_call_that_a_crash_cut_off_does_not_wait_in_a_loaded_session() {
        let folder = std::env::temp_dir().join(format!("sai-test-{}-crash", std::process::id()));
        let mut session = Session::child(Path::new("/"), &folder, "Test");
        let call =
            ToolCall { id: "a".into(), name: "bash".into(), arguments: r#"{"command":"make"}"#.into(), extra_content: None, refusal: None };
        session.push(Entry::Message { message: Message::Assistant(Assistant { tool_calls: vec![call], ..Assistant::default() }) }).unwrap();
        assert_eq!(draw(&mut Transcript::load(&session), 20)[0], "■ bash make");
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_thought_has_the_reported_count_or_else_an_estimate() {
        let label = |usage: &str| {
            let reasoning = r#""reasoning":{"field":"reasoning","text":"A summary."}"#;
            let entry = format!(r#"{{"type":"message","role":"assistant","text":"Yes.",{reasoning},"model":"m",{usage}"stop":"end"}}"#);
            let entry: Entry = serde_json::from_str(&entry).unwrap();
            let mut transcript = Transcript::default();
            transcript.reasoning("A summary.");
            assert_eq!(draw(&mut transcript, 20)[0], "• Thinking");
            transcript.add(0, &entry);
            draw(&mut transcript, 20)[0].clone()
        };
        assert_eq!(label(r#""usage":{"input":9,"output":140,"reasoning":137,"cached":0},"#), "• Thought · 137 tokens");
        for not_reported in
            [r#""usage":{"input":9,"output":140,"reasoning":0,"cached":0},"#, r#""usage":{"input":9,"output":140,"cached":0},"#, ""]
        {
            assert_eq!(label(not_reported), "• Thought · 2 tokens");
        }
    }

    #[test]
    fn finished_calls_become_one_line_when_something_follows() {
        let mut transcript = Transcript::default();
        let call = |transcript: &mut Transcript, id: &str, name: &str, arguments: &str, status| {
            transcript.push(Cell::Tool(Box::new(Tool::new(id, name, arguments, Path::new("")))));
            transcript.finish_tool(finished(id, name, status));
        };
        call(&mut transcript, "1", "read", r#"{"path":"a"}"#, ToolStatus::Completed);
        call(&mut transcript, "2", "read", r#"{"path":"a","offset":9}"#, ToolStatus::Completed);
        transcript.push(Cell::Thinking { text: "Hm".into(), tokens: None, live: false, cleaned: Default::default() });
        call(&mut transcript, "3", "bash", r#"{"command":"ls"}"#, ToolStatus::Failed);
        assert!(draw(&mut transcript, 20).contains(&"✗ bash ls".to_string()));

        transcript.push(Cell::answer("Done."));
        let folded = draw(&mut transcript, 20);
        assert_eq!(folded[..3], ["  Read 1 file, ran 1 command · 1 failed", "", "• Done."]);

        // A click opens the group, and another one closes it.
        transcript.press(6, 0);
        transcript.release();
        assert_eq!(draw(&mut transcript, 20)[..3], ["  Read 1 file, ran 1 command · 1 failed", "", "✓ read a"]);
        transcript.press(10, 0);
        transcript.release();
        assert_eq!(draw(&mut transcript, 20), folded);

        // Edits and rejected calls stay.
        call(&mut transcript, "4", "edit", r#"{"path":"a"}"#, ToolStatus::Completed);
        call(&mut transcript, "5", "bash", r#"{"command":"rm a"}"#, ToolStatus::Rejected);
        transcript.push(Cell::answer("Bye."));
        let shown = draw(&mut transcript, 20);
        assert!(shown.contains(&"✓ edit a".to_string()) && shown.contains(&"✗ bash rm a".to_string()));
    }

    fn bash(transcript: &mut Transcript, id: &str, lines: usize) {
        transcript.push(Cell::Tool(Box::new(Tool::new(id, "bash", &Tool::shell_arguments(&format!("seq {lines}")), Path::new("")))));
        let output = (1..=lines).map(|line| format!("{id}-{line}\n")).collect::<String>();
        transcript.finish_tool(ToolResult { content: vec![Part::text(output)], ..finished(id, "bash", ToolStatus::Completed) });
    }

    /// A click that no other one follows.
    fn click(transcript: &mut Transcript, shown: &[String], text: &str) {
        let y = shown.iter().position(|row| row.contains(text)).unwrap_or_else(|| panic!("{text} is not in {shown:#?}"));
        transcript.press(5, y as u16);
        assert_eq!(transcript.release(), None);
        transcript.click = None;
    }

    #[test]
    fn a_skill_looks_the_same_whoever_uses_it() {
        let read = |transcript: &mut Transcript, id: &str, path: &str, text: &str| {
            let arguments = json!({ "path": path }).to_string();
            let call = ToolCall { id: id.into(), name: "read".into(), arguments, extra_content: None, refusal: None };
            transcript.finish_response(&Assistant { tool_calls: vec![call], ..Assistant::default() });
            transcript.finish_tool(ToolResult::new(id, "read", ToolStatus::Completed, vec![Part::text(text)]));
        };
        let mut transcript = Transcript::default();
        let known =
            |names: &[&str]| Arc::new(names.iter().map(|name| (format!("/skills/{name}/SKILL.md").into(), format!("my-{name}"))).collect());
        transcript.set_skills(&known(&["c"]));
        let used = |name: &str| {
            format!("Follow this skill. Its paths are relative to /{name}.\n\n<skill name=\"{name}\">\nBe {name}.\n</skill>\n\n")
        };
        transcript.add_message(&Message::User { content: vec![Part::text(used("a") + &used("b") + "Sort it.")] });
        read(&mut transcript, "1", "/skills/c/SKILL.md", "---\ndescription: Brief\n---\nBe brief.");
        read(&mut transcript, "2", "notes.md", "Text");
        read(&mut transcript, "3", "/skills/d/SKILL.md", "Be d.");
        transcript.push(Cell::answer("Done."));

        let shown = draw(&mut transcript, 40);
        let rows: Vec<&str> = shown.iter().map(|row| row.trim()).filter(|row| !row.is_empty()).collect();
        let expected = ["› /skill:a /skill:b Sort it.", "✓ skill a", "✓ skill b", "✓ skill my-c", "Read 2 files", "• Done."];
        assert_eq!(rows, expected);
        for (name, text) in [("skill b", "│ Be b."), ("skill my-c", "│ Be brief.")] {
            click(&mut transcript, &shown, name);
            let open = draw(&mut transcript, 40);
            assert!(open.contains(&text.to_string()), "{name}: {open:#?}");
            click(&mut transcript, &open, name);
            assert_eq!(draw(&mut transcript, 40), shown);
        }

        // The list of skills can change, or arrive after an old session was loaded.
        transcript.set_skills(&known(&["d"]));
        let shown = draw(&mut transcript, 40);
        for row in ["✓ skill my-c", "✓ skill my-d", "  Read 1 file"] {
            assert!(shown.contains(&row.to_string()), "{shown:#?}");
        }
    }

    #[test]
    fn a_call_about_a_subagent_has_its_title_and_what_it_is_told_when_it_is_opened() {
        let rows = |transcript: &mut Transcript| {
            let shown = draw(transcript, 60);
            let end = shown.iter().position(|row| row == "• Done.").unwrap();
            shown[..end].to_vec()
        };
        let calls = |arguments: Value| {
            let mut transcript = Transcript::default();
            transcript.push(Cell::Tool(Box::new(Tool::new("1", "subagent", &arguments.to_string(), Path::new("")))));
            transcript.push(Cell::answer("Done."));
            transcript
        };
        let titles = || vec![("2e364683".to_string(), "Review the parser".to_string())];
        let finish = |transcript: &mut Transcript, status, text: &str| {
            transcript.finish_tool(ToolResult::new("1", "subagent", status, vec![Part::text(text)]));
        };

        // The title can become known after the call was drawn.
        let task = (1..=14).map(|line| format!("step {line}\n")).collect::<String>();
        let mut transcript = calls(json!({ "action": "resume", "id": "2e364683", "task": task }));
        assert_eq!(rows(&mut transcript), ["○ subagent resume 2e364683", ""]);
        transcript.set_titles(titles());
        assert_eq!(rows(&mut transcript), ["○ subagent resume Review the parser", ""]);
        finish(&mut transcript, ToolStatus::Completed, "It goes on.");
        let closed = rows(&mut transcript);
        assert_eq!(closed, ["✓ subagent resume Review the parser", "╰ Took 0.0s", ""]);
        click(&mut transcript, &closed, "Review the parser");
        let open = rows(&mut transcript);
        assert_eq!(open[..3], ["✓ subagent resume Review the parser", "  id: 2e364683", "│ step 1"]);
        assert_eq!(open[14..], ["│ step 13", "│ step 14", "│ It goes on.", "╰ Took 0.0s", ""]);
        click(&mut transcript, &open, "step 12");
        assert_eq!(rows(&mut transcript), closed);

        // An unknown ID stays as it is, and its error is in view.
        let mut transcript = calls(json!({ "action": "resume", "id": "abc", "task": "Go on.", "title": "" }));
        transcript.set_titles(titles());
        finish(&mut transcript, ToolStatus::Failed, "Unknown subagent: abc");
        assert_eq!(rows(&mut transcript), ["✗ subagent resume abc", "│ Unknown subagent: abc", "╰ Took 0.0s", ""]);

        // A new one has its title in the call.
        let mut transcript = calls(json!({ "action": "start", "title": "Read\nit", "task": task, "effort": "high" }));
        finish(&mut transcript, ToolStatus::Completed, "Started.");
        let closed = rows(&mut transcript);
        assert_eq!(closed, ["✓ subagent start Read it", "╰ Took 0.0s", ""]);
        click(&mut transcript, &closed, "Took");
        let open = rows(&mut transcript);
        assert_eq!(open[..3], ["✓ subagent start Read it", "  effort: high", "│ step 1"]);
        assert_eq!(open[14..], ["│ step 13", "│ step 14", "│ Started.", "╰ Took 0.0s", ""]);

        // A wrong value stays in view.
        let mut transcript = calls(json!({ "action": "start", "title": 5, "task": "Go." }));
        finish(&mut transcript, ToolStatus::Failed, "Invalid.");
        let closed = rows(&mut transcript);
        click(&mut transcript, &closed, "Took");
        let open = rows(&mut transcript).iter().map(|row| row.trim_end().to_string()).collect::<Vec<_>>();
        assert_eq!(open, ["✗ subagent start", "  title: 5", "│ Go.", "│ Invalid.", "╰ Took 0.0s", ""]);

        // Without a task there is only the call. What the others do not use is not lost in the open one.
        for (action, task) in [("resume", " "), ("pause", "Wait"), ("stop", "End")] {
            let mut transcript = calls(json!({ "action": action, "id": "2e364683", "task": task }));
            transcript.set_titles(titles());
            finish(&mut transcript, ToolStatus::Completed, "Understood.");
            let title = format!("✓ subagent {action} Review the parser");
            let closed = rows(&mut transcript);
            assert_eq!(closed, [title.as_str(), "╰ Took 0.0s", ""]);
            click(&mut transcript, &closed, "Took");
            let open = rows(&mut transcript).iter().map(|row| row.trim_end().to_string()).collect::<Vec<_>>();
            let task = format!("  task: {task}").trim_end().to_string();
            assert_eq!(open, [title.as_str(), "  id: 2e364683", &task, "│ Understood.", "╰ Took 0.0s", ""]);
        }
    }

    #[test]
    fn the_estimate_of_a_call_fits_what_is_shown_of_it() {
        let task = "Some words of a task that has several lines.\n".repeat(30);
        let resume = json!({ "action": "resume", "id": "2e364683", "task": task });
        let read = json!({ "path": "a" });
        let start = json!({ "action": "start", "title": "Read", "task": task });
        let calls = [("subagent", start, "Started."), ("subagent", resume, "It goes on."), ("read", read, task.as_str())];
        for (name, arguments, output) in calls {
            for has_result in [false, true] {
                let mut tool = Tool::new("1", name, &arguments.to_string(), Path::new(""));
                tool.result = has_result.then(|| ToolResult::new("1", name, ToolStatus::Completed, vec![Part::text(output)]));
                let mut cell = Cell::Tool(Box::new(tool));
                for expanded in [false, true] {
                    let (estimate, rows) = (cell.estimate(60, expanded), cell.rows(60, expanded).len());
                    assert!(estimate.abs_diff(rows) <= 4, "{name}, {has_result}, {expanded}: {estimate} for {rows}");
                }
            }
        }
    }

    #[test]
    fn a_group_stays_open_when_the_user_opened_something_in_it() {
        let mut transcript = Transcript::default();
        bash(&mut transcript, "a", 2);
        bash(&mut transcript, "b", 12);
        let shown = draw(&mut transcript, 40);
        click(&mut transcript, &shown, "seq 12");
        let open = draw(&mut transcript, 40);
        assert!(open.contains(&"│ b-1".to_string()));

        transcript.text("Done.");
        let folded = draw(&mut transcript, 40);
        assert_eq!(folded[..2], ["  Ran 2 commands", ""]);
        assert_eq!(folded[2..22], open[..20]);

        // Its line closes it, and later it is as the user left it.
        click(&mut transcript, &folded, "Ran 2");
        let closed = draw(&mut transcript, 40);
        assert_eq!(closed[..3], ["  Ran 2 commands", "", "• Done."]);
        click(&mut transcript, &closed, "Ran 2");
        assert_eq!(draw(&mut transcript, 40), folded);

        // Closing the details closes nothing else, also when more calls join the group.
        click(&mut transcript, &folded, "b-7");
        let shown = draw(&mut transcript, 40);
        assert!(shown.contains(&"│ a-1".to_string()) && !shown.contains(&"│ b-1".to_string()));
        transcript.discard_live();
        bash(&mut transcript, "c", 1);
        transcript.text("Done.");
        assert_eq!(draw(&mut transcript, 40)[..3], ["  Ran 3 commands", "", "✓ bash seq 2"]);

        // The choice is gone once all details were shown and hidden.
        transcript.toggle_details();
        transcript.toggle_details();
        assert_eq!(draw(&mut transcript, 40)[..3], ["  Ran 3 commands", "", "• Done."]);

        // While all details are shown, a group that the user closed stays closed when more calls join it.
        transcript.toggle_details();
        let open = draw(&mut transcript, 40);
        click(&mut transcript, &open, "Ran 3");
        transcript.discard_live();
        bash(&mut transcript, "d", 1);
        transcript.text("Done.");
        assert_eq!(draw(&mut transcript, 40)[..3], ["  Ran 4 commands", "", "• Done."]);
    }

    #[test]
    fn a_finished_response_keeps_what_the_user_opened_in_it() {
        let mut transcript = Transcript::default();
        transcript.reasoning("First\nthought");
        transcript.text("Hello.");
        transcript.reasoning(&(1..9).map(|line| format!("idea {line}\n")).collect::<String>());
        let shown = draw(&mut transcript, 40);
        assert!(!shown.contains(&"  idea 1".to_string()));
        click(&mut transcript, &shown, "Thinking");
        assert!(draw(&mut transcript, 40).contains(&"  idea 1".to_string()));

        let calls = ["x\ny", "z\ny"].map(|text| json!({ "path": "a", "text": text }).to_string());
        calls.iter().enumerate().for_each(|(index, arguments)| transcript.draft(index, "mcp__notes__add", arguments));
        let shown = draw(&mut transcript, 40);
        click(&mut transcript, &shown, "text=z");
        let calls = calls.iter().enumerate().map(|(index, arguments)| ToolCall {
            id: format!("call-{index}"),
            name: "mcp__notes__add".into(),
            arguments: arguments.clone(),
            extra_content: None,
            refusal: None,
        });
        let reasoning = Some(Reasoning { field: "reasoning".into(), text: "First\nthought\nidea 1".into() });
        let message = Assistant { text: "Hello.".into(), reasoning, tool_calls: calls.collect(), ..Assistant::default() };
        transcript.finish_response(&message);

        let shown = draw(&mut transcript, 40);
        assert_eq!(shown[1..6], ["  First", "  thought", "  idea 1", "", "• Hello."]);
        assert_eq!(shown[7..13], ["○ mcp__notes__add path=a text=x y", "", "○ mcp__notes__add", "  path: a", "  text: z", "  y"]);
        assert!(!transcript.blocks.iter().any(|block| block.live));
    }

    #[test]
    fn what_the_user_reads_stays_when_the_parts_of_a_response_are_joined() {
        let parts = ["First.\n\nText.\n\n".to_string(), (0..30).map(|number| format!("Paragraph {number}\n\n")).collect()];
        let output = (0..30).map(|line| format!("line-{line}\n")).collect::<String>();
        let reasoning = Some(Reasoning { field: "reasoning".into(), text: "One\n\nTwo".into() });
        let call = ToolCall {
            id: "call".into(),
            name: "bash".into(),
            arguments: Tool::shell_arguments("make"),
            extra_content: None,
            refusal: None,
        };
        let message = Assistant { text: parts.concat(), reasoning, tool_calls: vec![call], ..Assistant::default() };
        let (id, command) = ("id".into(), "seq 30".into());
        let shell =
            Message::Shell { id, command, cwd: "/".into(), output: output.clone(), exit_code: Some(0), moved_to: None, duration_ms: 0 };

        let first_rows = |scrolled: isize| {
            let mut transcript = Transcript::default();
            transcript.push(lines(1));
            for (thought, part) in ["One", "Two"].iter().zip(&parts) {
                transcript.reasoning(thought);
                transcript.text(part);
            }
            transcript.start_shell("id", "seq 30");
            transcript.set_output("id", output.clone());
            transcript.toggle(Position { block: 5, row: 0 });
            draw(&mut transcript, 6);
            transcript.scroll_to_start();
            transcript.scroll(scrolled);
            let before = draw(&mut transcript, 6);
            // The call that begins is above the command.
            transcript.draft(0, "bash", "{}");
            assert_eq!(draw(&mut transcript, 6)[..2], before[..2]);

            transcript.finish_response(&message);
            let after = draw(&mut transcript, 6);
            // The command goes below the end of the run.
            transcript.push(Cell::Timing("Worked for 1s".into()));
            transcript.add(0, &Entry::Message { message: shell.clone() });
            assert_eq!(draw(&mut transcript, 6)[..2], after[..2]);
            [before, after].map(|rows| rows[..2].join("|"))
        };
        // At the first thought, in the first text, at the closed thought below it, in the second text, and in the command.
        assert_eq!(first_rows(2), ["• Thought · 0 tokens|", "• Thought · 2 tokens|"]);
        assert_eq!(first_rows(5), ["|  Text."; 2]);
        assert_eq!(first_rows(8), ["• Thought · 0 tokens|", "|  Paragraph 0"]);
        assert_eq!(first_rows(20), ["  Paragraph 5|"; 2]);
        assert_eq!(first_rows(80), ["│ line-9|│ line-10"; 2]);
    }

    #[test]
    fn what_the_user_reads_in_a_thought_stays_when_it_is_joined_with_others() {
        let thoughts = ["one", "two", "three", "four"].map(|name| (0..9).map(|line| format!("{name} {line}\n\n")).collect::<String>());
        let reasoning = Reasoning { field: "reasoning".into(), text: thoughts.concat() };
        let message = Assistant { text: "Text.\n\n".repeat(20), reasoning: Some(reasoning), ..Assistant::default() };
        for are_all_open in [true, false] {
            let mut transcript = Transcript::default();
            transcript.set_thoughts(are_all_open);
            transcript.push(lines(1));
            for thought in &thoughts {
                transcript.reasoning(thought);
                transcript.text(&"Text.\n\n".repeat(5));
            }
            if !are_all_open {
                transcript.toggle(Position { block: 5, row: 1 });
            }
            draw(&mut transcript, 6);
            transcript.top = Some(Position { block: 5, row: 8 });
            let shown = draw(&mut transcript, 6);
            assert_eq!(shown[0], "  three 3");
            transcript.finish_response(&message);
            assert_eq!(draw(&mut transcript, 6), shown);
        }
    }

    #[test]
    fn a_selection_stays_when_only_a_message_is_added_below_the_answer() {
        let mut transcript = Transcript::default();
        let text = "One\n\nTwo\n\nThree";
        transcript.text(text);
        draw(&mut transcript, 20);
        transcript.press(2, 2);
        transcript.drag(20, 4);
        transcript.finish_response(&Assistant { text: text.into(), stop: Stop::Length, ..Assistant::default() });
        assert_eq!(transcript.release().as_deref(), Some("Two\n\nThree"));
    }

    #[test]
    fn a_thought_in_parts_stays_open_when_one_part_was() {
        let mut transcript = Transcript::default();
        transcript.toggle_details();
        transcript.reasoning("One\nuno");
        transcript.text("Hello.");
        transcript.reasoning("Two\ndos");
        let open = draw(&mut transcript, 20);
        click(&mut transcript, &open, "uno");
        let shown = draw(&mut transcript, 20);
        assert!(!shown.contains(&"  uno".to_string()) && shown.contains(&"  dos".to_string()));

        let reasoning = Some(Reasoning { field: "reasoning".into(), text: "One\nuno\nTwo\ndos".into() });
        transcript.finish_response(&Assistant { text: "Hello.".into(), reasoning, ..Assistant::default() });
        assert!(draw(&mut transcript, 20).contains(&"  dos".to_string()));
    }

    #[test]
    fn shown_thoughts_do_not_fold_together_with_calls() {
        let mut transcript = Transcript::default();
        transcript.push(Cell::Thinking { text: "One\nuno".into(), tokens: None, live: false, cleaned: Default::default() });
        bash(&mut transcript, "a", 1);
        transcript.push(Cell::Thinking { text: "Two\ndos".into(), tokens: None, live: false, cleaned: Default::default() });
        bash(&mut transcript, "b", 1);
        transcript.push(Cell::answer("Done."));
        transcript.reasoning("Three\ntres");
        let hidden = draw(&mut transcript, 40);
        assert_eq!(hidden[..6], ["  Ran 2 commands", "", "• Done.", "", "• Thinking", "  Three"]);

        transcript.set_thoughts(true);
        let shown = draw(&mut transcript, 40);
        assert_eq!(shown[..6], ["• Thought · 2 tokens", "  One", "  uno", "", "  Ran 1 command", ""]);
        assert_eq!(shown[6..13], ["• Thought · 2 tokens", "  Two", "  dos", "", "  Ran 1 command", "", "• Done."]);

        // One that the user closes stays closed, and only the one that is arriving blinks.
        click(&mut transcript, &shown, "uno");
        transcript.set_thoughts(true);
        transcript.set_blink(true);
        let blinking = draw(&mut transcript, 40);
        assert_eq!(blinking[..4], ["• Thought · 2 tokens", "", "  Ran 1 command", ""]);
        assert_eq!(blinking[12..15], ["  Thinking", "  Three", "  tres"]);

        transcript.set_blink(false);
        transcript.set_thoughts(false);
        assert_eq!(draw(&mut transcript, 40), hidden);
    }

    #[test]
    fn a_click_anywhere_in_open_details_closes_them() {
        let mut transcript = Transcript::default();
        transcript.push(Cell::Prompt("Count".into()));
        bash(&mut transcript, "a", 30);
        transcript.push(lines(3));
        let closed = draw(&mut transcript, 40);
        click(&mut transcript, &closed, "Ran 1");
        let closed = draw(&mut transcript, 40);

        // A click on the preview opens nothing, and one on the row above or below a cell closes nothing.
        click(&mut transcript, &closed, "a-25");
        assert_eq!(draw(&mut transcript, 40), closed);
        click(&mut transcript, &closed, "earlier lines");
        let open = draw(&mut transcript, 50);
        assert!(open.contains(&"│ a-1".to_string()));
        let title = open.iter().position(|row| row.contains("seq 30")).unwrap() as u16;
        for y in [title - 1, title + 34] {
            transcript.press(5, y);
            transcript.release();
            assert_eq!(draw(&mut transcript, 50), open);
        }
        click(&mut transcript, &open, "a-15");
        assert_eq!(draw(&mut transcript, 40), closed);
        assert!(transcript.is_following());

        // From the middle of a long cell, its title comes into view below the prompt.
        click(&mut transcript, &closed, "earlier lines");
        draw(&mut transcript, 10);
        transcript.scroll_to_start();
        transcript.scroll(15);
        let middle = draw(&mut transcript, 10);
        assert_eq!(middle[0], "› Count");
        click(&mut transcript, &middle, "Count");
        assert_eq!(draw(&mut transcript, 10), middle);
        transcript.press(5, 5);
        transcript.release();
        let after = draw(&mut transcript, 10);
        assert_eq!(after[..3], ["› Count", "✓ bash seq 30", "│ … 20 earlier lines · ctrl+o expand"]);
    }

    #[test]
    fn a_double_click_in_open_details_selects_a_word_and_leaves_them_open() {
        let mut transcript = Transcript::default();
        transcript.push(Cell::Prompt("Count".into()));
        bash(&mut transcript, "a", 60);
        let shown = draw(&mut transcript, 20);
        click(&mut transcript, &shown, "earlier lines");
        transcript.scroll(20);
        transcript.push(lines(3));
        let open = draw(&mut transcript, 20);

        // The first click leads to the end, where the call would fold.
        let y = open.iter().position(|row| row == "│ a-20").unwrap() as u16;
        for selected in [None, Some("a-20"), Some("a-20")] {
            press(&mut transcript, 4, y);
            transcript.drag(4, y);
            let shown = draw(&mut transcript, 20);
            assert_eq!(transcript.release().as_deref(), selected);
            assert_eq!(shown, open);
            assert_eq!(draw(&mut transcript, 20) == open, selected.is_some());
        }
    }
}
