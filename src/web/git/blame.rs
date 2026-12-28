use std::collections::HashMap;
use std::ffi::OsStr;
use std::sync::Arc;

use serde::Serialize;

use crate::web::api::Failure;
use crate::web::files::Location;
use crate::web::git::{Place, in_time, output_of};
use crate::web::project::Project;
use crate::web::work;

/// The page asks for no file with more than 500,000 characters, and each line has some words about its commit.
const MAX_OUTPUT: u64 = 64 << 20;

/// Which commit has changed each line of a file last, in the version of the latest commit.
#[derive(Debug, Default, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Blame {
    /// This version. The page finds the lines that are different now.
    text: String,
    commits: Vec<LastChange>,
    /// The place of its commit in `commits`, for each line.
    lines: Vec<usize>,
}

#[derive(Debug, Default, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct LastChange {
    subject: String,
    author: String,
    /// In seconds since 1970.
    time: i64,
}

/// None when the latest commit does not have the file.
pub async fn blame(project: Arc<Project>, Location { path }: Location) -> Result<Option<Blame>, Failure> {
    let file = work::on_disk(move || project.resolve(&path)).await?;
    let (Some(folder), Some(name)) = (file.parent(), file.file_name()) else { return Ok(None) };
    // From the folder of the file, git finds the repository that has it, such as a submodule.
    // A converter in its config would run a program and give another text.
    let args = ["blame", "--no-textconv", "--porcelain", "--encoding=UTF-8", "HEAD", "--"].map(OsStr::new).into_iter().chain([name]);
    let output = in_time(output_of(Place::from(folder), args, MAX_OUTPUT)).await;
    Ok(output.ok().filter(|output| (output.len() as u64) < MAX_OUTPUT).map(|output| parse(&output)))
}

/// Each line comes with the ID of its commit in front and its text behind a tab. What git says about a commit is only at its first line.
fn parse(output: &[u8]) -> Blame {
    let mut blame = Blame::default();
    let Some(output) = output.strip_suffix(b"\n") else { return blame };
    let mut known = HashMap::new();
    let mut is_start = true;
    for line in output.split(|byte| *byte == b'\n') {
        let line = String::from_utf8_lossy(line);
        if let Some(text) = line.strip_prefix('\t') {
            blame.text.extend([text, "\n"]);
            is_start = true;
        } else if is_start {
            let id = line.split(' ').next().unwrap_or_default().to_string();
            let commit = *known.entry(id).or_insert(blame.commits.len());
            if commit == blame.commits.len() {
                blame.commits.push(LastChange::default());
            }
            blame.lines.push(commit);
            is_start = false;
        } else if let (Some((name, value)), Some(commit)) = (line.split_once(' '), blame.commits.last_mut()) {
            match name {
                "author" => commit.author = value.into(),
                "author-time" => commit.time = value.parse().unwrap_or_default(),
                "summary" => commit.subject = value.into(),
                _ => {}
            }
        }
    }
    blame
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::web::git::changes::tests::*;

    /// The lines of a file with the subjects of their commits, such as `one: First`.
    async fn lines_of(trial: &Trial, path: &str) -> Vec<String> {
        let blame = blame(trial.project.clone(), Location { path: path.into() }).await.unwrap();
        let Some(Blame { text, commits, lines }) = blame else { return vec!["none".into()] };
        assert_eq!(text.split_terminator('\n').count(), lines.len());
        assert!(commits.iter().all(|commit| commit.author == "Ann" && commit.time > 1_700_000_000));
        text.split_terminator('\n').zip(lines).map(|(line, commit)| format!("{line}: {}", commits[commit].subject)).collect()
    }

    #[tokio::test]
    async fn each_line_has_the_commit_that_has_changed_it_last() {
        // The project is only a part of its repository.
        let trial = Trial::new("work/part");
        trial.write("a ü", "one\ntwo\n\n\tthree\r\n");
        trial.commit_all("First");
        trial.write("a ü", "one\n2\n\n\tthree\r\nsummary four");
        trial.commit_all("Second ü");
        let committed = ["one: First", "2: Second ü", ": First", "\tthree\r: First", "summary four: Second ü"];
        assert_eq!(lines_of(&trial, "a ü").await, committed);

        // What is not in a commit yet changes nothing, and a new file has none.
        trial.write("a ü", "all new\n");
        trial.write("new", "x\n");
        symlink("a ü", trial.project.folder().join("link")).unwrap();
        assert_eq!(lines_of(&trial, "a ü").await, committed);
        assert_eq!(lines_of(&trial, "link").await, committed);
        assert_eq!(lines_of(&trial, "new").await, ["none"]);

        let module = trial.project.folder().join("module");
        init(&module);
        trial.write("module/b", "inside\n");
        git_in(&module, &["add", "."]);
        git_in(&module, &["commit", "-qm", "Inside"]);
        assert_eq!(lines_of(&trial, "module/b").await, ["inside: Inside"]);
        assert!(blame(trial.project.clone(), Location { path: "../a".into() }).await.is_err());
    }

    #[tokio::test]
    async fn a_folder_without_a_commit_has_nothing_to_show() {
        let trial = Trial::without_git();
        trial.write("a", "one\n");
        assert_eq!(lines_of(&trial, "a").await, ["none"]);
        init(trial.project.folder());
        assert_eq!(lines_of(&trial, "a").await, ["none"]);

        // In an empty file, each line is new, and none has a commit.
        trial.write("a", "");
        trial.commit_all("Empty");
        assert_eq!(lines_of(&trial, "a").await, [""; 0]);
    }
}
