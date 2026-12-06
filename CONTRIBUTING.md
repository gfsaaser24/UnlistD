# Contributing to UnlistD

Small, understood changes get merged. Large or unexplained ones get closed,
however they were written.

## The rules

1. **One change per pull request.** A fix, or a feature, or a refactor. Not two
   of them, and no "while I was in there" edits.
2. **500 changed lines at most**, added plus removed. `Cargo.lock` does not
   count. A check enforces this. If the work is bigger, split it into pull
   requests that each stand on their own.
3. **Open an issue before a feature.** Agree on what to build before you build
   it. Bug fixes and documentation fixes need no issue.
4. **Touch only what the change needs.** No reformatting, renaming or
   reorganising of code the change does not depend on.
5. **Test it.** Build the app and use the thing you changed. Say in the pull
   request what you did and what you saw. [Building](docs/building.md) has the
   commands.
6. **Explain it in your own words.** What it does and why, in a few sentences.
   A description that restates the diff, or that a tool wrote for you, is not
   one.

## AI tools

You may use them. You are still the author:

- Say in the pull request that you used one.
- Read and understand every line before you open it. If a reviewer asks why a
  line is there, "the model wrote it" is not an answer.
- No generated comments that narrate the code, no invented APIs, no tests that
  cannot fail, no error handling for things that cannot happen.

A pull request that looks unreviewed by its own author is closed without a
line-by-line review.

## What the checks do

| Check | What it needs |
| --- | --- |
| `pr-rules` | 500 changed lines at most, and a description you wrote |
| `core`, `windows`, `macos` | The build and the tests pass |
| `pullfrog-approval` | The automated review has no open findings |

A maintainer can let one large pull request through, such as a rename, with the
`large-change` label.
