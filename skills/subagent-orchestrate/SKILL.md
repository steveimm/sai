---
name: subagent-orchestrate
description: Coordinates several subagents on one large task, such as a review of a whole project, broad research or a migration. Read it before you start more than two subagents for the same goal.
---

Subagents pass results through files, and their answers only name the file.

# Plan
- Use this only when the parts are independent and each one is a lot of work. Otherwise do the work yourself.
- First list the parts: files, modules, or questions.
- Divide the work into stages. The subagents of a stage run at the same time, and a stage starts when it has what it needs from the one before.
  The usual order is workers, a merger, reviewers, and a fixer. Leave out what the task does not need.
- Tell the user the plan in a few lines: the stages, the number of subagents, and what each one does.
- Create one folder for the run with `mktemp -d`, and in it `plan.md` with the goal, the constraints, the parts, and the names of the files. Every subagent reads it first, so tasks can be short.

# Tasks
Each task says:
- to read `plan.md`,
- which part is its own, and what is not,
- which files of earlier stages to read,
- the file to write, such as `find-parser.md` or `review-1.md`, and its form, such as a list with place, problem, and evidence,
- to answer with the path and at most three lines: whether it is complete, how many results there are, and what went wrong.

Rules:
- Each file has one writer.
- Only one subagent changes the project at a time. When several have to, create a git worktree for each, pass it as `cwd`, and merge the branches yourself.
- Use a smaller model or a lower effort for simple work, and a strong one to merge, judge, and review.

# Stages
- Workers: one for each part.
- Merger: reads all files of the workers, removes duplicates, resolves contradictions by checking the source, and writes `merged.md`.
- Reviewers: get the path of `merged.md` and none of your opinions. Each one tries to refute the results with its own question, such as "is it true?" or "what is missing?", and writes its own file.
- Fixer: gets the paths of the results that the reviews confirmed.

# While they run
- After starting a stage, end your turn. Start the next stage only when all answers of this one have arrived.
- To correct a subagent or ask about its results, resume it instead of starting a new one, also while it runs. Pause it only when it does damage.

# End
- Read the last file yourself and check a few results at their source.
- Tell the user the result, what was not covered or failed, and where the folder is.
