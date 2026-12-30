# Memory

What the agent remembers between sessions, and how to see, delete or turn off its notes.

The agent keeps notes for itself, so that you do not have to repeat a correction or a decision.
It writes one by itself when it learns something that a later session needs: how you want it to work, a decision with its reason, or where something outside of the project is.
To make sure of it, ask for it, such as "Remember that releases are made on Mondays".
To correct a note, say what is right.

At the start of a session, the model gets a list with the name and the description of each note, and reads those that fit the task.
Of many notes, the list has those that were changed last, up to 25 KB.
The line "Memory" in the conversation shows what the model got.
The start of a conversation shows whether memory is on, and then how many notes the project has.
When the agent reads a note, the conversation shows "Recalled memory" and the file name.
Writing a note shows "Saved memory" and editing it shows "Updated memory".
Click the line to see the path and the text read or changed.

`~/.sai/AGENTS.md` and the `AGENTS.md` of a project are separate from this, see [skills.md](skills.md).
You write them yourself and the model always gets all of their text, so put rules there that have to be followed every time.

## See and delete notes

`/memory` lists the notes of the project.

| Key | Action |
| --- | --- |
| **space** | Turn memory on or off, on the first row. |
| **enter** | Show a note and the path of its file. |
| **x** | Delete a note, after a question. |

When memory is off, the model gets no notes and writes none.
Those that exist stay, and you can still read and delete them here.
The choice counts for all projects and later sessions.
The model learns of a switch or a deletion with your next message, or with its next request while it works.

## Files

Each note is a Markdown file directly in `~/.sai/memory/<project>`:

```markdown
---
description: How to open a pull request here. Read it before a push.
---
Run the linter first, and ask before you merge.
```

You can add and change notes yourself.
Without a `description`, the list shows the first line of the text.
sai reads the files when you open a session, after `/cd`, `/tree`, `/reload` and compaction.

All subfolders and worktrees of a git repository share their notes.
A worktree that you have moved by hand has notes of its own until you run `git worktree repair`.
A submodule has its own, and so has each folder that is not in a repository.
There are no notes for all projects, so use `~/.sai/AGENTS.md` for that.

The name of the folder has the name of the project and a hash of its path.
After you have moved or renamed a project, sai uses a new folder.
Start sai in the project, look up the new folder in `/memory`, and move the files from the old one to it.

## Approval

In the modes manual and auto, the agent writes and changes the notes of its own project without asking.
It deletes a note with `rm`, which asks you in manual mode.
In auto mode the classifier decides, and normally approves the deletion of single notes, see [permissions.md](permissions.md).

## What has no memory

- Subagents get no notes, and need approval to write one like for any other file.
- `sai -p` has no memory, also when it continues a session that has.
