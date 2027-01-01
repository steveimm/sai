use std::path::Path;
use std::sync::Arc;

use anyhow::{Result, bail};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::text::Line;
use tokio::task::JoinHandle;

use crate::agent::prompt::as_typed;
use crate::agent::{Agent, Delivery};
use crate::tui::app::{App, Focus, NO_PROVIDER, View, check_images, drive, take_back, take_rows, waiting_lines};
use crate::tui::click::Hints;
use crate::tui::commands::{is_builtin, split_command};
use crate::tui::composer::{Composer, Key};
use crate::tui::dialog::Question;
use crate::tui::draft::Prompt;
use crate::tui::row::{MARGIN, inset, truncate};
use crate::tui::theme::{accent, bold, dim, hints, reversed};
use crate::tui::transcript::{Transcript, TranscriptHit};

/// Narrower windows have no room for two columns.
pub const SPLIT_WIDTH: u16 = 90;
/// What the panel and the conversation keep at least.
const MIN_WIDTHS: (u16, u16) = (30, 40);
/// The rows that the panel needs for its title, an empty row and an input.
pub const MIN_PANEL_ROWS: usize = 3;
/// The part of the window that the panel takes until the user drags its line.
const SHARE: f32 = 0.42;

#[derive(Debug, Clone, PartialEq)]
pub enum ConversationHit {
    Completion { owner: String, index: usize, insert: String },
    Transcript { owner: String, hit: TranscriptHit },
    Pin { index: usize, key: KeyEvent },
    Side { id: String, key: KeyEvent, busy: bool },
    Ask(String),
}

/// The column on the right. It shows the side chat, or the pinned message while that is closed.
#[derive(Default)]
pub struct Panel {
    /// The pinned message and its entry.
    pub pin: Option<(usize, Transcript)>,
    pub side: Option<Side>,
    /// A side chat that is closed keeps its messages.
    is_side_open: bool,

    /// Where the parts were in the last frame. Empty when they were not drawn.
    area: Rect,
    line: Rect,
    close: Rect,
    hints: Hints,
    ask: Rect,
    /// The same escape key can mean interrupt or back.
    busy: bool,
    /// The input of the side chat.
    pub input: Rect,
    pointer: Position,
    /// Set while the line is dragged: how far right of it the drag began.
    resizing: Option<u16>,
}

/// A side chat. Its messages are in the view with the ID of its agent.
pub struct Side {
    pub agent: Arc<Agent>,
    pub composer: Composer,
    driver: JoinHandle<()>,
}

impl Panel {
    pub fn shows_side(&self) -> bool {
        self.is_side_open
    }

    /// Whether the pinned message is on screen.
    pub fn shows_pin(&self) -> bool {
        self.pin.is_some() && !self.is_side_open && !self.area.is_empty()
    }

    pub fn contains(&self, at: (u16, u16)) -> bool {
        self.area.contains(at.into())
    }

    /// Whether the wheel scrolls the panel at this place. Without a second column it does so everywhere.
    pub fn is_under(&self, at: (u16, u16)) -> bool {
        self.contains(at) || (self.area.x == 0 && !self.area.is_empty())
    }

    /// Moves the pointer. Returns whether something looks different because of that.
    pub fn point(&mut self, at: (u16, u16)) -> bool {
        let is_over = |panel: &Self| (panel.close.contains(panel.pointer), panel.line.contains(panel.pointer));
        let before = is_over(self);
        self.pointer = at.into();
        before != is_over(self)
    }

    pub fn is_scanning(&self) -> bool {
        self.side.as_ref().is_some_and(|side| side.composer.scanning())
    }

    pub fn tick(&mut self) {
        self.side.iter_mut().for_each(|side| side.composer.tick());
    }
}

/// The width of the panel at a share of the window, with room for both sides.
fn width_at(share: f32, window: u16) -> u16 {
    let (panel, conversation) = MIN_WIDTHS;
    let most = window.saturating_sub(conversation).max(panel);
    ((share * f32::from(window)).round() as u16).clamp(panel, most)
}

impl App {
    /// What the panel shows, also while the window is too narrow for it.
    pub fn panel_transcript(&mut self) -> Option<&mut Transcript> {
        match &self.panel.side {
            Some(side) if self.panel.is_side_open => self.views.get_mut(&side.agent.id).map(|view| &mut view.transcript),
            _ => self.panel.pin.as_mut().map(|(_, pin)| pin),
        }
    }

    /// The popup can cover both columns. A click on an item must still belong to the same input on release.
    pub fn conversation_hit(&self, at: (u16, u16)) -> Option<ConversationHit> {
        if self.is_covered() {
            return None;
        }
        if self.popup_area.contains(at.into()) {
            let (owner, composer) = match self.focus {
                Focus::Input => (&self.viewing, &self.composer),
                Focus::Side => {
                    let side = self.panel.side.as_ref()?;
                    (&side.agent.id, &side.composer)
                }
                _ => return None,
            };
            let (index, insert) = composer.completion_at(at)?;
            return Some(ConversationHit::Completion { owner: owner.clone(), index, insert });
        }

        let panel = &self.panel;
        let owner = if panel.contains(at) {
            let key = if panel.close.contains(at.into()) {
                Some(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL))
            } else {
                panel.hints.at(at)
            };
            if panel.shows_pin() {
                return Some(ConversationHit::Pin { index: panel.pin.as_ref()?.0, key: key? });
            }
            let side = panel.side.as_ref()?;
            let id = &side.agent.id;
            if panel.ask.contains(at.into()) {
                return Some(ConversationHit::Ask(id.clone()));
            }
            if let Some(key) = key {
                if key.code == KeyCode::Esc && panel.busy != (side.agent.is_running() || self.is_side_connecting()) {
                    return None;
                }
                return Some(ConversationHit::Side { id: id.clone(), key, busy: panel.busy });
            }
            id
        } else {
            &self.viewing
        };
        let hit = self.views.get(owner)?.transcript.hint_at(at)?;
        Some(ConversationHit::Transcript { owner: owner.clone(), hit })
    }

    pub fn activate_conversation(&mut self, hit: ConversationHit) {
        match hit {
            ConversationHit::Completion { index, insert, .. } => self.typing().choose_completion(index, &insert),
            ConversationHit::Ask(_) => self.focus = Focus::Side,
            ConversationHit::Pin { key, .. } | ConversationHit::Side { key, .. } if key.code == KeyCode::Char('d') => {
                self.close_panel();
            }
            ConversationHit::Pin { key, .. } => {
                self.pin_key(key);
            }
            ConversationHit::Side { key, .. } if self.focus == Focus::Side => self.key(key),
            ConversationHit::Side { .. } => {}
            ConversationHit::Transcript { owner, hit } => match hit {
                TranscriptHit::Help => {
                    let _ = self.command("help", "", &[]);
                }
                TranscriptHit::Expand(_) => {
                    if let Some(view) = self.views.get_mut(&owner) {
                        view.transcript.toggle_details();
                    }
                }
                TranscriptHit::Background(id) => {
                    if self.typing().is_empty() {
                        self.move_command(Some(&id));
                    }
                }
            },
        }
    }

    /// The widths of the conversation and of the panel next to it. None when the panel is not there or has no room.
    pub fn split(&self, window: u16) -> Option<(u16, u16)> {
        let is_shown = window >= SPLIT_WIDTH && (self.panel.is_side_open || self.panel.pin.is_some());
        let width = is_shown.then(|| width_at(self.shared.state.read().unwrap().panel.unwrap_or(SHARE), window))?;
        // One column stays empty in front of the line.
        Some((window - width - 1, width))
    }

    /// Draws the panel and returns the room that is left for the conversation.
    pub fn draw_panel(&mut self, frame: &mut Frame, area: Rect) -> Rect {
        (self.panel.area, self.panel.line, self.panel.close, self.panel.input) = Default::default();
        self.panel.hints.clear();
        self.panel.ask = Rect::default();
        let is_split = area.width >= SPLIT_WIDTH;
        let alone = (!is_split && self.reads_side()).then_some((0, area.width));
        let Some((conversation, width)) = self.split(area.width).or(alone) else { return area };
        if usize::from(area.height) < MIN_PANEL_ROWS {
            return area;
        }
        let panel = &mut self.panel;
        panel.area = Rect { x: area.right() - width, width, ..area };

        let buffer = frame.buffer_mut();
        let mut inner = panel.area;
        if is_split {
            // The margin next to the line belongs to it, because one column is hard to hit.
            panel.line = Rect { width: 1 + MARGIN, ..panel.area };
            inner = Rect { x: inner.x + 1, width: width - 1, ..inner };
            let is_held = panel.resizing.is_some() || panel.line.contains(panel.pointer);
            for y in area.y..area.bottom() {
                buffer.set_string(panel.area.x, y, "│", if is_held { accent() } else { dim() });
            }
        }
        panel.close = Rect { x: inner.right().saturating_sub(3), width: 3, height: 1, ..inner }.intersection(inner);
        let title = if panel.is_side_open { "Side chat" } else { "Pinned" };
        let text = inset(inner);
        buffer.set_line(text.x, text.y, &Line::styled(title, accent().patch(bold())), text.width);
        let close = if panel.close.contains(panel.pointer) { accent().patch(reversed()) } else { bold() };
        buffer.set_stringn(panel.close.x, panel.close.y, " x ", panel.close.width.into(), close);

        let body = Rect { y: inner.y + 2, height: inner.height - 2, ..inner };
        if panel.is_side_open {
            self.draw_side(frame, body);
        } else {
            self.draw_pin(frame, body);
        }
        Rect { width: conversation, ..area }
    }

    /// Starts dragging the border of the panel.
    pub fn press_panel(&mut self, at: (u16, u16)) -> bool {
        // Replaces a drag whose end was never reported.
        self.panel.resizing = self.panel.line.contains(at.into()).then(|| at.0 - self.panel.line.x);
        self.panel.resizing.is_some()
    }

    /// Closes what the panel shows on screen. Returns whether there was something.
    pub fn close_panel(&mut self) -> bool {
        let is_on_screen = !self.panel.area.is_empty();
        if self.focus == Focus::Side || (is_on_screen && self.panel.is_side_open) {
            self.close_side();
        } else if self.panel.shows_pin() {
            self.unpin();
        } else {
            return false;
        }
        true
    }

    /// The key that closes the panel, as long as it does that.
    fn close_key(&mut self) -> Option<(&'static str, &'static str)> {
        (!self.is_covered() && self.typing().is_empty()).then_some(("ctrl+d", "close"))
    }

    /// Moves the line to the pointer. Returns false when the drag began somewhere else.
    pub fn drag_panel(&mut self, x: u16) -> bool {
        let Some(offset) = self.panel.resizing else { return false };
        let window = self.panel.area.right();
        if window > 0 {
            let width = width_at(f32::from((window + offset).saturating_sub(x)) / f32::from(window), window);
            self.shared.state.write().unwrap().panel = Some(f32::from(width) / f32::from(window));
        }
        true
    }

    /// Ends the drag of the line and keeps the width for later sessions.
    pub fn release_panel(&mut self) -> bool {
        let was_resizing = self.panel.resizing.take().is_some();
        let share = self.shared.state.read().unwrap().panel;
        if was_resizing {
            self.save(|state| state.panel = share);
        }
        was_resizing
    }

    fn draw_pin(&mut self, frame: &mut Frame, body: Rect) {
        // These rows stay while the key does something else, so that the text does not move.
        let mut rest = body;
        let keys = take_rows(&mut rest, usize::from(body.height > 4));
        take_rows(&mut rest, keys.height.into());
        if !keys.is_empty() {
            let text = inset(keys);
            let browse = (!self.is_covered()).then_some(("shift+↑/↓", "browse"));
            let all = browse.into_iter().chain(self.close_key());
            // The x in the corner closes it too.
            let shown = if hints(all.clone()).width() <= text.width.into() {
                self.panel.hints.add(text, all.clone());
                hints(all)
            } else {
                self.panel.hints.add(text, browse);
                hints(browse)
            };
            frame.buffer_mut().set_line(text.x, text.y, &shown, text.width);
        }
        if let Some((_, pin)) = &mut self.panel.pin {
            pin.draw(frame.buffer_mut(), rest);
        }
    }

    /// Shows paths in the side chat as they are in the folder of the main agent.
    pub fn set_side_folder(&mut self, cwd: &Path) {
        if let Some(side) = &mut self.panel.side {
            side.composer.set_cwd(cwd.into());
            self.views.get_mut(&side.agent.id).into_iter().for_each(|view| view.transcript.set_cwd(cwd));
        }
    }

    // Side chat.

    /// Opens the side chat and asks, or lets the user type when there is no question.
    pub fn ask_aside(&mut self, mut question: Prompt) -> Result<()> {
        if !self.has_provider() {
            bail!(NO_PROVIDER);
        }
        check_images(&self.agent, &question)?;
        if self.panel.side.is_none() {
            let mut composer = Composer::new();
            composer.set_cwd(self.agent.cwd());
            let (agent, driver) = self.start_chat();
            self.panel.side = Some(Side { agent, composer, driver });
        }
        self.panel.is_side_open = true;
        self.focus = Focus::Side;

        if let Some(side) = self.panel.side.as_ref().filter(|_| !question.text.trim().is_empty()) {
            // Recalled as it is, a question such as `/new does what?` would run.
            question.text = as_typed(&question.text);
            self.remember(&question);
            side.agent.submit(question.into_content(), Delivery::Steer);
            self.panel_transcript().into_iter().for_each(Transcript::follow);
        }
        Ok(())
    }

    /// Starts an agent for the side chat, with an empty view.
    fn start_chat(&mut self) -> (Arc<Agent>, JoinHandle<()>) {
        let agent = self.agent.side_chat();
        self.views.insert(agent.id.clone(), View::new(agent.clone(), Transcript::in_folder(&self.agent.cwd())));
        let driver = drive(agent.clone(), self.settled.clone());
        (agent, driver)
    }

    /// Stops an agent of the side chat. Its session stays in the folder of the main one.
    fn stop_chat(&mut self, agent: &Agent, driver: JoinHandle<()>) {
        agent.close();
        self.views.remove(&agent.id);
        self.closing.push((agent.session().path.clone(), driver));
    }

    /// Starts an empty side chat in place of this one. What was not sent stays in the input.
    fn clear_side(&mut self) {
        if self.panel_transcript().is_none_or(|transcript| transcript.is_empty()) {
            return;
        }
        self.take_questions();
        let (agent, driver) = self.start_chat();
        if let Some(side) = &mut self.panel.side {
            let agent = std::mem::replace(&mut side.agent, agent);
            let driver = std::mem::replace(&mut side.driver, driver);
            self.stop_chat(&agent, driver);
        }
    }

    pub fn close_side(&mut self) {
        self.panel.is_side_open = false;
        self.focus = Focus::Input;
    }

    /// Leaves the side chat together with its session.
    pub fn end_side(&mut self) {
        self.panel.is_side_open = false;
        if let Some(side) = self.panel.side.take() {
            self.remember_question(side.composer.input());
            self.stop_chat(&side.agent, side.driver);
        }
    }

    /// Whether the user reads the side chat. While a question about a call is open, it is the conversation with this call.
    pub fn reads_side(&self) -> bool {
        self.focus == Focus::Side && self.questions.front().is_none_or(Question::is_of_side)
    }

    pub fn side_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Esc {
            self.clear_selections();
            if !self.typing().close_popup() && !self.interrupt_side() {
                self.focus = Focus::Input;
            }
            return;
        }
        if key.code == KeyCode::Char('x') && key.modifiers == KeyModifiers::CONTROL {
            return self.clear_side();
        }
        // Tab, alt+↑ and alt+s act on the queue of the main agent, which the side chat does not steer.
        if key.modifiers == KeyModifiers::ALT && matches!(key.code, KeyCode::Up | KeyCode::Char('s'))
            || key.code == KeyCode::Tab && key.modifiers.is_empty() && self.typing().is_empty()
        {
            return;
        }
        if self.shortcut(key) || (!self.typing().completing() && self.scroll_key(key)) {
            return;
        }
        // Questions wait one after the other anyway.
        if let Key::Submit(_) = self.input_key(key) {
            self.submit_side();
        }
    }

    pub fn submit_side(&mut self) {
        let question = self.typing().take();
        // A command means the same in both inputs.
        let result = match split_command(&question.text) {
            Some((name, argument)) if is_builtin(&question.text) => self.command(name, argument, &question.images).unwrap_or(Ok(())),
            _ => self.ask_aside(question),
        };
        if let Err(error) = result {
            self.typing().put_back();
            self.report(&error);
        }
    }

    /// Clears, interrupts or closes, whichever comes first.
    pub fn cancel_side(&mut self) {
        let draft = self.typing().take();
        let had_text = !draft.text.is_empty();
        self.remember_question(draft);
        if !had_text && !self.interrupt_side() {
            self.close_side();
        }
    }

    /// Keeps a question that was not sent. In the main input, a `!` at its start would make it a command.
    fn remember_question(&self, mut question: Prompt) {
        if !is_builtin(&question.text) {
            question.text = as_typed(&question.text);
            self.remember(&question);
        }
    }

    fn interrupt_side(&mut self) -> bool {
        let Some(side) = &self.panel.side else { return false };
        if side.agent.is_running() {
            side.agent.interrupt();
            self.take_questions();
            return true;
        }
        self.is_side_connecting() && self.take_questions()
    }

    /// Whether questions wait because the model is not certain yet.
    pub fn is_side_connecting(&self) -> bool {
        !self.settled.is_cancelled() && self.panel.side.as_ref().is_some_and(|side| !side.agent.queue().messages.is_empty())
    }

    /// Moves the questions that were not sent to the input of the side chat. Returns whether there were any.
    fn take_questions(&mut self) -> bool {
        self.panel.side.as_mut().is_some_and(|side| take_back(side.agent.take_queue(), &mut side.composer))
    }

    /// Nothing starts by itself after an interruption or an error.
    pub fn side_ended(&mut self, id: &str) {
        if self.panel.side.as_ref().is_some_and(|side| side.agent.id == id && side.agent.queue().hold) {
            self.take_questions();
        }
    }

    fn draw_side(&mut self, frame: &mut Frame, body: Rect) {
        let close_key = self.close_key();
        // Its question can be behind one of another agent.
        let (is_covered, is_asking) = (self.is_covered(), self.questions.iter().any(Question::is_of_side));
        let has_keys = self.focus == Focus::Side && !is_covered;
        let Some(side) = &self.panel.side else { return };
        let Some(view) = self.views.get(&side.agent.id) else { return };

        let text = inset(body);
        let activity = view.activity().or_else(|| self.is_side_connecting().then(|| "Connecting".into()));
        let activity = activity.map(|activity| if is_asking { "Waiting for approval".into() } else { activity });
        let is_busy = activity.is_some();
        self.panel.busy = is_busy;
        let status = activity.map(|activity| self.progress_line(activity, view.progress(), None, text.width.into()));
        // Between sending and the start of the run, a question would only flash up.
        let mut waiting = if is_busy { waiting_lines(&side.agent.queue().messages, |_| "next") } else { Vec::new() };
        if !waiting.is_empty() {
            waiting.push(Line::default());
        }

        let ask_side = ("/btw", "ask");
        let keys = match self.focus {
            _ if is_covered || side.composer.completing() => Vec::new(),
            Focus::Side => {
                let ask = ("enter", "ask");
                let escape = ("esc", if is_busy { "interrupt" } else { "back" });
                // While something is typed, ctrl+c clears that.
                let close = close_key.unwrap_or(("ctrl+c", "clear"));
                let clear = ("ctrl+x", "clear chat");
                // Whoever has asked something knows enter, so this gives way first.
                let lines =
                    [vec![ask, escape, close, clear], vec![escape, close, clear], vec![if is_busy { escape } else { close }, clear]];
                let mut lines = lines.into_iter().filter(|_| !view.transcript.is_empty());
                lines.find(|pairs| hints(pairs.iter().copied()).width() <= text.width.into()).unwrap_or_else(|| vec![ask, escape, close])
            }
            _ => [ask_side].into_iter().chain(close_key).collect(),
        };

        let Some(side) = &mut self.panel.side else { return };
        let mut rest = body;
        // In a low window, the input is more useful than its keys.
        let keys_area = take_rows(&mut rest, usize::from(body.height > 3));
        let keys_rect = Rect { y: keys_area.y, height: keys_area.height, ..text };
        self.panel.hints.add(keys_rect, keys.iter().copied());
        if keys.first() == Some(&ask_side) {
            let width = hints([ask_side]).width() as u16;
            if width <= text.width {
                self.panel.ask = Rect { width, ..keys_rect };
            }
        }
        let keys = hints(keys);
        let input = take_rows(&mut rest, side.composer.height(body.width, (body.height / 2).max(3)).into());
        side.composer.draw(frame, input, has_keys, "Ask a side question");
        self.panel.input = input;

        let waiting_area = take_rows(&mut rest, waiting.len());
        let status_area = take_rows(&mut rest, if is_busy { 3 } else { 1 });
        let status = status.filter(|_| status_area.height == 3).map(|line| (status_area.y + 1, line));
        for (y, line) in
            (waiting_area.y..waiting_area.bottom()).zip(waiting).chain(status).chain((keys_area.y..keys_area.bottom()).zip([keys]))
        {
            frame.buffer_mut().set_line(text.x, y, &truncate(&line, text.width.into()), text.width);
        }

        if let Some(view) = self.views.get_mut(&side.agent.id) {
            view.transcript.draw(frame.buffer_mut(), rest);
        }
        if has_keys {
            self.popup_area = side.composer.draw_popup(frame, Rect { y: body.y, height: input.y - body.y, ..input });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_stay_usable_at_every_width() {
        for window in SPLIT_WIDTH..=250 {
            for share in [0.0, 0.2, SHARE, 0.9, 1.0, f32::NAN, -1.0, f32::INFINITY] {
                let width = width_at(share, window);
                assert!(width >= MIN_WIDTHS.0 && window - width >= MIN_WIDTHS.1, "{width} of {window}");
                // A width that was dragged is the same after a restart.
                assert_eq!(width_at(f32::from(width) / f32::from(window), window), width);
            }
        }
    }
}
