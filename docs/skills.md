# Project instructions and skills

How to give the agent lasting instructions with `AGENTS.md`, and how to write and use skills.

## AGENTS.md

sai puts these files into the system prompt, so the model always knows them.
It reads `AGENTS.md`, or `CLAUDE.md` where there is none:

1. `~/.sai/AGENTS.md`, your instructions for every project.
2. The files of every folder from the root of the disk to the working directory. Later files take precedence.

Files in folders below the working directory are not loaded.
The model is told to read them before it changes files there.
A change takes effect in the next session.

Good content is what the model cannot see in the code: commands to build and test, rules, and decisions with their reasons.
Keep it short, because it is part of every request.

## Skills

A skill is a folder with a `SKILL.md` that explains how to do one kind of task.
Only its name and description are in the prompt.
The model reads the file when a task matches.

```markdown
---
name: review
description: Reviews changed code. Use it before a commit.
---
Read the diff of the working tree and list bugs first, then style.
```

| Field | Meaning |
| --- | --- |
| `description` | Required. Says what the skill does and when to use it, because the model decides by this text. |
| `name` | Name of the command, without spaces. Left out, it is the name of the folder. |
| `disable-model-invocation` | `true` hides the skill from the model. Only you can use it, so it works as a saved prompt. |

The folder can hold more files, such as scripts or references.
Name them in `SKILL.md` with paths relative to its folder.

sai looks for skills in this order, and the first one with a name is used:

1. `.sai/skills` and `.agents/skills` of the working directory, then of every folder above it.
2. `~/.sai/skills` and `~/.agents/skills`.
3. The folders of `skills` in `config.toml`, such as `skills = ["~/.claude/skills"]`.

## Use a skill

- The model uses a skill by itself when its description matches the task.
- `/review src/main.rs` uses it directly. What follows the name goes with it. This also works in `sai -p "/review src/main.rs"`.
- `/skills` lists all skills and says why one was not loaded.

A skill that you add while sai runs works with `/<skill>` at once.
The model learns of it in the next session.
