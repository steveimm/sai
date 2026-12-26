use tokio::task::JoinError;

/// Runs work that can wait for a drive on a thread of its own. The threads of tokio have to stay free for all other folders.
pub async fn on_disk<Output: Send + 'static>(work: impl FnOnce() -> Output + Send + 'static) -> Output {
    result_of(tokio::task::spawn_blocking(work)).await
}

/// Waits for a task. One that was cancelled belongs to a server that ends, and nobody needs its result, so this never returns then.
pub async fn result_of<Output>(task: impl Future<Output = Result<Output, JoinError>>) -> Output {
    match task.await {
        Ok(output) => output,
        Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
        Err(_) => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use tokio::runtime::Builder;

    use super::*;

    #[test]
    fn work_that_the_end_of_the_server_cancels_is_no_panic() {
        // The second one waits for the only thread, and is cancelled there.
        let runtime = Builder::new_multi_thread().worker_threads(1).max_blocking_threads(1).build().unwrap();
        let (free, blocked) = mpsc::channel::<()>();
        let first = runtime.spawn(on_disk(move || blocked.recv().is_err()));
        let second = runtime.spawn(on_disk(|| ()));
        std::thread::sleep(Duration::from_millis(50));
        runtime.shutdown_timeout(Duration::from_millis(50));
        drop(free);
        let result = Builder::new_current_thread().build().unwrap().block_on(async { (first.await, second.await) });
        assert!(matches!(result, (Err(first), Err(second)) if !first.is_panic() && !second.is_panic()));
    }

    #[tokio::test]
    #[should_panic(expected = "wrong")]
    async fn a_panic_stays_one() {
        on_disk(|| panic!("wrong")).await
    }
}
