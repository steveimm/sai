use std::sync::Arc;
use std::time::Instant;

use futures_util::StreamExt;
use futures_util::future::join_all;
use futures_util::stream::FuturesOrdered;
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::agent::permissions::{self, Check, Decision};
use crate::agent::{Agent, Event, Outcome, Role};
use crate::llm::message::{Assistant, Message, Part, Stop, ToolCall, ToolResult, ToolStatus};
use crate::session::Entry;
use crate::text::{clip, millis};
use crate::tools;

/// Equal calls in a row after which the run ends. The model was reminded three times by then.
const MAX_EQUAL_CALLS: u32 = 12;
/// Responses in a row whose calls were cut by the output limit, after which the run ends.
const MAX_CUT_RESPONSES: u32 = 3;
const NOT_RUN: &str = "Not run: the work was interrupted.";
const ONLY_READS: &str = "Not run: the side chat can only use read, grep, find, web_search, web_fetch and loaded MCP tools that only read.";
const AFTER_BLOCKED: &str = "Not run: an earlier call of this response was rejected. Send this one again if it still makes sense.";

/// What happens to one tool call.
enum Plan {
    /// Run it with these arguments. The text says how it was approved.
    Run(Map<String, Value>, Option<String>),
    /// Give the model this text instead.
    Refuse(ToolStatus, String, Option<String>),
}

impl Agent {
    /// Decides about all calls of a response, then runs them. Neighbours run together when `can_overlap` allows it.
    /// Returns an outcome when the run ends with them. When the user rejects a call, none of them runs.
    pub async fn execute(self: &Arc<Self>, message: &Assistant, cancel: &CancellationToken) -> Option<Outcome> {
        let calls = &message.tool_calls;
        // The same for every call of the response, because only `tool_search` loads tools and that runs later.
        let mut tools = tools::definitions(self);
        tools.retain(|tool| tools::is_allowed(self, tools::name_of(tool)));
        let mut plans: Vec<Plan> = calls.iter().map(|call| self.plan(call, &tools, message.stop)).collect();
        let rejected = self.review(calls, &mut plans, cancel).await;

        let together = |a: &ToolCall, b: &ToolCall| tools::can_overlap(self, &a.name) && tools::can_overlap(self, &b.name);
        let mut plans = plans.into_iter();
        for group in calls.chunk_by(together) {
            let mut running: FuturesOrdered<_> =
                group.iter().zip(plans.by_ref()).map(|(call, plan)| self.call(call, plan, cancel)).collect();
            while let Some(result) = running.next().await {
                self.push(Entry::Message { message: Message::Tool(result) });
            }
        }

        let stuck = self.repeats.lock().unwrap().stuck(message.stop);
        match stuck {
            _ if rejected => Some(Outcome::Rejected),
            Some(reason) if !cancel.is_cancelled() => Some(self.fail(reason)),
            _ => None,
        }
    }

    fn plan(&self, call: &ToolCall, tools: &[Value], stop: Stop) -> Plan {
        let refuse = |text: String| Plan::Refuse(ToolStatus::Failed, text, None);
        if let Some(refusal) = &call.refusal {
            return refuse(refusal.clone());
        }
        let tool = tools.iter().find(|tool| tools::name_of(tool) == call.name);
        if tool.is_none() && matches!(self.role, Role::Side(_)) {
            return refuse(ONLY_READS.into());
        }
        if stop == Stop::Length {
            return refuse(
                "Not run: the response hit the output limit, so the arguments may be incomplete. Send the call again in smaller parts."
                    .into(),
            );
        }
        let Some(tool) = tool else {
            if self.shared.mcp.is_on_demand(&call.name) {
                return refuse(format!("Not run: {} is not loaded. Load it with tool_search first, then call it.", call.name));
            }
            let names: Vec<&str> = tools.iter().map(tools::name_of).collect();
            return refuse(format!("There is no tool named {}. The tools are: {}.", call.name, names.join(", ")));
        };
        match call.parsed() {
            Ok(mut arguments) => {
                tools::fit_fields(&mut arguments, &tool["function"]["parameters"]);
                Plan::Run(arguments, None)
            }
            Err(error) => refuse(format!("The arguments are not valid JSON: {error}. Received: {}", clip(&call.arguments, 500))),
        }
    }

    /// Gets a decision for every call. Classifier requests run together, questions to the user come one at a time.
    async fn review(self: &Arc<Self>, calls: &[ToolCall], plans: &mut [Plan], cancel: &CancellationToken) -> bool {
        let checks = calls.iter().zip(plans.iter()).map(|(call, plan)| async move {
            match plan {
                Plan::Run(arguments, _) => Some(permissions::check(self, call, arguments, cancel).await),
                Plan::Refuse(..) => None,
            }
        });
        let checks = join_all(checks).await;

        let mut rejected = false;
        let mut is_blocked = false;
        for ((call, plan), check) in calls.iter().zip(plans.iter_mut()).zip(checks) {
            let (Plan::Run(arguments, _), Some(check)) = (&*plan, check) else { continue };
            if rejected {
                continue;
            }
            // Without a user, the others are refused with a reason of their own.
            let is_question = self.shared.interactive && matches!(check, Check::Ask(..) | Check::Flagged(_));
            if is_blocked && (is_question || matches!(check, Check::Judged)) {
                let note = "not run, an earlier call was rejected";
                *plan = Plan::Refuse(ToolStatus::NotRun, AFTER_BLOCKED.into(), Some(note.into()));
                continue;
            }
            let decision = permissions::decide(self, call, arguments, check, cancel).await;
            if let Decision::Approved(Some(note)) | Decision::Rejected { note, .. } | Decision::Blocked { note, .. } = &decision {
                self.emit(Event::ToolNote { id: call.id.clone(), note: note.clone() });
            }
            *plan = match decision {
                Decision::Approved(note) => Plan::Run(arguments.clone(), note),
                Decision::Rejected { note, message } => {
                    rejected = true;
                    Plan::Refuse(ToolStatus::Rejected, message, Some(note))
                }
                Decision::Blocked { status, note, message } => {
                    is_blocked = true;
                    Plan::Refuse(status, message, Some(note))
                }
                Decision::Cancelled => Plan::Refuse(ToolStatus::NotRun, NOT_RUN.into(), None),
            };
        }
        if rejected {
            for plan in plans.iter_mut().filter(|plan| matches!(plan, Plan::Run(..))) {
                *plan = Plan::Refuse(ToolStatus::NotRun, "Not run: the user rejected another call of this response.".into(), None);
            }
        }
        rejected
    }

    async fn call(self: &Arc<Self>, call: &ToolCall, plan: Plan, cancel: &CancellationToken) -> ToolResult {
        let result = |status, content, note| ToolResult { note, ..ToolResult::new(&call.id, &call.name, status, content) };
        let reminder = self.repeats.lock().unwrap().count(call).map(Part::text);
        let (arguments, note) = match plan {
            Plan::Refuse(status, text, note) => return result(status, [Part::text(text)].into_iter().chain(reminder).collect(), note),
            Plan::Run(..) if cancel.is_cancelled() => return result(ToolStatus::NotRun, vec![Part::text(NOT_RUN)], None),
            Plan::Run(arguments, note) => (arguments, note),
        };

        self.emit(Event::ToolStarted { id: call.id.clone() });
        let started = Instant::now();
        let context = self.tool_context(&call.id, cancel.clone());
        let mut output = match tools::run(&call.name, Value::Object(arguments), &context).await {
            Ok(output) => output,
            Err(error) => tools::Output::error(format!("{error:#}")),
        };
        output.content.extend(reminder);
        // An interrupted call has not failed.
        let is_stopped = output.status == ToolStatus::Failed && cancel.is_cancelled();
        let status = if is_stopped { ToolStatus::Stopped } else { output.status };
        let result = ToolResult { diff: output.diff, duration_ms: millis(started.elapsed()), ..result(status, output.content, note) };
        // The session gets the results in the order of the calls, but the user sees each one at once.
        self.emit(Event::ToolFinished(result.clone()));
        result
    }
}

/// Counts what a run repeats without getting further. Open-weight models sometimes do this without end.
#[derive(Default)]
pub struct Repeats {
    last: Option<(String, String)>,
    /// Equal calls in a row.
    count: u32,
    /// Responses in a row whose calls were cut.
    cut: u32,
}

impl Repeats {
    fn count(&mut self, call: &ToolCall) -> Option<String> {
        let key = (call.name.clone(), call.arguments.clone());
        if self.last.as_ref() == Some(&key) {
            self.count += 1;
        } else {
            self.last = Some(key);
            self.count = 1;
        }
        matches!(self.count, 3 | 5 | 8).then(|| {
            format!(
                "[This is call {} in a row with the same arguments. Repeating it will not help. \
                 Read the last result, then try something else or finish.]",
                self.count
            )
        })
    }

    /// Why the run should end after the calls of a response that stopped like this.
    fn stuck(&mut self, stop: Stop) -> Option<String> {
        self.cut = if stop == Stop::Length { self.cut + 1 } else { 0 };
        if self.count >= MAX_EQUAL_CALLS {
            return Some(format!("The run was ended, because the model made the same call {} times in a row.", self.count));
        }
        (self.cut >= MAX_CUT_RESPONSES)
            .then(|| format!("The run was ended, because the output limit cut the tool calls of {} responses in a row.", self.cut))
    }
}
