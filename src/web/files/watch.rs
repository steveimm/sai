use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use anyhow::Result;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::web::git::Git;
use crate::web::project::Project;
use crate::web::tab::ToPage;
use crate::web::work;

/// The time between two looks at the disk. A look that takes long is followed by a pause of this many times its duration.
const PAUSE: Duration = Duration::from_secs(1);
const PAUSE_FACTOR: u32 = 20;
/// Without it, the page would show an old state for minutes after a look that hung.
const MAX_PAUSE: Duration = Duration::from_secs(30);

pub fn pause_after(duration: Duration) -> Duration {
    (duration * PAUSE_FACTOR).clamp(PAUSE, MAX_PAUSE)
}

/// What a tab shows of the project.
#[derive(Default)]
pub struct Shown {
    pub paths: Vec<String>,
    pub is_visible: bool,
}

impl Shown {
    /// The paths of the project, or the whole ones of files outside.
    fn of(&self, is_outside: bool) -> Vec<String> {
        self.paths.iter().filter(|path| path.starts_with('/') == is_outside).cloned().collect()
    }
}

/// The time and the size of a file or a folder. None when there is none.
pub type Stamp = Option<(SystemTime, u64)>;

pub fn stamp(path: &Path) -> Stamp {
    let metadata = path.metadata().ok()?;
    Some((metadata.modified().ok()?, metadata.len()))
}

/// Tells a tab what has changed on disk, for as long as it is there. While it is not visible, nothing runs.
pub async fn run(project: Arc<Project>, shown: watch::Receiver<Shown>, news: mpsc::Sender<ToPage>) {
    // Each one ends when the tab is gone.
    tokio::select! {
        _ = follow_paths(&project, shown.clone(), &news, false) => {}
        _ = follow_paths(&project, shown.clone(), &news, true) => {}
        _ = follow_repository(&project, shown, &news) => {}
        () = news.closed() => {}
    }
}

/// A path that is new here counts as changed, because it can have changed since the page has read it.
/// The files outside have a loop of their own, because their drive can hang, and that must not hold up those of the project.
async fn follow_paths(
    project: &Arc<Project>,
    mut shown: watch::Receiver<Shown>,
    news: &mpsc::Sender<ToPage>,
    is_outside: bool,
) -> Result<()> {
    let (mut stamps, mut exists): (HashMap<String, Stamp>, bool) = (HashMap::new(), true);
    loop {
        let paths = shown.wait_for(|shown| shown.is_visible).await?.of(is_outside);
        let started = Instant::now();
        let project = project.clone();
        let (look, is_there) = work::on_disk(move || (look(&project, paths), is_outside || project.folder().is_dir())).await;
        let duration = started.elapsed();

        let changed: Vec<String> =
            look.iter().filter(|(path, stamp)| stamps.get(*path) != Some(stamp)).map(|(path, _)| path.clone()).collect();
        stamps = look;
        if exists != is_there {
            exists = is_there;
            news.send(ToPage::Folder { exists }).await?;
        }
        if !changed.is_empty() {
            news.send(ToPage::Changed { paths: changed }).await?;
        }
        tokio::time::sleep(pause_after(duration)).await;
    }
}

async fn follow_repository(project: &Project, mut shown: watch::Receiver<Shown>, news: &mpsc::Sender<ToPage>) -> Result<()> {
    let mut last = None;
    loop {
        shown.wait_for(|shown| shown.is_visible).await?;
        let mut following = project.repository.follow();
        loop {
            let status = following.borrow_and_update().clone();
            if let Some(status) = status.filter(|status| last.as_ref() != Some(status)) {
                news.send(ToPage::Git { state: status.as_ref().ok().map(Git::new) }).await?;
                last = Some(status);
            }
            tokio::select! {
                changed = following.changed() => changed?,
                hidden = shown.wait_for(|shown| !shown.is_visible) => {
                    hidden?;
                    break;
                }
            }
        }
    }
}

fn look(project: &Project, paths: Vec<String>) -> HashMap<String, Stamp> {
    let look = |path: String| {
        let stamp = project.reach(&path).ok().and_then(|path| stamp(&path));
        (path, stamp)
    };
    paths.into_iter().map(look).collect()
}
