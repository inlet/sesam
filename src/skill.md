---
name: sesam
description: Use when a command needs a secret from 1Password (op read, op run, op inject, op item get) or fails with a line that starts with "sesam:". Explains how secrets reach agent sessions on this machine and what to do when a call is refused.
---

# Secrets through sesam

On this machine `op`, the 1Password CLI, is answered by sesam when an agent
runs it. It never opens 1Password: it serves only what the owner approved
for this project, for a limited time.

## Using secrets

- sesam answers `op read`, `op run`, `op inject` and
  `op item get --format json`, nothing else.
- Say why in front of every command that needs secrets:
  `SESAM_REASON="run the deploy" op run --env-file .env -- ./deploy.sh`
- Run `sesam check` before a script that needs secrets; exit 0 means they
  are available.
- A project lists the secrets it asks for in `.agents/vault.json`:

  ```json
  {"secrets": ["op://Private/Cloudflare API/token"]}
  ```

  To ask for another, add its reference there. The owner approves it at the
  next `sesam unlock`.

## When a call is refused

It fails at once with one line, `sesam: <word>: ...`. Never wait or retry.
Go on with work that needs no secrets, and say in your report what you could
not do and why.

| Word | Meaning | What to do |
|---|---|---|
| `locked`, `expired` | nothing is unlocked | the owner must run `sesam unlock` |
| `not_approved` | this reference is not approved | add it to `.agents/vault.json` |
| `not_found` | the approved item has no such field | check the reference |
| `no_reason` | `SESAM_REASON` is missing | set it on the command |
| `no_manifest` | this project asks for no secrets | add `.agents/vault.json` if it needs some |
| `sandboxed` | your sandbox does not let the command reach sesam | ask to run the command outside the sandbox |
| `unsupported` | sesam does not answer this `op` command | use one of the four above |

## Programs started elsewhere

A program you start where your own environment does not reach, such as in
another terminal, carries no agent mark: its `op` would open 1Password and
wait for the owner. Start it as
`env SESAM_AGENT=1 SESAM_REASON="..." <command>`.
