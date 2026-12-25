use crate::llm::message::Message;
use crate::session::{Entry, Session};
use crate::text::{clip, count_freed, plural};
use crate::tui::commands::{ASSISTANT, message_label};
use crate::tui::dialog::Item;

/// In front of the first row of a branch, when more branches follow.
const FIRST: &str = "├─ ";
/// In front of the first row of the last branch.
const FIRST_OF_LAST: &str = "└─ ";
/// In front of the other rows of a branch, when more branches follow.
const REST: &str = "│  ";
const REST_OF_LAST: &str = "   ";

/// What the user can continue from, in all branches of a conversation.
/// A row is an entry with something to read and has its index. Row 0 is the start, which is not shown.
pub struct Tree<'a> {
    session: &'a Session,
    parents: Vec<usize>,
    /// The entry where the conversation is now.
    end: usize,
    items: Vec<Option<Item>>,
    /// The last row up to each entry.
    row_of: Vec<usize>,
    /// The rows that follow each row.
    next: Vec<Vec<usize>>,
}

impl<'a> Tree<'a> {
    pub fn new(session: &'a Session) -> Self {
        let (parents, end) = session.tree();
        let mut items: Vec<Option<Item>> = session.entries().iter().enumerate().map(|(index, entry)| item(index, entry)).collect();
        for (index, calls) in silent_ends(session, &parents, &items) {
            items[index] = Some(Item::new(index.to_string(), format!("{ASSISTANT}: {}", plural(calls, "tool call", "tool calls")), ""));
        }
        let mut row_of = vec![0; items.len()];
        let mut next = vec![Vec::new(); items.len()];
        for (index, item) in items.iter().enumerate() {
            let before = row_of[parents[index]];
            row_of[index] = if item.is_some() { index } else { before };
            if item.is_some() {
                next[before].push(index);
            }
        }
        Self { session, parents, end, items, row_of, next }
    }

    /// The row where the conversation is now.
    pub fn here(&self) -> usize {
        self.row_of[self.end]
    }

    /// Where the conversation continues from a row: before a message of the user, and after anything else.
    pub fn place(&self, row: usize) -> usize {
        let entries = self.session.entries();
        match entries[row] {
            Entry::Message { message: Message::User { .. } } => self.parents[row],
            _ if row == self.here() => self.end,
            // The end of a branch includes what the model did last without a word.
            _ if self.next[row].is_empty() => {
                (row..entries.len()).rfind(|&index| self.row_of[index] == row && entries[index].is_said()).unwrap_or(row)
            }
            _ => self.end_of(row),
        }
    }

    /// The last entry that belongs to a row: the results of its calls and what they loaded,
    /// its timing and the mark of an interruption.
    fn end_of(&self, row: usize) -> usize {
        let entries = self.session.entries();
        let belongs = |entry: &Entry| match entry {
            Entry::Message { message } => matches!(message, Message::Tool(_) | Message::Interrupted),
            entry => matches!(entry, Entry::Timing { .. } | Entry::Loaded { .. }),
        };
        (row..entries.len()).fold(row, |end, index| if self.parents[index] == end && belongs(&entries[index]) { index } else { end })
    }

    /// All rows. Branches are below the row where they start, the current one first.
    pub fn items(&self) -> Vec<Item> {
        let mut is_current = vec![false; self.items.len()];
        let mut row = self.here();
        while row > 0 {
            is_current[row] = true;
            row = self.row_of[self.parents[row]];
        }

        let mut items = Vec::new();
        let mut waiting = vec![(0, Vec::new())];
        while let Some((row, branches)) = waiting.pop() {
            let mut below: Vec<&'static str> = branches.clone();
            if let Some(line) = below.last_mut() {
                *line = if matches!(*line, FIRST | REST) { REST } else { REST_OF_LAST };
            }
            let mut next = self.next[row].clone();
            next.sort_by_key(|&row| !is_current[row]);
            for (position, &row) in next.iter().enumerate().rev() {
                let mut branches = below.clone();
                if next.len() > 1 {
                    branches.push(if position + 1 < next.len() { FIRST } else { FIRST_OF_LAST });
                }
                waiting.push((row, branches));
            }
            items.extend(self.items[row].clone().map(|item| Item { branches, ..item.current(is_current[row]) }));
        }
        items
    }
}

/// The ends of branches where the model only made calls after a message of the user, with their number.
/// Without a row of their own, this work could not be reached again, because the message leads to the place before it.
fn silent_ends(session: &Session, parents: &[usize], items: &[Option<Item>]) -> Vec<(usize, usize)> {
    let entries = session.entries();
    let mut is_end: Vec<bool> = entries.iter().map(Entry::is_said).collect();
    for index in 0..entries.len() {
        is_end[parents[index]] &= !entries[index].is_said();
    }

    let calls_before = |end: usize| {
        let mut calls = 0;
        let mut index = end;
        while index > 0 && items[index].is_none() {
            calls += usize::from(entries[index].is_work());
            index = parents[index];
        }
        let is_prompt = matches!(entries[index], Entry::Message { message: Message::User { .. } });
        (is_prompt && calls > 0).then_some((end, calls))
    };
    (0..entries.len()).filter(|&index| is_end[index]).filter_map(calls_before).collect()
}

/// The row of an entry. Nothing for work, notes and other things that the user does not go to.
fn item(index: usize, entry: &Entry) -> Option<Item> {
    let (label, detail) = match entry {
        Entry::Message { message: Message::Shell { command, .. } } => (format!("You: !{}", clip(command, 300)), String::new()),
        Entry::Compaction { tokens_freed, .. } => ("Compacted the conversation".into(), count_freed(*tokens_freed)),
        _ => (message_label(entry)?, String::new()),
    };
    Some(Item::new(index.to_string(), label, detail))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::message::{Assistant, Part, ToolCall, shell_result};

    fn said(message: Message) -> Entry {
        Entry::Message { message }
    }

    fn prompt(text: &str) -> Entry {
        said(Message::User { content: vec![Part::text(text)] })
    }

    fn answer(text: &str) -> Entry {
        said(Message::Assistant(Assistant { text: text.into(), ..Assistant::default() }))
    }

    /// A response that calls a tool, and the result.
    fn work(text: &str) -> [Entry; 2] {
        let call = ToolCall { id: "a".into(), name: "bash".into(), arguments: "{}".into(), extra_content: None, refusal: None };
        let response = Assistant { text: text.into(), tool_calls: vec![call], ..Assistant::default() };
        [said(Message::Assistant(response)), said(Message::Tool(shell_result("a", "", Some(0), None, 1)))]
    }

    fn timing() -> Entry {
        Entry::Timing { duration_ms: 1, finished: chrono::Local::now(), interrupted: false }
    }

    fn drawn(session: &Session) -> String {
        let row = |item: Item| format!("{}{} {}\n", item.branches.concat(), item.icon.unwrap().span(), item.label);
        Tree::new(session).items().into_iter().map(row).collect()
    }

    #[test]
    fn only_splits_are_indented_and_the_current_branch_is_first() {
        let mut entries = vec![prompt("1"), answer("2"), prompt("3"), answer("4"), prompt("5")];
        assert_eq!(drawn(&Session::of(entries.clone())), "● You: 1\n● Assistant: 2\n● You: 3\n● Assistant: 4\n● You: 5\n");

        entries.extend([Entry::Branch { after: 4 }, prompt("7"), answer("8")]);
        entries.extend([Entry::Branch { after: 2 }, prompt("10"), answer("11")]);
        // Only a note was added there, so this is no branch of its own.
        entries.extend([Entry::Branch { after: 2 }, said(Message::Note { text: "14".into() })]);
        entries.extend([Entry::Branch { after: 8 }]);
        let expected = "\
● You: 1
● Assistant: 2
├─ ● You: 3
│  ● Assistant: 4
│  ├─ ● You: 7
│  │  ● Assistant: 8
│  └─ ○ You: 5
└─ ○ You: 10
   ○ Assistant: 11
";
        assert_eq!(drawn(&Session::of(entries.clone())), expected);

        // Before the first message, nothing is current, and the conversation splits at its start.
        entries.extend([Entry::Branch { after: 0 }]);
        assert_eq!(Tree::new(&Session::of(entries.clone())).here(), 0);
        entries.push(prompt("18"));
        let drawn = drawn(&Session::of(entries));
        assert!(drawn.starts_with("├─ ● You: 18\n└─ ○ You: 1\n   ○ Assistant: 2\n   ├─ ○ You: 3\n"), "{drawn}");
    }

    #[test]
    fn a_compaction_says_what_it_has_freed_if_that_is_known() {
        for (tokens_freed, detail) in [(1000, "1.0k tokens freed"), (0, "")] {
            let entry = Entry::Compaction { summary: "Summary".into(), first_kept: 0, tokens_freed };
            assert_eq!(item(1, &entry).unwrap().detail, detail);
        }
    }

    #[test]
    fn a_row_takes_what_belongs_to_it_along() {
        let mut entries = vec![prompt("1")];
        entries.extend(work("2"));
        entries.extend(work(""));
        entries.extend([answer("6"), timing(), Entry::Closed, prompt("9"), timing(), said(Message::Interrupted)]);
        entries.extend([Entry::Branch { after: 7 }, prompt("13")]);
        entries.extend(work("14"));
        entries.extend(work(""));
        entries.push(timing());
        let session = Session::of(entries.clone());
        let tree = Tree::new(&session);
        // Before a message, after an answer with its results, and after the last answer with its timing.
        assert_eq!([1, 2, 6, 9, 13].map(|row| tree.place(row)), [0, 3, 7, 7, 7]);
        // The last work without a word stays part of its branch, also after leaving it.
        assert_eq!((tree.here(), tree.place(14), session.end()), (14, 18, 18));
        entries.extend([Entry::Branch { after: 7 }]);
        assert_eq!(Tree::new(&Session::of(entries)).place(14), 18);
    }

    #[test]
    fn calls_without_an_answer_can_be_reached_again() {
        let mut entries = vec![prompt("1")];
        entries.extend(work(""));
        entries.extend(work(""));
        entries.extend([timing(), said(Message::Interrupted), Entry::Closed]);
        let session = Session::of(entries.clone());
        assert_eq!(drawn(&session), "● You: 1\n● Assistant: 2 tool calls\n");
        let tree = Tree::new(&session);
        assert_eq!((tree.here(), tree.place(7), tree.place(1)), (7, 7, 0));

        // The row is not needed once something follows, or when the model did nothing.
        entries.extend([prompt("9"), timing(), said(Message::Interrupted)]);
        assert_eq!(drawn(&Session::of(entries.clone())), "● You: 1\n● You: 9\n");
        entries.extend([Entry::Branch { after: 0 }, prompt("13")]);
        assert_eq!(drawn(&Session::of(entries)), "├─ ● You: 13\n└─ ○ You: 1\n   ○ You: 9\n");
    }

    #[test]
    fn a_recap_changes_no_row_wherever_it_arrives() {
        let recap = |after| Entry::Recap { text: "Recap".into(), after };
        let [response, result] = work("2");
        let session = Session::of([prompt("1"), response, recap(2), result, answer("5"), timing(), recap(6), prompt("8")]);
        assert_eq!(drawn(&session), "● You: 1\n● Assistant: 2\n● Assistant: 5\n● You: 8\n");
        assert_eq!([2, 5, 8].map(|row| Tree::new(&session).place(row)), [4, 6, 6]);

        // Calls without a word can still be reached when it came last.
        let [response, result] = work("");
        let session = Session::of([prompt("1"), response, result, recap(3)]);
        assert_eq!(drawn(&session), "● You: 1\n● Assistant: 1 tool call\n");
        assert_eq!(Tree::new(&session).place(3), 3);
    }

    #[test]
    fn the_place_of_the_conversation_does_not_change_it() {
        let mut entries = vec![prompt("1")];
        entries.extend(work("2"));
        entries.extend(work(""));
        entries.extend([prompt("6"), Entry::Branch { after: 5 }]);
        let session = Session::of(entries);
        let tree = Tree::new(&session);
        assert_eq!((tree.here(), tree.place(2), tree.place(6)), (2, 5, 5));
    }

    #[test]
    fn loaded_tools_do_not_separate_a_call_from_its_result() {
        let [response, result] = work("2");
        let session = Session::of([prompt("1"), response, Entry::Loaded { tools: Vec::new() }, result, answer("5")]);
        assert_eq!(Tree::new(&session).place(2), 4);
    }
}
