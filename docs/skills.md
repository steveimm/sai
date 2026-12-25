# Project instructions and skills

How to give the agent lasting instructions with `AGENTS.md`, and how to write and use skills.

## AGENTS.md

sai puts these files into the system prompt.
It reads `AGENTS.md`, or `CLAUDE.md` where there is none:

1. `~/.sai/AGENTS.md`, your instructions for every project.
2. The files of every folder from the root of the disk to the working directory.
   Later files take precedence.

A shared folder with the sticky bit, such as `/tmp`, is skipped.
Files in folders below the working directory are not loaded, but the model reads them before it changes files there.
After a change, run `/reload`.

Good content is what the model cannot see in the code: commands to build and test, rules, and decisions with their reasons.
Keep it short, because it is part of every request.
What the agent notes down by itself is separate from these files, see [memory.md](memory.md).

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
| `name` | Name, without spaces. Left out, it is the name of the folder, with `-` for spaces. |
| `disable-model-invocation` | `true` hides the skill from the model. Only you can use it, so it works as a saved prompt. |

Other fields are ignored.

The folder can hold more files, such as scripts or references.
Name them in `SKILL.md` with paths relative to its folder.

sai looks for skills in this order, and the first one with a name is used:

1. `.sai/skills` and `.agents/skills` of the working directory, then of every folder above it.
2. `~/.sai/skills` and `~/.agents/skills`.
3. The folders of `skills` in `config.toml`, such as `skills = ["~/.claude/skills", ".claude/skills"]`.

Skills can be in subfolders of these, up to three folders deep.
A shared folder with the sticky bit, such as `/tmp`, is skipped.

## Install skills

```bash
sai skill install anthropics/skills pdf docx # two skills of a repository on GitHub
sai skill install --all ./skills             # all skills of a folder
```

A skill tells the agent what to do and can have scripts that it runs, so look at one that you do not trust before you install it.

| Command | Meaning |
| --- | --- |
| `sai skill install <source> [name]...` | Copy skills to `~/.sai/skills`. Without a name, sai installs the only one, or lists the names when there are several. `--all` installs all. |
| `sai skill update [name]...` | Get these skills from their source again, or all that were installed like this. |
| `sai skill remove <name>...` | Delete the folder of a skill. When it is a link, only the link is deleted. |
| `sai skill list` | Show the skills for this folder, where they come from, which are off, and why one is not loaded. |

The source is one of these:

- A folder, which starts with `/`, `.` or `~`.
- An address for git, such as `https://example.com/skills.git` or `git@example.com:skills.git`.
  sai uses your git with its keys, and git cannot ask for a password.
- `owner/repo` on GitHub.

With `--project`, `install`, `update` and `remove` use `.sai/skills` in the working directory.
To share these skills, commit them with their `.sai-source.json`, which `sai skill update` needs.
Others can only update those that come from an address for git or from GitHub, because your folders are not on their computer.

sai does not copy links, and names those that it left out.
It never replaces a skill that is already there.
An update leaves a skill that you have changed as it is.
To get the latest version of it, remove it and install it again.

## The skills of sai

sai comes with two skills in `~/.sai/skills`:

- `coding` has rules that the model reads before it writes code.
- `subagent-orchestrate` says how to divide a large task between several subagents, which pass on their results in files.
  For example `/skill:subagent-orchestrate Review the whole project for security problems`.

Change one to use your own rules, or delete it.
An update of sai leaves it like that.
A skill with the same name in any other folder is used instead of it, as long as you have not changed it.

## Use a skill

- The model uses a skill by itself when its description matches the task.
- `/skill:review src/main.rs` uses it directly.
  What follows the name is added after the text of the skill, and placeholders such as `$ARGUMENTS` are not replaced.
  Several skills can come first, such as `/skill:review /skill:security src/main.rs`.
  This also works in `sai -p "/skill:review src/main.rs"`.
- `/skills` lists the skills and says why one was not loaded.
  **space** turns the selected one off or on, see below.
  A skill that one from another folder replaces is not listed.

A skill that you add, change or remove while sai runs counts for `/skill:<name>` at once.
The model learns of it with your next message after you have opened `/skills`, or after `/reload`.

## Turn a skill off

Select it in `/skills` and press **space**.
Neither the model nor `/skill:<name>` can use it then, until you turn it on again there.
The model learns of it with your next message, or with its next request while it works, and so do its subagents.
It is not told of a skill with `disable-model-invocation`, which it does not know.

The choice also counts in later sessions and in `sai -p`.
It is for this one `SKILL.md`, so turning off a skill of a project changes nothing in other projects, and nothing in its files.
A skill that is off still replaces those with the same name that come after it in the order above.

`sai skill update` keeps the choice, and `sai skill remove` and `sai skill install` forget it.
A sai that is already open keeps the old choice until you change it there or start sai again.
