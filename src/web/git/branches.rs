use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use hyper::StatusCode;
use serde::{Deserialize, Serialize};

use crate::web::api::{Failure, Nothing};
use crate::web::git::{read, state_now};
use crate::web::project::Project;

/// How many of the last switches tell which branches were used last.
const MAX_SWITCHES: &str = "200";
/// The fields of a branch, separated by a character that no name can have.
const FIELDS: &str = "--format=%(refname)%00%(HEAD)%00%(upstream)%00%(worktreepath)%00%(symref)";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Branches {
    /// The current one comes first, then the others that were used last, and then those that are only in a remote repository.
    branches: Vec<Branch>,
    has_remote: bool,
}

#[derive(Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Branch {
    name: String,
    /// The remote repository, when there is no local branch for it yet.
    remote: Option<String>,
    is_current: bool,
    /// The folder of another worktree that uses it.
    used_in: Option<String>,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Target {
    name: String,
    remote: Option<String>,
}

#[derive(Deserialize)]
pub struct New {
    name: String,
}

pub async fn list(project: Arc<Project>, _: Nothing) -> Result<Branches, Failure> {
    let folder = project.folder();
    let refs = ["for-each-ref", "--sort=-committerdate", FIELDS, "refs/heads", "refs/remotes"];
    let moves = ["log", "-g", "-n", MAX_SWITCHES, "--no-show-signature", "--grep-reflog=^checkout: moving", "--format=%gs", "HEAD", "--"];
    let (state, refs, remotes, moves) =
        tokio::join!(project.repository.state(folder), read(folder, refs), read(folder, ["remote"]), read(folder, moves));
    let (state, refs, remotes) = (state?, refs?, remotes?);
    // There are none before the first commit.
    let moves = moves.unwrap_or_default();

    // Such as "checkout: moving from one to other". No name has a space.
    let names = moves.lines().flat_map(|line| line.rsplit(' ').step_by(2).take(2));
    let mut last_used = HashMap::new();
    for (index, name) in names.enumerate() {
        last_used.entry(name).or_insert(index);
    }

    let (mut local, mut known, mut remote) = (Vec::new(), HashSet::new(), Vec::new());
    for line in refs.lines() {
        let [full, head, upstream, folder_of, symref] = line.split('\0').collect::<Vec<_>>()[..] else { continue };
        if let Some(name) = full.strip_prefix("refs/heads/") {
            let is_current = head == "*";
            let used_in = (!is_current && !folder_of.is_empty()).then(|| folder_of.into());
            known.extend([full, upstream]);
            local.push(Branch { name: name.into(), is_current, used_in, remote: None });
        } else if symref.is_empty() {
            remote.push(full);
        }
    }
    // A branch without a commit is no ref yet.
    if let Some(name) = state.branch.filter(|_| state.commit.is_none()) {
        local.push(Branch { name, is_current: true, ..Branch::default() });
    }
    // This keeps the order of the commits for those that were never used here.
    local.sort_by_key(|branch| (!branch.is_current, last_used.get(&*branch.name).copied().unwrap_or(usize::MAX)));

    let only_remote = remote.into_iter().filter(|full| !known.contains(full)).filter_map(|full| {
        // The name of a remote repository can have a slash too.
        let parts = |remote: &str| Some((remote.to_string(), full.strip_prefix(&format!("refs/remotes/{remote}/"))?.to_string()));
        let (remote, name) = remotes.lines().filter_map(parts).max_by_key(|(remote, _)| remote.len())?;
        let has_local = known.contains(&*format!("refs/heads/{name}"));
        (!has_local).then(|| Branch { name, remote: Some(remote), ..Branch::default() })
    });
    let only_remote: Vec<_> = only_remote.collect();
    Ok(Branches { branches: local.into_iter().chain(only_remote).collect(), has_remote: !remotes.is_empty() })
}

/// Goes to a branch that exists. For one of a remote repository, this creates the local one that follows it.
pub async fn switch(project: Arc<Project>, Target { name, remote }: Target) -> Result<(), Failure> {
    let _index = project.repository.index.lock().await;
    let folder = project.folder();
    let full = match &remote {
        Some(remote) => format!("refs/remotes/{remote}/{name}"),
        None => format!("refs/heads/{name}"),
    };
    // Otherwise git could take the name for something else, such as `-` for the branch before this one.
    if read(folder, ["show-ref", "--verify", "--", &full]).await.is_err() {
        project.repository.look();
        return Err(Failure::new(StatusCode::NOT_FOUND, format!("There is no branch \"{name}\" any more.")));
    }

    // git itself only warns, and the page has no list in which this commit would still be.
    let state = state_now(folder).await?;
    if state.branch.is_none() && state.unfinished.is_none() {
        let lost = ["rev-list", "-n", "1", "HEAD", "--not", "--branches", "--tags", "--remotes"];
        if !read(folder, lost).await?.is_empty() {
            return Err(Failure::new(StatusCode::CONFLICT, "The latest commit is on no branch. Create one for it first."));
        }
    }

    let args = match remote {
        Some(_) => vec!["--track", "-c", &name, &full],
        None => vec!["--no-guess", "--", &name],
    };
    // Without this option, git overwrites ignored files that the other branch has, such as `.env`, and says nothing.
    project.repository.change(folder, [&["switch", "--no-overwrite-ignore"], &args[..]].concat(), "").await.map(drop)
}

/// Makes a branch from the current commit and goes to it.
pub async fn create(project: Arc<Project>, New { name }: New) -> Result<(), Failure> {
    let _index = project.repository.index.lock().await;
    let folder = project.folder();
    // `git switch` alone would also take `@{-1}` for the name of the branch before this one.
    if read(folder, ["check-ref-format", &format!("refs/heads/{name}")]).await.is_err() {
        return Err(Failure::new(StatusCode::BAD_REQUEST, format!("\"{name}\" cannot be the name of a branch.")));
    }
    project.repository.change(folder, ["switch", "-c", &name], "").await.map(drop)
}

/// Reads what is new in the remote repository, and changes no branch.
pub async fn fetch(project: Arc<Project>, _: Nothing) -> Result<(), Failure> {
    project.repository.change(project.folder(), ["fetch"], "").await.map(drop)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::web::git::changes::tests::{Trial, git_in};

    async fn shown(trial: &Trial) -> String {
        let branches = list(trial.project.clone(), Nothing {}).await.unwrap().branches;
        let name = |branch: &Branch| {
            let mark = if branch.is_current { "*" } else { "" };
            let remote = branch.remote.iter().map(|remote| format!(" of {remote}")).collect::<String>();
            format!("{mark}{}{remote}{}", branch.name, if branch.used_in.is_some() { " elsewhere" } else { "" })
        };
        branches.iter().map(name).collect::<Vec<_>>().join(", ")
    }

    async fn go(trial: &Trial, name: &str, remote: Option<&str>) -> Result<(), String> {
        let target = Target { name: name.into(), remote: remote.map(String::from) };
        switch(trial.project.clone(), target).await.map_err(|failure| failure.error)
    }

    async fn make(trial: &Trial, name: &str) -> Result<(), String> {
        create(trial.project.clone(), New { name: name.into() }).await.map_err(|failure| failure.error)
    }

    #[tokio::test]
    async fn a_name_is_never_something_else() {
        let trial = Trial::new("work");
        // A repository without a commit has only a branch that is not there yet.
        assert_eq!(shown(&trial).await, "*main");
        trial.write("a", "one\n");
        trial.commit_all("One");
        for name in ["-odd", "HEAD~1", "@{-1}", "-", "a b", "", "a..b", "refs/heads/main\nx"] {
            assert!(make(&trial, name).await.is_err(), "{name}");
        }
        make(&trial, "feat/one").await.unwrap();
        trial.git(&["update-ref", "refs/heads/-f", "HEAD"]);
        trial.git(&["tag", "v1"]);
        trial.git(&["branch", "v1"]);
        assert_eq!(shown(&trial).await, "*feat/one, main, -f, v1");

        // None of these is a branch, but git knows them all.
        for name in ["-", "@{-1}", "HEAD", "refs/heads/main", "main~0", "", "--detach", "gone"] {
            assert_eq!(go(&trial, name, None).await.unwrap_err(), format!("There is no branch \"{name}\" any more."));
        }
        for name in ["-f", "v1", "main"] {
            go(&trial, name, None).await.unwrap();
            assert_eq!(trial.git(&["symbolic-ref", "HEAD"]), format!("refs/heads/{name}"));
        }
        assert_eq!(shown(&trial).await, "*main, v1, -f, feat/one");
        assert!(make(&trial, "main").await.unwrap_err().contains("already exists"));
    }

    #[tokio::test]
    async fn a_switch_overwrites_nothing() {
        let trial = Trial::new("work");
        trial.write("a", "one\n");
        trial.commit_all("One");
        make(&trial, "other").await.unwrap();
        trial.write("a", "two\n");
        trial.write("new", "theirs\n");
        trial.write("secret", "theirs\n");
        trial.commit_all("Two");
        go(&trial, "main", None).await.unwrap();
        trial.write(".gitignore", "secret\n");
        trial.commit_all("Ignore");

        let text = |path: &str| fs::read_to_string(trial.project.folder().join(path)).unwrap();
        for path in ["a", "new", "secret"] {
            trial.write(path, "mine\n");
            let error = go(&trial, "other", None).await.unwrap_err();
            assert!(error.contains("would be overwritten") && error.contains(path), "{error}");
            assert_eq!((text(path).as_str(), trial.git(&["symbolic-ref", "HEAD"]).as_str()), ("mine\n", "refs/heads/main"));
            fs::remove_file(trial.project.folder().join(path)).unwrap();
            trial.git(&["restore", "."]);
        }
        // What is in no way goes along.
        trial.write("mine", "mine\n");
        go(&trial, "other", None).await.unwrap();
        assert_eq!((text("a").as_str(), text("mine").as_str()), ("two\n", "mine\n"));
    }

    #[tokio::test]
    async fn a_commit_without_a_branch_is_not_left_behind() {
        let trial = Trial::new("work");
        trial.write("a", "one\n");
        trial.commit_all("One");
        trial.git(&["checkout", "-q", "--detach"]);
        go(&trial, "main", None).await.unwrap();

        trial.git(&["checkout", "-q", "--detach"]);
        trial.write("a", "two\n");
        trial.commit_all("Two");
        let error = go(&trial, "main", None).await.unwrap_err();
        assert_eq!(error, "The latest commit is on no branch. Create one for it first.");
        assert_eq!(trial.git(&["log", "-1", "--format=%s"]), "Two");
        make(&trial, "kept").await.unwrap();
        go(&trial, "main", None).await.unwrap();
        assert_eq!(shown(&trial).await, "*main, kept");
    }

    #[tokio::test]
    async fn a_remote_branch_gets_a_local_one_that_follows_it() {
        let trial = Trial::new("work");
        trial.write("a", "one\n");
        trial.commit_all("One");
        // One of the remote repositories has a slash in its name, and both have the same branches.
        for remote in ["origin", "team/x"] {
            let path = trial.root.path().join(remote);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            git_in(trial.root.path(), &["init", "-q", "--bare", "-b", "main", remote]);
            trial.git(&["remote", "add", remote, &path.display().to_string()]);
            trial.git(&["push", "-q", remote, "main", "main:feat/one", "main:mine"]);
        }
        trial.git(&["remote", "set-head", "origin", "main"]);
        trial.git(&["branch", "-q", "--track", "own", "origin/mine"]);
        let all = shown(&trial).await;
        assert!(all.starts_with("*main, own, "), "{all}");
        assert_eq!(all.matches(" of ").count(), 3, "{all}");
        for name in ["feat/one of origin", "feat/one of team/x", "mine of team/x"] {
            assert!(all.contains(name), "{all}");
        }

        go(&trial, "feat/one", Some("team/x")).await.unwrap();
        assert_eq!(trial.git(&["rev-parse", "--abbrev-ref", "@{upstream}"]), "team/x/feat/one");
        let all = shown(&trial).await;
        assert!(all.starts_with("*feat/one, main, own") && !all.contains("feat/one of"), "{all}");
        // The page can still show it, and git does not take the local one instead.
        assert!(go(&trial, "feat/one", Some("origin")).await.unwrap_err().contains("already exists"));
        assert!(go(&trial, "one", Some("origin")).await.unwrap_err().contains("There is no branch"));

        // Another computer has a new one.
        trial.git(&["push", "-q", "origin", "main:later"]);
        trial.git(&["update-ref", "-d", "refs/remotes/origin/later"]);
        go(&trial, "main", None).await.unwrap();
        assert!(!shown(&trial).await.contains("later"));
        fetch(trial.project.clone(), Nothing {}).await.unwrap();
        assert!(shown(&trial).await.contains("later of origin"));
    }

    #[tokio::test]
    async fn git_refuses_a_switch_in_the_middle_of_something() {
        let trial = Trial::new("work");
        trial.write("a", "one\n");
        trial.commit_all("One");
        trial.git(&["branch", "used"]);
        let folder = trial.root.path().join("second").display().to_string();
        trial.git(&["worktree", "add", "-q", &folder, "used"]);
        assert_eq!(shown(&trial).await, "*main, used elsewhere");
        assert!(go(&trial, "used", None).await.unwrap_err().contains("already used by worktree"));

        make(&trial, "other").await.unwrap();
        trial.write("a", "two\n");
        trial.commit_all("Two");
        go(&trial, "main", None).await.unwrap();
        trial.write("a", "three\n");
        trial.commit_all("Three");
        for (command, doing) in [("merge", "merging"), ("rebase", "rebasing"), ("cherry-pick", "cherry-picking")] {
            assert!(trial.fails(&[command, "other"]));
            assert_eq!(trial.project.repository.state(trial.project.folder()).await.unwrap().unfinished, Some(doing));
            assert!(go(&trial, "other", None).await.is_err());
            trial.git(&[command, "--abort"]);
        }
        trial.git(&["checkout", "-q", "--detach"]);
        assert_eq!(shown(&trial).await, "main, other, used elsewhere");
        make(&trial, "from here").await.unwrap_err();
        make(&trial, "here").await.unwrap();
        assert_eq!(shown(&trial).await, "*here, main, other, used elsewhere");
    }
}
