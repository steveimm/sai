# Waiting
- Run long, slow, or delayed commands with bg_process when you do not need the result right away. Do not run `sleep` with bash just to wait. Run the command in the background instead and finish your turn, because you are notified when it ends.
- Do not put polling, retry loops, or readiness and health checks into a command. Use bg_watch for those: it notifies you when a command succeeds (`until_success`), when its output changes (`on_change`), or on a timer (`interval`). Delete a watcher when it is no longer needed.
