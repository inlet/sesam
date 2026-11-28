# sesam

Coding agents that run unattended get stuck on 1Password: every `op read`
or `op run` in a project script opens a Touch ID dialog that nobody is there
to answer. sesam takes that dialog out of agent sessions. You unlock once, in
your own terminal, with one Touch ID. For up to 12 hours sesam holds the
values of the secrets you approved in memory and answers the agents' `op`
calls itself. No agent process ever talks to 1Password.

Your secrets stay where they are, in your own 1Password vaults. Your project
scripts, `.env` files and MCP configurations do not change. Your own `op`
behaves exactly as before.

## What it is not

sesam is a guardrail and a record, not a wall. All agents run as you, so an
agent that deliberately works around sesam can. What you get is that agents
no longer hang, that each project can only use what you approved for it, and
that every request is logged with the reason the agent gave.

It works for Claude Code on macOS and on Linux, Omarchy included. Windows is
not supported yet.

## Install

You need Rust (1.84 or newer) and 1Password's `op` with the desktop app
integration.

On Linux the 1Password desktop app must run with its CLI integration turned on
(Settings > Developer). It asks with your system's authentication, your
password or fingerprint, instead of Touch ID. The notification before an
unlock ends needs `notify-send` (`libnotify-bin` on Debian and Ubuntu);
without it there is none.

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
  of that file as `settings.json.sesam-backup`.

Omarchy puts `~/.local/bin` behind the system directories on purpose, so the
real `op` in `/usr/bin` would come first. There `sesam install` links
`~/.local/share/sesam/bin/op` to sesam instead, and adds
`~/.config/uwsm/env.d/50-sesam`, which puts that directory first on `PATH`.
Everything else in `~/.local/bin` keeps its place. It takes effect when you log
in again; `command -v op` then shows the op in `~/.local/share/sesam/bin`.
`sesam uninstall` removes both.

Afterwards it checks that `op` outside Claude Code still answers like the
real one, and takes the link, the hook and, on Omarchy, the drop-in out again
if it does not.

From then on every `op` call reaches sesam first. Outside Claude Code it
hands over to the real `op` at once, without reading or writing anything.
Inside Claude Code it never runs the real `op`: it answers from memory or
refuses.

`sesam uninstall` takes the link, the hook and the program out again. What
you approved and the log stay.

## Tell a project what it may use

Put `.claude/vault.json` at the root of the project:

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

One-time passwords (`?attribute=otp`) cannot be listed: a kept code is
useless.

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
  when you run `sesam unlock` inside it, or when a Claude Code session starts
  in it.
- It asks only when a project wants something new, and shows the reason an
  agent gave when a request for it was refused.
- 1Password asks you once, whatever the number of projects.
- An unlock lasts 12 hours, which is also the maximum. `sesam unlock --for 4h`
  asks for less. Unlocking again restarts the clock without disturbing
  running agents. For a night run, unlock in the evening.
- Half an hour before the end you get a notification, if agents were still
  using secrets in the last hour.
- `sesam status` shows whether sesam is unlocked, until when, and for which
  projects.
- `sesam lock` wipes everything at once. A reboot does the same.
- `sesam log` shows what was asked, for which project and why. Useful
  filters: `--refused`, `--project <name>`, `--since 12h`. The log file itself
  (`~/.local/state/sesam/log.jsonl`) also holds the session, the directory
  and the requesting processes.

The values live in the memory of a background process that `sesam unlock`
starts and that stops by itself at the end of the unlock. Nothing of them is
written to disk. On disk are only the list of entries you approved and the
log, and neither holds a value.

## What an agent sees

When a Claude Code session starts, sesam tells it in a few lines whether the
project is unlocked and until when, what the manifest asks for, and how to
ask.

Inside Claude Code these work as usual:

```sh
SESAM_REASON="run the integration tests" op read "op://Private/Cloudflare API/token"
SESAM_REASON="start the dashboard" op run --env-file=.env -- node dashboard.mjs
SESAM_REASON="fill in the config" op inject -i config.tpl -o config.env
SESAM_REASON="build the key reference" op item get "App Store Connect" --format json
```

- `SESAM_REASON` is required for an agent's shell commands. It goes into the
  log; it is not checked and grants nothing. A program that Claude Code
  starts itself, such as an MCP server configured as `op run -- ...`, needs
  none.
- `op item get` returns the item's id and its vault, never a field.
- `op run` replaces the values in the command's output with
  `<concealed by sesam>` unless `--no-masking` is given. As with the real
  `op`, an env file wins over what is already in the environment, and the
  last env file wins.
- A program an agent starts where Claude Code's environment does not reach,
  such as another terminal with `hc run`, does not carry Claude Code's mark.
  The agent starts it as `env SESAM_AGENT=1 SESAM_REASON="..." <command>`,
  and sesam answers its `op` calls as well. The session-start text tells the
  agent so.
- `sesam check` says whether the project's secrets are available right now.
  Run it before a script that needs secrets: some scripts swallow a failed
  `op read` and carry on without the secret.

A call that cannot be answered fails at once with one line on stderr that
starts with `sesam: <word>:`, and one of these exit codes:

| Exit | Word | Meaning |
|---|---|---|
| 64 | `unsupported` | sesam does not answer this `op` command or option |
| 65 | `no_reason` | `SESAM_REASON` is missing |
| 66 | `no_manifest` | the project has no `.claude/vault.json` |
| 67 | `not_found` | the whole item is approved, but has no such field or file |
| 69 | `locked` | nothing is unlocked |
| 70 | `internal` | something else went wrong; the line says what |
| 75 | `expired` | the unlock has ended |
| 77 | `not_approved` | the reference is not approved for this project |
| 78 | `sandboxed` | the agent's sandbox does not let the command reach sesam |

When a call is refused, an agent should not wait or retry. It goes on with
work that needs no secrets, and says so in its report. To ask for a new
secret it adds the entry to `.claude/vault.json`; you see it at your next
`sesam unlock`.

## Known limits

- A script that calls `op` by its full path (`/opt/homebrew/bin/op`) bypasses
  sesam and still opens a dialog.
- If sesam's `op` in `~/.local/bin` is removed or damaged, your own `op`
  stops working until you repair or remove it. The real one stays reachable
  by its full path.
- A program an agent starts in another terminal without the `SESAM_AGENT=1`
  mark reaches the real `op` and opens a dialog there.
- A command you run yourself from inside a Claude Code session (the `!`
  prefix) counts as inside Claude Code and is answered by sesam. The same
  goes for a terminal of your own that inherited `CLAUDECODE`, for example
  from a terminal multiplexer that was started inside a session.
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
