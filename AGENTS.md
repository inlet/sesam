# sesam

Instructions for coding agents that work on this repository.

## Commits and versions

sesam's version follows its commits. release-plz keeps a release pull request open on main with the next version and a changelog made from the commit types, so the type decides the version:

- Use Conventional Commits: `type(scope): summary`, in imperative mood, lowercase, no trailing period.
- `feat` for new behaviour, `fix` for a bug fix, and `test`, `docs`, `refactor` and the other types for changes that do neither.
- A change that breaks existing use (a command, flag, output, file format or protocol that others rely on, such as the log format or the protocol between sesam and its background process) gets `!` after the type, as in `feat(log)!: …`, and a `BREAKING CHANGE: …` footer that says what breaks.

Only the owner merges the release pull request: merging it is the release.
