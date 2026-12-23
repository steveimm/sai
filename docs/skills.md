# Project instructions and skills

How to give the agent lasting instructions with `AGENTS.md`, and how to write and use skills.

## AGENTS.md

sai puts these files into the system prompt, so the model always knows them.
It reads `AGENTS.md`, or `CLAUDE.md` where there is none:

1. `~/.sai/AGENTS.md`, your instructions for every project.
2. The files of every folder from the root of the disk to the working directory. Later files take precedence.

Files in folders below the working directory are not loaded.
The model is told to read them before it changes files there.
A change takes effect in a new session and when you continue one, such as with `sai -c`.
A new session shows at the top which files it has loaded.

Good content is what the model cannot see in the code: commands to build and test, rules, and decisions with their reasons.
Keep it short, because it is part of every request.

## Skills

A skill is a folder with a `SKILL.md` that explains how to do one kind of task.
Only its name and description are in the prompt.
The model reads the file when a task matches.
This one is `~/.sai/skills/review/SKILL.md`, or `.sai/skills/review/SKILL.md` for one project:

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
| `name` | Name of the command, without spaces. Left out, it is the name of the folder. When it is the name of a built-in command, such as `help`, only the model can use the skill. |
| `disable-model-invocation` | `true` hides the skill from the model. Only you can use it, so it works as a saved prompt. |

Other fields are ignored.

The folder can hold more files, such as scripts or references.
Name them in `SKILL.md` with paths relative to its folder.

sai looks for skills in this order, and the first one with a name is used:

1. `.sai/skills` and `.agents/skills` of the working directory, then of every folder above it.
2. `~/.sai/skills` and `~/.agents/skills`.
3. The folders of `skills` in `config.toml`, such as `skills = ["~/.claude/skills", ".claude/skills"]`.
4. The skills that come with sai, in `~/.sai/docs/skills`.

Skills can be in subfolders of these, up to three folders deep.

## The skill coding

sai comes with one skill, `coding`, which has rules for code, tests, comments and project setup.
The model reads it before it writes code, and `/coding` followed by a task makes sure of that.
sai replaces the file when it changes, so do not edit it.
To use your own rules, write a skill with the name `coding`, such as `~/.sai/skills/coding/SKILL.md`.
It is used instead, and with `disable-model-invocation: true` the model gets no such rules at all.

## Use a skill

- The model uses a skill by itself when its description matches the task.
- `/review src/main.rs` uses it directly. What follows the name is added after the text of the skill, and placeholders such as `$ARGUMENTS` are not replaced. This also works in `sai -p "/review src/main.rs"`.
- `/skills` lists all skills and says why one was not loaded or has no command.

A skill that you add while sai runs works with `/<skill>` at once.
The model learns of it in a new session or when you continue this one with `sai -c`.
