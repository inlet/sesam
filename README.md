<p align="center">
  <img src="docs/logo.png" alt="sesam logo" width="200">
</p>

<h1 align="center">sesam</h1>

<p align="center">
  <b>Your agents keep working. Your secrets stay scoped.</b>
</p>

<p align="center">
  Unlock once with Touch ID, and for up to 12 hours your coding agents get the
  1Password secrets you approved, without a single dialog.
</p>

<p align="center">
  <img alt="macOS and Linux" src="https://img.shields.io/badge/platform-macOS%20%C2%B7%20Linux-lightgrey">
  <img alt="Claude Code, Codex, OpenCode, Grok and pi" src="https://img.shields.io/badge/agents-Claude%20Code%20%C2%B7%20Codex%20%C2%B7%20OpenCode%20%C2%B7%20Grok%20%C2%B7%20pi-8250df">
  <img alt="Rust 1.84 or newer" src="https://img.shields.io/badge/rust-1.84%2B-orange">
  <a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-blue"></a>
</p>

<p align="center">
  <a href="#why-sesam">Why</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#install">Install</a> ·
  <a href="#tell-a-project-what-it-may-use">Set up a project</a> ·
  <a href="#what-an-agent-sees">For agents</a> ·
  <a href="#known-limits">Known limits</a>
</p>

<div align="center">

https://github.com/user-attachments/assets/09fdf3f8-bcf7-48a7-a3d9-15cfd1196bd5

</div>

## Why sesam

Coding agents that run unattended get stuck on 1Password: every `op read`
or `op run` in a project script opens a Touch ID dialog that nobody is there
to answer. sesam lets them keep working without handing them your vault. You
unlock once, in your own terminal, with one Touch ID. For up to 12 hours
sesam holds the values of the secrets you approved in memory and answers the
agents' `op` calls itself. No agent command ever talks to 1Password.

- **Your agents keep working.** They do not stop to ask for your
  authorization each time they need a secret. A call sesam cannot answer
  fails at once, with one line that says why, and the agent goes on with
  other work.
- **Only the entries you approved.** A project lists the 1Password entries
  it needs in `.agents/vault.json`, and nothing is served until you approve
  them at an unlock. sesam refuses every other entry in your vaults, and
  what one project was given stays out of reach of the others.
- **No secret without a reason.** An agent's shell command has to say why
  it needs a secret, in `SESAM_REASON`. sesam refuses a command without one.
- **Every request is logged**, refused ones included, with the reason the
  agent gave, which agent asked, and its session when the agent gives one.
  `sesam log` shows it at any time.
- **sesam keeps no value on disk.** Values live in the memory of a
  background process that stops by itself. Only an agent's own `op read -o`
  or `op inject -o` writes one out, as the real `op` would.
- **Nothing else changes.** Your secrets stay in your own 1Password vaults.
  Your project scripts and `.env` files stay as they are, and so do Claude
  Code's MCP configurations. Your own `op` behaves exactly as before.

## How it works

```mermaid
flowchart LR
    own["You run op yourself"] --> sesam{"op is sesam"}
    agent["An agent runs op read, op run, op inject, op item get"] --> sesam
    sesam -->|"your own call"| real["the real op, as before"]
    sesam -.->|"agent requests"| log["the log, with the agent's reason"]
    sesam -->|"agent, anything else"| refused["fails at once, with a reason"]
    sesam -->|"agent, approved for this project"| mem[("values in memory, up to 12 hours")]
    unlock["You run sesam unlock: one Touch ID"] -->|"reads the approved secrets once"| onepw["1Password"]
    onepw --> mem
```

`sesam install` puts sesam in front of the real `op`. Every `op` call
reaches sesam first. Outside an agent session it hands over to the real `op`
at once, without reading or writing anything. Inside one it never runs the
real `op`: it answers from memory or refuses.

## A day with sesam

```
$ sesam unlock
bleep       4 secrets, unchanged
con-compas  2 secrets, 1 new:
  + op://Private/App Store Connect (whole item)
    asked by an agent: "TestFlight upload of build 42"
  Approve? [y/n] y
Unlocked until 11:00
```

- `sesam unlock` covers every project sesam knows. A project becomes known
  when you run `sesam unlock` inside it, when a Claude Code session starts in
  it, or once a request from it reached the log. That last one lets
  `sesam unlock`, from any directory, offer the projects that Codex,
  OpenCode, Grok or pi were refused in.
- It asks only when a project wants something new, and shows the reason an
  agent gave when a request for it was refused.
- 1Password asks you once, whatever the number of projects.
- An unlock lasts 12 hours, which is also the maximum. `sesam unlock --for 4h`
  asks for less. Unlocking again restarts the clock without disturbing
  running agents. For a night run, unlock in the evening.
- Half an hour before the end you get a notification, if agents were still
  using secrets in the last hour.
- `sesam status` shows whether sesam is unlocked, until when, and for which
  projects. If the background process does not answer, `sesam status` says
  so and exits with 70.
- `sesam lock` wipes everything at once. A reboot does the same. If the
  background process does not confirm the lock, `sesam lock` says so and
  exits with 70. It needs no terminal, so a script or a keyboard shortcut
  can run it, but it refuses inside an agent session with exit code 64: an
  agent must not end every session's access. That includes a script or a
  command of yours that carries an agent's mark (see
  [Known limits](#known-limits)).
- `sesam forget` takes back what you approved for the project you are in,
  or for another one with `--project <name>`. It shows the entries and asks
  first. Their values leave memory at once while other projects stay
  unlocked, and the next `sesam unlock` asks for them again.
- `sesam log` shows what was asked, for which project and why, one line per
  call: an `op run` with fifteen references is one line that names the first
  and how many more. A call refused because of one reference names only
  that one. Useful filters: `--refused`, `--project <name>`, `--since 12h`.
  With `--verbose` it also shows, under each request, every reference of a
  call that asked for several, which agent asked, its session when the agent
  gives one, the directory and the requesting processes, nearest first. The
  log file is `~/.local/state/sesam/log.jsonl`. Once it has reached 4 MB,
  `sesam unlock` renames it to `log.1.jsonl`, which replaces the one before;
  `sesam log` shows both.
- Piped into a reader that stops early, as in `sesam log | head`, or one
  that is gone before anything is written, as in `sesam status | true`,
  every command stops quietly with the exit code it would have had: 0 when
  all went well. So does `op` in an agent session; `op run` ends as its
  command does. Output that cannot be written for another reason, such as a
  full disk, is reported, with exit code 70.

The values live in the memory of a background process that `sesam unlock`
starts and that stops by itself at the end of the unlock. sesam itself writes
none of them to disk. On disk are only the list of entries you approved and the
log, and neither holds a value.

## Install

You need Rust (1.84 or newer) and 1Password's `op` with the desktop app
integration.

On Linux the 1Password desktop app must run with its CLI integration turned on
(Settings > Developer). Where this README says Touch ID, it asks with your
system's authentication, your password or fingerprint. The notification before
an unlock ends needs `notify-send` (`libnotify-bin` on Debian and Ubuntu);
without it there is none.

The commands below build the commit you have checked out, after a fresh clone
the newest on main. To build a release, first check out its tag, as in
`git checkout v0.2.0` (`git tag` lists them). `sesam --version` names the
version and the commit it was built from, as in `sesam 0.2.0 (560649b)`, with
`-dirty` after the hash when the sources had uncommitted changes.

```sh
cargo build --release
target/release/sesam install
```

Run the second command in your own terminal. It shows what it will change and
asks before doing it:

- it copies itself to `~/.local/bin/sesam`;
- it links `~/.local/bin/op` to sesam, in front of the real `op` on your
  `PATH`;
- it adds a `SessionStart` hook to `~/.claude/settings.json` and keeps a copy
  of that file as `settings.json.sesam-backup`;
- it adds a skill for other agents in `~/.agents/skills/sesam`, which Codex,
  OpenCode, Grok and pi read.

Omarchy puts `~/.local/bin` behind the system directories on purpose, so the
real `op` in `/usr/bin` would come first. There `sesam install` links
`~/.local/share/sesam/bin/op` to sesam instead, and adds
`~/.config/uwsm/env.d/50-sesam`, which puts that directory first on `PATH`.
Everything else in `~/.local/bin` keeps its place. It takes effect when you log
in again; `command -v op` then shows the op in `~/.local/share/sesam/bin`.
`sesam uninstall` removes both.

Afterwards it checks that `op` outside an agent session still answers like
the real one, and takes the link, the hook and, on Omarchy, the drop-in out
again if it does not. A reinstall keeps a hook that is already there, and then
makes no backup.

`sesam uninstall` first locks, as `sesam lock` does, and then takes the link,
the hook, the skill and the program out again. What you approved and the log
stay. The program goes last. When the background process does not confirm the
lock, something else could not be removed, or `~/.claude/settings.json` cannot
be read, the program stays, so that `sesam lock` and `sesam uninstall` can be
run again.

## Tell a project what it may use

Put `.agents/vault.json` at the root of the project:

```json
{
  "secrets": [
    "op://Private/Cloudflare API/token",
    "op://Private/App Store Connect"
  ]
}
```

Entries are 1Password secret references, written as your scripts already
write them, by name or by ID. An entry with a field (`op://vault/item/field`,
`op://vault/item/section/field`) covers that one field or attached file. An
entry without one (`op://vault/item`) covers the whole item: every field and
every attached file.

The manifest is a request, not a grant. Agents can edit it, and nothing in it
is served until you have approved it at an unlock.

`.agents/` is the folder coding agents share. A project that only has the
old `.claude/vault.json` is still served, and `sesam unlock` tells you to
move it.

One-time passwords (`?attribute=otp`) cannot be listed: a kept code is
useless.

## What an agent sees

sesam knows an agent's commands by the mark each agent puts on them:

| Agent | Mark |
|---|---|
| Claude Code | `CLAUDECODE` |
| Codex | `CODEX_THREAD_ID` |
| OpenCode | `OPENCODE` |
| Grok | `GROK_AGENT=1` (a profile name in `GROK_AGENT` is no mark) |
| pi | `PI_CODING_AGENT` |
| any other agent | `AI_AGENT` or `SESAM_AGENT` |

When a Claude Code session starts, sesam tells it in a few lines whether the
project is unlocked and until when, what the manifest asks for, and how to
ask. Codex, OpenCode, Grok and pi have no session hook. They read the sesam
skill that `sesam install` puts in `~/.agents/skills/sesam`, which explains
the same, and the projects they ask from are found through the log, as
described under [A day with sesam](#a-day-with-sesam).

Inside an agent session these work as usual:

```sh
SESAM_REASON="run the integration tests" op read "op://Private/Cloudflare API/token"
SESAM_REASON="start the dashboard" op run --env-file=.env -- node dashboard.mjs
SESAM_REASON="fill in the config" op inject -i config.tpl -o config.env
SESAM_REASON="build the key reference" op item get "App Store Connect" --format json
```

- `SESAM_REASON` is required for an agent's shell commands. It goes into the
  log; it is not checked and grants nothing. A program that Claude Code
  starts itself, such as an MCP server configured as `op run -- ...`, needs
  none. OpenCode and pi mark everything they start, so an MCP server they
  start as `op run -- ...` needs `SESAM_REASON` in its configuration.
- `op item get` returns the item's id and its vault, never a field.
- `op run` replaces the values in the command's output with
  `<concealed by sesam>` unless `--no-masking` is given. As with the real
  `op`, an env file wins over what is already in the environment, and the
  last env file wins.
- A program an agent starts where its own mark does not reach, such as
  another terminal with `hc run`, does not carry that mark. The agent starts
  it as `env SESAM_AGENT=1 SESAM_REASON="..." <command>`, and sesam answers
  its `op` calls as well. Claude Code's session-start text tells it so.
- Codex's default sandbox keeps a command from reaching sesam, and the call
  fails as `sandboxed`. Allow it with `network_access = true` under
  `[sandbox_workspace_write]` in `~/.codex/config.toml`, or have the command
  run outside the sandbox. A sandboxed command that reaches sesam but cannot
  write the log has its line written by sesam's background process.
- `sesam check` says whether the project's secrets are available right now.
  Run it before a script that needs secrets: some scripts swallow a failed
  `op read` and carry on without the secret.

A call that cannot be answered fails at once with one line on stderr that
starts with `sesam: <word>:`, and an exit code of its own.

<details>
<summary>Exit codes</summary>

| Exit | Word | Meaning |
|---|---|---|
| 64 | `unsupported` | sesam does not answer this `op` command or option |
| 65 | `no_reason` | `SESAM_REASON` is missing |
| 66 | `no_manifest` | the project has no `.agents/vault.json` |
| 67 | `not_found` | the whole item is approved, but has no such field or file |
| 69 | `locked` | nothing is unlocked |
| 70 | `internal` | something else went wrong; the line says what |
| 75 | `expired` | the unlock has ended |
| 77 | `not_approved` | the reference is not approved for this project |
| 78 | `sandboxed` | the agent's sandbox does not let the command reach sesam |

</details>

When a call is refused, an agent should not wait or retry. It goes on with
work that needs no secrets, and says so in its report. To ask for a new
secret it adds the entry to `.agents/vault.json`; you see it at your next
`sesam unlock`.

## What it is not

sesam is a guardrail and a record, not a wall. All agents run as you, so an
agent that deliberately works around sesam can. What you get is that agents
no longer hang, that each project can only use what you approved for it, and
that every request is logged with the reason the agent gave.

It works on macOS and on Linux, Omarchy included, for Claude Code, Codex,
OpenCode, Grok and pi. Windows is not supported yet.

## Known limits

- A script that calls `op` by its full path (`/opt/homebrew/bin/op`,
  `/usr/bin/op`) bypasses sesam and still opens a dialog.
- If sesam's `op` in `~/.local/bin` is removed or damaged, your own `op`
  stops working until you repair or remove it. The real one stays reachable
  by its full path.
- A program an agent starts in another terminal without the `SESAM_AGENT=1`
  mark reaches the real `op` and opens a dialog there.
- Codex and Grok mark only their shell commands. An MCP server they start as
  `op run -- ...` carries no mark, reaches the real `op` and opens a dialog.
- A Codex command in a sandbox cannot write sesam's log itself. Its request
  is logged only when the sandbox lets it reach sesam and sesam is unlocked;
  otherwise `sesam unlock` elsewhere does not learn about its project. Run
  `sesam unlock` once inside a new Codex project.
- A command you run yourself from inside an agent session, such as with
  Claude Code's `!` prefix, counts as the agent's and is answered by sesam.
  The same goes for a terminal of your own that inherited an agent's mark,
  such as `CLAUDECODE`, for example from a terminal multiplexer that was
  started inside a session.
- The list of approved entries can be edited by anything that runs as you,
  including an agent. `sesam unlock` always shows the number of entries per
  project, so a jump is visible.
- A program that was already started with secrets in its environment keeps
  them after the unlock ends or after `sesam lock`. Only new requests stop.
- Variables inside a reference in an env file (`op://$VAULT/...`) are not
  expanded by `op run`.
- sesam uses the 1Password account that `op` picks by default.
- On Omarchy an agent in an SSH session reaches the real `op`: the drop-in only
  reaches the desktop session.

## Versions and releases

The version follows the commits, which use
[Conventional Commits](https://www.conventionalcommits.org): below 1.0 a
`feat` or a breaking change raises the minor version, a `fix` or any other
change the patch version. On every push to main, [release-plz](https://release-plz.dev) keeps a
release pull request open with the next version and the new entries of
`CHANGELOG.md`. Merging that pull request is the release: it tags `vX.Y.Z` and
publishes a GitHub Release with those entries. Nothing goes to crates.io.

## License

MIT. See [LICENSE](LICENSE).
