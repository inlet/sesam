# Changelog

What changed in each release of sesam. Below 1.0 a new feature or a breaking
change raises the minor version, any other change the patch version.


## [0.2.0](https://github.com/inlet/sesam/compare/v0.1.0...v0.2.0) - 2026-11-29

### Features

- *(cli)* name the commit in sesam --version and op --version
- *(version)* label builds with the commit they come from
- *(log)* list every reference of a call with --verbose
- *(log)* show a call with several references on one line
- *(unlock)* find the reason of a refused call among its references
- *(log)* hand a call with several references to the background process whole
- *(log)* log an op call with several references as one request
- *(log)* show the agent, session, directory and processes with --verbose
- *(forget)* add sesam forget to take back a project's approvals
- *(log)* rotate the log once it reaches 4 MB
- *(install)* put op first on omarchy with a uwsm drop-in
- *(linux)* show the banner with notify-send
- *(linux)* check peers, harden and walk processes on linux
- *(install)* give other agents a sesam skill
- *(unlock)* offer projects that agents asked from
- *(daemon)* write the log line for a client that cannot
- *(shim)* say so when a sandbox blocks sesam
- *(manifest)* read the secrets list from .agents/vault.json
- *(log)* record which agent asked and its session
- recognise codex, opencode, grok and pi as agents

### Fixes

- *(cli)* answer no to a question whose lines could not be shown
- *(shim)* answer quietly when the reader of the output is gone
- *(cli)* end quietly when the reader of the output is gone
- *(status)* line up project names by the columns a terminal gives them
- *(unlock)* line up project names by the columns a terminal gives them
- *(op)* keep refusal lines free of control and format characters
- *(hook)* show the session's project and entries through the printable filter
- *(status)* show project names through the printable filter
- *(log)* stop quietly when the reader of sesam log goes away
- *(daemon)* close descriptors inherited from the caller of unlock
- *(unlock)* replace format characters in what unlock and log show
- *(install)* name the start error as the other install messages do
- *(install)* say why the installed op could not be started
- *(run)* let a command inherit a signal ignored when op run started
- *(log)* keep control characters out of the terminal
- *(forget)* change nothing when the background process does not answer
- *(unlock)* report a lock that is not confirmed when nothing is left
- *(status)* report a background process that does not answer
- *(install)* finish uninstall where no socket can be
- *(install)* lock before uninstall removes anything
- *(lock)* refuse inside an agent session
- *(lock)* offer a way out when the lock is not confirmed
- *(lock)* say locked only when the lock is confirmed
- *(install)* keep the program when uninstall cannot read the settings
- *(install)* keep the program when uninstall cannot remove the rest
- *(install)* do not make the folder a settings link points into
- *(install)* keep a symlinked settings.json a link
- *(forget)* point to sesam lock when the approvals file is damaged
- *(store)* never save over a damaged projects.json
- *(linux)* pass prctl its arguments as unsigned long
- *(linux)* find the parent of a process whose name is cut mid-character
- *(install)* take out exactly what a failed install made
- *(install)* use the own directory only when uwsm runs the session
- *(install)* ask for a new login on omarchy only when it is needed
- *(install)* do not promise a hook on a reinstall

### Documentation

- *(readme)* explain releases and the commit in sesam --version
- add AGENTS.md with the commit and version rules
- *(cargo)* describe sesam as answering any coding agent
- *(readme)* show op item get in the how-it-works diagram
- lead with agents that keep working, and update the tagline
- add the repository's social preview image
- *(readme)* center the demo video
- *(readme)* add a demo video
- describe linux and omarchy support
- *(readme)* rebuild the readme for first-time visitors
