use crate::llm::message::Message;
use crate::session::{Entry, Session};
use crate::text::{count_tokens, head_str};
use crate::tui::commands::message_label;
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
        let items: Vec<Option<Item>> = session.entries().iter().enumerate().map(|(index, entry)| item(index, entry)).collect();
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

    /// The last entry that belongs to a row: the results of its calls, its timing and the mark of an interruption.
    fn end_of(&self, row: usize) -> usize {
        let entries = self.session.entries();
        let belongs =
            |entry: &Entry| matches!(entry, Entry::Timing { .. } | Entry::Message { message: Message::Tool(_) | Message::Interrupted });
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

/// The row of an entry. Nothing for work, notes and other things that the user does not go to.
fn item(index: usize, entry: &Entry) -> Option<Item> {
    let (label, detail) = match entry {
        Entry::Message { message: Message::Shell { command, .. } } => (format!("You: !{}", head_str(command, 300)), String::new()),
        Entry::Compaction { tokens_before, .. } => {
            ("Compacted the conversation".into(), format!("{} before", count_tokens(*tokens_before)))
        }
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
        let call = ToolCall { id: "a".into(), name: "bash".into(), arguments: "{}".into() };
        let response = Assistant { text: text.into(), tool_calls: vec![call], ..Assistant::default() };
        [said(Message::Assistant(response)), said(Message::Tool(shell_result("a", "", Some(0), 1)))]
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
    fn the_place_of_the_conversation_does_not_change_it() {
        let mut entries = vec![prompt("1")];
        entries.extend(work("2"));
        entries.extend(work(""));
        entries.extend([prompt("6"), Entry::Branch { after: 5 }]);
        let session = Session::of(entries);
        let tree = Tree::new(&session);
        assert_eq!((tree.here(), tree.place(2), tree.place(6)), (2, 5, 5));
    }
}
