use std::collections::BTreeSet;

use anyhow::{Context as _, Result};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{Context, INTERRUPTED, Output, parse, tool};
use crate::mcp::{Mcp, ServerInfo, Status, Tool};
use crate::session::Entry;
use crate::text::head_str;

const MAX_MATCHES: usize = 8;
const MAX_DESCRIPTION: usize = 200;
/// How much more a word counts in the name of a tool than elsewhere.
const NAME_WEIGHT: usize = 3;
/// From this length on, the start of a word stands for all of it, such as "repo" for "repository".
const MIN_START: usize = 4;
/// Words of a query that say nothing about a tool.
const FILLERS: [&str; 16] = ["a", "an", "and", "by", "for", "from", "in", "of", "on", "or", "that", "the", "to", "tool", "tools", "with"];

/// Names no server, because the text must stay the same when they change.
pub fn definition() -> Value {
    tool(
        "tool_search",
        "Find and load tools of MCP servers. They are not declared until you load them, so search before you say that you cannot do something. \
         Loads the tools that fit best, which you can call from your next response on. They stay loaded.",
        json!({
            "query": {
                "type": "string",
                "description": "What the tools should do, in a few words such as \"create github issue\", or the name of a tool.",
            },
        }),
        &["query"],
    )
}

#[derive(Deserialize)]
struct Args {
    query: String,
}

pub async fn run(args: Value, context: &Context) -> Result<Output> {
    let Args { query } = parse("tool_search", args)?;
    let agent = &context.agent;
    let (servers, found) = context.cancel.run_until_cancelled(find(&query, &agent.shared.mcp)).await.context(INTERRUPTED)?;

    let before = agent.session().loaded_tools(0);
    let (known, mut new): (Vec<Match>, Vec<Match>) = found.into_iter().partition(|found| before.contains(&found.name));
    let left_out = new.len().saturating_sub(MAX_MATCHES);
    new.truncate(MAX_MATCHES);
    if !new.is_empty() {
        agent.push(Entry::Loaded { tools: new.iter().map(|found| found.name.clone()).collect() });
    }
    Ok(Output::text(answer(&new, left_out, &known, &servers)))
}

/// A server that is slow or hangs holds up a search only when no other one has a tool that fits.
async fn find(query: &str, mcp: &Mcp) -> (Vec<ServerInfo>, Vec<Match>) {
    mcp.started().await;
    let servers = mcp.searchable();
    let found = search(query, &servers);
    if !found.is_empty() {
        return (servers, found);
    }
    mcp.settled().await;
    let servers = mcp.searchable();
    let found = search(query, &servers);
    (servers, found)
}

fn answer(new: &[Match], left_out: usize, known: &[Match], servers: &[ServerInfo]) -> String {
    let mut parts = Vec::new();
    if !new.is_empty() {
        let line = |found: &Match| format!("\n- {}: {}", found.name, found.description);
        let lines: String = new.iter().map(line).collect();
        parts.push(format!("Loaded. You can call these tools from your next response on:{lines}"));
    }
    if left_out > 0 {
        parts.push(format!("Matches that were not loaded: {left_out}. Search with more words to find others."));
    }
    if !known.is_empty() {
        let names: Vec<&str> = known.iter().map(|found| found.name.as_str()).collect();
        parts.push(format!("Already loaded: {}.", names.join(", ")));
    }
    if parts.is_empty() {
        parts.push("No tool matches. Try other words, or the name of a server.".into());
    }
    // Also with matches, because the wanted tool may be on such a server.
    let (starting, others): (Vec<&ServerInfo>, Vec<&ServerInfo>) =
        servers.iter().filter(|server| server.status != Status::Connected).partition(|server| server.status == Status::Connecting);
    let names = |servers: &[&ServerInfo]| servers.iter().map(|server| server.name.as_str()).collect::<Vec<_>>().join(", ");
    if !starting.is_empty() {
        parts.push(format!("These MCP servers are still starting: {}. Search again later for their tools.", names(&starting)));
    }
    if !others.is_empty() {
        parts.push(format!("These MCP servers are not available: {}.", names(&others)));
    }
    parts.join("\n\n")
}

/// A tool that fits a query.
struct Match {
    name: String,
    description: String,
    rank: Rank,
}

/// How well a tool fits. The first field that differs counts.
#[derive(Default, PartialEq, Eq, PartialOrd, Ord)]
struct Rank {
    /// The query is the name of the tool or of its server.
    is_named: bool,
    /// Words of the query that the tool has.
    words: usize,
    weight: usize,
    /// Words that only its server has.
    of_server: usize,
}

/// All tools that fit, the best first. A name finds only what has it.
fn search(query: &str, servers: &[ServerInfo]) -> Vec<Match> {
    let query = query.trim();
    let wanted: Vec<&str> = names_in(query).filter(|word| !FILLERS.contains(&word.to_lowercase().as_str())).collect();
    let mut matches: Vec<Match> = Vec::new();
    for server in servers {
        for tool in &server.tools {
            let Some(name) = tool.exposed() else { continue };
            // Two servers can differ only in characters that names of tools cannot have.
            if matches.iter().any(|other| other.name == name) {
                continue;
            }
            let is_named = [name, &tool.name, &server.name].iter().any(|name| name.eq_ignore_ascii_case(query));
            let rank = Rank { is_named, ..Places::new(server, tool).rank(&wanted) };
            matches.push(Match { name: name.into(), description: head_str(&tool.summary(), MAX_DESCRIPTION).into(), rank });
        }
    }

    let has_named = matches.iter().any(|found| found.rank.is_named);
    let most_words = matches.iter().map(|found| found.rank.words).max().unwrap_or_default();
    let most_weight = matches.iter().map(|found| found.rank.weight).max().unwrap_or_default();
    // Loading a tool that hardly fits would cost more than searching again.
    let is_close = |value: usize, best: usize| value * 3 >= best * 2;
    let fits = |rank: &Rank| is_close(rank.words, most_words) || is_close(rank.weight, most_weight);
    matches.retain(|Match { rank, .. }| if has_named { rank.is_named } else { *rank > Rank::default() && fits(rank) });
    matches.sort_by(|a, b| b.rank.cmp(&a.rank));
    matches
}

type Words = BTreeSet<String>;

/// The words of a tool by where they stand.
struct Places {
    name: Words,
    /// The description, and the names and descriptions of the parameters.
    about: Words,
    server: Words,
    about_server: Words,
}

impl Places {
    fn new(server: &ServerInfo, tool: &Tool) -> Self {
        Self {
            name: words(own_name(server, tool)),
            about: words(&about(tool)),
            server: words(&server.name),
            about_server: words(&server.description),
        }
    }

    /// Compares each word of a query as a whole, and in its parts when nothing has the whole.
    fn rank(&self, wanted: &[&str]) -> Rank {
        let mut rank = Rank::default();
        for word in wanted {
            let parts = if self.weigh(word) == (0, 0) { split_case(word) } else { vec![*word] };
            for (weight, of_server) in parts.into_iter().map(|part| self.weigh(part)) {
                rank.words += usize::from(weight > 0);
                rank.weight += weight;
                rank.of_server += of_server;
            }
        }
        rank
    }

    /// What a word adds to the weight and to the words of the server.
    fn weigh(&self, word: &str) -> (usize, usize) {
        let has = |words: &Words| has(words, &stem(word));
        if has(&self.name) {
            (NAME_WEIGHT, 0)
        } else if has(&self.about) && !has(&self.server) {
            // Many servers repeat their name in every description, so it does not tell their tools apart.
            (1, 0)
        } else {
            (0, usize::from(has(&self.server) || has(&self.about_server)))
        }
    }
}

/// The name of a tool without that of its server, which many servers put in front of each tool.
fn own_name<'a>(server: &ServerInfo, tool: &'a Tool) -> &'a str {
    let parts = tool.name.split_at_checked(server.name.len()).filter(|(start, _)| start.eq_ignore_ascii_case(&server.name));
    parts.and_then(|(_, rest)| rest.strip_prefix(['_', '-', '.'])).unwrap_or(&tool.name)
}

/// The description of a tool with the names and descriptions of its parameters.
fn about(tool: &Tool) -> String {
    let mut text = tool.description.clone();
    let parameters = tool.definition.as_ref().and_then(|definition| definition["function"]["parameters"]["properties"].as_object());
    for (name, parameter) in parameters.into_iter().flatten() {
        text.push_str(&format!(" {name} {}", parameter["description"].as_str().unwrap_or_default()));
    }
    text
}

fn has(words: &Words, wanted: &str) -> bool {
    let is_start = |start: &str, word: &str| start.len() >= MIN_START && word.starts_with(start);
    words.iter().any(|word| word == wanted || is_start(wanted, word) || is_start(word, wanted))
}

/// The stems of a text. A name such as "createIssue" counts as a whole and in its parts.
fn words(text: &str) -> Words {
    names_in(text).flat_map(|name| [name].into_iter().chain(split_case(name))).map(stem).collect()
}

fn names_in(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric()).filter(|name| !name.is_empty())
}

/// Splits "createIssue", "HTTPServer" and "s3Bucket" where a new word starts. Digits belong to the word before them.
fn split_case(name: &str) -> Vec<&str> {
    let letters: Vec<(usize, char)> = name.char_indices().filter(|(_, c)| !c.is_numeric()).collect();
    let is_lower = |at: usize| letters.get(at).is_some_and(|(_, c)| c.is_lowercase());
    let starts_word = |&at: &usize| letters[at].1.is_uppercase() && (is_lower(at - 1) || is_lower(at + 1));

    let mut parts = Vec::new();
    let mut start = 0;
    for end in (1..letters.len()).filter(starts_word).map(|at| letters[at].0).chain([name.len()]) {
        parts.push(&name[start..end]);
        start = end;
    }
    parts
}

/// What the forms of a word have in common, such as "queri" for "query" and "queries", or "creat" for "create" and "creating".
fn stem(word: &str) -> String {
    let word = word.to_lowercase();
    let word = word.strip_suffix('s').filter(|rest| rest.len() > 1 && !rest.ends_with('s')).unwrap_or(&word);
    let word = word.strip_suffix('e').filter(|rest| rest.len() >= MIN_START).unwrap_or(word);
    word.strip_suffix('y').map_or_else(|| word.into(), |rest| format!("{rest}i"))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    /// A server with tools, each as its name, its description and a parameter.
    fn server(name: &str, description: &str, tools: &[(&str, &str, &str)]) -> ServerInfo {
        let tool = |(tool, description, parameter): &(&str, &str, &str)| {
            let parameters = json!({ (*parameter): { "type": "string", "description": "Required." } });
            let definition = Some(super::tool(&format!("mcp__{name}__{tool}"), description, parameters, &[]));
            Arc::new(Tool { name: tool.to_string(), description: description.to_string(), definition, is_read_only: false })
        };
        ServerInfo {
            name: name.into(),
            file: Default::default(),
            status: Status::Connected,
            is_on_demand: true,
            description: description.into(),
            tools: tools.iter().map(tool).collect(),
        }
    }

    fn servers() -> [ServerInfo; 3] {
        [
            server(
                "files",
                "",
                &[
                    ("read_text_file", "Read the complete contents of a file as text.", "path"),
                    ("search_files", "Search for files that match a pattern. Does not follow links.", "pattern"),
                    ("listDirectory", "Get all entries of a folder.", "path"),
                ],
            ),
            server(
                "github",
                "Repositories, issues and pull requests.",
                &[
                    ("create_issue", "Create a new issue.\nNeeds a title.", "repo"),
                    ("get_issue", "Get one issue.", "issue_number"),
                    ("list_commits", "Get the commits of a branch.", "sha"),
                    ("mergePullRequest", "Merge a pull request.", "pull_number"),
                    ("search_code", "Find code on GitHub.", "query"),
                ],
            ),
            server(
                "notes",
                "The notebook of the team",
                &[("add", "Add a note.", "text"), ("search", "Find notes.", "query"), ("query-s3Bucket", "Read an object.", "key")],
            ),
        ]
    }

    #[test]
    fn realistic_queries_find_their_tools() {
        let servers = servers();
        let found = |query: &str| -> Vec<String> {
            let names = search(query, &servers).into_iter().map(|found| found.name);
            names.map(|name| name.rsplit("__").next().unwrap().to_string()).collect()
        };
        for (query, names) in [
            ("create a GitHub issue", &["create_issue"][..]),
            ("read files", &["read_text_file"]),
            ("merging pull requests", &["mergePullRequest"]),
            ("a tool for listing a directory", &["listDirectory"]),
            ("write a note", &["add", "search"]),
            ("repository commits", &["list_commits"]),
            ("S3 buckets", &["query-s3Bucket"]),
            ("send an email", &[]),
            ("the tool", &[]),
            ("", &[]),
        ] {
            let found = found(query);
            assert!(found.starts_with(&names.iter().map(|name| name.to_string()).collect::<Vec<_>>()), "{query}: {found:?}");
            assert_eq!(found.is_empty(), names.is_empty(), "{query}: {found:?}");
        }
        // The names of parameters count too, and that of a server finds all of its tools.
        assert_eq!(found("sha"), ["list_commits"]);
        assert_eq!(found("notes").len(), 3);
        // An exact name finds nothing else.
        assert_eq!(found("search"), ["search"]);
        assert_eq!(found("mcp__github__get_issue"), ["get_issue"]);
    }

    #[test]
    fn a_server_that_repeats_its_name_does_not_push_others_out() {
        let chat = [("slack_list_channels", "List the channels.", "limit"), ("slack_post_message", "Send a message.", "text")];
        let [_, github, _] = servers();
        let servers = [server("Slack", "", &chat), github];
        let found: Vec<String> = search("slack channels and github issues", &servers).into_iter().map(|found| found.name).collect();
        assert_eq!(found, ["mcp__Slack__slack_list_channels", "mcp__github__create_issue", "mcp__github__get_issue"]);
    }

    #[test]
    fn servers_with_the_same_name_for_the_model_give_one_match() {
        let named = |name: &str| ServerInfo { name: name.into(), ..server("a_b", "", &[("add", "Add a note.", "text")]) };
        assert_eq!(search("add a note", &[named("a.b"), named("a_b")]).len(), 1);
    }

    #[test]
    fn an_answer_tells_what_is_missing() {
        let failed = ServerInfo { status: Status::Failed("No token.".into()), ..server("linear", "", &[]) };
        let [_, github, _] = servers();
        let slow = ServerInfo { status: Status::Connecting, ..server("chrome", "", &[]) };
        let servers = [github, failed, slow];
        let new = search("mcp__github__get_issue", &servers);
        assert_eq!(
            answer(&new, 52, &[], &servers),
            "Loaded. You can call these tools from your next response on:\n- mcp__github__get_issue: Get one issue.\n\n\
             Matches that were not loaded: 52. Search with more words to find others.\n\n\
             These MCP servers are still starting: chrome. Search again later for their tools.\n\n\
             These MCP servers are not available: linear."
        );
    }

    #[test]
    fn words_are_split_where_the_case_changes() {
        let list = |text: &str| words(text).into_iter().collect::<Vec<_>>().join(" ");
        assert_eq!(list("HTTPServer2Go"), "go http httpserver2go server2");
        assert_eq!(list("list_s3Buckets"), "bucket list s3 s3bucket");
        assert_eq!(list("GitHub"), "git github hub");
        assert_eq!(list("queries, query: note notes not"), "not note queri");
    }
}
