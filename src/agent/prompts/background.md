# Waiting
- For commands whose result you do not need right away, use bg_process and end your turn. You are notified when they end. DO NOT run `sleep` to wait.
- For polling, retries, and readiness checks, use bg_watch instead of a loop in a command. Delete a watcher once its goal is reached.
