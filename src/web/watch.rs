use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use tokio::sync::{mpsc, watch};
use tokio::time::Instant;

use crate::web::git::{self, Git};
use crate::web::project::Project;
use crate::web::tab::ToPage;

/// The time between two looks at the disk. A look that takes long is followed by a pause of this many times its duration.
const PAUSE: Duration = Duration::from_secs(1);
const PAUSE_FACTOR: u32 = 20;

/// What a tab shows of the project.
#[derive(Default)]
pub struct Shown {
    pub paths: Vec<String>,
    pub is_visible: bool,
}

/// The time and the size of a file or a folder. None when there is none.
type Stamp = Option<(SystemTime, u64)>;

/// Tells a tab what has changed on disk, for as long as it is there. While it is not visible, nothing runs.
/// A path that is new here counts as changed, because it can have changed since the page has read it.
pub async fn run(project: Arc<Project>, mut shown: watch::Receiver<Shown>, news: mpsc::Sender<ToPage>) {
    let mut stamps: HashMap<String, Stamp> = HashMap::new();
    let mut last_status = None;
    loop {
        let Ok(paths) = shown.wait_for(|shown| shown.is_visible).await.map(|shown| shown.paths.clone()) else { return };
        let started = Instant::now();
        let looked = project.clone();
        let (look, status) = tokio::join!(tokio::task::spawn_blocking(move || look(&looked, paths)), git::status(project.folder()));
        let duration = started.elapsed();

        let look = look.unwrap_or_default();
        let changed: Vec<String> =
            look.iter().filter(|(path, stamp)| stamps.get(*path) != Some(stamp)).map(|(path, _)| path.clone()).collect();
        stamps = look;
        if !changed.is_empty() && news.send(ToPage::Changed { paths: changed }).await.is_err() {
            return;
        }
        if last_status.as_ref() != Some(&status) {
            let state = status.as_deref().map(Git::new);
            last_status = Some(status);
            if news.send(ToPage::Git { state }).await.is_err() {
                return;
            }
        }

        tokio::select! {
            () = tokio::time::sleep(PAUSE.max(duration * PAUSE_FACTOR)) => {}
            () = news.closed() => return,
        }
    }
}

fn look(project: &Project, paths: Vec<String>) -> HashMap<String, Stamp> {
    let stamp = |path: &str| {
        let metadata = project.resolve(path).ok()?.metadata().ok()?;
        Some((metadata.modified().ok()?, metadata.len()))
    };
    paths.into_iter().map(|path| (path.clone(), stamp(&path))).collect()
}
