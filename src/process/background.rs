use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::config::create_private_dir;
use crate::process::exec::{self, Outcome};
use crate::text::{clean, head_str, plural, single_line, tail_str};

const MAX_LOG_BYTES: usize = 50 * 1024 * 1024;
/// Large enough for the bash tool's own output limit.
const MAX_TAIL_BYTES: usize = 64 * 1024;
const READ_BYTES: usize = 16 * 1024;
const NOTICE_BYTES: usize = 2000;
const MAX_NOTICES: usize = 8;
const CHECK_TIMEOUT: Duration = Duration::from_secs(10);
/// How long an until_success watcher keeps trying before it reports that it gave up.
const GIVE_UP_AFTER: Duration = Duration::from_secs(30 * 60);
const LISTED_FINISHED: usize = 10;
const LISTED_COMMAND: usize = 200;

#[derive(Debug, Clone)]
pub struct CommandSpec {
    pub command: String,
    pub cwd: PathBuf,
    pub label: Option<String>,
    pub instruction: Option<String>,
    pub timeout: Option<Duration>,
    /// Whether the user started it with `!`. Its end does not start a run.
    pub by_user: bool,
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    /// Whether `output` is only the end of what was printed.
    pub output_truncated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_path: Option<PathBuf>,
    #[serde(skip)]
    pub by_user: bool,
}

impl Update {
    fn is_failed_check(&self) -> bool {
        self.event == "check_failed"
    }
}

/// Output of a task. The file is best effort: a full disk must not stop the command.
struct Log {
    path: PathBuf,
    file: Option<File>,
    written: usize,
    received: usize,
    line_breaks: usize,
    tail: Vec<u8>,
}

impl Log {
    fn append(&mut self, data: &[u8]) {
        self.received += data.len();
        self.line_breaks += data.iter().filter(|&&byte| byte == b'\n').count();
        self.tail.extend_from_slice(data);
        // Trimming at twice the limit keeps the copy cost constant per byte.
        if self.tail.len() > 2 * MAX_TAIL_BYTES {
            self.tail.drain(..self.tail.len() - MAX_TAIL_BYTES);
        }

        let room = MAX_LOG_BYTES.saturating_sub(self.written).min(data.len());
        match self.file.as_mut().map(|file| file.write_all(&data[..room])) {
            Some(Ok(())) => self.written += room,
            _ => self.file = None,
        }
    }

    /// The file, unless it could not be written at all.
    fn path(&self) -> Option<PathBuf> {
        (self.file.is_some() || self.written > 0).then(|| self.path.clone())
    }

    /// The last line often ends without a line break.
    fn count_lines(&self) -> usize {
        self.line_breaks + usize::from(self.tail.last().is_some_and(|&byte| byte != b'\n'))
    }

    /// Whether the file misses some of the output.
    fn truncated(&self) -> bool {
        self.written < self.received
    }

    /// The last output without escape sequences and progress bar redraws, and whether anything was cut.
    fn tail(&self, limit: usize) -> (String, bool) {
        let text = clean(&String::from_utf8_lossy(&self.tail));
        let tail = tail_str(&text, limit);
        let cut = self.tail.len() < self.received || tail.len() < text.len();
        (tail.to_string(), cut)
    }
}

fn timed_out(seconds: u64) -> String {
    format!("Timed out after {}.", plural(seconds as usize, "second", "seconds"))
}

fn survivors_of(command: &str) -> String {
    format!("Some processes of {command} could not be stopped, for example because they run as another user.")
}

/// Adds to an error that processes of the command go on.
fn add_survivors(error: &mut Option<String>) {
    let other = error.take().map(|text| text + " ").unwrap_or_default();
    *error = Some(other + &survivors_of("this command"));
}

fn clip(command: &str) -> String {
    let short = head_str(command, LISTED_COMMAND);
    if short.len() < command.len() { format!("{short}…") } else { command.into() }
}

struct JobState {
    status: Status,
    background: bool,
    exit_code: Option<i32>,
    error: Option<String>,
    finished: Option<DateTime<Local>>,
    stopped_children: bool,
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
    pub background: bool,
    pub elapsed: Duration,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
    pub output: String,
    /// Whether `output` is only the end of what the command printed.
    pub output_cut: bool,
    /// Whether the log misses some of the output.
    pub log_cut: bool,
    /// Whether children of the command were still running when it ended.
    pub stopped_children: bool,
    pub lines: usize,
    pub log_path: Option<PathBuf>,
}

impl Job {
    fn state(&self) -> MutexGuard<'_, JobState> {
        self.state.lock().unwrap()
    }

    pub fn view(&self) -> JobView {
        let state = self.state();
        let (output, output_cut) = state.log.tail(MAX_TAIL_BYTES);
        JobView {
            status: state.status,
            background: state.background,
            elapsed: (state.finished.unwrap_or_else(Local::now) - self.started).to_std().unwrap_or_default(),
            exit_code: state.exit_code,
            error: state.error.clone(),
            output,
            output_cut,
            log_cut: state.log.truncated(),
            stopped_children: state.stopped_children,
            lines: state.log.count_lines(),
            log_path: state.log.path(),
        }
    }

    /// What the user sees in lists.
    pub fn label(&self) -> String {
        clip(self.spec.label.as_deref().unwrap_or(&self.spec.command))
    }

    /// Bytes the command has printed so far.
    pub fn received(&self) -> usize {
        self.state().log.received
    }

    pub fn stop(&self) {
        let mut state = self.state();
        if state.status == Status::Running {
            state.status = Status::Stopped;
            self.cancel.cancel();
        }
    }

    pub fn info(&self) -> Value {
        let state = self.state();
        json!({
            "id": self.id, "status": state.status, "command": clip(&self.spec.command), "cwd": self.spec.cwd, "label": self.spec.label,
            "exit_code": state.exit_code, "error": state.error,
            "started_at": self.started.to_rfc3339(), "finished_at": state.finished.map(|time| time.to_rfc3339()),
            "log_path": state.log.path(), "log_truncated": state.log.truncated(),
        })
    }
}

enum CheckError {
    TimedOut(u64),
    Broken(String),
}

impl std::fmt::Display for CheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TimedOut(seconds) => f.write_str(&timed_out(*seconds)),
            Self::Broken(reason) => f.write_str(reason),
        }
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
    done: CancellationToken,
}

pub struct WatcherView {
    pub last_check: Option<DateTime<Local>>,
    pub exit_code: Option<i32>,
    pub error: Option<String>,
    pub output: String,
    pub log_path: Option<PathBuf>,
}

impl Watcher {
    fn state(&self) -> MutexGuard<'_, WatcherState> {
        self.state.lock().unwrap()
    }

    /// What the user sees in lists.
    pub fn label(&self) -> String {
        let text = self.spec.label.as_deref().or(self.command()).or(self.spec.instruction.as_deref());
        clip(text.unwrap_or_default())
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
            log_path: state.log.path(),
        }
    }

    pub fn info(&self) -> Value {
        let state = self.state();
        json!({
            "id": self.id, "mode": self.mode, "interval_seconds": self.interval.as_secs(), "command": self.command().map(clip), "cwd": self.spec.cwd,
            "label": self.spec.label, "instruction": self.spec.instruction,
            "last_check": state.last_check.map(|time| time.to_rfc3339()), "last_exit_code": state.exit_code, "last_error": state.error,
            "output": tail_str(&state.output, NOTICE_BYTES), "log_path": state.log.path(),
        })
    }
}

#[derive(Default)]
struct Tasks {
    directory: PathBuf,
    jobs: BTreeMap<u32, Arc<Job>>,
    watchers: BTreeMap<u32, Arc<Watcher>>,
    pending: Vec<Update>,
    survivors: BTreeSet<String>,
    next: u32,
}

impl Tasks {
    fn create_log(&mut self, prefix: &str) -> (u32, String, Log) {
        let _ = create_private_dir(&self.directory);
        loop {
            self.next += 1;
            let id = format!("{prefix}-{}", self.next);
            let path = self.directory.join(format!("{id}.log"));
            let file = match File::options().write(true).create_new(true).mode(0o600).open(&path) {
                // Logs from an earlier run of a resumed session keep their names.
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                file => file.ok(),
            };
            return (self.next, id, Log { path, file, written: 0, received: 0, line_breaks: 0, tail: Vec::new() });
        }
    }
}

/// Owns the shell commands, watchers and undelivered updates of one session.
pub struct Background {
    tasks: Mutex<Tasks>,
    changed: watch::Sender<()>,
    /// Shows a warning to the user.
    warn: Box<dyn Fn(String) + Send + Sync>,
}

impl Background {
    pub fn new(directory: PathBuf, warn: impl Fn(String) + Send + Sync + 'static) -> Arc<Self> {
        let tasks = Mutex::new(Tasks { directory, ..Tasks::default() });
        Arc::new(Self { tasks, changed: watch::Sender::new(()), warn: Box::new(warn) })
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
            let (number, id, log) = tasks.create_log("process");
            let state = JobState {
                status: Status::Running,
                background,
                exit_code: None,
                error: None,
                finished: None,
                stopped_children: false,
                log,
            };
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
        let result = exec::run(
            &job.spec.command,
            &job.spec.cwd,
            job.spec.timeout,
            &job.cancel,
            || job.state().background,
            |data| {
                job.state().log.append(data);
            },
        )
        .await;

        let has_survivors = result.as_ref().is_ok_and(|end| end.has_survivors);
        let update = {
            let mut state = job.state();
            let status = match result.map(|end| end.outcome) {
                Ok(Outcome::Exited { code, stopped_children }) => {
                    state.exit_code = Some(code);
                    state.stopped_children = stopped_children;
                    if code == 0 { Status::Completed } else { Status::Failed }
                }
                Ok(Outcome::TimedOut) => {
                    state.error = Some(timed_out(job.spec.timeout.unwrap_or_default().as_secs()));
                    Status::Failed
                }
                Ok(Outcome::Cancelled) => Status::Stopped,
                Err(error) => {
                    state.error = Some(format!("Cannot run the command: {error}"));
                    Status::Failed
                }
            };
            if has_survivors {
                add_survivors(&mut state.error);
            }
            if state.status == Status::Running {
                state.status = status;
            }
            state.finished = Some(Local::now());
            let (output, output_truncated) = state.log.tail(NOTICE_BYTES);
            (state.background && state.status != Status::Stopped).then(|| Update {
                id: job.id.clone(),
                kind: "process".into(),
                event: state.status.name().into(),
                mode: None,
                active: None,
                command: Some(clip(&job.spec.command)),
                cwd: job.spec.cwd.clone(),
                label: job.spec.label.clone(),
                instruction: job.spec.instruction.clone(),
                exit_code: state.exit_code,
                error: state.error.clone(),
                output,
                output_truncated,
                log_path: state.log.path(),
                by_user: job.spec.by_user,
            })
        };

        if has_survivors {
            self.report_survivors(&job.spec.command);
        }
        if let Some(update) = update {
            self.queue(update);
        }
        job.done.cancel();
        self.changed.send_replace(());
    }

    /// Tells the user that processes of a command go on, and keeps it for the model.
    fn report_survivors(&self, command: &str) {
        let text = survivors_of(&format!("\"{}\"", clip(&single_line(command))));
        self.tasks().survivors.insert(text.clone());
        (self.warn)(text);
    }

    /// One sentence for each command that could not be stopped.
    pub fn survivors(&self) -> Vec<String> {
        self.tasks().survivors.iter().cloned().collect()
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

    pub fn job(&self, id: &str) -> Result<Arc<Job>> {
        self.jobs().into_iter().find(|job| job.id == id).with_context(|| format!("Unknown background process: {id}"))
    }

    pub fn watcher(&self, id: &str) -> Option<Arc<Watcher>> {
        self.watchers().into_iter().find(|watcher| watcher.id == id)
    }

    /// Whether a process or a watcher with this ID is still running.
    pub fn is_active(&self, id: &str) -> bool {
        self.running_jobs().iter().any(|job| job.id == id) || self.watcher(id).is_some()
    }

    /// Running processes and the last finished ones.
    pub fn list_processes(&self) -> Value {
        let (running, finished): (Vec<_>, Vec<_>) = self.jobs().into_iter().partition(|job| job.state().status == Status::Running);
        let skipped = finished.len().saturating_sub(LISTED_FINISHED);
        finished.iter().skip(skipped).chain(&running).map(|job| job.info()).collect()
    }

    pub fn read_process(&self, id: &str) -> Result<Value> {
        let job = self.job(id)?;
        let mut info = job.info();
        let (output, cut) = job.state().log.tail(READ_BYTES);
        info["output_truncated"] = json!(cut);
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

    pub fn watch(self: &Arc<Self>, mode: WatchMode, interval: Duration, spec: CommandSpec) -> Value {
        let watcher = {
            let mut tasks = self.tasks();
            let (number, id, log) = tasks.create_log("watch");
            let state = WatcherState { last_check: None, exit_code: None, error: None, output: String::new(), log };
            let (cancel, done) = (CancellationToken::new(), CancellationToken::new());
            let watcher = Arc::new(Watcher { id, mode, interval, spec, state: Mutex::new(state), cancel, done });
            tasks.watchers.insert(number, watcher.clone());
            watcher
        };

        tokio::spawn(self.clone().run_watcher(watcher.clone()));
        self.changed.send_replace(());
        watcher.info()
    }

    async fn run_watcher(self: Arc<Self>, watcher: Arc<Watcher>) {
        let _done = watcher.done.clone().drop_guard();
        let deadline = tokio::time::Instant::now() + GIVE_UP_AFTER;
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
                state.log.append(format!("\n[{}] Reminder\n", now.to_rfc3339()).as_bytes());
                Some("reminder")
            } else {
                let checked = self.check(&watcher).await;
                if watcher.cancel.is_cancelled() {
                    return;
                }
                let gave_up = watcher.mode == WatchMode::UntilSuccess && tokio::time::Instant::now() >= deadline;
                match checked {
                    Ok(result) if watcher.mode == WatchMode::UntilSuccess && result.0 == 0 => Some("matched"),
                    _ if gave_up => Some("gave_up"),
                    // A slow server that is still starting is no reason to wake the agent.
                    Err(CheckError::TimedOut(_)) if watcher.mode == WatchMode::UntilSuccess => None,
                    Err(error) => {
                        let error = error.to_string();
                        let repeated = previous_error.as_ref() == Some(&error);
                        previous_error = Some(error);
                        (!repeated).then_some("check_failed")
                    }
                    Ok(_) if watcher.mode == WatchMode::UntilSuccess => None,
                    Ok(result) => {
                        // Failed checks leave `previous` alone, so recovering to the same output is not a change.
                        previous_error = None;
                        previous.replace(result.clone()).is_some_and(|old| old != result).then_some("changed")
                    }
                }
            };

            let ended = matches!(event, Some("matched" | "gave_up"));
            if ended {
                self.tasks().watchers.retain(|_, other| other.id != watcher.id);
            }
            if let Some(event) = event.filter(|_| !watcher.cancel.is_cancelled()) {
                self.queue(self.watcher_update(&watcher, event));
            }
            if ended || !self.pause(&watcher).await {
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

    async fn check(&self, watcher: &Watcher) -> Result<(i32, Vec<u8>), CheckError> {
        let limit = watcher.spec.timeout.unwrap_or(CHECK_TIMEOUT);
        let mut output = Vec::new();
        watcher.state().log.append(format!("\n[{}] Checking\n", Local::now().to_rfc3339()).as_bytes());
        let result = exec::run(
            &watcher.spec.command,
            &watcher.spec.cwd,
            Some(limit),
            &watcher.cancel,
            || false,
            |data| {
                watcher.state().log.append(data);
                if output.len() < MAX_LOG_BYTES {
                    output.extend_from_slice(data);
                }
            },
        )
        .await;

        let has_survivors = result.as_ref().is_ok_and(|end| end.has_survivors);
        let mut checked = match result.map(|end| end.outcome) {
            Ok(Outcome::Exited { code: code @ (126 | 127), .. }) => {
                Err(CheckError::Broken(format!("The check could not run (exit {code}).")))
            }
            Ok(Outcome::Exited { code, .. }) => Ok(code),
            Ok(Outcome::TimedOut) => Err(CheckError::TimedOut(limit.as_secs())),
            Ok(Outcome::Cancelled) => Err(CheckError::Broken("Stopped.".into())),
            Err(error) => Err(CheckError::Broken(format!("The check could not run: {error}"))),
        };
        let mut error = checked.as_ref().err().map(ToString::to_string);
        if has_survivors {
            add_survivors(&mut error);
            // Each check leaves more processes behind, so the agent has to know, also when it only took too long.
            checked = checked.map_err(|_| CheckError::Broken(error.clone().unwrap_or_default()));
            if watcher.state().error != error {
                self.report_survivors(&watcher.spec.command);
            }
        }

        let mut state = watcher.state();
        state.last_check = Some(Local::now());
        state.exit_code = checked.as_ref().ok().copied();
        state.error = error;
        state.output = tail_str(&clean(&String::from_utf8_lossy(&output)), READ_BYTES).to_string();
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
            command: watcher.command().map(clip),
            cwd: watcher.spec.cwd.clone(),
            label: watcher.spec.label.clone(),
            instruction: watcher.spec.instruction.clone(),
            exit_code: state.exit_code,
            error: state.error.clone(),
            output: tail_str(&state.output, NOTICE_BYTES).to_string(),
            output_truncated: state.output.len() > NOTICE_BYTES,
            log_path: state.log.path(),
            by_user: false,
        }
    }

    /// Also cancels an update that was not delivered yet. A watcher that already ended counts as deleted.
    pub fn delete_watcher(&self, id: &str) -> Result<()> {
        let mut tasks = self.tasks();
        let pending = tasks.pending.len();
        tasks.pending.retain(|update| update.id != id);
        let watcher = tasks.watchers.values().find(|watcher| watcher.id == id).cloned();
        if watcher.is_none() && tasks.pending.len() == pending {
            bail!("Unknown watcher: {id}");
        }
        if let Some(watcher) = watcher {
            watcher.cancel.cancel();
            tasks.watchers.retain(|_, watcher| watcher.id != id);
        }
        drop(tasks);
        self.changed.send_replace(());
        Ok(())
    }

    /// Keeps the latest update of each task. A failed check does not replace a change that was not delivered yet.
    fn queue(&self, update: Update) {
        let mut tasks = self.tasks();
        tasks.pending.retain(|other| other.id != update.id || other.is_failed_check() != update.is_failed_check());
        tasks.pending.push(update);
        drop(tasks);
        self.changed.send_replace(());
    }

    /// Whether there is an update that the agent should react to.
    pub fn has_updates(&self) -> bool {
        self.tasks().pending.iter().any(|update| !update.by_user)
    }

    /// Updates of commands that the user started.
    pub fn take_user_updates(&self) -> Vec<Update> {
        self.tasks().pending.extract_if(.., |update| update.by_user).collect()
    }

    /// The oldest updates that the agent should react to.
    pub fn take_updates(&self) -> Vec<Update> {
        let mut tasks = self.tasks();
        let mut updates: Vec<Update> = tasks.pending.extract_if(.., |update| !update.by_user).take(MAX_NOTICES).collect();
        for update in updates.iter_mut().filter(|update| update.active.is_some()) {
            update.active = Some(tasks.watchers.values().any(|watcher| watcher.id == update.id));
        }
        updates
    }

    /// Tells everything to stop. Returns what fires when the processes of each task are gone.
    pub fn stop(&self) -> Vec<CancellationToken> {
        let tasks = self.tasks();
        tasks.jobs.values().for_each(|job| job.stop());
        tasks.watchers.values().for_each(|watcher| watcher.cancel.cancel());
        let jobs = tasks.jobs.values().map(|job| &job.done);
        jobs.chain(tasks.watchers.values().map(|watcher| &watcher.done)).cloned().collect()
    }

    /// Stops everything and waits until the processes are gone. Updates that were not delivered yet stay.
    pub async fn shutdown(&self) {
        for done in self.stop() {
            done.cancelled().await;
        }
        self.tasks().watchers.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::new_id;

    fn spec(command: &str) -> CommandSpec {
        CommandSpec { command: command.into(), cwd: "/".into(), label: None, instruction: None, timeout: None, by_user: true }
    }

    #[tokio::test]
    async fn the_end_of_a_command_of_the_user_is_no_work_for_the_agent() {
        let folder = std::env::temp_dir().join(format!("sai-background-{}", new_id()));
        let background = Background::new(folder.clone(), drop);
        background.start(spec("true"), true).unwrap().done.cancelled().await;

        assert!(!background.has_updates() && background.take_updates().is_empty());
        assert_eq!(background.take_user_updates().len(), 1);
        fs::remove_dir_all(folder).unwrap();
    }

    #[tokio::test]
    async fn a_log_that_could_not_be_written_is_not_named() {
        let background = Background::new("/dev/null/logs".into(), drop);
        let job = background.start(spec("echo a"), true).unwrap();
        job.done.cancelled().await;

        assert_eq!((job.view().output.as_str(), job.view().log_path), ("a\n", None));
        assert!(!serde_json::to_string(&background.take_user_updates()).unwrap().contains("log"));
    }

    #[tokio::test]
    async fn a_shutdown_waits_for_the_check_of_a_watcher() {
        let background = Background::new("/dev/null/logs".into(), drop);
        let command = "trap 'sleep 0.1; exit' TERM; echo ready; sleep 300 & wait";
        background.watch(WatchMode::OnChange, Duration::from_secs(60), spec(command));
        let watcher = background.watchers().remove(0);
        while !watcher.state().log.tail.ends_with(b"ready\n") {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        background.shutdown().await;
        assert_eq!(watcher.view().error.as_deref(), Some("Stopped."));
    }
}
