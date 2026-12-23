use std::borrow::Cow;
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};

use crate::agent::STILL_RUN;
use crate::agent::prompt::as_typed;
use crate::config::{create_private_dir, sai_dir};
use crate::llm::message::{Message, SubagentResult, Usage, text_of};
use crate::process::background::Update;
use crate::text::{head_str, new_id, single_line};

const VERSION: u32 = 1;
const FILE: &str = "session.jsonl";
/// The start of the names of side chats, which are not subagents.
const SIDE: &str = "side-";
const META: &str = "meta.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Entry {
    Session {
        version: u32,
        id: String,
        cwd: PathBuf,
        created: DateTime<Local>,
        /// Set for subagents and side chats.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    Message {
        #[serde(flatten)]
        message: Message,
    },
    /// Entries before `first_kept` are replaced by the summary in model requests.
    Compaction {
        summary: String,
        first_kept: usize,
        tokens_before: u64,
    },
    /// A summary for the user, which model requests leave out.
    Recap {
        text: String,
    },
    /// How long a run took, shown below its last response.
    Timing {
        duration_ms: u64,
        finished: DateTime<Local>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        interrupted: bool,
    },
    /// The message of this entry stays in view.
    Pin {
        entry: usize,
    },
    Unpin {
        entry: usize,
    },
    Model {
        model: String,
        level: String,
    },
    /// What one request used. Failed requests and those outside the conversation, such as for a summary, count too.
    Usage {
        model: String,
        #[serde(flatten)]
        usage: Usage,
    },
    /// The conversation continues after another entry, which can be in any branch. Entry 0 is the start.
    Branch {
        after: usize,
    },
    /// What sai 1.0.0 wrote in place of `Branch`. The conversation continues before `entry`.
    Rewind {
        entry: usize,
    },
    /// tool_search has loaded these tools, which are part of all later requests.
    Loaded {
        tools: Vec<String>,
    },
    /// The session continued in another directory.
    Cwd {
        cwd: PathBuf,
    },
    /// The user named the session.
    Name {
        name: String,
    },
    /// No background work from before this can still report. Added when the session is left, or opened again after a crash,
    /// right after the note that tells the model.
    Closed,
    /// Keeps the position of a line that could not be read.
    #[serde(other)]
    Unknown,
}

impl Entry {
    /// A call of the model or a command of the user.
    pub fn is_work(&self) -> bool {
        matches!(self, Self::Message { message: Message::Tool(_) | Message::Shell { .. } })
    }

    /// Whether the model knows this background task from here. The output of a call or a command that has started or used it has the ID,
    /// and so does the list of those that still run.
    fn names_task(&self, id: &str) -> bool {
        let names = |output: &str| output.split(|c: char| !c.is_alphanumeric() && c != '-').any(|word| word == id);
        match self {
            Self::Message { message: Message::Tool(result) } => names(&text_of(&result.content)),
            Self::Message { message: Message::Shell { output, .. } } => names(output),
            Self::Message { message: Message::Note { text } } => text.contains(STILL_RUN) && names(text),
            _ => false,
        }
    }

    /// Part of the conversation, and so of one branch. All other entries are facts that count on every branch.
    pub fn is_said(&self) -> bool {
        matches!(self, Self::Message { .. } | Self::Compaction { .. } | Self::Recap { .. } | Self::Timing { .. } | Self::Loaded { .. })
    }
}

pub struct Session {
    pub id: String,
    pub cwd: PathBuf,
    pub path: PathBuf,
    entries: Vec<Entry>,
    /// Opened when the first message arrives, so unused sessions leave no file.
    file: Option<File>,
    /// How many entries the file holds. Entries that could not be written are written with the next one.
    saved: usize,
}

/// Kept next to the session file, so listing sessions does not read their content.
#[derive(Serialize, Deserialize)]
struct Meta {
    id: String,
    cwd: PathBuf,
    /// The first prompt.
    title: String,
    /// What the user called the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

/// What the session list shows.
#[derive(Debug, Clone)]
pub struct Info {
    pub id: String,
    pub path: PathBuf,
    pub cwd: PathBuf,
    pub title: String,
    pub name: Option<String>,
    pub modified: SystemTime,
}

impl Info {
    pub fn is_named(&self, name: &str) -> bool {
        self.name.as_ref().is_some_and(|own| own.to_lowercase() == single_line(name).to_lowercase())
    }
}

fn sessions_dir() -> PathBuf {
    sai_dir().join("sessions")
}

impl Session {
    pub fn new(cwd: &Path) -> Self {
        let created = Local::now();
        let id = new_id();
        let path = sessions_dir().join(format!("{}_{id}", created.format("%Y%m%d-%H%M%S"))).join(FILE);
        Self::create(id, cwd, path, created, None)
    }

    /// A subagent's session, kept in the folder of the session that started it.
    pub fn child(cwd: &Path, folder: &Path, title: &str) -> Self {
        let id = new_id();
        let path = folder.join(format!("{id}.jsonl"));
        Self::create(id, cwd, path, Local::now(), Some(title.into()))
    }

    /// A side chat, kept in the folder of the session that it is about.
    pub fn side(cwd: &Path, folder: &Path) -> Self {
        let id = new_id();
        let path = folder.join(format!("{SIDE}{id}.jsonl"));
        Self::create(id, cwd, path, Local::now(), Some("Side chat".into()))
    }

    fn create(id: String, cwd: &Path, path: PathBuf, created: DateTime<Local>, title: Option<String>) -> Self {
        let header = Entry::Session { version: VERSION, id: id.clone(), cwd: cwd.into(), created, title };
        Self { id, cwd: cwd.into(), path, entries: vec![header], file: None, saved: 0 }
    }

    /// Reads a session without the intent to continue it.
    pub fn read(path: &Path) -> Result<Self> {
        let data = fs::read(path).with_context(|| format!("Cannot read {}", path.display()))?;
        Self::parse(path, &data)
    }

    fn parse(path: &Path, data: &[u8]) -> Result<Self> {
        let lines = data.split(|&byte| byte == b'\n').filter(|line| !line.is_empty());
        let entries: Vec<Entry> = lines.map(|line| serde_json::from_slice(line).unwrap_or(Entry::Unknown)).collect();
        let Some(Entry::Session { version, id, cwd, .. }) = entries.first() else {
            bail!("{} is not a sai session.", path.display());
        };
        if *version > VERSION {
            bail!("{} was written by a newer version of sai.", path.display());
        }
        let last_cwd = entries.iter().rev().find_map(|entry| match entry {
            Entry::Cwd { cwd } => Some(cwd),
            _ => None,
        });
        Ok(Self { id: id.clone(), cwd: last_cwd.unwrap_or(cwd).clone(), path: path.into(), saved: entries.len(), entries, file: None })
    }

    pub fn open(path: &Path) -> Result<Self> {
        let file = File::options().read(true).append(true).open(path).with_context(|| format!("Cannot open {}", path.display()))?;
        if file.try_lock().is_err() {
            bail!("This session is open in another sai process.");
        }

        // A crash can leave half a line at the end, which would swallow the next entry.
        let data = fs::read(path)?;
        let complete = data.iter().rposition(|&byte| byte == b'\n').map_or(0, |index| index + 1);
        if complete < data.len() {
            file.set_len(complete as u64)?;
        }
        let mut session = Self::parse(path, &data[..complete])?;
        session.file = Some(file);
        Ok(session)
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Deletes the side chats of a session that was never saved, because nothing could open them again.
    pub fn clean_up(&self) {
        if self.is_saved() {
            return;
        }
        for path in children(&self.folder()).iter().filter(|path| is_side(path)) {
            let _ = fs::remove_file(path);
        }
        let _ = fs::remove_dir(self.folder());
    }

    pub fn is_saved(&self) -> bool {
        self.file.is_some()
    }

    /// Folder for everything that belongs to this session: subagent transcripts and command logs.
    pub fn folder(&self) -> PathBuf {
        self.path.parent().unwrap_or(Path::new(".")).into()
    }

    /// Stores an entry.
    pub fn push(&mut self, entry: Entry) -> Result<()> {
        self.entries.push(entry);
        let index = self.entries.len() - 1;
        let is_first = self.file.is_none();
        if is_first && matches!(self.entries[index], Entry::Message { .. }) {
            self.file = Some(self.create_file()?);
        }
        self.write_entries()?;
        let changes_meta = match &self.entries[index] {
            // The first prompt is the title, and a session can start with something else.
            Entry::Message { message: Message::User { .. } } => self.prompts().len() == 1,
            Entry::Cwd { .. } | Entry::Name { .. } => true,
            _ => false,
        };
        if self.is_saved() && (is_first || changes_meta) {
            self.write_meta()?;
        }
        Ok(())
    }

    fn write_entries(&mut self) -> Result<()> {
        let Some(file) = &mut self.file else { return Ok(()) };
        for entry in &self.entries[self.saved..] {
            let length = file.metadata()?.len();
            let mut line = serde_json::to_vec(entry)?;
            line.push(b'\n');
            if let Err(error) = file.write_all(&line) {
                // Entries refer to each other by line number, so half a line must not stay.
                let _ = file.set_len(length);
                return Err(error).with_context(|| format!("Cannot write {}", self.path.display()));
            }
            self.saved += 1;
        }
        Ok(())
    }

    fn create_file(&self) -> Result<File> {
        let folder = self.folder();
        create_private_dir(&folder).with_context(|| format!("Cannot create {}", folder.display()))?;
        let file = File::options()
            .append(true)
            .create_new(true)
            .mode(0o600)
            .open(&self.path)
            .with_context(|| format!("Cannot create {}", self.path.display()))?;
        let _ = file.try_lock();
        Ok(file)
    }

    fn write_meta(&self) -> Result<()> {
        if self.title().is_some() {
            return Ok(());
        }
        let title = self.prompts().first().map_or_else(|| "(no prompt)".into(), |prompt| single_line(head_str(prompt, 300)));
        let meta = Meta { id: self.id.clone(), cwd: self.cwd.clone(), title, name: self.name().map(String::from) };
        let path = self.folder().join(META);
        let temporary = path.with_extension("tmp");
        let written = fs::write(&temporary, serde_json::to_vec(&meta)?).and_then(|()| fs::rename(&temporary, &path));
        written.with_context(|| format!("Cannot write {}", path.display()))
    }

    /// The title of a subagent.
    pub fn title(&self) -> Option<&str> {
        match self.entries.first() {
            Some(Entry::Session { title, .. }) => title.as_deref(),
            _ => None,
        }
    }

    /// Continues the session in another directory. Its files stay where they are.
    pub fn set_cwd(&mut self, cwd: &Path) -> Result<()> {
        self.cwd = cwd.into();
        self.push(Entry::Cwd { cwd: cwd.into() })
    }

    /// The entry that each one follows, and the one where the conversation is now. Entry 0 is the start.
    /// Nothing stores this, because a new entry always follows the one where the conversation is.
    pub fn tree(&self) -> (Vec<usize>, usize) {
        let mut parents = Vec::with_capacity(self.entries.len());
        let mut end = 0;
        for (index, entry) in self.entries.iter().enumerate() {
            parents.push(end);
            match entry {
                Entry::Branch { after } if *after < index => end = *after,
                Entry::Rewind { entry } => {
                    while end > 0 && end >= *entry {
                        end = parents[end];
                    }
                }
                entry if entry.is_said() => end = index,
                _ => {}
            }
        }
        (parents, end)
    }

    /// The entry where the conversation is now.
    pub fn end(&self) -> usize {
        self.tree().1
    }

    /// The entries of the current branch and all facts, each with its index.
    pub fn visible(&self) -> Vec<(usize, &Entry)> {
        let (parents, mut end) = self.tree();
        let mut is_current = vec![false; self.entries.len()];
        while end > 0 {
            is_current[end] = true;
            end = parents[end];
        }

        let is_visible = |(index, entry): &(usize, &Entry)| match entry {
            Entry::Branch { .. } | Entry::Rewind { .. } => false,
            entry => is_current[*index] || !entry.is_said(),
        };
        self.entries.iter().enumerate().filter(is_visible).collect()
    }

    /// The entry after which the user continued and that of the change, until something is said there.
    pub fn moved(&self) -> Option<(usize, usize)> {
        let latest = self.entries.iter().enumerate().rfind(|(_, entry)| matches!(entry, Entry::Branch { .. }) || entry.is_said());
        match latest? {
            (index, Entry::Branch { after }) if *after < index => Some((*after, index)),
            _ => None,
        }
    }

    /// The results among entries of other branches that belong to background tasks of the current one, unless it has them already.
    pub fn missed_results(&self, others: &[Entry]) -> Vec<Message> {
        let visible = self.visible();
        let is_known = |id: &str| visible.iter().any(|(_, entry)| entry.names_task(id));
        let current = visible.iter().map(|(_, entry)| *entry);
        let (known_updates, known_results) = task_results(current.clone());
        let (all_updates, _) = task_results(current.chain(others));
        let (mut updates, mut results) = task_results(others);

        // A change and a failed check say only together, and in their order, how a watcher is.
        let is_new = |id: &str| {
            // Whether the watcher was active only says when the update was delivered.
            let of_task = |updates: &[&Update]| -> Vec<Update> {
                updates.iter().filter(|update| update.id == id).map(|update| Update { active: None, ..(*update).clone() }).collect()
            };
            of_task(&known_updates) != of_task(&all_updates)
        };
        updates.retain(|update| is_known(&update.id) && is_new(&update.id));
        results.retain(|result| is_known(&result.id) && !known_results.contains(result));
        let updates = (!updates.is_empty()).then(|| Message::Updates { updates: updates.into_iter().cloned().collect() });
        let results = (!results.is_empty()).then(|| Message::Subagents { results: results.into_iter().cloned().collect() });
        updates.into_iter().chain(results).collect()
    }

    /// The messages the model should see, with the entry each one came from.
    pub fn context(&self) -> Vec<(usize, Cow<'_, Message>)> {
        let visible = self.visible();
        let compaction = visible.iter().rev().find_map(|(index, entry)| match entry {
            Entry::Compaction { summary, first_kept, .. } => Some((*index, summary, *first_kept)),
            _ => None,
        });
        let start = compaction.as_ref().map_or(0, |(_, _, first_kept)| *first_kept);
        let summary = compaction.map(|(index, summary, _)| (index, Cow::Owned(Message::Summary { text: summary.clone() })));
        let messages = visible.iter().filter(|(index, _)| *index >= start).filter_map(|(index, entry)| match entry {
            Entry::Message { message } => Some((*index, Cow::Borrowed(message))),
            _ => None,
        });
        summary.into_iter().chain(messages).collect()
    }

    /// The names of the tools that were loaded on the current branch after an entry, in this order. Entry 0 is the start.
    pub fn loaded_tools(&self, after: usize) -> Vec<String> {
        let loaded = self.visible().into_iter().filter_map(|(index, entry)| match entry {
            Entry::Loaded { tools } if index > after => Some(tools.as_slice()),
            _ => None,
        });
        loaded.flatten().cloned().collect()
    }

    /// Whether a call or a command of the user may have started background work since the session was last left.
    pub fn may_have_tasks(&self) -> bool {
        self.entries.iter().rev().take_while(|entry| !matches!(entry, Entry::Closed)).any(Entry::is_work)
    }

    pub fn last_model(&self) -> Option<(&str, &str)> {
        self.entries.iter().rev().find_map(|entry| match entry {
            Entry::Model { model, level } => Some((model.as_str(), level.as_str())),
            _ => None,
        })
    }

    /// What the user called the session last.
    pub fn name(&self) -> Option<&str> {
        self.entries.iter().rev().find_map(|entry| match entry {
            Entry::Name { name } => Some(name.as_str()),
            _ => None,
        })
    }

    /// The entry of the pinned message. A pin that was made on this branch goes before one from another branch.
    pub fn pinned(&self) -> Option<usize> {
        let (parents, end) = self.tree();
        // Whether a pin was made on the branch that ends with an entry: it follows what was the last entry of this branch then.
        let is_on = |pin: usize, mut end: usize| {
            while end > pin {
                end = parents[end];
            }
            end == parents[pin]
        };
        let visible = self.visible();
        let is_visible = |index: &usize| visible.binary_search_by_key(index, |(index, _)| *index).is_ok();
        let pins = visible.iter().filter_map(|(index, entry)| match entry {
            Entry::Pin { entry } if is_visible(entry) => Some((is_on(*index, end), *index, *entry)),
            _ => None,
        });

        let (is_own, pin, pinned) = pins.max()?;

        // Another branch only removes what it shows, and not the pin of this one.
        let removes =
            |(index, entry): (usize, &Entry)| matches!(entry, Entry::Unpin { entry } if *entry == pinned) && (!is_own || is_on(pin, index));
        let is_removed = self.entries.iter().enumerate().skip(pin).any(removes);
        (!is_removed).then_some(pinned)
    }

    /// Everything the user typed, oldest first.
    pub fn prompts(&self) -> Vec<String> {
        let prompt = |entry: &Entry| match entry {
            Entry::Message { message: Message::User { content } } => Some(as_typed(&text_of(content))),
            _ => None,
        };
        self.entries.iter().filter_map(prompt).filter(|text| !text.trim().is_empty()).collect()
    }
}

/// The latest updates of background tasks and the results of subagents in these entries. Several branches can have the same one.
fn task_results<'a>(entries: impl IntoIterator<Item = &'a Entry>) -> (Vec<&'a Update>, Vec<&'a SubagentResult>) {
    let mut updates: Vec<&Update> = Vec::new();
    let mut results: Vec<&SubagentResult> = Vec::new();
    for entry in entries {
        match entry {
            Entry::Message { message: Message::Updates { updates: new } } => {
                for update in new {
                    updates.retain(|old| !update.replaces(old));
                    updates.push(update);
                }
            }
            Entry::Message { message: Message::Subagents { results: new } } => {
                for result in new {
                    if !results.contains(&result) {
                        results.push(result);
                    }
                }
            }
            _ => {}
        }
    }
    (updates, results)
}

fn info(folder: &Path) -> Option<Info> {
    let path = folder.join(FILE);
    let modified = fs::metadata(&path).ok()?.modified().ok()?;
    let Meta { id, cwd, title, name } = serde_json::from_slice(&fs::read(folder.join(META)).ok()?).ok()?;
    Some(Info { id, path, cwd, title, name, modified })
}

/// Saved sessions, newest first, of one project or of all.
pub fn list(cwd: Option<&Path>) -> Vec<Info> {
    let folders = fs::read_dir(sessions_dir()).into_iter().flatten().flatten().map(|entry| entry.path());
    let wanted = |session: &Info| cwd.is_none_or(|cwd| session.cwd == cwd);
    let mut sessions: Vec<Info> = folders.filter_map(|folder| info(&folder)).filter(wanted).collect();
    sessions.sort_by_key(|session| std::cmp::Reverse(session.modified));
    sessions
}

/// The transcripts of a session's subagents and side chats, oldest first.
pub fn children(folder: &Path) -> Vec<PathBuf> {
    let files = fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path());
    let mut files: Vec<PathBuf> =
        files.filter(|path| path.extension().is_some_and(|end| end == "jsonl") && !path.ends_with(FILE)).collect();
    files.sort_by_key(|path| fs::metadata(path).and_then(|meta| meta.created().or_else(|_| meta.modified())).ok());
    files
}

/// What the requests of a session, its subagents and its side chats have used, each with the name of the model.
pub fn usages(session: &Session) -> Vec<(String, Usage)> {
    let own = session.entries.iter().filter_map(|entry| match entry {
        Entry::Usage { model, usage } => Some((model.clone(), *usage)),
        _ => None,
    });
    let of_children = children(&session.folder()).into_iter().flat_map(|path| {
        let data = fs::read(path).unwrap_or_default();
        // Reading only these lines is much faster, and the tag is always in front.
        let lines = data.split(|byte| *byte == b'\n').filter(|line| line.starts_with(br#"{"type":"usage""#));
        let usage = |line: &[u8]| match serde_json::from_slice(line) {
            Ok(Entry::Usage { model, usage }) => Some((model, usage)),
            _ => None,
        };
        lines.filter_map(usage).collect::<Vec<_>>()
    });
    own.chain(of_children).collect()
}

/// The transcripts of a session's subagents, oldest first.
pub fn subagents(folder: &Path) -> Vec<PathBuf> {
    let mut files = children(folder);
    files.retain(|path| !is_side(path));
    files
}

fn is_side(path: &Path) -> bool {
    path.file_name().unwrap_or_default().to_string_lossy().starts_with(SIDE)
}

/// The session with this ID or name, or else the one whose ID starts with this.
pub fn find(wanted: &str) -> Result<Info> {
    pick(&list(None), wanted)
}

fn pick(sessions: &[Info], wanted: &str) -> Result<Info> {
    // A short name can be the start of another session's ID, so the more exact way wins.
    let ways: [&dyn Fn(&Info) -> bool; 3] =
        [&|session| session.id == wanted, &|session| session.is_named(wanted), &|session| session.id.starts_with(wanted)];
    let mut matches = ways.iter().map(|way| sessions.iter().filter(|session| way(session)).collect::<Vec<_>>());

    match matches.find(|found| !found.is_empty()).as_deref() {
        None => bail!("There is no session \"{wanted}\"."),
        Some([session]) => Ok((*session).clone()),
        Some(_) => bail!("Several sessions match \"{wanted}\". Choose one in the list, or use the full ID."),
    }
}

#[cfg(test)]
impl Session {
    /// A session in memory with these entries after its header.
    pub fn of(entries: impl IntoIterator<Item = Entry>) -> Self {
        let mut session = Self::new(Path::new("/"));
        session.entries.extend(entries);
        session
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::subagent::Status;
    use crate::llm::message::{Assistant, Part, shell_result};

    fn prompt(text: &str) -> Entry {
        Entry::Message { message: Message::User { content: vec![Part::text(text)] } }
    }

    fn answer(text: &str) -> Entry {
        Entry::Message { message: Message::Assistant(Assistant { text: text.into(), ..Assistant::default() }) }
    }

    fn compaction(summary: &str, first_kept: usize) -> Entry {
        Entry::Compaction { summary: summary.into(), first_kept, tokens_before: 9 }
    }

    /// What the model sees.
    fn texts(session: &Session) -> Vec<String> {
        let text = |(_, message): (usize, Cow<Message>)| match message.as_ref() {
            Message::User { content } => text_of(content),
            Message::Assistant(message) => message.text.clone(),
            Message::Summary { text } => text.clone(),
            other => panic!("{other:?}"),
        };
        session.context().into_iter().map(text).collect()
    }

    #[test]
    fn a_conversation_goes_on_after_any_entry_of_any_branch() {
        let mut session = Session::of([prompt("a"), answer("b"), prompt("c"), answer("d")]);
        let mut then = |entries: &[Entry]| {
            session.entries.extend_from_slice(entries);
            texts(&session).concat()
        };
        assert_eq!(then(&[]), "abcd");
        assert_eq!(then(&[Entry::Branch { after: 2 }]), "ab");
        assert_eq!(then(&[prompt("e"), answer("f")]), "abef");
        // A branch of the branch, then the end of the first one.
        assert_eq!(then(&[Entry::Branch { after: 6 }, prompt("g")]), "abeg");
        assert_eq!(then(&[Entry::Branch { after: 4 }]), "abcd");
        assert_eq!(then(&[prompt("h")]), "abcdh");
        assert_eq!(then(&[Entry::Branch { after: 9 }, answer("i")]), "abegi");
        assert_eq!(then(&[Entry::Branch { after: 0 }, prompt("j")]), "j");
        // A damaged file.
        assert_eq!(then(&[Entry::Branch { after: 99 }, answer("k")]), "jk");
        assert_eq!(session.prompts().concat(), "aceghj");
    }

    #[test]
    fn a_summary_and_a_pin_count_on_their_branch_and_facts_on_all() {
        let mut session = Session::of([prompt("a"), answer("b"), prompt("c"), compaction("[ab]", 3), answer("d")]);
        session.entries.push(Entry::Pin { entry: 3 });
        assert_eq!((texts(&session).concat().as_str(), session.pinned()), ("[ab]cd", Some(3)));

        session.entries.extend([Entry::Branch { after: 2 }, Entry::Model { model: "p/m".into(), level: "low".into() }, prompt("e")]);
        assert_eq!((texts(&session).concat().as_str(), session.pinned()), ("abe", None));

        // A pin on one branch leaves that of the other alone, also when it is removed.
        session.entries.push(Entry::Pin { entry: 9 });
        assert_eq!(session.pinned(), Some(9));
        session.entries.push(Entry::Unpin { entry: 9 });
        assert_eq!(session.pinned(), None);
        session.entries.push(Entry::Branch { after: 5 });
        assert_eq!((texts(&session).concat().as_str(), session.pinned()), ("[ab]cd", Some(3)));
        assert_eq!(session.last_model(), Some(("p/m", "low")));

        // An older pin does not come back.
        session.entries.extend([Entry::Pin { entry: 5 }, Entry::Unpin { entry: 5 }]);
        assert_eq!(session.pinned(), None);
    }

    #[test]
    fn a_pin_of_a_message_that_several_branches_have_leaves_those_of_other_branches_alone() {
        let mut session = Session::of([prompt("a"), answer("b"), prompt("c"), answer("d")]);
        let mut then = |entries: &[Entry]| {
            session.entries.extend_from_slice(entries);
            session.pinned()
        };
        assert_eq!(then(&[Entry::Pin { entry: 4 }, Entry::Branch { after: 2 }, prompt("e")]), None);
        assert_eq!(then(&[Entry::Pin { entry: 2 }]), Some(2));
        assert_eq!(then(&[Entry::Unpin { entry: 2 }]), None);
        assert_eq!(then(&[Entry::Branch { after: 4 }]), Some(4));

        // One that was pinned elsewhere shows where nothing else was pinned.
        assert_eq!(then(&[Entry::Pin { entry: 1 }, Entry::Pin { entry: 4 }, Entry::Branch { after: 2 }]), Some(1));
        assert_eq!(then(&[Entry::Unpin { entry: 1 }]), None);
        assert_eq!(then(&[Entry::Branch { after: 4 }]), Some(4));
        // A removed one does not come back at an earlier point.
        assert_eq!(then(&[Entry::Unpin { entry: 4 }, Entry::Branch { after: 1 }, Entry::Pin { entry: 1 }, prompt("f")]), Some(1));
        assert_eq!(then(&[Entry::Unpin { entry: 1 }, Entry::Branch { after: 1 }]), None);
    }

    #[test]
    fn a_branch_keeps_its_pin_whatever_another_one_removes() {
        let pinned = |entries: &[Entry]| {
            let start = [prompt("a"), answer("b"), prompt("c"), answer("d")];
            Session::of(start.into_iter().chain(entries.iter().cloned())).pinned()
        };
        let (pin, unpin) = (|entry| Entry::Pin { entry }, |entry| Entry::Unpin { entry });
        let (leave, back) = (Entry::Branch { after: 2 }, Entry::Branch { after: 4 });

        // The other branch shows the pin of this one, or has pinned the same message.
        assert_eq!(pinned(&[pin(2), leave.clone(), prompt("e"), unpin(2)]), None);
        assert_eq!(pinned(&[pin(2), leave.clone(), prompt("e"), unpin(2), back.clone()]), Some(2));
        assert_eq!(pinned(&[pin(2), leave.clone(), prompt("e"), pin(2), unpin(2), back.clone()]), Some(2));
        // Nothing was said yet on the other branch, so its pin follows an entry that this one has too.
        assert_eq!(pinned(&[pin(4), leave.clone(), pin(1), unpin(1), prompt("e"), back.clone()]), Some(4));
        assert_eq!(pinned(&[leave, pin(1), prompt("e"), back, unpin(1), Entry::Branch { after: 7 }]), Some(1));
    }

    #[test]
    fn tools_stay_loaded_on_their_branch_also_after_compaction() {
        let load = |names: &[&str]| Entry::Loaded { tools: names.iter().map(|name| name.to_string()).collect() };
        let mut session = Session::of([prompt("a"), load(&["z", "y"]), answer("b"), compaction("[ab]", 5), load(&["x"])]);
        assert_eq!((session.loaded_tools(0).concat(), session.loaded_tools(3).concat()), ("zyx".into(), "x".into()));

        session.entries.extend([Entry::Branch { after: 1 }, load(&["w"]), answer("c")]);
        assert_eq!((session.loaded_tools(0).concat(), texts(&session).concat()), ("w".into(), "ac".into()));
        session.entries.push(Entry::Branch { after: 5 });
        assert_eq!(session.loaded_tools(0).concat(), "zyx");
    }

    #[test]
    fn sessions_of_1_0_0_open_as_they_were_left() {
        let lines = [
            r#"{"type":"session","version":1,"id":"x","cwd":"/","created":"2026-12-23T10:00:00+01:00","is_fork":true}"#,
            r#"{"type":"message","role":"user","content":[{"type":"text","text":"a"}]}"#,
            r#"{"type":"message","role":"user","content":[{"type":"text","text":"b"}]}"#,
            r#"{"type":"compaction","summary":"[ab]","first_kept":3,"tokens_before":9}"#,
            r#"{"type":"message","role":"user","content":[{"type":"text","text":"c"}]}"#,
            r#"{"type":"rewind","entry":2}"#,
            r#"{"type":"message","role":"user","content":[{"type":"text","text":"d"}]}"#,
            r#"{"type":"message","role":"user","content":[{"type":"text","text":"e"}]}"#,
            r#"{"type":"rewind","entry":7}"#,
        ];
        let mut session = Session::parse(Path::new("x"), lines.join("\n").as_bytes()).unwrap();
        assert_eq!(texts(&session).concat(), "ad");
        // What was hidden for good can be reached again.
        session.entries.push(Entry::Branch { after: 4 });
        assert_eq!(texts(&session).concat(), "[ab]c");
        session.entries.push(Entry::Rewind { entry: 1 });
        assert!(texts(&session).is_empty());
    }

    #[test]
    fn a_change_of_place_is_known_until_something_is_said_there() {
        let mut session = Session::of([prompt("a"), answer("b")]);
        assert_eq!(session.moved(), None);
        session.entries.extend([Entry::Branch { after: 0 }, Entry::Closed]);
        assert_eq!(session.moved(), Some((0, 3)));
        session.entries.push(Entry::Message { message: Message::Note { text: "n".into() } });
        assert_eq!(session.moved(), None);
    }

    #[test]
    fn results_are_repeated_for_a_branch_that_knows_their_task() {
        let started = |output: &str| Entry::Message { message: Message::Tool(shell_result("a", output, Some(0), 1)) };
        let result = |id: &str| SubagentResult {
            id: id.into(),
            title: "Look".into(),
            status: Status::Completed,
            duration_ms: 1,
            answer: "Found.".into(),
        };
        let mut session = Session::of([prompt("a"), started("Started subagent \"Look\" with ID ab-1. Its answer will arrive.")]);
        let results = vec![result("ab-1"), result("ab-12")];
        let later = [started("Started ab-12."), Entry::Message { message: Message::Subagents { results } }];
        let missed = session.missed_results(&later);
        assert!(matches!(&missed[..], [Message::Subagents { results }] if results[..] == [result("ab-1")]), "{missed:?}");
        session.entries.push(Entry::Branch { after: 1 });
        assert!(session.missed_results(&later).is_empty());
    }

    #[test]
    fn a_branch_gets_each_result_once_and_of_a_watcher_the_last_state() {
        let update = |event: &str, output: &str| Update {
            id: "watch-1".into(),
            kind: "watcher".into(),
            event: event.into(),
            mode: None,
            active: Some(true),
            command: None,
            cwd: "/".into(),
            label: None,
            instruction: None,
            exit_code: None,
            error: None,
            output: output.into(),
            output_truncated: false,
            log_path: "/log".into(),
            by_user: false,
        };
        let said = |update: &Update| Entry::Message { message: Message::Updates { updates: vec![update.clone()] } };
        let (up, down, broken) = (update("changed", "up"), update("changed", "down"), update("check_failed", "broken"));
        let started = Entry::Message { message: Message::Tool(shell_result("a", "Created watch-1.", Some(0), 1)) };
        let missed = |known: &[&Update], others: &[&Update]| {
            let session = Session::of(std::iter::once(started.clone()).chain(known.iter().map(|update| said(update))));
            let others: Vec<Entry> = others.iter().map(|update| said(update)).collect();
            match &session.missed_results(&others)[..] {
                [] => String::new(),
                [Message::Updates { updates }] => updates.iter().map(|update| format!("{} ", update.output)).collect(),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(missed(&[&up], &[&up, &up]), "");
        assert_eq!(missed(&[&up], &[&down, &down]), "down ");
        assert_eq!(missed(&[&up], &[&down, &up]), "");
        assert_eq!(missed(&[&up], &[&up, &down, &broken]), "down broken ");
        // The order says whether the check works again.
        assert_eq!(missed(&[&broken], &[&up, &broken]), "up broken ");
        assert_eq!(missed(&[&up, &broken], &[&down, &up]), "up ");
        assert_eq!(missed(&[&up, &broken], &[&up, &broken]), "");
        // Another branch got it after the watcher was deleted.
        assert_eq!(missed(&[&up], &[&Update { active: Some(false), ..up.clone() }]), "");
    }

    #[test]
    fn a_name_is_saved_before_and_after_the_first_message_and_with_a_new_folder() {
        let folder = std::env::temp_dir().join(format!("sai-names-{}", std::process::id()));
        let mut session = Session::create("ab12".into(), Path::new("/"), folder.join(FILE), Local::now(), None);
        let name = |name: &str| Entry::Name { name: name.into() };
        let listed = || info(&folder).map(|info| (info.name.unwrap_or_default(), info.title, info.cwd));
        let expected = |name: &str, cwd: &str| Some((name.to_string(), "a".to_string(), PathBuf::from(cwd)));

        session.push(name("early")).unwrap();
        assert_eq!(listed(), None);
        session.push(prompt("a")).unwrap();
        assert_eq!(listed(), expected("early", "/"));
        session.push(name("late")).unwrap();
        assert_eq!(listed(), expected("late", "/"));
        session.set_cwd(Path::new("/tmp")).unwrap();
        assert_eq!(listed(), expected("late", "/tmp"));

        // Another branch keeps the name, and the model does not see it.
        session.push(Entry::Branch { after: 0 }).unwrap();
        let session = Session::read(&folder.join(FILE)).unwrap();
        assert_eq!((session.name(), texts(&session).len()), (Some("late"), 0));

        fs::write(folder.join(META), r#"{"id":"ab12","cwd":"/","title":"a"}"#).unwrap();
        assert_eq!(listed(), expected("", "/"));
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_session_is_found_by_its_id_or_its_full_name() {
        let session = |id: &str, name: Option<&str>| Info {
            id: id.into(),
            path: PathBuf::new(),
            cwd: PathBuf::new(),
            title: "Hello".into(),
            name: name.map(String::from),
            modified: SystemTime::UNIX_EPOCH,
        };
        let sessions = [
            session("ab12", Some("Über login")),
            session("ab34", Some("Twice")),
            session("cd56", Some("twice")),
            session("ef78", Some("c")),
            session("ef90", Some("ab12")),
        ];
        let find = |wanted: &str| pick(&sessions, wanted).map(|session| session.id).map_err(|error| error.to_string());

        assert_eq!(find("ab1").unwrap(), "ab12");
        assert_eq!(find("über  LOGIN").unwrap(), "ab12");
        assert_eq!(find("c").unwrap(), "ef78", "a name wins over the start of an ID");
        assert_eq!(find("ab12").unwrap(), "ab12", "a full ID wins over a name");
        for unknown in ["login", "Hello"] {
            assert_eq!(find(unknown).unwrap_err(), format!("There is no session \"{unknown}\"."));
        }
        for several in ["ab", "Twice"] {
            assert!(find(several).unwrap_err().starts_with("Several sessions match"), "{several}");
        }
    }
}
