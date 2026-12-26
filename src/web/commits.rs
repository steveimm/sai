use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use hyper::StatusCode;
use serde::{Deserialize, Serialize};

use crate::web::api::Failure;
use crate::web::git::{read, state_now};
use crate::web::project::Project;

/// How many of the latest commits the page shows.
const MAX_COMMITS: &str = "20";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Commit {
    pub id: String,
    pub subject: String,
    pub author: String,
    /// In seconds since 1970.
    pub time: i64,
    /// Always true without a remote repository.
    pub is_pushed: bool,
}

#[derive(Deserialize)]
pub struct Message {
    pub message: String,
}

#[derive(Deserialize)]
pub struct Latest {
    /// The commit that the page shows as the latest one.
    pub id: String,
}

/// The message of the commit that was undone.
#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Undone {
    pub message: String,
}

pub async fn latest(folder: &Path, published: Option<&str>) -> Result<Vec<Commit>, Failure> {
    let log = ["log", "-z", "--no-show-signature", "--encoding=UTF-8", "--format=%H%n%at%n%an%n%s", "-n", MAX_COMMITS];
    let unpushed = async {
        match published {
            Some(published) => read(folder, ["rev-list", "-n", MAX_COMMITS, "HEAD", "--not", published]).await,
            None => Ok(String::new()),
        }
    };
    let (log, unpushed) = tokio::join!(read(folder, log), unpushed);
    let unpushed: HashSet<String> = unpushed?.lines().map(String::from).collect();
    let commit = |entry: &str| {
        let mut lines = entry.splitn(4, '\n').map(String::from);
        let (id, time, author, subject) = (lines.next()?, lines.next()?, lines.next()?, lines.next()?);
        Some(Commit { is_pushed: !unpushed.contains(&id), id, subject, author, time: time.parse().ok()? })
    };
    Ok(log?.split('\0').filter_map(commit).collect())
}

pub async fn commit(project: Arc<Project>, Message { message }: Message) -> Result<(), Failure> {
    let _index = project.repository.index.lock().await;
    project.repository.change(project.folder(), ["commit", "--quiet", "--file=-"], &message).await.map(drop)
}

/// Removes the latest commit and keeps its changes staged.
pub async fn undo(project: Arc<Project>, Latest { id }: Latest) -> Result<Undone, Failure> {
    let _index = project.repository.index.lock().await;
    let (folder, repository) = (project.folder(), &project.repository);
    let newer = async || read(folder, ["rev-parse", "HEAD"]).await.map(|latest| latest.trim_end() != id);
    let refuse = |reason: &str| Failure::new(StatusCode::CONFLICT, reason);
    if newer().await? {
        return Err(refuse("There is a newer commit."));
    }
    // The latest commit can belong to another branch in a rebase, and git itself refuses this only while there is a conflict.
    let state = state_now(folder).await?;
    if state.unfinished.is_some() || state.files.iter().any(|file| file.changed == Some('!')) {
        return Err(refuse("git is in the middle of something, such as a merge or a rebase. Finish it first."));
    }

    // A shallow clone has no more than its latest commits, but each one names those before it.
    let commit = read(folder, ["cat-file", "commit", &id]).await?;
    let (header, message) = commit.split_once("\n\n").unwrap_or((&commit, ""));
    let parents: Vec<&str> = header.lines().filter_map(|line| line.strip_prefix("parent ")).collect();
    // git compares the ID at the moment of the change. `git reset` would remove a commit that sai has made since then.
    let undone = match parents[..] {
        [] => {
            let branch = read(folder, ["symbolic-ref", "HEAD"]).await?;
            repository.change(folder, ["update-ref", "-d", branch.trim_end(), &id], "").await
        }
        [parent] => repository.change(folder, ["update-ref", "-m", "reset: moving to HEAD~1", "HEAD", parent, &id], "").await,
        // Its commit would come back with one parent, and the other branch would no longer count as merged.
        _ => return Err(refuse("The latest commit is a merge.")),
    };
    match undone {
        Err(_) if newer().await? => Err(refuse("There is a newer commit.")),
        undone => undone.map(|_| Undone { message: message.trim_end().into() }),
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::web::changes::tests::*;

    #[tokio::test]
    async fn undo_waits_for_the_end_of_a_rebase() {
        let trial = Trial::new("work");
        trial.write("a", "base\n");
        trial.commit_all("Start");
        trial.git(&["switch", "-qc", "topic"]);
        trial.write("a", "topic\n");
        trial.commit_all("Topic");
        trial.git(&["switch", "-q", "main"]);
        trial.write("a", "main\n");
        trial.commit_all("Main");

        for command in ["rebase", "cherry-pick"] {
            trial.git(&["switch", "-q", if command == "rebase" { "topic" } else { "main" }]);
            assert!(trial.fails(&[command, if command == "rebase" { "main" } else { "topic" }]));
            assert_eq!(trial.shown().await, " | ! a");
            assert_eq!(trial.undo().await.unwrap_err(), UNFINISHED);
            trial.write("a", "both\n");
            trial.stage(&["a"]).await;
            assert_eq!(trial.undo().await.unwrap_err(), UNFINISHED);
            assert_eq!(trial.git(&["log", "-1", "--format=%s"]), "Main");
            trial.git(&[command, "--abort"]);
        }

        // Nothing but the conflict tells of a stash.
        trial.write("a", "stashed\n");
        trial.git(&["stash", "-q"]);
        trial.write("a", "other\n");
        trial.commit_all("Other");
        assert!(trial.fails(&["stash", "pop"]));
        assert_eq!(trial.undo().await.unwrap_err(), UNFINISHED);
        trial.git(&["reset", "-q", "--hard"]);
        assert_eq!(trial.undo().await.unwrap(), "Other");
    }

    #[tokio::test]
    async fn an_error_shows_what_git_and_its_hooks_say() {
        let trial = Trial::new("work");
        trial.write("a", "one\n");
        trial.git(&["add", "a"]);
        trial.hook("pre-commit", "echo first; printf '\\033[31mThe tests fail.\\033[0m\\n' >&2; exit 1");
        assert_eq!(trial.commit("Start").await.unwrap_err(), "first\nThe tests fail.");
        trial.hook("pre-commit", "exit 1");
        assert_eq!(trial.commit("Start").await.unwrap_err(), "git has ended with exit code 1.");

        // A hook can use patterns.
        trial.hook("pre-commit", "git diff --cached --name-only -- '*' | grep -x a || exit 1");
        trial.commit("Start").await.unwrap();
        trial.undo().await.unwrap();

        // What a hook leaves running does not hold up the commit.
        trial.hook("pre-commit", "sleep 60 &");
        let started = std::time::Instant::now();
        assert!(trial.commit(" \n").await.unwrap_err().contains("empty commit message"));
        trial.commit("Start").await.unwrap();
        assert!(started.elapsed().as_secs() < 30);
        assert!(trial.push().await.unwrap_err().contains("No configured push destination"));
    }

    #[tokio::test]
    async fn undo_never_loses_a_commit() {
        let trial = Trial::new("work");
        for text in ["one", "two", "three"] {
            trial.write("a", text);
            trial.commit_all(text);
        }
        let old = Latest { id: trial.git(&["rev-parse", "HEAD~1"]) };
        assert_eq!(undo(trial.project.clone(), old).await.err().unwrap().error, "There is a newer commit.");
        assert_eq!(trial.undo().await.unwrap(), "three");
        assert_eq!((trial.shown().await.as_str(), trial.list().await.commits.len()), ("M a | ", 2));

        // The commit before the latest one is missing, but the latest one is not the first.
        let shallow = trial.root.path().join("shallow");
        git_in(trial.root.path(), &["clone", "-q", "--depth", "1", &format!("file://{}/work", trial.root.path().display()), "shallow"]);
        let project = Arc::new(Project::new(shallow.clone()).unwrap());
        let latest = Latest { id: git_in(&shallow, &["rev-parse", "HEAD"]) };
        assert!(undo(project, latest).await.err().unwrap().error.contains("nonexistent object"));
        assert_eq!(git_in(&shallow, &["log", "--format=%s"]), "two");

        // A commit can come between the look at the latest one and its undo, so git has to compare it itself.
        let (seen, before) = (trial.git(&["rev-parse", "HEAD"]), trial.git(&["rev-parse", "HEAD~1"]));
        trial.git(&["commit", "-qm", "Of sai"]);
        let args = ["update-ref", "HEAD", &before, &seen];
        assert!(trial.project.repository.change(trial.project.folder(), args, "").await.unwrap_err().error.contains("but expected"));
        assert_eq!(trial.git(&["log", "-1", "--format=%s"]), "Of sai");

        // Without a branch, the first commit has no other place to go back to.
        trial.git(&["checkout", "-q", "--force", "--detach", "HEAD~2"]);
        assert!(trial.undo().await.unwrap_err().contains("HEAD"));
        assert_eq!(trial.git(&["log", "--format=%s"]), "one");
    }
}
