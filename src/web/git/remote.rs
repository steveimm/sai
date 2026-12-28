use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::web::api::Failure;
use crate::web::git::changes::{LITERAL, kind_of, result};
use crate::web::git::{ShownBranch, State, failure, other_branch, paths_in, read, read_bytes, shown, state_now};
use crate::web::project::Project;
use crate::web::work;

/// `git ls-files` takes paths only as arguments.
const MAX_ARGUMENTS: usize = 1000;

/// The first push of a branch sets its upstream.
pub async fn push(project: Arc<Project>, wanted: ShownBranch) -> Result<(), Failure> {
    project.repository.check_branch(project.folder(), &wanted).await?;
    project.repository.change(project.folder(), ["-c", "push.autoSetupRemote=true", "push"], "").await.map(drop)
}

/// Creates the branch in the remote repository at its last commit that is there already, so the new ones wait for a push.
pub async fn publish(project: Arc<Project>, wanted: ShownBranch) -> Result<(), Failure> {
    let (folder, repository) = (project.folder(), &project.repository);
    repository.check_branch(folder, &wanted).await?;
    let is_published = async || state_now(folder).await.map(|state| state.ahead_behind.is_some());
    // The page can still show the button for a moment, and what waits for a push must not go with a second click.
    if is_published().await? {
        return Ok(());
    }
    let base = match &wanted.branch {
        Some(branch) => base_of(folder, branch).await?.map(|(remote, commit)| (branch, remote, commit)),
        None => None,
    };
    let Some((branch, remote, commit)) = base else { return push(project, wanted).await };

    let place = format!("refs/heads/{branch}");
    repository.change(folder, ["push", &remote, &format!("{commit}:{place}")], "").await?;
    // git sets the upstream only for a push of the branch itself.
    repository.change(folder, ["config", &format!("branch.{branch}.remote"), &remote], "").await?;
    repository.change(folder, ["config", &format!("branch.{branch}.merge"), &place], "").await?;
    // A clone of a single branch keeps nothing about others, so git could never say what is new.
    if is_published().await? { Ok(()) } else { push(project, wanted).await }
}

/// The remote repository for a new branch, and the last commit of the branch that is there.
/// None when all of it has to be pushed at once, or nothing is new.
async fn base_of(folder: &Path, branch: &str) -> Result<Option<(String, String)>, Failure> {
    // It has an upstream, which git does not know yet or any more.
    if read(folder, ["config", &format!("branch.{branch}.merge")]).await.is_ok() {
        return Ok(None);
    }
    let place = format!("refs/heads/{branch}");
    let chosen = read(folder, ["for-each-ref", "--format=%(push:remotename)", &place]).await?;
    let all = read(folder, ["remote"]).await?;
    // Without a choice in the config, git takes the only one, or else this name.
    let remote = match (chosen.trim(), all.trim()) {
        ("", only) if only.lines().count() == 1 => only,
        ("", _) => "origin",
        (chosen, _) => chosen,
    };
    // A push goes to a branch with another name then.
    if read(folder, ["config", &format!("remote.{remote}.push")]).await.is_ok() {
        return Ok(None);
    }

    let known = format!("--remotes={remote}");
    let new = read(folder, ["rev-list", "--first-parent", "--parents", &place, "--not", &known]).await?;
    let base = new.lines().last().and_then(|oldest| oldest.split(' ').nth(1));
    Ok(base.map(|commit| (remote.into(), commit.into())))
}

/// Does what the config says about a pull. A conflict is left to the user, as an error and in the list of changes.
pub async fn pull(project: Arc<Project>, wanted: ShownBranch) -> Result<(), Failure> {
    let (folder, repository) = (project.folder(), &project.repository);
    repository.check_branch(folder, &wanted).await?;
    let started = state_now(folder).await?;
    // The remote repository can take long to answer, and all other actions would wait for that.
    repository.change(folder, ["fetch"], "").await?;
    let _index = repository.index.lock().await;
    let state = state_now(folder).await?;
    if (&state.branch, &state.upstream) != (&started.branch, &started.upstream) {
        return Err(other_branch());
    }
    if let Some(path) = ignored_in_the_way(folder, &state).await? {
        return Err(failure(format!("The pull would replace {}, which git ignores here, so nothing was pulled.", shown(&path))));
    }

    let output = repository.change(folder, ["pull"], "").await?;
    // It can still have a conflict with changes that it has stashed before, and only its output says where they are.
    let after = state_now(folder).await?;
    if after.files.iter().any(|file| file.changed == Some('!')) {
        return Err(failure(output));
    }
    // sai does not wait for the lock, and git asks the remote repository once more.
    let is_other = after.branch != started.branch;
    result(is_other.then(|| "The branch was switched during the pull. Look at the latest commits of both.".into()))
}

/// A pull and then a push. What the pull has not finished is not pushed.
pub async fn sync(project: Arc<Project>, ShownBranch { branch }: ShownBranch) -> Result<(), Failure> {
    pull(project.clone(), ShownBranch { branch: branch.clone() }).await?;
    // Without anything to push, git would only ask for the credentials once more.
    let is_done = state_now(project.folder()).await?.ahead_behind.is_some_and(|(ahead, _)| ahead == 0);
    if is_done { Ok(()) } else { push(project, ShownBranch { branch }).await }
}

/// An ignored file that a pull would replace or delete. git has no option against it, as it has for a switch.
async fn ignored_in_the_way(folder: &Path, state: &State) -> Result<Option<PathBuf>, Failure> {
    let (Some(branch), Some((_, 1..))) = (&state.branch, state.ahead_behind) else { return Ok(None) };
    // A merge brings what the other side has added or changed, also in a file that is out of git here.
    // A rebase starts from the other side, also with files that are only deleted here.
    let own = read(folder, ["config", &format!("branch.{branch}.rebase")]).await;
    let setting = if own.is_ok() { own } else { read(folder, ["config", "pull.rebase"]).await }.unwrap_or_default();
    let is_merge = matches!(setting.trim(), "" | "false" | "no" | "off" | "0");
    let range = if is_merge { "HEAD...@{upstream}" } else { "HEAD..@{upstream}" };
    let theirs = read_bytes(folder, ["diff", "--no-renames", "--name-only", "--diff-filter=d", "-z", range]).await?;

    // A pull changes the whole repository, and the project can be a part of it.
    let top = read_bytes(folder, ["rev-parse", "--show-toplevel"]).await?;
    let top = PathBuf::from(OsStr::from_bytes(top.strip_suffix(b"\n").unwrap_or(&top)));
    let look = {
        let top = top.clone();
        move || {
            // The file itself, files in a folder with its name, or a file in place of one of its folders.
            let in_the_way = paths_in(&theirs).filter_map(|path| {
                path.ancestors()
                    .find(|above| kind_of(&top.join(above)).is_some())
                    .filter(|found| *found == path || kind_of(&top.join(found)).is_some_and(|kind| !kind.is_dir()))
            });
            in_the_way.map(Path::to_path_buf).collect::<BTreeSet<_>>().into_iter().collect::<Vec<_>>()
        }
    };
    let in_the_way = work::on_disk(look).await;
    for paths in in_the_way.chunks(MAX_ARGUMENTS) {
        let args = [LITERAL, "ls-files", "--others", "--ignored", "--exclude-standard", "-z", "--"].map(OsStr::new);
        let ignored = read_bytes(&*top, args.into_iter().chain(paths.iter().map(|path| path.as_os_str()))).await?;
        if let Some(first) = paths_in(&ignored).next() {
            return Ok(Some(first.into()));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::web::git::changes::tests::*;
    use crate::web::git::commits::{Message, commit};

    const OTHER_BRANCH: &str = "Another branch is checked out now, so nothing was done.";

    /// A trial with a remote repository, and a clone of that for the commits of somebody else.
    async fn shared() -> (Trial, PathBuf) {
        let trial = Trial::new("work/part");
        trial.write("a", "one\n");
        trial.write("../.gitignore", ".env\ndata\nout\n");
        trial.git(&["add", "--all", ".."]);
        trial.git(&["commit", "-qm", "One"]);
        git_in(trial.root.path(), &["init", "-q", "--bare", "-b", "main", "remote"]);
        trial.git(&["remote", "add", "origin", &trial.root.path().join("remote").display().to_string()]);
        trial.push().await.unwrap();
        // The branch can have another name there.
        trial.git(&["push", "-q", "-u", "origin", "main:team/main"]);
        trial.git(&["config", "push.default", "upstream"]);
        git_in(trial.root.path(), &["clone", "-q", "-b", "team/main", "remote", "other"]);
        let other = trial.root.path().join("other");
        for (name, value) in [("user.name", "b"), ("user.email", "b@b"), ("commit.gpgsign", "false")] {
            git_in(&other, &["config", name, value]);
        }
        (trial, other)
    }

    fn theirs(other: &Path, path: &str) {
        fs::create_dir_all(other.join(path).parent().unwrap()).unwrap();
        fs::write(other.join(path), "theirs\n").unwrap();
        git_in(other, &["add", "--force", path]);
        git_in(other, &["commit", "-qm", path]);
        git_in(other, &["push", "-q"]);
    }

    #[tokio::test]
    async fn the_first_push_sets_the_upstream() {
        let trial = Trial::new("work");
        let remote = trial.root.path().join("remote");
        git_in(trial.root.path(), &["init", "-q", "--bare", "-b", "main", "remote"]);
        trial.git(&["remote", "add", "elsewhere", &remote.display().to_string()]);
        trial.write("a", "one\n");
        trial.commit_all("One");
        let pushed = async || {
            let changes = trial.list().await;
            let marks = changes.commits.iter().map(|commit| if commit.is_pushed { '✓' } else { '○' }).collect::<String>();
            (changes.upstream.unwrap_or_default(), changes.ahead, changes.behind, marks)
        };
        assert_eq!(pushed().await, (String::new(), None, 0, "○".into()));
        trial.push().await.unwrap();
        let main = String::from("elsewhere/main");
        assert_eq!(pushed().await, (main.clone(), Some(0), 0, "✓".into()));

        trial.write("a", "two\n");
        trial.commit_all("Two");
        assert_eq!(pushed().await, (main.clone(), Some(1), 0, "○✓".into()));
        // A new branch has the commits of others too.
        trial.git(&["switch", "-qc", "feature"]);
        assert_eq!(pushed().await, (String::new(), None, 0, "○✓".into()));
        trial.git(&["switch", "-q", "main"]);

        // Somebody else was faster.
        git_in(trial.root.path(), &["clone", "-q", "remote", "other"]);
        let other = trial.root.path().join("other");
        git_in(&other, &["-c", "user.name=b", "-c", "user.email=b@b", "commit", "-q", "--allow-empty", "-m", "Other"]);
        git_in(&other, &["push", "-q"]);
        let error = trial.push().await.unwrap_err();
        assert!(error.contains("[rejected]") && error.contains("fetch first"), "{error}");
        trial.git(&["fetch", "-q"]);
        assert_eq!(pushed().await, (main, Some(1), 1, "○✓".into()));

        trial.git(&["checkout", "-q", "--detach"]);
        assert_eq!(trial.list().await.branch, None);
        assert!(trial.push().await.unwrap_err().contains("not currently on a branch"));
    }

    #[tokio::test]
    async fn a_published_branch_keeps_its_new_commits_for_the_next_push() {
        let trial = Trial::new("work");
        for name in ["remote", "fork"] {
            git_in(trial.root.path(), &["init", "-q", "--bare", "-b", "main", name]);
        }
        trial.git(&["remote", "add", "elsewhere", &trial.root.path().join("remote").display().to_string()]);
        let publish = async || publish(trial.project.clone(), trial.here()).await.map_err(|failure| failure.error);
        let state = async || {
            let changes = trial.list().await;
            (changes.upstream.unwrap_or_default(), changes.ahead)
        };
        let commit = |name: &str| {
            trial.write("a", name);
            trial.commit_all(name);
        };

        // A branch needs a commit, and nothing is there yet.
        commit("One");
        publish().await.unwrap();
        assert_eq!(state().await, ("elsewhere/main".into(), Some(0)));

        trial.git(&["switch", "-qc", "team/new"]);
        commit("Two");
        commit("Three");
        // The second click of a double click changes nothing.
        for _ in 0..2 {
            publish().await.unwrap();
            assert_eq!(state().await, ("elsewhere/team/new".into(), Some(2)));
        }
        assert_eq!(trial.git(&["log", "--format=%s", "elsewhere/team/new"]), "One");
        trial.push().await.unwrap();
        assert_eq!(state().await, ("elsewhere/team/new".into(), Some(0)));

        // Without anything new, it is there as a whole.
        trial.git(&["switch", "-qc", "same"]);
        publish().await.unwrap();
        assert_eq!(state().await, ("elsewhere/same".into(), Some(0)));

        // Another repository that the user has chosen has none of the commits.
        trial.git(&["remote", "add", "fork", &trial.root.path().join("fork").display().to_string()]);
        trial.git(&["config", "remote.pushDefault", "fork"]);
        trial.git(&["switch", "-qc", "forked"]);
        publish().await.unwrap();
        assert_eq!(state().await, ("fork/forked".into(), Some(0)));

        // Without the names of other branches, git does not know what is there.
        trial.git(&["config", "remote.fork.fetch", "+refs/heads/main:refs/remotes/fork/main"]);
        trial.git(&["push", "-q", "fork", "main"]);
        trial.git(&["switch", "-qc", "unknown", "main"]);
        commit("Five");
        publish().await.unwrap();
        assert_eq!(git_in(&trial.root.path().join("fork"), &["log", "-1", "--format=%s", "unknown"]), "Five");
        trial.git(&["config", "remote.fork.fetch", "+refs/heads/*:refs/remotes/fork/*"]);
        trial.git(&["switch", "-q", "forked"]);

        // Somebody has deleted the branch, whose name stays in the config.
        commit("Four");
        trial.git(&["push", "-q", "fork", ":forked"]);
        assert_eq!(state().await, ("fork/forked".into(), None));
        publish().await.unwrap();
        assert_eq!(state().await, ("fork/forked".into(), Some(0)));
    }

    #[tokio::test]
    async fn a_pull_does_what_the_config_says() {
        let trial = Trial::new("work");
        let pull = async || pull(trial.project.clone(), trial.here()).await.map_err(|failure| failure.error);
        trial.write("a", "one\n");
        trial.commit_all("One");
        assert!(pull().await.is_err());
        git_in(trial.root.path(), &["init", "-q", "--bare", "-b", "main", "remote"]);
        trial.git(&["remote", "add", "origin", &trial.root.path().join("remote").display().to_string()]);
        trial.push().await.unwrap();
        git_in(trial.root.path(), &["clone", "-q", "remote", "other"]);
        let other = trial.root.path().join("other");
        let theirs = |text: &str| {
            fs::write(other.join("a"), text).unwrap();
            git_in(&other, &["-c", "user.name=b", "-c", "user.email=b@b", "commit", "-qam", text]);
            git_in(&other, &["push", "-q"]);
        };
        let text = || fs::read_to_string(trial.project.folder().join("a")).unwrap();

        theirs("two");
        pull().await.unwrap();
        assert_eq!(text(), "two");
        // A file with changes of its own is in the way.
        theirs("three");
        trial.write("a", "mine\n");
        assert!(pull().await.unwrap_err().contains("would be overwritten"));
        assert_eq!(text(), "mine\n");

        // Both sides have a commit, and without a setting, git does not decide.
        trial.commit_all("Mine");
        trial.git(&["config", "pull.rebase", "false"]);
        trial.git(&["config", "pull.ff", "only"]);
        assert!(pull().await.is_err());
        trial.git(&["config", "--unset", "pull.ff"]);
        let error = pull().await.unwrap_err();
        assert!(error.contains("CONFLICT"), "{error}");
        assert_eq!((trial.shown().await.as_str(), trial.list().await.is_merging), (" | ! a", true));
        trial.write("a", "both\n");
        trial.stage(&["a"]).await;
        trial.commit("Merge").await.unwrap();
        assert_eq!((trial.list().await.behind, trial.list().await.is_merging), (0, false));

        // git ends without an error, but the changes that it has put aside do not fit any more.
        trial.push().await.unwrap();
        git_in(&other, &["pull", "-q"]);
        theirs("four");
        trial.write("a", "mine again\n");
        trial.git(&["config", "merge.autoStash", "true"]);
        let error = pull().await.unwrap_err();
        assert!(error.contains("stash"), "{error}");
        assert_eq!(trial.shown().await, " | ! a");
    }

    #[tokio::test]
    async fn a_pull_replaces_no_ignored_file() {
        let refused = |path: &str| Err(format!("The pull would replace {path}, which git ignores here, so nothing was pulled."));
        for rebase in ["false", "true"] {
            // The file itself, a file in place of a folder, a folder in place of a file, and all of it above the project.
            for (added, mine) in [("part/.env", "part/.env"), ("data", "data/big"), ("part/out/x", "part/out")] {
                let (trial, other) = shared().await;
                let pull = async || pull(trial.project.clone(), trial.here()).await.map_err(|failure| failure.error);
                trial.git(&["config", "pull.rebase", rebase]);
                let mine_on_disk = format!("../{mine}");
                trial.write(&mine_on_disk, "mine\n");
                // Nothing is to be pulled, or nothing is in the way.
                pull().await.unwrap();
                theirs(&other, "part/b");
                pull().await.unwrap();

                theirs(&other, added);
                trial.write("own", "");
                trial.commit_all("Own");
                assert_eq!(pull().await, refused(mine), "{rebase} {added}");
                assert_eq!(fs::read_to_string(trial.project.folder().join(&mine_on_disk)).unwrap(), "mine\n");
                fs::remove_file(trial.project.folder().join(&mine_on_disk)).unwrap();
                pull().await.unwrap();
                assert_eq!(
                    fs::read_to_string(other.join(added)).unwrap(),
                    fs::read_to_string(trial.root.path().join("work").join(added)).unwrap()
                );
            }

            // It was in git until now. A merge leaves it alone, and a rebase would delete it.
            let (trial, other) = shared().await;
            theirs(&other, "part/.env");
            pull(trial.project.clone(), trial.here()).await.unwrap();
            trial.git(&["config", "pull.rebase", if rebase == "true" { "false" } else { "true" }]);
            trial.git(&["config", "branch.main.rebase", rebase]);
            trial.git(&["rm", "-q", "--cached", ".env"]);
            trial.git(&["commit", "-qm", "Out of git"]);
            trial.write(".env", "mine\n");
            pull(trial.project.clone(), trial.here()).await.unwrap();
            theirs(&other, "part/b");
            let result = pull(trial.project.clone(), trial.here()).await.map_err(|failure| failure.error);
            assert_eq!(result, if rebase == "true" { refused("part/.env") } else { Ok(()) });
            fs::write(other.join("part/.env"), "changed\n").unwrap();
            git_in(&other, &["commit", "-qam", "Changed"]);
            git_in(&other, &["push", "-q"]);
            let result = pull(trial.project.clone(), trial.here()).await.map_err(|failure| failure.error);
            assert_eq!(result, refused("part/.env"));
            assert_eq!(fs::read_to_string(trial.project.folder().join(".env")).unwrap(), "mine\n");
        }
    }

    #[tokio::test]
    async fn a_pull_changes_only_the_branch_on_which_it_was_started() {
        let (trial, other) = shared().await;
        theirs(&other, "part/b");
        trial.git(&["branch", "-q", "--track", "feature", "origin/main"]);
        let (asked, go_on) = (trial.root.path().join("asked"), trial.root.path().join("go-on"));
        let wait = format!("touch '{}'; while [ ! -e '{}' ]; do sleep 0.02; done; git-upload-pack", asked.display(), go_on.display());
        trial.git(&["config", "remote.origin.uploadpack", &wait]);
        let is_asked = async || {
            while !asked.exists() {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        };
        let pulling = tokio::spawn(pull(trial.project.clone(), trial.here()));
        is_asked().await;
        trial.git(&["switch", "-q", "feature"]);
        fs::write(&go_on, "").unwrap();
        let error = pulling.await.unwrap().unwrap_err().error;
        assert_eq!(error, OTHER_BRANCH);
        assert_eq!((trial.git(&["rev-list", "--count", "feature"]), trial.git(&["rev-list", "--count", "main"])), ("1".into(), "1".into()));

        // A commit that sai makes meanwhile is on the same branch.
        trial.git(&["switch", "-q", "main"]);
        trial.git(&["config", "pull.rebase", "true"]);
        [&asked, &go_on].iter().for_each(|path| fs::remove_file(path).unwrap());
        let pulling = tokio::spawn(pull(trial.project.clone(), trial.here()));
        is_asked().await;
        trial.git(&["commit", "-q", "--allow-empty", "-m", "By sai"]);
        fs::write(&go_on, "").unwrap();
        pulling.await.unwrap().unwrap();
        assert_eq!(trial.git(&["log", "--format=%s"]), "By sai\npart/b\nOne");
    }

    #[tokio::test]
    async fn nothing_happens_on_a_branch_that_the_page_has_not_shown() {
        let (trial, other) = shared().await;
        trial.write("own", "");
        trial.commit_all("Own");
        let shown = || ShownBranch { branch: Some("main".into()) };
        let files = trial.files(&[], false).await.files;
        // sai has just switched, and the branch is not meant for others.
        trial.git(&["switch", "-qc", "wip/private"]);
        let before = trial.git(&["rev-parse", "HEAD"]);
        let project = || trial.project.clone();
        let message = Message { message: "Mine".into(), shown: shown(), files: Some(files) };
        let results = [
            publish(project(), shown()).await,
            push(project(), shown()).await,
            pull(project(), shown()).await,
            sync(project(), shown()).await,
            commit(project(), message).await,
        ];
        assert!(results.into_iter().all(|result| result.is_err_and(|failure| failure.error == OTHER_BRANCH)));
        assert_eq!(trial.git(&["rev-parse", "HEAD"]), before);
        assert!(!git_in(&other, &["ls-remote", "origin"]).contains("private"));
        trial.git(&["checkout", "-q", "--detach"]);
        assert_eq!(push(project(), shown()).await.unwrap_err().error, OTHER_BRANCH);
    }

    #[tokio::test]
    async fn a_conflict_is_not_pushed() {
        let (trial, other) = shared().await;
        trial.git(&["config", "pull.rebase", "false"]);
        let sync = async || sync(trial.project.clone(), trial.here()).await.map_err(|failure| failure.error);
        let pushed = || git_in(&other, &["ls-remote", "origin", "refs/heads/team/main"])[..40].to_string();
        let head = || trial.git(&["rev-parse", "HEAD"]);
        sync().await.unwrap();

        theirs(&other, "part/b");
        trial.write("own", "");
        trial.commit_all("Own");
        sync().await.unwrap();
        assert_eq!(trial.git(&["log", "--format=%s"]).lines().count(), 4);
        assert_eq!(pushed(), head());

        git_in(&other, &["pull", "-q"]);
        theirs(&other, "part/a");
        let before = pushed();
        trial.write("a", "mine\n");
        trial.commit_all("Mine");
        assert!(sync().await.unwrap_err().contains("CONFLICT"));
        assert_eq!((pushed(), trial.shown().await), (before, " | ! a".into()));
    }

    #[tokio::test]
    async fn a_remote_repository_that_does_not_answer_holds_up_nothing() {
        let trial = Trial::new("work");
        trial.write("a", "one\n");
        trial.commit_all("One");
        git_in(trial.root.path(), &["init", "-q", "--bare", "-b", "main", "remote"]);
        trial.git(&["remote", "add", "origin", &trial.root.path().join("remote").display().to_string()]);
        trial.push().await.unwrap();
        let asked = trial.root.path().join("asked");
        trial.git(&["config", "remote.origin.uploadpack", &format!("touch '{}'; sleep 300; false", asked.display())]);
        let pulling = tokio::spawn(pull(trial.project.clone(), trial.here()));
        while !asked.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        trial.write("a", "two\n");
        tokio::time::timeout(std::time::Duration::from_secs(20), trial.stage(&["a"])).await.unwrap();
        assert!(!pulling.is_finished());
        pulling.abort();
    }
}
