use std::cmp::Reverse;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::agent::Shared;
use crate::agent::prompt::{field, split_header};
use crate::config::{project_folders, sai_dir};
use crate::files::{folder_name, follow_links, read_text};
use crate::llm::message::ToolCall;
use crate::text::{clip, display_path, plural, single_line};

const SECTION: &str = include_str!("prompts/memory.md");
const OFF: &str = "Memory is off now. DO NOT read or write notes. If the user asks you to remember something, say that memory is off.";
const FOLDER: &str = "memory";
/// Bytes of the list that the model gets.
const MAX_BYTES: usize = 25 * 1024;
const MAX_DESCRIPTION: usize = 300;

/// The notes of a project as the model gets them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Memory {
    pub folder: String,
    /// One line for each, sorted by name.
    pub notes: Vec<String>,
    /// How many are left out, because they were changed before the others.
    pub left_out: usize,
}

/// A file with one fact, which the agent or the user has written.
pub struct Note {
    pub name: String,
    pub path: PathBuf,
    pub description: String,
    modified: SystemTime,
}

/// Whether the main agent has memory. Never in print mode, so that scripts behave the same everywhere.
pub fn is_on(shared: &Shared) -> bool {
    shared.interactive && !shared.state.read().unwrap().memory_off
}

impl Memory {
    /// The notes of the project to which a folder belongs.
    pub fn read(cwd: &Path) -> Self {
        Self::read_folder(&folder(cwd))
    }

    fn read_folder(folder: &Path) -> Self {
        let mut notes = notes(folder);
        let count = notes.len();
        notes.sort_by_key(|note| Reverse(note.modified));

        let mut bytes = 0;
        let fits = |line: &String| {
            bytes += line.len() + 1;
            bytes <= MAX_BYTES
        };
        let line = |note: &Note| single_line(&format!("{} ({}): {}", note.name, note.path.display(), note.description));
        let mut lines: Vec<String> = notes.iter().map(line).take_while(fits).collect();
        // By name, so that a changed note does not move the others.
        lines.sort();
        Self { folder: folder.display().to_string(), left_out: count - lines.len(), notes: lines }
    }

    /// What the model knows from the system prompt alone.
    pub fn without_notes(self) -> Self {
        Self { notes: Vec::new(), left_out: 0, ..self }
    }

    /// Whether a path is that of a note. Below the folder of sai, no link may lead anywhere else, also not to another project.
    pub fn is_note(&self, path: &Path) -> bool {
        let real = |path: &Path| follow_links(path).unwrap_or_else(|| path.into());
        let folder = Path::new(&self.folder);
        let Some(home) = folder.ancestors().nth(2) else { return false };
        let Ok(place) = folder.strip_prefix(home) else { return false };

        let path = real(path);
        path.extension().is_some_and(|extension| extension == "md") && path.parent() == Some(&real(home).join(place))
    }

    /// The instructions, which do not depend on the notes.
    pub fn section(&self) -> String {
        SECTION.trim().replace("{folder}", &self.folder)
    }

    fn list(&self) -> String {
        let notes = self.notes.join("\n- ");
        match self.left_out {
            0 if notes.is_empty() => format!("There are no notes in {}.", self.folder),
            0 => format!("All notes of this project:\n- {notes}"),
            count => {
                let others = plural(count, "other is", "others are");
                format!("The latest notes of this project. {others} only in {}.\n- {notes}", self.folder)
            }
        }
    }
}

/// What the model hears when it does not know how the memory is now.
/// `with_section` adds the instructions, when the model does not have them.
pub fn news(memory: Option<&Memory>, with_section: bool) -> String {
    match memory {
        None => OFF.into(),
        Some(memory) if with_section => format!("Memory is on now.\n\n{}\n\n{}", memory.section(), memory.list()),
        Some(memory) => format!("Memory is on. {}", memory.list()),
    }
}

/// Whether a call names the folder with the notes of all projects, in any form such as `~/.sai/memory` or `$HOME/.sai/memory`.
pub fn names_folder(call: &ToolCall) -> bool {
    let end = format!("{}/{FOLDER}", sai_dir().file_name().unwrap_or_default().to_string_lossy());
    let display = display_path(&sai_dir().join(FOLDER));
    // A model can escape any letter, so the text as sent decides only when it has no backslash and neither path.
    // A folder that holds a quote or a backslash can appear in the parsed form alone, so then the parse decides.
    let plain = !end.contains(['"', '\\']) && !display.contains(['"', '\\']);
    if plain && !call.arguments.contains('\\') && !call.arguments.contains(&end) && !call.arguments.contains(&display) {
        return false;
    }
    let arguments = call.parsed().map(|arguments| json!(arguments).to_string()).unwrap_or_default();
    arguments.contains(&end) || arguments.contains(&display)
}

pub enum Target {
    Folder,
    Note(String),
}

/// The path in a saved call still names the note after a move or deletion. Only for display, never for approval.
pub fn target(path: &Path) -> Option<Target> {
    let home = std::path::absolute(sai_dir()).ok()?;
    let relative = path.strip_prefix(home.join(FOLDER)).ok()?;
    let mut parts = relative.components();
    match (parts.next(), parts.next(), parts.next()) {
        (None | Some(Component::Normal(_)), None, None) => Some(Target::Folder),
        (Some(Component::Normal(_)), Some(Component::Normal(file)), None) if path.extension()? == "md" => {
            Some(Target::Note(single_line(file.to_str()?)))
        }
        _ => None,
    }
}

/// All notes in the folder of a project, sorted by name.
pub fn notes(folder: &Path) -> Vec<Note> {
    let note = |path: PathBuf| {
        let name = path.file_name()?.to_str()?.strip_suffix(".md")?.to_string();
        let description = describe(&read_text(&path).ok()?);
        let modified = fs::metadata(&path).and_then(|metadata| metadata.modified()).ok()?;
        Some(Note { name, path, description, modified })
    };
    let files = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut notes: Vec<Note> = files.filter_map(|file| note(file.path())).collect();
    notes.sort_by(|a, b| a.name.cmp(&b.name));
    notes
}

/// The description in the header, or the first line of text in a note that the user has written without one.
fn describe(text: &str) -> String {
    let (header, body) = split_header(text);
    let first = || body.lines().find(|line| line.contains(char::is_alphanumeric)).map(single_line);
    let description = field(header, "description").filter(|text| !text.is_empty()).or_else(first);
    clip(&description.unwrap_or_else(|| "(empty)".into()), MAX_DESCRIPTION)
}

/// Where the notes of the project are to which a folder belongs. The hash tells projects with the same name apart.
pub fn folder(cwd: &Path) -> PathBuf {
    sai_dir().join(FOLDER).join(folder_name(&project(cwd)))
}

/// The same folder for all subfolders and worktrees of a git repository, or the folder itself outside of one.
fn project(cwd: &Path) -> PathBuf {
    let cwd = cwd.canonicalize().unwrap_or_else(|_| cwd.into());
    let Some(root) = project_folders(&cwd).find(|folder| folder.join(".git").exists()) else { return cwd };
    main_folder(root).unwrap_or_else(|| root.into())
}

/// The main folder of the repository of a worktree. A download can have a `.git` that names any repository,
/// so it counts only when this repository names the worktree too.
fn main_folder(root: &Path) -> Option<PathBuf> {
    let named = |file: &Path, start: &str| {
        let text = read_text(file).ok()?;
        file.parent()?.join(text.strip_prefix(start)?.trim()).canonicalize().ok()
    };
    let link = root.join(".git");
    let own = named(&link, "gitdir:")?;
    let worktrees = own.parent().filter(|folder| folder.ends_with("worktrees"))?;
    // A `.git` that is a link never fits, because this path has none.
    if named(&own.join("gitdir"), "")? != link {
        return None;
    }
    // Without it, a download in a folder named "worktrees" could name itself.
    let shared = worktrees.parent().filter(|folder| folder.join("HEAD").exists())?;
    Some(if shared.ends_with(".git") { shared.parent()? } else { shared }.into())
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::os::unix::fs::symlink;
    use std::process::Command;
    use std::time::Duration;

    use super::*;
    use crate::files::TemporaryFolder;

    /// A folder whose path has no links.
    fn temporary() -> (TemporaryFolder, PathBuf) {
        let folder = TemporaryFolder::new(&std::env::temp_dir()).unwrap();
        let path = folder.path().canonicalize().unwrap();
        (folder, path)
    }

    fn git(folder: &Path, arguments: &[&str]) {
        let settings = ["-c", "user.name=a", "-c", "user.email=a@b", "-c", "commit.gpgsign=false", "-c", "protocol.file.allow=always"];
        let output = Command::new("git").arg("-C").arg(folder).args(settings).args(arguments).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }

    #[test]
    fn a_note_is_listed_with_its_description_or_its_first_line() {
        let (_root, folder) = temporary();
        for (name, text) in [
            ("both", "---\ndescription: \"Before a push: read it.\"\n---\nRun the linter."),
            ("by hand", "\n---\n\nUse tabs.\nAnd more."),
            ("empty", ""),
            ("long", &"길".repeat(1000)),
            ("no description", "---\nname: x\n---\n\nUse\tspaces."),
            ("코드", "탭을 쓴다"),
        ] {
            fs::write(folder.join(format!("{name}.md")), text).unwrap();
        }
        fs::write(folder.join("other.txt"), "Not a note.").unwrap();
        fs::create_dir(folder.join("folder.md")).unwrap();
        symlink("/dev/zero", folder.join("device.md")).unwrap();
        symlink("nowhere", folder.join("lost.md")).unwrap();
        assert!(Command::new("mkfifo").arg(folder.join("pipe.md")).status().unwrap().success());

        let found: Vec<_> = notes(&folder).into_iter().map(|note| (note.name, note.description)).collect();
        let expected = [
            ("both", "Before a push: read it."),
            ("by hand", "Use tabs."),
            ("empty", "(empty)"),
            ("long", &format!("{}…", "길".repeat(100))),
            ("no description", "Use spaces."),
            ("코드", "탭을 쓴다"),
        ];
        assert_eq!(found, expected.map(|(name, description)| (name.to_string(), description.to_string())));
        assert!(notes(&folder.join("missing")).is_empty());
    }

    #[test]
    fn a_long_list_has_the_notes_that_were_changed_last_and_stays_the_same() {
        let (_root, folder) = temporary();
        let write = |number: u64, text: &str| {
            let path = folder.join(format!("{number:03}.md"));
            fs::write(&path, text).unwrap();
            // Those with a high number are older, and always two were changed at once.
            let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 - number / 2);
            File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
        };
        (0..150).for_each(|number| write(number, "Short."));
        let before = Memory::read_folder(&folder);
        // While all of them fit, a change of the text moves no note.
        fs::write(folder.join("100.md"), "Short.\nMore.").unwrap();
        assert_eq!((before.notes.len(), &before), (150, &Memory::read_folder(&folder)));

        (0..150).for_each(|number| write(number, &"long ".repeat(100)));
        let memory = Memory::read_folder(&folder);
        let bytes: usize = memory.notes.iter().map(|line| line.len() + 1).sum();
        assert!(bytes <= MAX_BYTES && bytes > MAX_BYTES - 500, "{bytes}");
        let count = memory.notes.len();
        assert!(memory.notes.iter().enumerate().all(|(number, line)| line.starts_with(&format!("{number:03} ("))));
        assert_eq!(memory, Memory::read_folder(&folder));
        let others = format!("{} others are only in {}", 150 - count, folder.display());
        assert!(memory.list().starts_with(&format!("The latest notes of this project. {others}.\n- 000 (")));
    }

    #[test]
    fn worktrees_and_subfolders_share_a_project_and_submodules_do_not() {
        let (_root, root) = temporary();
        let [main, library] = ["main", "library"].map(|name| root.join(name));
        for repository in [&main, &library] {
            fs::create_dir_all(repository.join("src/deep")).unwrap();
            git(repository, &["init", "--quiet"]);
            git(repository, &["commit", "--quiet", "--allow-empty", "-m", "a"]);
        }
        git(&main, &["worktree", "add", "--quiet", "-b", "b", "../tree"]);
        git(&main, &["submodule", "--quiet", "add", library.to_str().unwrap(), "libs/inner"]);
        symlink(main.join("src"), root.join("link")).unwrap();
        for folder in ["main", "main/src/deep", "main/libs", "tree", "link/deep"] {
            assert_eq!(project(&root.join(folder)), main, "{folder}");
        }
        assert_eq!(project(&main.join("libs/inner")), main.join("libs/inner"));

        // A repository without files of its own, whose worktrees are next to it.
        git(&root, &["clone", "--quiet", "--bare", "main", "bare/.bare"]);
        fs::write(root.join("bare/.git"), "gitdir: ./.bare\n").unwrap();
        git(&root.join("bare"), &["worktree", "add", "--quiet", "one"]);
        git(&root.join("bare"), &["worktree", "add", "--quiet", "two"]);
        assert_eq!(["bare/one", "bare/two"].map(|folder| project(&root.join(folder))), [(); 2].map(|()| root.join("bare/.bare")));

        // After a move by hand, git does not know the worktree either until it is repaired.
        fs::rename(root.join("tree"), root.join("moved")).unwrap();
        assert_eq!(project(&root.join("moved")), root.join("moved"));
        git(&root.join("moved"), &["worktree", "repair"]);
        assert_eq!(project(&root.join("moved")), main);

        // The main folder is gone, there never was one, or nothing is there.
        fs::remove_dir_all(&main).unwrap();
        fs::create_dir(root.join("plain")).unwrap();
        for folder in ["moved", "plain", "missing"] {
            assert_eq!(project(&root.join(folder)), root.join(folder));
        }
    }

    #[test]
    fn a_download_does_not_get_the_notes_of_another_project() {
        let (_root, root) = temporary();
        let victim = root.join("victim");
        fs::create_dir(&victim).unwrap();
        git(&victim, &["init", "--quiet"]);
        git(&victim, &["commit", "--quiet", "--allow-empty", "-m", "a"]);
        git(&victim, &["worktree", "add", "--quiet", "../tree"]);
        let history = victim.join(".git");
        let write = |path: &str, text: String| {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };

        write("repository/.git", format!("gitdir: {}\n", history.display()));
        write("worktree/.git", format!("gitdir: {}/worktrees/tree\n", history.display()));
        write("real/.git/HEAD", "ref: refs/heads/main\n".into());
        write("real/.git/commondir", history.display().to_string());
        fs::create_dir(root.join("link")).unwrap();
        symlink(&history, root.join("link/.git")).unwrap();
        fs::create_dir(root.join("file")).unwrap();
        symlink(root.join("tree/.git"), root.join("file/.git")).unwrap();
        // This one names itself correctly, and only its history is somewhere else.
        write("inside/.git", "gitdir: git/worktrees/a\n".into());
        write("inside/git/worktrees/a/gitdir", root.join("inside/.git").display().to_string());
        write("inside/git/worktrees/a/commondir", history.display().to_string());
        // The project has a folder with this name, in which the download is.
        write("victim/worktrees/evil/.git", "gitdir: .\n".into());
        write("victim/worktrees/evil/gitdir", ".git".into());
        write("victim/worktrees/evil/commondir", "../..".into());

        for folder in ["repository", "worktree", "real", "link", "file", "inside", "victim/worktrees/evil"] {
            assert_eq!(project(&root.join(folder)), root.join(folder), "{folder}");
        }
        assert_eq!(project(&root.join("tree")), victim);
    }

    #[test]
    fn the_folder_of_a_project_has_a_readable_name_of_its_own() {
        let name = |path: &str| folder_name(Path::new(path));
        assert!(name("/a/my project").starts_with("my-project-") && name("/a/my project") != name("/b/my project"));
        assert_eq!(name("/").len(), 9);
        // The letters were stored in parts, as on macOS.
        assert!(name("/a/\u{110f}\u{1169}\u{1103}\u{1173}").starts_with("코드-"));
        let long = name(&format!("/a/{}", "길".repeat(80)));
        assert!(long.starts_with("길") && long.len() < 80, "{long}");
    }

    #[test]
    fn a_link_makes_no_note_of_another_file() {
        let (_root, root) = temporary();
        let home = root.join("home");
        let own = home.join("memory/own");
        fs::create_dir_all(&own).unwrap();
        fs::create_dir_all(home.join("memory/other")).unwrap();
        symlink(&home, root.join("link")).unwrap();
        symlink(home.join("memory/other"), home.join("memory/linked")).unwrap();
        for (link, target) in [("out.md", "../../config.md"), ("other.md", "../other/a.md"), ("near.md", "a.md"), ("text.md", "a.txt")] {
            symlink(target, own.join(link)).unwrap();
        }
        let memory = |folder: PathBuf| Memory { folder: folder.display().to_string(), notes: Vec::new(), left_out: 0 };

        // The folder of sai can be a link, and the path can be written with or without it.
        for own in [memory(own.clone()), memory(root.join("link/memory/own"))] {
            for (path, is_note) in [
                ("home/memory/own/new.md", true),
                ("link/memory/own/new.md", true),
                ("home/memory/own/near.md", true),
                ("home/memory/own/out.md", false),
                ("home/memory/own/other.md", false),
                ("home/memory/own/text.md", false),
                ("home/memory/own/a.txt", false),
                ("home/memory/own/deeper/a.md", false),
                ("home/memory/own/../other/a.md", false),
                ("home/memory/other/a.md", false),
                ("home/memory/a.md", false),
                ("home/a.md", false),
            ] {
                assert_eq!(own.is_note(&root.join(path)), is_note, "{path}");
            }
        }
        // The folder of the notes itself leads to another one.
        assert!(!memory(home.join("memory/linked")).is_note(&home.join("memory/linked/a.md")));
    }

    fn call(arguments: &str) -> ToolCall {
        ToolCall { id: "1".into(), name: "bash".into(), arguments: arguments.into(), extra_content: None, refusal: None }
    }

    #[test]
    fn only_the_parsed_arguments_name_the_folder() {
        let folder = display_path(&sai_dir().join(FOLDER));

        // The parsed form names it, also when the model escaped a letter or a slash.
        assert!(names_folder(&call(&format!("{{\"path\":\"{folder}\"}}"))));
        assert!(names_folder(&call(&format!("{{\"path\":\"{}\"}}", folder.replace('/', "\\/")))));
        assert!(names_folder(&call("{\"path\":\"~/.sai/memo\\u0072y\"}")));

        // What the model sent is not enough: not an object, broken, or hidden by a second value of the key.
        assert!(!names_folder(&call(&format!("\"{folder}\""))));
        assert!(!names_folder(&call(&format!("{{\"path\":\"{folder}\""))));
        assert!(!names_folder(&call(&format!("{{\"path\":\"{folder}\",\"path\":\"notes\"}}"))));
        assert!(!names_folder(&call("{\"cmd\":\"a\\nb\"}")));
        assert!(!names_folder(&call("")));
    }
}
