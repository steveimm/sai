use std::borrow::Cow;
use std::fs::{self, File, TryLockError};
use std::io::{ErrorKind, Write};
use std::num::NonZero;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::thread::available_parallelism;
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};

use crate::agent::prompt::as_typed;
use crate::config::sai_dir;
use crate::files::{create_private_dir, replace_file};
use crate::llm::message::{Message, SubagentResult, Usage, leave_out_new_images, text_of};
use crate::process::background::Update;
use crate::text::{clip, display_path, new_id, single_line};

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
        /// 0 when it is not known, or when nothing was freed.
        #[serde(default)]
        tokens_freed: u64,
    },
    /// A summary for the user, which model requests leave out. It can arrive at any time, so the conversation does not go on after it.
    Recap {
        text: String,
        /// The last entry that it is about. It is shown on every branch that has this one.
        #[serde(default)]
        after: usize,
    },
    /// How long a run took, shown below its last response.
    Timing {
        duration_ms: u64,
        finished: DateTime<Local>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        interrupted: bool,
    },
    Pin {
        entry: Option<usize>,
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
        /// Whether this is only the cost of an earlier request, which Claude Code named when no other one followed.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        late: bool,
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
    /// What a subagent has not read, written while it does not run. Counts until it reads something or another one follows.
    Waiting {
        messages: Vec<Message>,
    },
    /// The user has written to a subagent, which is background work that no call of the main agent shows.
    Resumed,
    /// No background work from before this can still report. Added when the session is left, or opened again after a crash.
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

    /// Whether a call has started this background task or used it, because then its output has the ID, or a command of the user became it.
    fn names_task(&self, id: &str) -> bool {
        let names = |output: &str| output.split(|c: char| !c.is_alphanumeric() && c != '-').any(|word| word == id);
        match self {
            Self::Message { message: Message::Tool(result) } => names(&text_of(&result.content)),
            Self::Message { message: Message::Shell { moved_to, .. } } => moved_to.as_deref() == Some(id),
            _ => false,
        }
    }

    fn updates(&self) -> &[Update] {
        if let Self::Message { message: Message::Updates { updates } } = self { updates } else { &[] }
    }

    fn results(&self) -> &[SubagentResult] {
        if let Self::Message { message: Message::Subagents { results } } = self { results } else { &[] }
    }

    /// Whether the work of a subagent went on with it. A note only states a fact, such as another folder.
    pub fn is_progress(&self) -> bool {
        let is_fact = |message: &Message| {
            matches!(message, Message::Note { .. } | Message::Servers { .. } | Message::Skills { .. } | Message::Memory { .. })
        };
        matches!(self, Self::Message { message } if !is_fact(message))
    }

    /// Part of the conversation, and so of one branch. All other entries are facts that count on every branch, except for a recap.
    pub fn is_said(&self) -> bool {
        matches!(self, Self::Message { .. } | Self::Compaction { .. } | Self::Timing { .. } | Self::Loaded { .. })
    }
}

pub struct Session {
    pub id: String,
    pub cwd: PathBuf,
    pub path: PathBuf,
    entries: Vec<Entry>,
    /// Opened when the first message arrives, so unused sessions leave no file.
    file: Option<File>,
    /// Whether the file was closed. The next entry opens it again.
    is_closed: bool,
    /// How many entries the file holds. Entries that could not be written are written with the next one.
    saved: usize,
    /// The length without half an entry that is still at the end of the file.
    whole: Option<u64>,
    /// Whether meta.json still has to be written.
    is_meta_old: bool,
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
        Self { id, cwd: cwd.into(), path, entries: vec![header], file: None, is_closed: false, saved: 0, whole: None, is_meta_old: true }
    }

    fn parse(path: &Path, data: &[u8]) -> Result<Self> {
        let lines = data.split(|&byte| byte == b'\n').filter(|line| !line.is_empty());
        let entries: Vec<Entry> = lines.map(|line| serde_json::from_slice(line).unwrap_or(Entry::Unknown)).collect();
        let Some(Entry::Session { version, id, cwd, .. }) = entries.first() else {
            bail!("{} is not a sai session.", display_path(path));
        };
        if *version > VERSION {
            bail!("{} was written by a newer version of sai.", display_path(path));
        }
        let last_cwd = entries.iter().rev().find_map(|entry| match entry {
            Entry::Cwd { cwd } => Some(cwd),
            _ => None,
        });
        Ok(Self {
            id: id.clone(),
            cwd: last_cwd.unwrap_or(cwd).clone(),
            path: path.into(),
            saved: entries.len(),
            whole: None,
            entries,
            file: None,
            is_closed: false,
            is_meta_old: false,
        })
    }

    pub fn open(path: &Path) -> Result<Self> {
        let file = File::options().read(true).append(true).open(path).with_context(|| format!("Cannot open {}", display_path(path)))?;
        // Some network file systems have no locks, which is no reason to refuse.
        if matches!(file.try_lock(), Err(TryLockError::WouldBlock)) {
            bail!("This session is open in another sai process.");
        }
        Self::continue_in(file, path)
    }

    fn continue_in(file: File, path: &Path) -> Result<Self> {
        // A crash can leave half a line at the end, which would swallow the next entry.
        let data = fs::read(path)?;
        let complete = data.iter().rposition(|&byte| byte == b'\n').map_or(0, |index| index + 1);
        let mut session = Self::parse(path, &data[..complete])?;
        // On a full disk of macOS, a file cannot even get shorter. The session can still be read.
        if complete < data.len() && file.set_len(complete as u64).is_err() {
            session.whole = Some(complete as u64);
        }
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

    /// Closes the file of a session that has nothing to add for now. A process can have only a few hundred open files.
    pub fn close(&mut self) {
        self.is_closed |= self.file.take().is_some();
    }

    /// Folder for everything that belongs to this session, such as the transcripts of subagents and side chats, and command logs.
    pub fn folder(&self) -> PathBuf {
        self.path.parent().unwrap_or(Path::new(".")).into()
    }

    /// Stores an entry.
    pub fn push(&mut self, entry: Entry) -> Result<()> {
        self.entries.push(entry);
        let index = self.entries.len() - 1;
        self.is_meta_old |= match &self.entries[index] {
            // The first prompt is the title, and a session can start with something else.
            Entry::Message { message: Message::User { .. } } => self.prompts().len() == 1,
            Entry::Cwd { .. } | Entry::Name { .. } => true,
            _ => false,
        };

        let is_message = matches!(self.entries[index], Entry::Message { .. });
        let was_open = self.is_saved();
        if !was_open && (is_message || self.is_closed || matches!(self.entries[index], Entry::Waiting { .. })) {
            self.file = Some(if self.is_closed { self.open_file()? } else { self.create_file()? });
        }
        self.write_entries()?;
        if self.is_saved() && self.is_meta_old {
            self.write_meta()?;
            self.is_meta_old = false;
        }
        // Only a message starts a run, at whose end the file is closed.
        if !was_open && !is_message {
            self.close();
        }
        Ok(())
    }

    fn write_entries(&mut self) -> Result<()> {
        let Some(file) = &mut self.file else { return Ok(()) };
        let context = || format!("Cannot write {}", display_path(&self.path));
        // Entries refer to each other by line number, so nothing is written behind half a line.
        if let Some(whole) = self.whole {
            file.set_len(whole).with_context(context)?;
            self.whole = None;
        }
        for entry in &self.entries[self.saved..] {
            let length = file.metadata()?.len();
            let mut line = serde_json::to_vec(entry)?;
            line.push(b'\n');
            if let Err(error) = append(file, &line, length) {
                self.whole = file.set_len(length).is_err().then_some(length);
                return Err(error).with_context(context);
            }
            self.saved += 1;
        }
        Ok(())
    }

    fn create_file(&self) -> Result<File> {
        let folder = self.folder();
        create_private_dir(&folder).with_context(|| format!("Cannot create {}", display_path(&folder)))?;
        let file = File::options()
            .append(true)
            .create_new(true)
            .mode(0o600)
            .open(&self.path)
            .with_context(|| format!("Cannot create {}", display_path(&self.path)))?;
        let _ = file.try_lock();
        Ok(file)
    }

    /// Opens the file that `close` has closed.
    fn open_file(&self) -> Result<File> {
        let file = File::options().append(true).open(&self.path);
        let file = file.with_context(|| format!("Cannot open {}", display_path(&self.path)))?;
        let _ = file.try_lock();
        Ok(file)
    }

    fn write_meta(&self) -> Result<()> {
        if self.title().is_some() {
            return Ok(());
        }
        let title = self.prompts().first().map_or_else(|| "(no prompt)".into(), |prompt| clip(&single_line(prompt), 300));
        let meta = Meta { id: self.id.clone(), cwd: self.cwd.clone(), title, name: self.name().map(String::from) };
        let path = self.folder().join(META);
        replace_file(&path, serde_json::to_vec(&meta)?).with_context(|| format!("Cannot write {}", display_path(&path)))
    }

    /// The title of a subagent or a side chat.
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
        is_current[0] = true;
        while end > 0 {
            is_current[end] = true;
            end = parents[end];
        }

        let is_visible = |(index, entry): &(usize, &Entry)| match entry {
            Entry::Branch { .. } | Entry::Rewind { .. } => false,
            Entry::Recap { after, .. } => is_current.get(*after) == Some(&true),
            entry => is_current[*index] || !entry.is_said(),
        };
        self.entries.iter().enumerate().filter(is_visible).collect()
    }

    /// Whether `visible` has this entry.
    pub fn is_visible(&self, index: usize) -> bool {
        self.visible().binary_search_by_key(&index, |(index, _)| *index).is_ok()
    }

    /// The entry after which the user continued, until something is said there.
    pub fn moved(&self) -> Option<usize> {
        let latest = self.entries.iter().enumerate().rfind(|(_, entry)| matches!(entry, Entry::Branch { .. }) || entry.is_said());
        match latest? {
            (index, Entry::Branch { after }) if after < &index => Some(*after),
            _ => None,
        }
    }

    /// The results among entries of other branches that belong to background tasks of the current one, unless it has them already.
    pub fn missed_results(&self, others: &[Entry]) -> Vec<Message> {
        let visible = self.visible();
        let is_known = |id: &str| visible.iter().any(|(_, entry)| entry.names_task(id));
        let current = || visible.iter().map(|(_, entry)| *entry);

        let mut updates = missing(current().flat_map(Entry::updates), others.iter().flat_map(Entry::updates));
        updates.retain(|update| is_known(&update.id));
        let mut results = missing(current().flat_map(Entry::results), others.iter().flat_map(Entry::results));
        results.retain(|result| is_known(&result.id));

        let updates = (!updates.is_empty()).then_some(Message::Updates { updates });
        let results = (!results.is_empty()).then_some(Message::Subagents { results });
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
        let mut context: Vec<_> = summary.into_iter().chain(messages).collect();
        for at in 0..context.len() {
            if matches!(context[at].1.as_ref(), Message::Assistant(answer) if answer.without_images) {
                leave_out_new_images(&mut context[..at]);
            }
        }
        context
    }

    /// The names of the tools that were loaded on the current branch after an entry, in this order. Entry 0 is the start.
    pub fn loaded_tools(&self, after: usize) -> Vec<String> {
        let loaded = self.visible().into_iter().filter_map(|(index, entry)| match entry {
            Entry::Loaded { tools } if index > after => Some(tools.as_slice()),
            _ => None,
        });
        loaded.flatten().cloned().collect()
    }

    /// Whether a call, a command or a message of the user to a subagent may have started background work since the session was last left.
    pub fn may_have_tasks(&self) -> bool {
        let mut entries = self.entries.iter().rev().take_while(|entry| !matches!(entry, Entry::Closed));
        entries.any(|entry| entry.is_work() || matches!(entry, Entry::Resumed))
    }

    /// What its own requests have used, each with the name of the model. The last value says whether it is only a late cost.
    pub fn usages(&self) -> Vec<(String, Usage, bool)> {
        let usage = |entry: &Entry| match entry {
            Entry::Usage { model, usage, late } => Some((model.clone(), *usage, *late)),
            _ => None,
        };
        self.entries.iter().filter_map(usage).collect()
    }

    /// What a subagent has not read yet and the entry that says so, see `Entry::Waiting`.
    pub fn waiting(&self) -> Option<(usize, &[Message])> {
        let mut entries = self.entries.iter().enumerate();
        match entries.rfind(|(_, entry)| matches!(entry, Entry::Waiting { .. }) || entry.is_progress())? {
            (index, Entry::Waiting { messages }) if !messages.is_empty() => Some((index, messages)),
            _ => None,
        }
    }

    /// The last answer that this session has got from a subagent. Another branch can have repeated an earlier one after it.
    pub fn last_result(&self, id: &str) -> Option<&SubagentResult> {
        self.entries.iter().flat_map(Entry::results).filter(|result| result.id == id).max_by_key(|result| result.entries)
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

    /// The entry of the message that was last pinned on this branch, if it still is.
    pub fn pinned(&self) -> Option<usize> {
        let visible = self.visible();
        let is_visible = |pinned: &usize| visible.binary_search_by_key(pinned, |(index, _)| *index).is_ok();
        let pins = visible.iter().rev().filter_map(|(_, entry)| match entry {
            Entry::Pin { entry } => Some(*entry),
            _ => None,
        });
        pins.into_iter().find(|pin| pin.as_ref().is_none_or(is_visible)).flatten()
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

/// Writes to the end of a file with this length. On a full disk, macOS can report success for bytes that are not in the file.
fn append(file: &mut File, data: &[u8], length: u64) -> std::io::Result<()> {
    file.write_all(data)?;
    let is_whole = file.metadata()?.len() >= length + data.len() as u64;
    if is_whole { Ok(()) } else { Err(ErrorKind::StorageFull.into()) }
}

/// The items that are not among the known ones. Several branches can have the same one, and only the last is taken.
fn missing<'a, T: PartialEq + Clone + 'a>(known: impl Iterator<Item = &'a T>, items: impl Iterator<Item = &'a T>) -> Vec<T> {
    let (known, items): (Vec<_>, Vec<_>) = (known.collect(), items.collect());
    let is_missing = |(index, item): &(usize, &&T)| !known.contains(item) && !items[index + 1..].contains(item);
    items.iter().enumerate().filter(is_missing).map(|(_, item)| (*item).clone()).collect()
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

/// What the requests of a session, its subagents and its side chats have used, see `Session::usages`.
pub fn usages(session: &Session) -> Vec<(String, Usage, bool)> {
    [session.usages(), read_usages(children(&session.folder()))].concat()
}

/// The same without its subagents, which count their own.
pub fn usages_without_subagents(session: &Session) -> Vec<(String, Usage, bool)> {
    let mut files = children(&session.folder());
    files.retain(|path| is_side(path));
    [session.usages(), read_usages(files)].concat()
}

fn read_usages(files: Vec<PathBuf>) -> Vec<(String, Usage, bool)> {
    let of_file = |path| {
        let data = fs::read(path).unwrap_or_default();
        // Reading only these lines is much faster, and the tag is always in front.
        let lines = data.split(|byte| *byte == b'\n').filter(|line| line.starts_with(br#"{"type":"usage""#));
        let usage = |line: &[u8]| match serde_json::from_slice(line) {
            Ok(Entry::Usage { model, usage, late }) => Some((model, usage, late)),
            _ => None,
        };
        lines.filter_map(usage).collect::<Vec<_>>()
    };
    files.into_iter().flat_map(of_file).collect()
}

/// The sessions of a session's subagents in the order of their start, without those that cannot be read. Their files are closed.
/// Several are read at once, because there can be many large ones.
pub fn subagents(folder: &Path) -> Vec<Session> {
    let mut files = children(folder);
    files.retain(|path| !is_side(path));
    // The lock of the session itself counts for them too.
    let open = |path: &PathBuf| {
        let file = File::options().read(true).append(true).open(path).ok()?;
        let mut session = Session::continue_in(file, path).ok()?;
        session.close();
        Some(session)
    };
    let threads = available_parallelism().map_or(1, NonZero::get);
    let mut sessions: Vec<Session> = std::thread::scope(|scope| {
        let parts = files.chunks(files.len().div_ceil(threads).max(1));
        let parts: Vec<_> = parts.map(|files| scope.spawn(move || files.iter().filter_map(open).collect::<Vec<_>>())).collect();
        parts.into_iter().flat_map(|part| part.join().unwrap_or_default()).collect()
    });
    // Files that were created right after each other can have the same time.
    sessions.sort_by_key(|session| match session.entries.first() {
        Some(Entry::Session { created, .. }) => Some(*created),
        _ => None,
    });
    sessions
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
        None => bail!("There is no session \"{wanted}\""),
        Some([session]) => Ok((*session).clone()),
        Some(_) => bail!("Several sessions match \"{wanted}\". Choose one in the list, or use the full ID."),
    }
}

#[cfg(test)]
impl Session {
    /// Reads a session without the intent to continue it.
    pub fn read(path: &Path) -> Result<Self> {
        Self::parse(path, &fs::read(path)?)
    }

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
        Entry::Compaction { summary: summary.into(), first_kept, tokens_freed: 9 }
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
        session.entries.push(Entry::Pin { entry: Some(3) });
        assert_eq!((texts(&session).concat().as_str(), session.pinned()), ("[ab]cd", Some(3)));

        session.entries.extend([Entry::Branch { after: 2 }, Entry::Model { model: "p/m".into(), level: "low".into() }, prompt("e")]);
        assert_eq!((texts(&session).concat().as_str(), session.pinned()), ("abe", None));

        // A pin on one branch leaves that of the other alone.
        session.entries.extend([Entry::Pin { entry: Some(9) }]);
        assert_eq!(session.pinned(), Some(9));
        session.entries.push(Entry::Branch { after: 5 });
        assert_eq!((texts(&session).concat().as_str(), session.pinned()), ("[ab]cd", Some(3)));
        assert_eq!(session.last_model(), Some(("p/m", "low")));
    }

    #[test]
    fn a_recap_is_shown_where_its_conversation_is_and_never_moves_it() {
        let recap = |after| Entry::Recap { text: "r".into(), after };
        let mut session = Session::of([prompt("a"), answer("b"), prompt("c"), Entry::Branch { after: 2 }, recap(3)]);
        let recaps = |session: &Session| {
            let recaps = session.visible().into_iter().filter(|(_, entry)| matches!(entry, Entry::Recap { .. }));
            recaps.map(|(index, _)| index).collect::<Vec<_>>()
        };
        // It was asked for in the branch that was left, so the next message still comes with what has changed.
        assert_eq!((recaps(&session), session.end(), session.moved()), (vec![], 2, Some(2)));
        session.entries.extend([recap(2), prompt("d")]);
        assert_eq!((recaps(&session), texts(&session).concat().as_str()), (vec![6], "abd"));
        session.entries.push(Entry::Branch { after: 3 });
        assert_eq!((recaps(&session), texts(&session).concat().as_str()), (vec![5, 6], "abc"));
        // A damaged file.
        session.entries.push(recap(99));
        assert_eq!(recaps(&session), [5, 6]);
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
        assert_eq!(session.moved(), Some(0));
        session.entries.push(Entry::Message { message: Message::Note { text: "n".into() } });
        assert_eq!(session.moved(), None);
    }

    #[test]
    fn results_are_repeated_for_a_branch_that_knows_their_task() {
        let started = |output: &str| Entry::Message { message: Message::Tool(shell_result("a", output, Some(0), None, 1)) };
        let result = |id: &str| SubagentResult {
            id: id.into(),
            title: "Look".into(),
            status: Status::Completed,
            duration_ms: 1,
            answer: "Found.".into(),
            entries: 1,
        };
        let mut session = Session::of([prompt("a"), started("Started subagent \"Look\" with ID ab-1. Its answer will arrive.")]);
        let results = vec![result("ab-1"), result("ab-12")];
        let later = [started("Started ab-12."), Entry::Message { message: Message::Subagents { results } }];
        // Another branch got them too.
        let twice = [later.clone(), later.clone()].concat();
        for others in [&later[..], &twice] {
            let missed = session.missed_results(others);
            assert!(matches!(&missed[..], [Message::Subagents { results }] if results[..] == [result("ab-1")]), "{missed:?}");
        }
        session.entries.push(Entry::Branch { after: 1 });
        assert!(session.missed_results(&later).is_empty());
        session.entries.extend([Entry::Branch { after: 2 }, later[1].clone()]);
        assert!(session.missed_results(&later).is_empty());

        let (id, command, moved_to) = ("b".into(), "make".into(), Some("process-1".into()));
        let shell = Message::Shell { id, command, cwd: "/".into(), output: String::new(), exit_code: None, moved_to, duration_ms: 1 };
        assert!(Entry::Message { message: shell }.names_task("process-1"));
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
    fn what_a_full_disk_kept_out_of_the_list_gets_there_with_the_next_entry() {
        let folder = std::env::temp_dir().join(format!("sai-full-{}", std::process::id()));
        let mut session = Session::create("ab12".into(), Path::new("/"), folder.join(FILE), Local::now(), None);
        let listed = || info(&folder).map(|info| (info.title, info.name));

        // It is in the way of the new meta.json.
        let blocked = folder.join(META).with_extension(format!("tmp-{}", std::process::id()));
        fs::create_dir_all(&blocked).unwrap();
        session.push(prompt("a")).unwrap_err();
        fs::remove_dir(&blocked).unwrap();
        assert_eq!(listed(), None);
        session.push(answer("b")).unwrap();
        assert_eq!(listed(), Some(("a".into(), None)));

        let read_only = File::open(&session.path).unwrap();
        let file = session.file.replace(read_only);
        session.push(Entry::Name { name: "late".into() }).unwrap_err();
        session.file = file;
        session.push(answer("c")).unwrap();
        assert_eq!(listed(), Some(("a".into(), Some("late".into()))));
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_session_that_was_closed_goes_on_in_the_same_file() {
        let folder = std::env::temp_dir().join(format!("sai-closed-{}", std::process::id()));
        let mut session = Session::child(Path::new("/"), &folder, "Look");
        session.close();
        for text in ["a", "b", "c"] {
            session.push(prompt(text)).unwrap();
            session.close();
            session.push(Entry::Model { model: "p/m".into(), level: text.into() }).unwrap();
            assert!(!session.is_saved());
            assert_eq!(Session::read(&session.path).unwrap().last_model(), Some(("p/m", text)));
        }
        session.push(answer("d")).unwrap();

        let saved = Session::read(&session.path).unwrap();
        fs::remove_dir_all(folder).unwrap();
        assert_eq!((texts(&saved).concat().as_str(), saved.entries().len()), ("abcd", 8));
        assert_eq!(saved.last_model(), Some(("p/m", "c")));
    }

    #[test]
    fn nothing_is_written_behind_half_an_entry_that_could_not_be_removed() {
        let folder = std::env::temp_dir().join(format!("sai-half-{}", std::process::id()));
        let mut session = Session::create("ab12".into(), Path::new("/"), folder.join(FILE), Local::now(), None);
        session.push(prompt("a")).unwrap();

        // As on a full disk, a part of the entry arrives, and the file cannot get shorter.
        let read_only = File::open(&session.path).unwrap();
        let file = session.file.replace(read_only);
        session.push(answer("b")).unwrap_err();
        File::options().append(true).open(&session.path).unwrap().write_all(b"{\"type\":\"mess").unwrap();
        session.push(prompt("c")).unwrap_err();
        session.file = file;
        session.push(answer("d")).unwrap();

        let saved = Session::read(&session.path).unwrap();
        fs::remove_dir_all(folder).unwrap();
        assert_eq!((texts(&saved).concat().as_str(), saved.entries().len()), ("abcd", 5));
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
            assert_eq!(find(unknown).unwrap_err(), format!("There is no session \"{unknown}\""));
        }
        for several in ["ab", "Twice"] {
            assert!(find(several).unwrap_err().starts_with("Several sessions match"), "{several}");
        }
    }
}
