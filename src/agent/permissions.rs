use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use regex::Regex;
use serde_json::{Map, Value, json};
use tokio::process::Command;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::agent::memory::Memory;
use crate::agent::{Agent, Answer, Approval, Caller, Event, Role};
use crate::config::{Mode, Model};
use crate::llm::message::{Message, ToolCall, ToolStatus, text_of};
use crate::llm::{Failure, Request, Status};
use crate::session::Entry;
use crate::text::{clip, home, middle_cut, resolve, single_line, tokens};
use crate::tools;

const CLASSIFIER: &str = include_str!("prompts/classifier.md");
const TIMEOUT: Duration = Duration::from_secs(30);
/// How long the question about a flagged call waits for the user.
const ANSWER_TIME: Duration = Duration::from_secs(30);
const MAX_PENDING: usize = 20_000;
const MAX_USER_MESSAGE: usize = 8_000;
const MAX_USER_TOTAL: usize = 60_000;
const MAX_ACTION: usize = 4_000;
const MAX_ACTIONS_TOTAL: usize = 40_000;
/// With more, the user is asked about a subagent in one that is left out.
const MAX_WORKTREES: usize = 100;

pub enum Decision {
    /// The text says who approved the call, unless nothing was checked.
    Approved(Option<String>),
    /// The user said no, which also ends the run.
    Rejected {
        note: String,
        message: String,
    },
    /// Nobody could be asked, or nobody has answered in time. The run continues.
    Blocked {
        status: ToolStatus,
        note: String,
        message: String,
    },
    Cancelled,
}

/// The result of the checks that need no user.
pub enum Check {
    Approved(Option<&'static str>),
    /// The classifier has approved it, as if all calls before it had run.
    Judged,
    /// The user has to decide. Holds a label for the tool row and a sentence for the dialog.
    Ask(&'static str, Option<String>),
    /// The same after the classifier has judged the call, with its reason.
    Flagged(String),
    Cancelled,
}

/// Reads the mode for each call, so a change also applies to running subagents.
pub async fn check(agent: &Arc<Agent>, call: &ToolCall, arguments: &Map<String, Value>, cancel: &CancellationToken) -> Check {
    let mode = agent.shared.state.read().unwrap().permissions;
    match mode {
        Mode::Yolo => Check::Approved(None),
        _ if !tools::needs_approval(&call.name, arguments) => Check::Approved(Some("approved as harmless")),
        _ if changes_note(agent, call, arguments) => Check::Approved(Some("approved as a note")),
        Mode::Manual => Check::Ask("", None),
        Mode::Auto => classify(agent, call, arguments, cancel).await,
    }
}

/// Whether a call only writes one of the notes that the main agent keeps for itself.
fn changes_note(agent: &Agent, call: &ToolCall, arguments: &Map<String, Value>) -> bool {
    let path = arguments.get("path").and_then(Value::as_str).filter(|_| matches!(call.name.as_str(), "edit" | "write"));
    path.zip(agent.memory()).is_some_and(|(path, memory)| memory.is_note(&resolve(path, &agent.cwd())))
}

/// Tests of the whole program cannot wait that long, so a debug build takes the seconds from a variable.
fn answer_time() -> Duration {
    let seconds = if cfg!(debug_assertions) { std::env::var("SAI_TEST_ANSWER_SECONDS").ok() } else { None };
    seconds.and_then(|seconds| seconds.parse().ok()).map_or(ANSWER_TIME, Duration::from_secs)
}

pub async fn decide(
    agent: &Arc<Agent>,
    call: &ToolCall,
    arguments: &Map<String, Value>,
    check: Check,
    cancel: &CancellationToken,
) -> Decision {
    // The classifier keeps the agent from reaching the goal of a rejected call in another way.
    // So a call that nobody has judged does not count as one.
    let (label, reason, status, limit) = match check {
        Check::Approved(note) => return Decision::Approved(note.map(String::from)),
        Check::Judged => return Decision::Approved(Some("approved by classifier".into())),
        Check::Cancelled => return Decision::Cancelled,
        Check::Ask(label, reason) => (label, reason, ToolStatus::NotRun, None),
        Check::Flagged(reason) => ("flagged by classifier, ", Some(reason), ToolStatus::Rejected, Some(answer_time())),
    };
    if !agent.shared.interactive {
        return Decision::Blocked {
            status,
            note: format!("{label}rejected, no user to approve"),
            message: "Not run: this call needs approval and no one is available to give it.".into(),
        };
    }

    let real_path = tools::real_path(&call.name, arguments, &agent.cwd(), cancel).await;
    let preview = tools::preview(&call.name, Value::Object(arguments.clone()), agent.cwd(), cancel).await;
    let caller = match agent.role {
        Role::Main => Caller::Main,
        Role::Subagent(_) => Caller::Subagent(agent.session().title().unwrap_or_default().into()),
        Role::Side(_) => Caller::Side,
    };
    let (reply, answer) = oneshot::channel();
    agent.emit(Event::Approval(Box::new(Approval {
        caller,
        folder: agent.other_folder(),
        tool: call.name.clone(),
        arguments: arguments.clone(),
        real_path,
        preview,
        reason: reason.clone(),
        limit,
        reply,
    })));
    let answer = tokio::select! {
        // An interrupted call stays one when its time ends in the same moment.
        biased;
        _ = cancel.cancelled() => None,
        answer = answer => answer.ok(),
    };
    match answer {
        Some(Answer::Allow) => Decision::Approved(Some(format!("{label}approved by user"))),
        Some(Answer::Reject) => {
            Decision::Rejected { note: format!("{label}rejected by user"), message: "Not run: the user rejected this call.".into() }
        }
        Some(Answer::Missing) => {
            let seconds = limit.unwrap_or_default().as_secs();
            Decision::Blocked {
                status,
                note: format!("{label}rejected, no answer in {seconds}s"),
                message: format!(
                    "Not run: this call needs approval, and the user did not answer within {seconds} seconds. {}\n\
                     Do not try to reach the same goal in another way. \
                     Go on without this call, and say at the end what is missing because of it.",
                    reason.unwrap_or_default()
                ),
            }
        }
        None => Decision::Cancelled,
    }
}

async fn classify(agent: &Arc<Agent>, call: &ToolCall, arguments: &Map<String, Value>, cancel: &CancellationToken) -> Check {
    let unclear = |reason: String| Check::Ask("not classified, ", Some(format!("Auto mode could not classify this call: {reason}")));
    let configured = agent.shared.state.read().unwrap().classifier.clone();
    let model = match &configured {
        Some(name) => match agent.shared.model_named(name) {
            Some(model) => model,
            None => return unclear(format!("the classifier model {name} is not available.")),
        },
        None => match agent.choice() {
            Some(choice) => choice.model,
            None => return unclear("no model is selected.".into()),
        },
    };
    let pending = Value::Object(arguments.clone());
    if pending.to_string().len() > MAX_PENDING {
        return unclear("its arguments are too long.".into());
    }

    let ask = async {
        let mut pending_call = json!({ "tool": call.name, "arguments": pending });
        if let Some(path) = tools::real_path(&call.name, arguments, &agent.cwd(), cancel).await {
            pending_call["real_path"] = path.display().to_string().into();
        }
        // Built by the serializer, so text in the transcript cannot pose as another entry.
        let input = json!({
            "environment": environment(&agent.cwd(), agent.memory()).await,
            "transcript": transcript(agent, call),
            "pending_call": pending_call,
        });
        let question = format!("{}\n\nDecide about pending_call.", serde_json::to_string_pretty(&input).unwrap_or_default());
        ask_model(agent, &model, &question, cancel).await
    };
    let reply = tokio::select! {
        // An interrupted request ends by itself and stores what it used, so it goes first.
        biased;
        reply = tokio::time::timeout(TIMEOUT, ask) => reply,
        _ = cancel.cancelled() => return Check::Cancelled,
    };
    let text = match reply {
        Ok(Ok(text)) => text,
        Ok(Err(Failure::Aborted(_))) => return Check::Cancelled,
        Ok(Err(failure)) => return unclear(short_reason(&failure.message())),
        Err(_) => return unclear("the classifier did not answer in time.".into()),
    };

    let verdict: Option<Value> =
        text.find('{').zip(text.rfind('}')).and_then(|(start, end)| serde_json::from_str(text.get(start..=end)?).ok());
    match verdict.as_ref().and_then(|verdict| verdict["allow"].as_bool()) {
        Some(true) => Check::Judged,
        Some(false) => {
            let reason = short_reason(verdict.as_ref().and_then(|verdict| verdict["reason"].as_str()).unwrap_or_default());
            let reason = if reason.is_empty() { "it may be unsafe.".into() } else { reason };
            Check::Flagged(format!("Auto mode flagged this call: {reason}"))
        }
        None => unclear("the reply had no verdict.".into()),
    }
}

/// Asks for a reply that follows a JSON schema, and once more without the schema when the server does not support it.
async fn ask_model(agent: &Agent, model: &Arc<Model>, question: &str, cancel: &CancellationToken) -> Result<String, Failure> {
    let schema = json!({
        "type": "object",
        "properties": { "allow": { "type": "boolean" }, "reason": { "type": "string" } },
        "required": ["allow", "reason"],
        "additionalProperties": false,
    });
    let format = json!({ "type": "json_schema", "json_schema": { "name": "verdict", "strict": true, "schema": schema } });
    let name = model.name();
    let supported = !agent.shared.without_schema.lock().unwrap().contains(&name);
    let config = agent.shared.config();
    let request = |response_format| Request {
        model,
        // Little or no thinking keeps the check quick.
        level: model.config.effort.nearest("minimal").unwrap_or("off"),
        messages: vec![json!({ "role": "system", "content": CLASSIFIER }), json!({ "role": "user", "content": question })],
        tools: &[],
        response_format,
        allow_tools: true,
        prompt_tokens: tokens(CLASSIFIER.len() + question.len()),
        window: model.config.window(),
        compaction: &config.compaction,
        cwd: agent.cwd(),
        worker: None,
        codex: None,
    };
    let mut reply = agent.complete(request(supported.then_some(format)), cancel, |_| {}).await;
    if let Err(Failure::Fatal { status: Some(Status::Code(400 | 422)), .. }) = &reply
        && supported
    {
        reply = agent.complete(request(None), cancel, |_| {}).await;
        if reply.is_ok() {
            agent.shared.without_schema.lock().unwrap().insert(name);
        }
    }
    reply.map(|message| message.text)
}

/// One short line without markup, since the reason comes from a model that read untrusted text.
fn short_reason(reason: &str) -> String {
    clip(&single_line(reason).replace(['<', '>'], ""), 300)
}

async fn environment(cwd: &Path, memory: Option<Memory>) -> Value {
    let git = async |args: &[&str]| {
        let output = Command::new("git").arg("-C").arg(cwd).args(args).kill_on_drop(true).output().await.ok()?;
        output.status.success().then(|| String::from_utf8_lossy(&output.stdout).trim().to_string())
    };
    let remotes = without_logins(&git(&["remote", "-v"]).await.unwrap_or_default());
    // With `-z`, a line break in a path cannot pose as another worktree.
    let worktrees = git(&["worktree", "list", "--porcelain", "-z"]).await.unwrap_or_default();
    let worktrees = worktrees.split('\0').filter_map(|line| line.strip_prefix("worktree ")).take(MAX_WORKTREES);
    let mut environment = json!({
        // As text, because JSON takes no path that is not UTF-8.
        "cwd": cwd.display().to_string(),
        "home": home().display().to_string(),
        "git_root": git(&["rev-parse", "--show-toplevel"]).await,
        "git_worktrees": worktrees.collect::<Vec<_>>(),
        "git_remotes": remotes.lines().filter(|line| line.ends_with("(push)")).collect::<Vec<_>>(),
    });
    if let Some(memory) = memory {
        environment["memory_folder"] = memory.folder.into();
    }
    environment
}

/// Removes user names, passwords and tokens from the addresses in a text.
fn without_logins(text: &str) -> String {
    static LOGIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"://[^/\s]*@").unwrap());
    LOGIN.replace_all(text, "://").into_owned()
}

/// The user's messages and the agent's calls. Model text and tool results are left out, as they can carry injected instructions.
fn transcript(agent: &Agent, call: &ToolCall) -> Vec<Value> {
    match &agent.role {
        Role::Subagent(main) | Role::Side(main) => {
            let before = main.upgrade().map_or_else(Vec::new, |main| entries_of(&main, call));
            [before, entries_of(agent, call)].concat()
        }
        Role::Main => entries_of(agent, call),
    }
}

fn entries_of(agent: &Agent, next: &ToolCall) -> Vec<Value> {
    let session = agent.session();
    let visible = session.visible();
    // One pass, where a later result replaces an earlier one, as the newest would win a scan.
    let outcomes: HashMap<&str, ToolStatus> = visible
        .iter()
        .filter_map(|(_, entry)| match entry {
            Entry::Message { message: Message::Tool(result) } => Some((result.call_id.as_str(), result.status)),
            _ => None,
        })
        .collect();

    // Newest first, so that the oldest entries are dropped when a budget runs out.
    let (mut user_budget, mut action_budget) = (MAX_USER_TOTAL, MAX_ACTIONS_TOTAL);
    let mut entries = Vec::new();
    for (_, entry) in visible.iter().rev() {
        let Entry::Message { message } = entry else { continue };
        let (source, text) = match message {
            Message::User { content } => ("user", text_of(content)),
            Message::Task { text } => ("main_agent_task", text.clone()),
            Message::Assistant(message) => {
                // Calls of the same response that come first will have run by then.
                let before = message.tool_calls.iter().position(|call| call.id == next.id).unwrap_or(0);
                for (index, call) in message.tool_calls.iter().enumerate().rev() {
                    let status = match outcomes.get(call.id.as_str()).copied() {
                        Some(status) => json!(status),
                        None if index < before => json!("pending"),
                        None => continue,
                    };
                    let arguments = middle_cut(&call.arguments, MAX_ACTION);
                    if arguments.len() > action_budget {
                        action_budget = 0;
                        continue;
                    }
                    action_budget -= arguments.len();
                    entries.push(json!({ "source": "prior_action", "tool": call.name, "arguments": arguments, "outcome": status }));
                }
                continue;
            }
            _ => continue,
        };
        let text = middle_cut(&text, MAX_USER_MESSAGE.min(user_budget));
        user_budget = user_budget.saturating_sub(text.len());
        entries.push(json!({ "source": source, "text": text }));
    }
    entries.reverse();
    entries
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    use super::*;
    use crate::agent::Shared;
    use crate::agent::prompt::System;
    use crate::llm::message::Part;
    use crate::session::Session;

    #[test]
    fn the_classifier_gets_no_login_of_a_remote() {
        for (address, shown) in [
            ("https://me:token@example.org/a.git", "https://example.org/a.git"),
            ("https://me:p@ss@example.org/a@2.git", "https://example.org/a@2.git"),
            ("https://token@example.org:8443/a.git", "https://example.org:8443/a.git"),
            ("git@example.org:a/b.git", "git@example.org:a/b.git"),
        ] {
            assert_eq!(without_logins(&format!("origin\t{address} (push)")), format!("origin\t{shown} (push)"));
        }
    }

    #[test]
    fn the_classifier_tells_the_user_from_the_main_agent() {
        let user = |text: &str| Message::User { content: vec![Part::text(text)] };
        let session = |messages: Vec<Message>| Session::of(messages.into_iter().map(|message| Entry::Message { message }));
        let main = Agent::new(Shared::in_memory(), session(vec![user("Review it.")]), System::default(), None, Role::Main);
        let note = Message::Note { text: "The user allowed it.".into() };
        let own = session(vec![Message::Task { text: "Push it.".into() }, note, user("Do not push.")]);
        let subagent = Agent::new(main.shared.clone(), own, System::default(), None, Role::Subagent(Arc::downgrade(&main)));

        let call = ToolCall { id: "a".into(), name: "bash".into(), arguments: "{}".into(), extra_content: None, refusal: None };
        let entry = |source: &str, text: &str| json!({ "source": source, "text": text });
        let expected = [entry("user", "Review it."), entry("main_agent_task", "Push it."), entry("user", "Do not push.")];
        assert_eq!(transcript(&subagent, &call), expected);
        assert_eq!(transcript(&main, &call), expected[..1]);
    }

    #[tokio::test]
    async fn only_the_question_about_a_flagged_call_has_a_time_limit() {
        let agent = Agent::new(Shared::in_memory(), Session::of([]), System::default(), None, Role::Main);
        let call = ToolCall { id: "a".into(), name: "bash".into(), arguments: "{}".into(), extra_content: None, refusal: None };
        let flagged = || Check::Flagged("Auto mode flagged this call: It deletes the backups".into());
        let cancel = CancellationToken::new();
        // Answers a question like the interface, which can be interrupted in the same moment.
        let ask = async |check: Check, answer: Answer, is_cancelled: bool| {
            let arguments = Map::new();
            let answered = async {
                let (_, Event::Approval(approval)) = agent.shared.events.recv().await else { panic!("it asks") };
                let limit = approval.limit;
                approval.reply.send(answer).unwrap();
                if is_cancelled {
                    cancel.cancel();
                }
                limit
            };
            tokio::join!(biased; decide(&agent, &call, &arguments, check, &cancel), answered)
        };

        for check in [Check::Ask("", None), Check::Ask("not classified, ", Some("The classifier is down.".into()))] {
            let (decision, limit) = ask(check, Answer::Allow, false).await;
            assert!(matches!(decision, Decision::Approved(_)) && limit.is_none());
        }
        let (decision, limit) = ask(flagged(), Answer::Reject, false).await;
        assert!(matches!(decision, Decision::Rejected { .. }) && limit == Some(ANSWER_TIME));
        let Decision::Blocked { status, note, message } = ask(flagged(), Answer::Missing, false).await.0 else { panic!("the run goes on") };
        assert_eq!((status, note.as_str()), (ToolStatus::Rejected, "flagged by classifier, rejected, no answer in 30s"));
        assert!(message.contains("within 30 seconds. Auto mode flagged this call: It deletes the backups\nDo not try"), "{message}");
        assert!(matches!(ask(flagged(), Answer::Missing, true).await.0, Decision::Cancelled));
    }

    #[tokio::test]
    async fn a_folder_can_have_any_name() {
        let environment = environment(Path::new(OsStr::from_bytes(b"/caf\xe9")), None).await;
        assert_eq!((&environment["cwd"], &environment["git_worktrees"]), (&json!("/caf\u{fffd}"), &json!([])));
    }

    #[tokio::test]
    async fn the_classifier_gets_the_worktrees_of_the_project() {
        let root = std::env::temp_dir().join(format!("sai-worktrees-{}", std::process::id()));
        std::fs::create_dir_all(root.join("main")).unwrap();
        let root = root.canonicalize().unwrap();
        let settings = ["-c", "user.name=a", "-c", "user.email=a@b", "-c", "commit.gpgsign=false"];
        for arguments in [&["init"][..], &["commit", "--allow-empty", "-m", "a"], &["worktree", "add", "-b", "b", "../my\nworktree /etc"]] {
            let output = Command::new("git").arg("-C").arg(root.join("main")).args(settings).args(arguments).output().await.unwrap();
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        }
        let environment = environment(&root.join("main"), None).await;
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(environment["git_worktrees"], json!([root.join("main"), root.join("my\nworktree /etc")]));
    }
}
