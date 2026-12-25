---
name: subagent-orchestrate
description: Coordinates several subagents on one large task, such as a review of a whole project, broad research or a migration. Read it before you start more than two subagents for the same goal.
---

You plan the work, start the subagents and decide what comes next.
Subagents cannot talk to each other, so files carry the content from one to the next, and answers only say where it is.
This keeps your own context small, however much they write.

# Plan
- Use this only when the parts are independent and each one is a lot of work. Otherwise do the work yourself.
- Look around first, so that you know the parts: list the files, modules or questions.
- Divide the work into stages. All subagents of a stage work at the same time, and a stage starts when it has what it needs from the one before.
  A usual order is: workers, a merger, reviewers, a fixer. Leave out what the task does not need.
- Tell the user the plan in a few lines: the stages, the number of subagents and what each one does.
- Create one folder for the run with `mktemp -d`, and `plan.md` in it with the goal, the constraints, the parts and the names of the files. Every subagent reads it first, so tasks can be short.

# Tasks
Each task says:
- to read `plan.md`,
- which part is its own, and what is not,
- which files of earlier stages it has to read,
- the file to write, such as `find-parser.md` or `review-1.md`, and its form, such as a list with place, problem and evidence,
- to answer with the path and at most three lines: whether it is complete, how many results there are, and what went wrong.

Rules:
- Each file has one writer.
- Only one subagent changes the project at a time. When several have to, create a git worktree for each, name it as `cwd` when you start the subagent, and merge the branches yourself.
- Use a smaller model or a lower effort for simple work, and a strong one to merge, judge and review.

# Stages
- Workers: one for each part, and none works on two.
- Merger: reads all files of the workers, removes duplicates, resolves contradictions by looking at the source, and writes `merged.md`.
- Reviewers: get the path of `merged.md` and no opinion of yours. Each one tries to refute the results with its own question, such as "is it true?" or "what is missing?", and writes a file of its own.
- Fixer: gets the paths of the results that the reviews have confirmed.

# While they run
- Finish your turn after you have started a stage. Their answers arrive by themselves. Several can arrive at different times, so start the next stage only when the last one of the stage is there.
- When an answer reports a problem or its file is missing, resume the same subagent with what it should correct. It still knows its work.
- Resume a subagent also for a question about its results, instead of starting a new one.
- When a subagent goes in a wrong direction, resume it with a correction as the task, also while it runs. Pause it only when it does damage.

# End
- Read the last file yourself and check a few results at their source.
- Tell the user the result, what was not covered or failed, and where the folder is.
