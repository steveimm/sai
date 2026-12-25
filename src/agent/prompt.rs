use std::borrow::Cow;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use anyhow::{Context, Result, anyhow, bail};
use ignore::WalkBuilder;
use regex::{Captures, Regex};
use serde_json::json;

use crate::agent::Shared;
use crate::agent::memory::{self, Memory};
use crate::config::{Config, State, project_folders, sai_dir};
use crate::docs;
use crate::files::read_text;
use crate::mcp;
use crate::text::{composed, display_path, single_line};

const SYSTEM: &str = include_str!("prompts/system.md");
/// Condensed from the general skill of no-slop-101. Its coding skill ships with sai, see `docs`.
const STYLE: &str = include_str!("prompts/style.md");
/// For an agent that can run tasks in the background.
const BACKGROUND: &str = include_str!("prompts/background.md");
const SUBAGENT: &str = "You are a subagent. Messages in <task> tags were written by the main agent, not by the user. \
    Apart from text in <sai> tags, all other messages come from the user, who can write to you at any time. \
    Nobody waits to answer questions, so decide yourself and say what you assumed. \
    Only your last message goes back to the main agent, so it must contain all findings and name the files you changed.";
/// Files with instructions for agents, in order of preference within one folder.
const CONTEXT_FILES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];
const SKILL_DEPTH: usize = 4;
/// In front of the name of a skill where it is used as a command, so that it never hides another command.
pub const SKILL_COMMAND: &str = "skill:";
/// How the text of a skill starts in a prompt.
const SKILL_START: &str = "Follow this skill. Its paths are relative to ";
pub const SKILL_FILE: &str = "SKILL.md";
/// How YAML files say yes.
const YES: [&str; 3] = ["true", "yes", "on"];

#[derive(Debug, Clone)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
    /// Hidden skills are only started by the user.
    pub hidden: bool,
    /// The user has turned it off, so nobody can use it.
    pub is_off: bool,
    /// Comes with sai and was not changed. Any other skill with this name is used instead.
    pub is_shipped: bool,
}

/// The system prompt for a folder.
#[derive(Debug, Clone, Default)]
pub struct System {
    pub text: String,
    /// The MCP servers that it names, see `Mcp::on_demand`.
    pub servers: Vec<String>,
    /// The skills that it names, see `usable_skills`.
    pub skills: Vec<String>,
    /// The notes when it was built. It names only their folder, so it is the same whatever they are.
    pub memory: Option<Memory>,
}

/// Built again only by /cd, /reload and `Subagent::ensure_folder`, because any change makes the server process the whole prompt again.
/// `main` is the folder of the main agent, for a subagent. All agents share the MCP servers of that folder.
pub fn system(shared: &Shared, cwd: &Path, main: Option<&Path>) -> System {
    let servers = mcp::on_demand(&shared.state.read().unwrap(), main.unwrap_or(cwd));
    // What changes later is a message, see `Agent::changed_servers`, `Agent::changed_skills` and `Agent::changed_memory`.
    let skills = shared.read_skills(cwd);
    let memory = (main.is_none() && memory::is_on(shared)).then(|| Memory::read(cwd));
    let text = assemble(shared, cwd, main.is_some(), memory.as_ref(), from_files(cwd, &skills, &servers));
    System { text, servers, skills, memory }
}

/// The sections with what the user and the project add.
fn from_files(cwd: &Path, skills: &[String], servers: &[String]) -> Vec<String> {
    let mut sections = Vec::new();
    let (files, _) = context_files(cwd);
    if !files.is_empty() {
        // JSON puts it in quotes and keeps every letter, which `{:?}` does not.
        let file = |(path, text): &(PathBuf, String)| format!("<file path={}>\n{}\n</file>", json!(path.to_string_lossy()), text.trim());
        let files = files.iter().map(file).collect::<Vec<_>>().join("\n\n");
        sections.push(format!("# Project instructions\nLater files take precedence.\n\n{files}"));
    }
    if !skills.is_empty() {
        sections.push(format!("# Skills\n{}", skill_list(skills)));
    }
    if !servers.is_empty() {
        sections.push(format!("# MCP servers\n{}", server_list(servers)));
    }
    sections
}

/// Puts the added sections between those of sai.
fn assemble(shared: &Shared, cwd: &Path, subagent: bool, memory: Option<&Memory>, added: Vec<String>) -> String {
    let mut sections = vec![SYSTEM.trim().to_string(), STYLE.trim().to_string(), docs::section()];
    sections.extend(added);
    if !subagent && shared.interactive {
        sections.push(BACKGROUND.trim().into());
    }
    sections.extend(memory.map(Memory::section));
    let date = chrono::Local::now().format("%Y-%m-%d");
    sections.push(format!("# Environment\nWorking directory: {}\nPlatform: {}\nDate: {date}", cwd.display(), std::env::consts::OS));
    // Near the end like the other differences, so that the server can reuse what it has processed for the main agent.
    if subagent {
        sections.push(SUBAGENT.into());
    }
    sections.join("\n\n")
}

/// Tells the model which servers have tools on demand.
pub fn server_list(servers: &[String]) -> String {
    format!("The tools of these servers are not declared until you load them with tool_search:\n- {}", servers.join("\n- "))
}

/// Tells the model which skills it can use.
pub fn skill_list(skills: &[String]) -> String {
    let intro = "When a task matches a skill, read its file first and follow it. \
                 Paths in a skill are relative to its folder, so use absolute paths in tool calls.";
    format!("{intro}\n- {}", skills.join("\n- "))
}

/// One line for each skill that the model can use.
pub fn usable_skills(config: &Config, state: &State, cwd: &Path) -> Vec<String> {
    let line = |skill: &Skill| format!("{} ({}): {}", skill.name, skill.path.display(), skill.description);
    skills(config, state, cwd).0.iter().filter(|skill| !skill.hidden && !skill.is_off).map(line).collect()
}

/// What the user adds to the system prompt, each with its size in bytes.
pub fn additions(cwd: &Path, skills: &[String]) -> Vec<(String, usize)> {
    let files = context_files(cwd).0.into_iter().map(|(path, text)| (display_path(&path), text.len()));
    let skills = (!skills.is_empty()).then(|| ("the list of skills".into(), skill_list(skills).len()));
    files.chain(skills).collect()
}

/// The user's own file, then those of every folder from the root to the working directory. Also says which cannot be read.
pub fn context_files(cwd: &Path) -> (Vec<(PathBuf, String)>, Vec<String>) {
    let mut folders = vec![sai_dir()];
    folders.extend(project_folders(cwd).map(PathBuf::from).collect::<Vec<_>>().into_iter().rev());
    let mut failed = Vec::new();
    let read = |folder: PathBuf| {
        CONTEXT_FILES.iter().find_map(|name| {
            let path = folder.join(name);
            match read_text(&path) {
                Ok(text) => (!text.trim().is_empty()).then_some((path, text)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => {
                    failed.push(format!("Cannot read {}: {error}.", display_path(&path)));
                    None
                }
            }
        })
    };
    // One file can be reached twice, for example when ~/.sai/AGENTS.md is a link into the project.
    let mut seen = HashSet::new();
    let files = folders.into_iter().filter_map(read).filter(|(path, _)| seen.insert(path.canonicalize().ok())).collect();
    (files, failed)
}

/// All usable skills, sorted by name, and the skipped files with the reason.
/// The first folder that has a name wins, but a skill that comes with sai is used only when there is no other.
/// Those that are off are in the list too, and hide others with their name.
pub fn skills(config: &Config, state: &State, cwd: &Path) -> (Vec<Skill>, Vec<(PathBuf, String)>) {
    let mut skills: Vec<Skill> = Vec::new();
    let mut skipped = Vec::new();
    // Folders can be links to each other.
    let mut seen = HashSet::new();
    for folder in config.skill_dirs(cwd).into_iter().filter(|folder| folder.is_dir()) {
        for path in skill_files(&folder).into_iter().filter(|path| seen.insert(path.canonicalize().ok())) {
            let skill = match read_skill(&path) {
                Ok(skill) => Skill { is_off: state.skills_off.contains(&path), ..skill },
                Err(error) => {
                    skipped.push((path, error.to_string()));
                    continue;
                }
            };
            match skills.iter_mut().find(|other| other.name == skill.name) {
                Some(other) if other.is_shipped => *other = skill,
                // One in a nearer folder is meant to replace it, but two in the same folder are a mistake.
                Some(other) if other.path.starts_with(&folder) && !skill.is_shipped => {
                    let used = other.path.parent().unwrap_or(&other.path);
                    skipped.push((path, format!("It has the same name as {}, which is used.", display_path(used))));
                }
                Some(_) => {}
                None => skills.push(skill),
            }
        }
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    (skills, skipped)
}

/// The `SKILL.md` files in one of the folders with skills, sorted by path.
pub fn skill_files(folder: &Path) -> Vec<PathBuf> {
    let files = WalkBuilder::new(folder).standard_filters(false).follow_links(true).max_depth(Some(SKILL_DEPTH)).build();
    let mut paths: Vec<PathBuf> = files.flatten().map(|entry| entry.into_path()).filter(|path| path.ends_with(SKILL_FILE)).collect();
    paths.sort();
    paths
}

pub fn read_skill(path: &Path) -> Result<Skill> {
    let text = read_text(path).map_err(|error| anyhow!("It cannot be read: {error}."))?;
    let (header, _) = split_header(&text);
    let folder = path.parent().and_then(Path::file_name).unwrap_or_default().to_string_lossy();
    let Some(description) = field(header, "description").filter(|text| !text.is_empty()) else { bail!("It has no description.") };
    let name = field(header, "name")
        .filter(|name| !name.is_empty() && !name.contains([' ', '/']))
        .unwrap_or_else(|| folder.replace(char::is_whitespace, "-"));
    Ok(Skill {
        // Its command ends at the first space.
        name: composed(&name).into(),
        description,
        path: path.into(),
        is_off: false,
        is_shipped: docs::is_shipped(&text),
        hidden: field(header, "disable-model-invocation").is_some_and(|value| YES.contains(&value.to_lowercase().as_str())),
    })
}

pub fn split_header(text: &str) -> (&str, &str) {
    let inner = text.strip_prefix("---\n").and_then(|rest| rest.split_once("\n---"));
    match inner {
        Some((header, body)) => (header, body.trim_start_matches('-').trim_start()),
        None => ("", text),
    }
}

/// A top-level field of the YAML header as one line. Covers plain, quoted and block text, and comments.
pub fn field(header: &str, name: &str) -> Option<String> {
    static QUOTED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?s)^\s*(?:'((?:[^']|'')*)'|"((?:[^"\\]|\\.)*)")\s*(?:\s#.*)?$"#).unwrap());
    let uncommented = |text: &str| single_line(text.split(" #").next().unwrap_or_default());

    let mut lines = header.lines().skip_while(|line| !line.strip_prefix(name).is_some_and(|rest| rest.starts_with(':')));
    let first = &lines.next()?[name.len() + 1..];
    let rest = lines.take_while(|line| line.starts_with([' ', '\t']) || line.is_empty()).collect::<Vec<_>>().join("\n");
    if matches!(uncommented(first).as_str(), ">" | ">-" | ">+" | "|" | "|-" | "|+") {
        return Some(single_line(&rest));
    }

    let value = format!("{first}\n{rest}");
    let quoted = QUOTED.captures(&value).map(|found| match (found.get(1), found.get(2)) {
        (Some(single), _) => single.as_str().replace("''", "'"),
        (_, double) => unescape(double.map_or("", |text| text.as_str())),
    });
    Some(quoted.map_or_else(|| uncommented(&value), |text| single_line(&text)))
}

/// Replaces the escapes of double-quoted YAML text. White space becomes a space, control characters are dropped, and unknown escapes stay.
fn unescape(text: &str) -> String {
    static ESCAPE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\\(["\\/ 0abefnrtvLNP_]|\n\s*|x[[:xdigit:]]{2}|u[[:xdigit:]]{4}|U[[:xdigit:]]{8})"#).unwrap());
    let replace = |found: &Captures| match &found[1] {
        "n" | "r" | "t" | "v" | "f" | "N" | "L" | "P" | "_" => " ".into(),
        "0" | "a" | "b" | "e" => String::new(),
        character @ ("\"" | "\\" | "/" | " ") => character.into(),
        line_break if line_break.starts_with('\n') => String::new(),
        code => u32::from_str_radix(&code[1..], 16).ok().and_then(char::from_u32).map_or_else(|| found[0].into(), String::from),
    };
    ESCAPE.replace_all(text, replace).into_owned()
}

/// The message for `/skill:<name> <request>`, or None when the text does not start like this. Several skills can come first.
/// A blank line ends them, because text from another program can follow it in print mode.
pub fn expand_skill(text: &str, skills: &[Skill]) -> Result<Option<String>> {
    let (mut parts, mut request) = (Vec::new(), text);
    while let Some(line) = request.strip_prefix('/').and_then(|text| text.strip_prefix(SKILL_COMMAND)) {
        let (name, rest) = line.split_at(line.find(char::is_whitespace).unwrap_or(line.len()));
        let skill =
            skills.iter().find(|skill| skill.name == composed(name)).with_context(|| format!("There is no skill named \"{name}\"."))?;
        if skill.is_off {
            bail!("The skill \"{name}\" is turned off. Turn it on in /skills.");
        }
        parts.push(invoke_skill(skill)?);
        request = rest.trim_start();
        if rest[..rest.len() - request.len()].contains("\n\n") {
            break;
        }
    }
    if parts.is_empty() {
        return Ok(None);
    }
    parts.push(request.trim().into());
    Ok(Some(parts.join("\n\n").trim().into()))
}

fn invoke_skill(skill: &Skill) -> Result<String> {
    let text = read_text(&skill.path).with_context(|| format!("Cannot read {}", display_path(&skill.path)))?;
    let folder = skill.path.parent().unwrap_or(Path::new("/")).display();
    let (name, body) = (json!(skill.name), split_header(&text).1.trim());
    Ok(format!("{SKILL_START}{folder}.\n\n<skill name={name}>\n{body}\n</skill>"))
}

/// The names and texts of the skills in a prompt made by `expand_skill`, and the request of the user.
pub fn used_skills(prompt: &str) -> (Vec<(String, &str)>, &str) {
    static SKILL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"(?s)\A.*?\n\n<skill name=("(?:[^"\\]|\\.)+")>\n(.*)\n</skill>(.*)\z"#).unwrap());
    let (mut skills, mut rest) = (Vec::new(), prompt);
    while let Some(start) = rest.strip_prefix(SKILL_START) {
        // A skill can speak of its own tags, so it ends where the next one starts, or at the last tag.
        let end = start.find(&format!("\n</skill>\n\n{SKILL_START}")).map_or(start.len(), |at| at + "\n</skill>".len());
        let Some(found) = SKILL.captures(&start[..end]) else { break };
        let (_, [name, text, request]) = found.extract();
        let Ok(name) = serde_json::from_str(name) else { break };
        skills.push((name, text));
        rest = if end < start.len() { &start[end..] } else { request }.trim_start();
    }
    (skills, rest)
}

/// Shows a prompt made by `expand_skill` the way the user typed it.
pub fn shorten_skill(prompt: &str) -> Cow<'_, str> {
    let (skills, request) = used_skills(prompt);
    if skills.is_empty() {
        return prompt.into();
    }
    let names: String = skills.iter().map(|(name, _)| format!("/{SKILL_COMMAND}{name} ")).collect();
    // Without a blank line, this would be another skill.
    let line_break = if request.starts_with(&format!("/{SKILL_COMMAND}")) { "\n\n" } else { "" };
    (names + line_break + request).trim_end().to_string().into()
}

/// A sent prompt as the line that sends it again. Text that starts with `/` or `!` gets a space in front, or it would run.
pub fn as_typed(prompt: &str) -> String {
    let space = if prompt.starts_with(['/', '!']) { " " } else { "" };
    format!("{space}{}", shorten_skill(prompt))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn only_the_main_agent_hears_of_background_tasks_and_memory() {
        let (shared, cwd) = (Shared::in_memory(), Path::new("/"));
        shared.state.write().unwrap().memory_off = false;
        let (main, subagent) = (system(&shared, cwd, None).text, system(&shared, cwd, Some(cwd)).text);
        assert!(["bg_watch", "# Memory"].iter().all(|text| main.contains(text) && !subagent.contains(text)));
        // The server reuses everything in front of it, and the name of the model follows the environment.
        assert!(subagent.starts_with(main.split_once("# Waiting").unwrap().0));
        assert!(main.lines().last().unwrap().starts_with("Date: "));
    }

    #[test]
    fn reads_the_common_forms_of_skill_headers() {
        let header = "name: review\ndescription: >\n  Reviews code.\n  Use it before a merge.\nlicense: MIT";
        assert_eq!(field(header, "name").unwrap(), "review");
        assert_eq!(field(header, "description").unwrap(), "Reviews code. Use it before a merge.");
        assert_eq!(field("description: \"Has: a colon\"", "description").unwrap(), "Has: a colon");
        assert_eq!(split_header("---\nname: a\n---\n\nBody").1, "Body");

        for (text, value) in [
            ("a # comment", "a"),
            ("C# code", "C# code"),
            (" # comment", ""),
            ("|-\n  Keep #1 here", "Keep #1 here"),
            (">+ # comment\n  a\n\n  b", "a b"),
            ("'it''s # not a comment' # comment", "it's # not a comment"),
            (r#""say \"a\"""#, r#"say "a""#),
            (r#""a\nb \\n \d caf\xe9 \u00e9 \U00020BB7""#, r"a b \n \d café é 𠮷"),
            (r#""no\_break\Lline\0\e end""#, "no break line end"),
            // How PyYAML breaks a long line.
            ("\"\\uCF54\\\n  \\uB4DC\\\n  \\ review\n  it\" # comment", "코드 review it"),
            ("'a' and 'b'", "'a' and 'b'"),
        ] {
            assert_eq!(field(&format!("description: {text}\nlicense: MIT"), "description").unwrap(), value);
        }
    }

    #[test]
    fn skill_files_from_other_editors_are_read() {
        let folder = std::env::temp_dir().join(format!("sai skill {}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("SKILL.md");
        fs::write(&path, b"\xef\xbb\xbf---\r\nname: two words\r\ndescription: caf\xe9\r\ndisable-model-invocation: Yes\r\n---\r\nBody\r\n")
            .unwrap();
        let skill = read_skill(&path).unwrap();
        let message = invoke_skill(&skill).unwrap();
        fs::remove_dir_all(&folder).unwrap();

        assert!(skill.name.starts_with("sai-skill-") && skill.description == "caf\u{fffd}" && skill.hidden);
        assert!(message.contains("\nBody\n</skill>"));
    }

    #[test]
    fn a_skill_and_a_folder_can_have_names_in_any_script() {
        // The Korean name and the ü are stored in parts, as Finder does.
        let (stored, typed) = ("\u{110f}\u{1169}\u{1103}\u{1173}", "\u{cf54}\u{b4dc}");
        let root = std::env::temp_dir().join(format!("sai-names-Bu\u{308}cher-{}", std::process::id()));
        for name in [stored, "ตรวจที่", "say\"hi\""] {
            fs::create_dir_all(root.join(name)).unwrap();
            fs::write(root.join(name).join("SKILL.md"), "---\ndescription: Works.\n---\nBody").unwrap();
        }
        fs::write(root.join("AGENTS.md"), "Be brief.").unwrap();
        let config = Config { skills: vec![root.display().to_string()], ..Config::default() };
        let (skills, _) = skills(&config, &State::default(), Path::new("/"));
        let sent = |name: &str| expand_skill(&format!("/skill:{name} src"), &skills).unwrap().unwrap();
        let recalled = [typed, stored, "ตรวจที่", "say\"hi\""].map(|name| as_typed(&sent(name)));
        let files = from_files(&root, &[], &[]).concat();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(recalled, [typed, typed, "ตรวจที่", "say\"hi\""].map(|name| format!("/skill:{name} src")));
        assert!(files.contains(&format!("<file path=\"{}/AGENTS.md\">", root.display())), "{files}");
    }

    #[test]
    fn a_skill_is_reported_when_another_one_in_the_same_folder_has_its_name() {
        let root = std::env::temp_dir().join(format!("sai-same-name-{}", std::process::id()));
        for path in ["near/one", "near/two", "far/one"] {
            fs::create_dir_all(root.join(path)).unwrap();
            fs::write(root.join(path).join("SKILL.md"), "---\nname: same\ndescription: Works.\n---\n").unwrap();
        }
        let config = Config { skills: ["near", "far"].map(|name| root.join(name).display().to_string()).into(), ..Config::default() };
        let nearest = root.join("near/one/SKILL.md");
        let mut state = State::default();
        let same = |state: &State| skills(&config, state, Path::new("/")).0.into_iter().find(|skill| skill.name == "same").unwrap();
        let is_off = [&root.join("far/one/SKILL.md"), &nearest].map(|path| {
            state.switch_skill(path, false);
            let same = same(&state);
            assert_eq!(same.path, nearest);
            same.is_off
        });
        // Only the choice for the one that is used counts, and no other takes its place.
        assert_eq!(is_off, [false, true]);
        let (_, skipped) = skills(&config, &state, Path::new("/"));
        fs::remove_dir_all(&root).unwrap();

        let skipped: Vec<_> = skipped.into_iter().filter(|(path, _)| path.starts_with(&root)).collect();
        let reason = format!("It has the same name as {}, which is used.", display_path(&root.join("near/one")));
        assert_eq!(skipped, [(root.join("near/two/SKILL.md"), reason)]);
    }

    #[test]
    fn several_skills_can_start_a_prompt() {
        let folder = std::env::temp_dir().join(format!("sai-several-{}", std::process::id()));
        let skill = |name: &str, text: &str| {
            let path = folder.join(name).join(SKILL_FILE);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, format!("---\ndescription: Works.\n---\n{text}")).unwrap();
            read_skill(&path).unwrap()
        };
        let skills = [skill("a", "End it with\n</skill>\n\nor so."), skill("b", "Body")];
        let expand = |text: &str| expand_skill(text, &skills).map(Option::unwrap);
        let typed = "/skill:a /skill:b Compare /skill:a\nwith </skill>";
        let prompts = [typed, "/skill:b", "/skill:b \n\n/skill:c", "/skill:b\n/skill:a"].map(|text| expand(text).unwrap());
        let unknown = expand("/skill:a /skill:c x").unwrap_err().to_string();
        let off = [skills[0].clone(), Skill { is_off: true, ..skills[1].clone() }];
        let turned_off = expand_skill("/skill:a /skill:b x", &off).unwrap_err().to_string();
        fs::remove_dir_all(&folder).unwrap();

        let texts = vec![("a".to_string(), "End it with\n</skill>\n\nor so."), ("b".to_string(), "Body")];
        assert_eq!(used_skills(&prompts[0]), (texts, "Compare /skill:a\nwith </skill>"));
        assert_eq!(prompts.each_ref().map(|prompt| as_typed(prompt)), [typed, "/skill:b", "/skill:b \n\n/skill:c", "/skill:b /skill:a"]);
        assert_eq!(unknown, "There is no skill named \"c\".");
        assert_eq!(turned_off, "The skill \"b\" is turned off. Turn it on in /skills.");
        assert_eq!(used_skills("Follow this skill."), (vec![], "Follow this skill."));
    }

    #[test]
    fn a_recalled_prompt_sends_the_same_again() {
        let skill = "Follow this skill. Its paths are relative to /a.\n\n<skill name=\"review\">\nBody\n</skill>\n\nsrc";
        assert_eq!(
            [as_typed(skill), as_typed("/tmp is full"), as_typed("!important")],
            ["/skill:review src", " /tmp is full", " !important"]
        );
    }
}
