use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::exec::{self, Outcome};
use crate::text::tail_str;

const MAX_LOG_BYTES: usize = 10 * 1024 * 1024;
/// Large enough for the bash tool's own output limit.
const MAX_TAIL_BYTES: usize = 64 * 1024;
const READ_BYTES: usize = 16 * 1024;
const NOTICE_BYTES: usize = 2000;
const MAX_NOTICES: usize = 8;
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub struct CommandSpec {
    pub command: String,
    pub cwd: PathBuf,
    pub label: Option<String>,
    pub instruction: Option<String>,
    pub timeout: Option<Duration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchMode {
    UntilSuccess,
    OnChange,
    Interval,
}

impl WatchMode {
    pub fn name(self) -> &'static str {
        match self {
            WatchMode::UntilSuccess => "until_success",
            WatchMode::OnChange => "on_change",
            WatchMode::Interval => "interval",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Running,
    Completed,
    Failed,
    Stopped,
}

impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Status::Running => "running",
            Status::Completed => "completed",
            Status::Failed => "failed",
            Status::Stopped => "stopped",
        }
    }
}

/// A finished process or a watcher update that the agent has not seen yet.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Update {
    pub id: String,
    pub kind: String,
    pub event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<WatchMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    pub cwd: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instruction: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub output: String,
    pub log_path: PathBuf,
}

struct Log {
    path: PathBuf,
    file: File,
    bytes: usize,
    truncated: bool,
    tail: Vec<u8>,
}

impl Log {
    fn append(&mut self, data: &[u8]) -> std::io::Result<()> {
        let room = MAX_LOG_BYTES.saturating_sub(self.bytes).min(data.len());
        self.tail.extend_from_slice(data);
        // Trimming at twice the limit keeps the copy cost constant per byte.
        if self.tail.len() > 2 * MAX_TAIL_BYTES {
            self.tail.drain(..self.tail.len() - MAX_TAIL_BYTES);
        }
        self.truncated |= room < data.len();
        self.file.write_all(&data[..room])?;
        self.bytes += room;
        Ok(())
    }

    fn tail(&self, limit: usize) -> String {
        tail_str(&String::from_utf8_lossy(&self.tail), limit).to_string()
    }
}

struct JobState {
    status: Status,
    background: bool,
    exit_code: Option<i32>,
    error: Option<String>,
    finished: Option<DateTime<Local>>,
    received: usize,
    log: Log,
}

/// A shell command started by the agent. It starts in the foreground for bash and can move to the background.
pub struct Job {
    pub id: String,
    pub spec: CommandSpec,
    pub started: DateTime<Local>,
    state: Mutex<JobState>,
    cancel: CancellationToken,
    pub done: CancellationToken,
    pub moved: CancellationToken,
}

pub struct JobView {
    pub status: Status,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
    pub finished: Option<DateTime<Local>>,
    pub output: String,
    /// Bytes the command has written so far, including what is no longer kept in memory.
    pub received: usize,
    pub log_path: PathBuf,
}

impl Job {
    fn state(&self) -> MutexGuard<'_, JobState> {
        self.state.lock().unwrap()
    }

    pub fn view(&self) -> JobView {
        let state = self.state();
        JobView {
            status: state.status,
            exit_code: state.exit_code,
            error: state.error.clone(),
            finished: state.finished,
            output: state.log.tail(MAX_TAIL_BYTES),
            received: state.received,
            log_path: state.log.path.clone(),
        }
    }

    pub fn stop(&self) {
        let mut state = self.state();
        if state.status == Status::Running {
            state.status = Status::Stopped;
            self.cancel.cancel();
        }
    }

    fn info(&self) -> Value {
        let state = self.state();
        json!({
            "id": self.id, "status": state.status, "command": self.spec.command, "cwd": self.spec.cwd, "label": self.spec.label,
            "exit_code": state.exit_code, "error": state.error,
            "started_at": self.started.to_rfc3339(), "finished_at": state.finished.map(|time| time.to_rfc3339()),
            "log_path": state.log.path, "log_truncated": state.log.truncated,
        })
    }
}

struct WatcherState {
    last_check: Option<DateTime<Local>>,
    exit_code: Option<i32>,
    error: Option<String>,
    output: String,
    log: Log,
}

pub struct Watcher {
    pub id: String,
    pub mode: WatchMode,
    pub interval: Duration,
    pub spec: CommandSpec,
    state: Mutex<WatcherState>,
    cancel: CancellationToken,
}

pub struct WatcherView {
    pub last_check: Option<DateTime<Local>>,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
    pub output: String,
    pub log_path: PathBuf,
}

impl Watcher {
    fn state(&self) -> MutexGuard<'_, WatcherState> {
        self.state.lock().unwrap()
    }

    /// Interval reminders run no command.
    pub fn command(&self) -> Option<&str> {
        (self.mode != WatchMode::Interval).then_some(self.spec.command.as_str())
    }

    pub fn view(&self) -> WatcherView {
        let state = self.state();
        WatcherView {
            last_check: state.last_check,
            exit_code: state.exit_code,
            error: state.error.clone(),
            output: state.output.clone(),
            log_path: state.log.path.clone(),
        }
    }

    fn info(&self) -> Value {
        let state = self.state();
        json!({
            "id": self.id, "mode": self.mode, "interval_seconds": self.interval.as_secs(), "command": self.command(), "cwd": self.spec.cwd,
            "label": self.spec.label, "instruction": self.spec.instruction,
            "last_check": state.last_check.map(|time| time.to_rfc3339()), "last_exit_code": state.exit_code, "last_error": state.error,
            "output": tail_str(&state.output, NOTICE_BYTES), "log_path": state.log.path,
        })
    }
}

#[derive(Default)]
struct Tasks {
    directory: PathBuf,
    jobs: BTreeMap<u32, Arc<Job>>,
    watchers: BTreeMap<u32, Arc<Watcher>>,
    pending: Vec<Update>,
    next: u32,
}

impl Tasks {
    fn create_log(&mut self, prefix: &str) -> Result<(u32, String, Log)> {
        fs::create_dir_all(&self.directory)?;
        // Logs from an earlier run of a resumed session keep their names.
        loop {
            self.next += 1;
            let id = format!("{prefix}-{}", self.next);
            let path = self.directory.join(format!("{id}.log"));
            match File::options().write(true).create_new(true).mode(0o600).open(&path) {
                Ok(file) => return Ok((self.next, id, Log { path, file, bytes: 0, truncated: false, tail: Vec::new() })),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error).with_context(|| format!("Cannot create the log {}", path.display())),
            }
        }
    }
}

/// Owns the shell commands, watchers and undelivered updates of one session.
pub struct Background {
    tasks: Mutex<Tasks>,
    changed: watch::Sender<()>,
}

impl Background {
    pub fn new(directory: PathBuf) -> Arc<Self> {
        Arc::new(Self { tasks: Mutex::new(Tasks { directory, ..Tasks::default() }), changed: watch::Sender::new(()) })
    }

    fn tasks(&self) -> MutexGuard<'_, Tasks> {
        self.tasks.lock().unwrap()
    }

    /// Fires when a task starts, ends or has an update to deliver.
    pub fn subscribe(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    pub fn start(self: &Arc<Self>, spec: CommandSpec, background: bool) -> Result<Arc<Job>> {
        if spec.command.trim().is_empty() {
            bail!("Provide a non-empty command.");
        }

        let job = {
            let mut tasks = self.tasks();
            let (number, id, log) = tasks.create_log("process")?;
            let state = JobState { status: Status::Running, background, exit_code: None, error: None, finished: None, received: 0, log };
            let job = Arc::new(Job {
                id,
                spec,
                started: Local::now(),
                state: Mutex::new(state),
                cancel: CancellationToken::new(),
                done: CancellationToken::new(),
                moved: CancellationToken::new(),
            });
            tasks.jobs.insert(number, job.clone());
            job
        };

        tokio::spawn(self.clone().run_job(job.clone()));
        self.changed.send_replace(());
        Ok(job)
    }

    async fn run_job(self: Arc<Self>, job: Arc<Job>) {
        let result = exec::run(&job.spec.command, &job.spec.cwd, job.spec.timeout, &job.cancel, |data| {
            let mut state = job.state();
            state.received += data.len();
            if let Err(error) = state.log.append(data) {
                state.error.get_or_insert(format!("Cannot write the log: {error}"));
            }
        })
        .await;

        let update = {
            let mut state = job.state();
            let status = match result {
                Ok(Outcome::Exited(code)) => {
                    state.exit_code = Some(code);
                    if code == 0 { Status::Completed } else { Status::Failed }
                }
                Ok(Outcome::TimedOut) => {
                    let limit = job.spec.timeout.unwrap_or_default().as_secs();
                    state.error = Some(format!("Timed out after {limit} seconds."));
                    Status::Failed
                }
                Ok(Outcome::Cancelled) => Status::Stopped,
                Err(error) => {
                    state.error = Some(format!("Cannot run the command: {error}"));
                    Status::Failed
                }
            };
            if state.status == Status::Running {
                state.status = status;
            }
            state.finished = Some(Local::now());
            (state.background && state.status != Status::Stopped).then(|| Update {
                id: job.id.clone(),
                kind: "process".into(),
                event: state.status.name().into(),
                mode: None,
                active: None,
                command: Some(job.spec.command.clone()),
                cwd: job.spec.cwd.clone(),
                label: job.spec.label.clone(),
                instruction: job.spec.instruction.clone(),
                exit_code: state.exit_code,
                error: state.error.clone(),
                output: state.log.tail(NOTICE_BYTES),
                log_path: state.log.path.clone(),
            })
        };

        if let Some(update) = update {
            self.queue(update);
        }
        job.done.cancel();
        self.changed.send_replace(());
    }

    /// Moves the most recently started foreground command to the background.
    pub fn move_latest(&self) -> Option<String> {
        let job = self.latest_foreground()?;
        {
            let mut state = job.state();
            if state.status != Status::Running {
                return None;
            }
            state.background = true;
        }
        job.moved.cancel();
        self.changed.send_replace(());
        Some(job.id.clone())
    }

    pub fn latest_foreground(&self) -> Option<Arc<Job>> {
        let foreground = |job: &&Arc<Job>| {
            let state = job.state();
            state.status == Status::Running && !state.background
        };
        self.tasks().jobs.values().rev().find(foreground).cloned()
    }

    /// Drops a finished foreground command. Its log stays only when `keep_log` is set.
    pub fn forget(&self, job: &Job, keep_log: bool) {
        self.tasks().jobs.retain(|_, other| other.id != job.id);
        if !keep_log {
            let _ = fs::remove_file(&job.state().log.path);
        }
    }

    pub fn jobs(&self) -> Vec<Arc<Job>> {
        self.tasks().jobs.values().filter(|job| job.state().background).cloned().collect()
    }

    pub fn running_jobs(&self) -> Vec<Arc<Job>> {
        self.jobs().into_iter().filter(|job| job.state().status == Status::Running).collect()
    }

    pub fn watchers(&self) -> Vec<Arc<Watcher>> {
        self.tasks().watchers.values().cloned().collect()
    }

    fn job(&self, id: &str) -> Result<Arc<Job>> {
        self.jobs().into_iter().find(|job| job.id == id).with_context(|| format!("Unknown background process: {id}"))
    }

    pub fn list_processes(&self) -> Value {
        self.jobs().iter().map(|job| job.info()).collect()
    }

    pub fn read_process(&self, id: &str) -> Result<Value> {
        let job = self.job(id)?;
        let mut info = job.info();
        let state = job.state();
        let output = state.log.tail(READ_BYTES);
        info["output_truncated"] = json!(output.len() < state.received);
        info["output"] = json!(output);
        Ok(info)
    }

    pub async fn stop_process(&self, id: &str) -> Result<Value> {
        let job = self.job(id)?;
        job.stop();
        job.done.cancelled().await;
        self.tasks().pending.retain(|update| update.id != id);
        self.changed.send_replace(());
        Ok(job.info())
    }

    pub fn watch(self: &Arc<Self>, mode: WatchMode, interval: Duration, spec: CommandSpec) -> Result<Value> {
        let blank = |text: Option<&str>| text.unwrap_or_default().trim().is_empty();
        if mode == WatchMode::Interval && blank(spec.instruction.as_deref()) {
            bail!("Provide an instruction for the reminder.");
        }
        if mode != WatchMode::Interval && blank(Some(&spec.command)) {
            bail!("Provide a non-empty check command.");
        }

        let watcher = {
            let mut tasks = self.tasks();
            let (number, id, log) = tasks.create_log("watch")?;
            let state = WatcherState { last_check: None, exit_code: None, error: None, output: String::new(), log };
            let watcher = Arc::new(Watcher { id, mode, interval, spec, state: Mutex::new(state), cancel: CancellationToken::new() });
            tasks.watchers.insert(number, watcher.clone());
            watcher
        };

        tokio::spawn(self.clone().run_watcher(watcher.clone()));
        self.changed.send_replace(());
        Ok(watcher.info())
    }

    async fn run_watcher(self: Arc<Self>, watcher: Arc<Watcher>) {
        let mut previous: Option<(i32, Vec<u8>)> = None;
        let mut previous_error: Option<String> = None;
        if watcher.mode == WatchMode::Interval && !self.pause(&watcher).await {
            return;
        }

        loop {
            let event = if watcher.mode == WatchMode::Interval {
                let now = Local::now();
                let mut state = watcher.state();
                state.last_check = Some(now);
                let _ = state.log.append(format!("\n[{}] Reminder\n", now.to_rfc3339()).as_bytes());
                Some("reminder")
            } else {
                let checked = self.check(&watcher).await;
                if watcher.cancel.is_cancelled() {
                    return;
                }
                match checked {
                    Err(error) => {
                        let repeated = previous_error.as_ref() == Some(&error);
                        previous_error = Some(error);
                        (!repeated).then_some("check_failed")
                    }
                    Ok(result) => {
                        previous_error = None;
                        match watcher.mode {
                            WatchMode::UntilSuccess => (result.0 == 0).then_some("matched"),
                            // Failed checks leave `previous` alone, so recovering to the same output is not a change.
                            _ => previous.replace(result.clone()).is_some_and(|old| old != result).then_some("changed"),
                        }
                    }
                }
            };

            let matched = event == Some("matched");
            if matched {
                self.tasks().watchers.retain(|_, other| other.id != watcher.id);
            }
            if let Some(event) = event {
                self.queue(self.watcher_update(&watcher, event));
            }
            if matched || !self.pause(&watcher).await {
                return;
            }
        }
    }

    /// Waits one interval. Returns false when the watcher was deleted.
    async fn pause(&self, watcher: &Watcher) -> bool {
        tokio::select! {
            _ = tokio::time::sleep(watcher.interval) => true,
            _ = watcher.cancel.cancelled() => false,
        }
    }

    async fn check(&self, watcher: &Watcher) -> Result<(i32, Vec<u8>), String> {
        let limit = watcher.spec.timeout.unwrap_or(CHECK_TIMEOUT);
        let mut output = Vec::new();
        let _ = watcher.state().log.append(format!("\n[{}] Checking\n", Local::now().to_rfc3339()).as_bytes());
        let result = exec::run(&watcher.spec.command, &watcher.spec.cwd, Some(limit), &watcher.cancel, |data| {
            let _ = watcher.state().log.append(data);
            if output.len() < MAX_LOG_BYTES {
                output.extend_from_slice(data);
            }
        })
        .await;

        let checked = match result {
            Ok(Outcome::Exited(code @ (126 | 127))) => Err(format!("Check command could not run (exit {code}).")),
            Ok(Outcome::Exited(code)) => Ok(code),
            Ok(Outcome::TimedOut) => Err(format!("Timed out after {} seconds.", limit.as_secs())),
            Ok(Outcome::Cancelled) => Err("Stopped.".to_string()),
            Err(error) => Err(format!("Cannot run the check: {error}")),
        };
        let mut state = watcher.state();
        state.last_check = Some(Local::now());
        state.exit_code = checked.as_ref().ok().copied();
        state.error = checked.as_ref().err().cloned();
        state.output = tail_str(&String::from_utf8_lossy(&output), READ_BYTES).to_string();
        checked.map(|code| (code, output))
    }

    fn watcher_update(&self, watcher: &Watcher, event: &str) -> Update {
        let state = watcher.state();
        Update {
            id: watcher.id.clone(),
            kind: "watcher".into(),
            event: event.into(),
            mode: Some(watcher.mode),
            active: Some(true),
            command: watcher.command().map(String::from),
            cwd: watcher.spec.cwd.clone(),
            label: watcher.spec.label.clone(),
            instruction: watcher.spec.instruction.clone(),
            exit_code: state.exit_code,
            error: state.error.clone(),
            output: tail_str(&state.output, NOTICE_BYTES).to_string(),
            log_path: state.log.path.clone(),
        }
    }

    pub async fn delete_watcher(&self, id: &str) -> Result<()> {
        let mut tasks = self.tasks();
        let watcher = tasks.watchers.values().find(|watcher| watcher.id == id).with_context(|| format!("Unknown watcher: {id}"))?;
        watcher.cancel.cancel();
        tasks.watchers.retain(|_, watcher| watcher.id != id);
        tasks.pending.retain(|update| update.id != id);
        drop(tasks);
        self.changed.send_replace(());
        Ok(())
    }

    /// Keeps only the latest update of each task.
    fn queue(&self, update: Update) {
        let mut tasks = self.tasks();
        tasks.pending.retain(|other| other.id != update.id);
        tasks.pending.push(update);
        drop(tasks);
        self.changed.send_replace(());
    }

    pub fn has_updates(&self) -> bool {
        !self.tasks().pending.is_empty()
    }

    pub fn take_updates(&self) -> Vec<Update> {
        let mut tasks = self.tasks();
        let count = tasks.pending.len().min(MAX_NOTICES);
        let mut updates: Vec<Update> = tasks.pending.drain(..count).collect();
        for update in updates.iter_mut().filter(|update| update.active.is_some()) {
            update.active = Some(tasks.watchers.values().any(|watcher| watcher.id == update.id));
        }
        updates
    }

    /// Moves the log folder after the session file moved.
    pub fn relocate(&self, directory: &Path) -> Result<()> {
        let mut tasks = self.tasks();
        if tasks.directory.exists() {
            fs::rename(&tasks.directory, directory)?;
        }
        tasks.directory = directory.to_path_buf();
        let moved = |path: &Path| directory.join(path.file_name().unwrap_or_default());
        for job in tasks.jobs.values() {
            let mut state = job.state();
            state.log.path = moved(&state.log.path);
        }
        for watcher in tasks.watchers.values() {
            let mut state = watcher.state();
            state.log.path = moved(&state.log.path);
        }
        for update in &mut tasks.pending {
            update.log_path = moved(&update.log_path);
        }
        Ok(())
    }

    /// Stops everything and waits until the processes are gone.
    pub async fn shutdown(&self) {
        let jobs: Vec<Arc<Job>> = {
            let mut tasks = self.tasks();
            tasks.pending.clear();
            tasks.watchers.values().for_each(|watcher| watcher.cancel.cancel());
            tasks.watchers.clear();
            tasks.jobs.values().cloned().collect()
        };
        for job in &jobs {
            job.stop();
        }
        for job in &jobs {
            job.done.cancelled().await;
        }
    }
}
