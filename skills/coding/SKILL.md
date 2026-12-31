---
name: coding
description: Rules for writing code, tests, comments and project setup. Read it before you write or change code.
---

This skill describes coding rules and instructions that you must follow. However, requests of the user in a session take precedence.

# Algorithm Design
- Simple is always the best
  - Pursue the most boring but robust solution
  - When you have multiple alternatives of implementing something, default to the simplest one unless you have a good reason not to
    - In such case, prompt the user to check first before proceeding
- As modular and general as NEEDED
  - Do not implement very specific algorithm to support just one edge case, it will break on others. It has to be robust.
  - Group related functions into one module, otherwise split into different files
- Never duplicate code
  - Before implementing something new, check if the feature already exists and reuse it
  - If something similar but not exactly the same exists, check if it's worth refactoring the implementation to support all at once

# Testing
- Test implementation comes later during refining
  - Initial implementation requires iteration with user which will break tests if you implement too early, wasting time
  - However, you may test your code in a temporary scratchpad to confirm your implementation if needed
- Test code coverage is NOT a priority
  - Do not add trivial tests just to make the test suite cover all lines of code
  - Test the actual use cases of the features and the edge cases
  - Quality over quantity
- Verify your work with the project's own build, tests, and linter when applicable
  - Report failures as they are and never claim a check you did not run

# Git
- Do not commit, push, or publish unless asked
- Never undo changes you did not make

# Project Configuration
Utilize CLI as much as possible, do not edit project configuration and dependencies on your own unless it is necessary.

Examples:
- Use `uv init` to instantiate project, don't write the `pyproject.toml` manually
- Use `uv add` to add new dependencies, don't manually edit the `pyproject.toml` to add new library. You do NOT know the latest version
- Do not edit lock files directly, regenerate instead

# Style
- The code is NOT a scratch pad, by default don't add comment
  - Excessive comment blocks are strictly prohibited
  - Only add comment when it is absolutely needed, even then 2-line comment is maximum, make it brief, concise
    - It explains why it is done that way 
    - It does not have to be a complete full sentence
    - The language style and wording in comment must follow the rules for language in your instructions
  - If you have to give long-winded comment to make the code understandable, it's a sign that the code itself is not good, refactor it
- Add single blank line to indicate sections within a code to increase readability
- Do not split your code lines into 80 col max, 120-140 col is fine
  - When there are too many params in functions, if it exceeds the 140 col, use trailing commas and put each param on its own line
  - Same case for when calling the function
- When writing comment, docstring, readme, never split into new line in between words. Split into newline iff:
  - it's the end of a sentence (marked by .)
  - there is a comma (content after , goes to the next line)

## Python-specific
- When writing strings,
  - In case of multi-lines, use triple-quotes
  - In case of a long one-line strings, do NOT split into multilines using string literal concatenation
- Don't add `__init__` in a module when not needed, this is prone to circular import
- Every parameter must be clearly typed
- No module-level docstring, filename and structure should be clear enough
- Every func must have docstring following google style
  - 1-2 lines brief explanation in the beginning, followed by args, returns, exception, etc.
  - Don't mention the type in args explanation, the param type already explains that
  - The exception is overrides of built-in functions like `__enter__`, `__repr__`, etc. You may omit docstring on those, but if there is a specific reason/explanation to be added, then include docstring
- Each entry in `__all__` inside `__init__` must go on its own line, even if the whole list fits within 140 col
