use std::borrow::Cow;
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};

use crate::agent::prompt::as_typed;
use crate::config::{create_private_dir, sai_dir};
use crate::llm::message::{Message, Usage, text_of};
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
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        is_fork: bool,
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
    },
    /// The user went back. The conversation continues before `entry`.
    Rewind {
        entry: usize,
    },
    /// The session continued in another directory.
    Cwd {
        cwd: PathBuf,
    },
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
    title: String,
}

/// What the session list shows.
#[derive(Debug, Clone)]
pub struct Info {
    pub id: String,
    pub path: PathBuf,
    pub cwd: PathBuf,
    pub title: String,
    pub modified: SystemTime,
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
        let header = Entry::Session { version: VERSION, id: id.clone(), cwd: cwd.into(), created, title, is_fork: false };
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

    /// Saves a copy that can continue on its own, and returns its path. Every entry keeps its index.
    /// `lost` are the running tasks, which end with the original.
    pub fn fork(&self, lost: &[String]) -> Result<PathBuf> {
        if !self.is_saved() {
            bail!("There is no conversation to copy yet.");
        }
        let mut copy = Self::new(&self.cwd);
        copy.path = self.folder().with_file_name(copy.folder().file_name().unwrap_or_default()).join(FILE);
        if let Entry::Session { is_fork, .. } = &mut copy.entries[0] {
            *is_fork = true;
        }
        copy.entries.extend_from_slice(&self.entries[1..]);
        if !lost.is_empty() {
            let text = format!("This is a copy of the session. These background tasks ended with the original:\n- {}", lost.join("\n- "));
            copy.entries.push(Entry::Message { message: Message::Note { text } });
        }
        copy.entries.push(Entry::Closed);
        copy.file = Some(copy.create_file()?);
        copy.write_entries()?;
        copy.write_meta()?;
        for path in children(&self.folder()) {
            fs::copy(&path, copy.folder().join(path.file_name().unwrap_or_default())).context("Cannot copy a transcript")?;
        }
        Ok(copy.path)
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

    /// Stores an entry and returns its index.
    pub fn push(&mut self, entry: Entry) -> Result<usize> {
        self.entries.push(entry);
        let index = self.entries.len() - 1;
        let is_first = self.file.is_none();
        if is_first && matches!(self.entries[index], Entry::Message { .. }) {
            self.file = Some(self.create_file()?);
        }
        self.write_entries()?;
        // The first prompt is the title, and a session can start with something else.
        let is_prompt = matches!(self.entries[index], Entry::Message { message: Message::User { .. } });
        if self.is_saved() && (is_first || (is_prompt && self.prompts().len() == 1)) {
            self.write_meta()?;
        }
        Ok(index)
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
                return Err(error).context("Cannot write the session file");
            }
            self.saved += 1;
        }
        Ok(())
    }

    fn create_file(&self) -> Result<File> {
        create_private_dir(&self.folder())?;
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
        let mut title = self.prompts().first().map_or_else(|| "(no prompt)".into(), |prompt| single_line(head_str(prompt, 300)));
        if matches!(self.entries[0], Entry::Session { is_fork: true, .. }) {
            title.insert_str(0, "Fork: ");
        }
        let meta = Meta { id: self.id.clone(), cwd: self.cwd.clone(), title };
        let temporary = self.folder().join(format!("{META}.tmp"));
        fs::write(&temporary, serde_json::to_vec(&meta)?)?;
        Ok(fs::rename(&temporary, self.folder().join(META))?)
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
        self.push(Entry::Cwd { cwd: cwd.into() })?;
        if self.is_saved() { self.write_meta() } else { Ok(()) }
    }

    /// The entries that are still part of the conversation, each with its index.
    /// Going back leaves out what was said since then. Facts such as the model or the folder stay.
    pub fn visible(&self) -> Vec<(usize, &Entry)> {
        let is_said = |entry: &Entry| matches!(entry, Entry::Message { .. } | Entry::Compaction { .. } | Entry::Timing { .. });
        let mut visible: Vec<(usize, &Entry)> = Vec::new();
        for (index, entry) in self.entries.iter().enumerate() {
            match entry {
                Entry::Rewind { entry: start } => visible.retain(|(index, entry)| index < start || !is_said(entry)),
                _ => visible.push((index, entry)),
            }
        }
        visible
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

    /// The entry of the pinned message, if one is pinned.
    pub fn pinned(&self) -> Option<usize> {
        let visible = self.visible();
        let pinned = visible.iter().rev().find_map(|(_, entry)| match entry {
            Entry::Pin { entry } => Some(*entry),
            _ => None,
        })?;
        pinned.filter(|pinned| visible.iter().any(|(index, _)| index == pinned))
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

fn info(folder: &Path) -> Option<Info> {
    let path = folder.join(FILE);
    let modified = fs::metadata(&path).ok()?.modified().ok()?;
    let Meta { id, cwd, title } = serde_json::from_slice(&fs::read(folder.join(META)).ok()?).ok()?;
    Some(Info { id, path, cwd, title, modified })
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

/// The transcripts of a session's subagents, oldest first.
pub fn subagents(folder: &Path) -> Vec<PathBuf> {
    let mut files = children(folder);
    files.retain(|path| !is_side(path));
    files
}

fn is_side(path: &Path) -> bool {
    path.file_name().unwrap_or_default().to_string_lossy().starts_with(SIDE)
}

pub fn find(id: &str) -> Result<Info> {
    let mut matches = list(None).into_iter().filter(|session| session.id.starts_with(id));
    let found = matches.next().with_context(|| format!("There is no session {id}."))?;
    if matches.next().is_some() {
        bail!("Several sessions start with {id}. Use the full ID.");
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::message::Part;

    #[test]
    fn going_back_leaves_out_what_came_later() {
        let mut session = Session::new(Path::new("/"));
        // Stays in memory, because only a first message creates the file.
        let mut add = |entry| {
            session.entries.push(entry);
            session.entries.len() - 1
        };
        let prompt = |text: &str| Entry::Message { message: Message::User { content: vec![crate::llm::message::Part::text(text)] } };
        let first = add(prompt("first"));
        let second = add(prompt("second"));
        add(Entry::Compaction { summary: "Both.".into(), first_kept: second + 1, tokens_before: 9 });
        let third = add(prompt("third"));
        add(Entry::Pin { entry: Some(third) });
        add(Entry::Model { model: "p/m".into(), level: "low".into() });

        let texts = |session: &Session| -> Vec<String> {
            let text = |(_, message): (usize, Cow<Message>)| match message.as_ref() {
                Message::User { content } => text_of(content),
                Message::Summary { text } => text.clone(),
                _ => String::new(),
            };
            session.context().into_iter().map(text).collect()
        };
        assert_eq!(texts(&session), ["Both.", "third"]);
        assert_eq!(session.pinned(), Some(third));

        // The summary was made later, so the messages that it replaced are back.
        session.entries.push(Entry::Rewind { entry: second });
        session.entries.push(prompt("other"));
        assert_eq!(texts(&session), ["first", "other"]);
        assert_eq!(session.pinned(), None);
        assert_eq!(session.last_model(), Some(("p/m", "low")));

        session.entries.push(Entry::Rewind { entry: first });
        assert!(texts(&session).is_empty());
        assert_eq!(session.prompts().len(), 4);
    }
    #[test]
    fn a_fork_goes_on_without_the_original() {
        let root = std::env::temp_dir().join(format!("sai-fork-{}", std::process::id()));
        let prompt = |text: &str| Entry::Message { message: Message::User { content: vec![Part::text(text)] } };
        let mut original = Session::new(Path::new("/tmp"));
        assert!(original.fork(&[]).is_err());
        original.path = root.join("original").join(FILE);
        original.push(prompt("first")).unwrap();
        let mut child = Session::child(Path::new("/tmp"), &original.folder(), "look");
        child.push(prompt("task")).unwrap();

        let mut copy = Session::open(&original.fork(&[]).unwrap()).unwrap();
        copy.push(prompt("second")).unwrap();
        original.push(prompt("other")).unwrap();
        assert_eq!((copy.prompts(), original.prompts()), (vec!["first".into(), "second".into()], vec!["first".into(), "other".into()]));
        assert_ne!(copy.id, original.id);
        assert_eq!(subagents(&copy.folder()).len(), 1);
        assert!(fs::read_to_string(copy.folder().join(META)).unwrap().contains("Fork: first"));

        // Tasks that end with the original are named once, without the text for a crash.
        let lost = Session::read(&original.fork(&["process-1 (3s): server".into()]).unwrap()).unwrap();
        assert!(
            matches!(&lost.entries[..], [.., Entry::Message { message: Message::Note { text } }, Entry::Closed] if text.contains("process-1"))
        );
        assert!(!lost.may_have_tasks());
        fs::remove_dir_all(root).unwrap();
    }
}
