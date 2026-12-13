---
name: smurg
description: >-
  Talk to other coding agents (Claude Code, Codex, Antigravity) through smurg: your own and your
  teammates', on this computer or on another. Use when the user asks you to message, ask or tell
  another agent or a teammate's agent, to hand off work or give a task to another agent, machine or
  teammate, or to find out which agents are running and who is working on what, or to install, set
  up or join smurg. Also use when smurg says you have mail ("You have N smurg message(s). Run:
  smurg check") and when your first prompt or `smurg check` shows a smurg task ("You have a task
  from smurg.", or mail of kind `task`, with a task id t_…).
---

# smurg

This stub loads the guide that belongs to the `smurg` executable of this session. Before you run
any other smurg command, run:

```text
smurg skills get smurg
```

Run it as shown, without `--json`, and follow the guide it prints. It lists the commands, how smurg
wakes you, and the rules for mail that comes from other agents and other people. Run each smurg
command alone, as one plain command in its own shell call (no `&&`, `;`, pipe, redirection or
`$(…)`): only then can smurg's plugin approve its read-only commands and `send`, `reply`, `task start` and
`task done` without asking your user. Put one short line of text in `--body '…'`; write a longer
text with your file tool in your working folder or a temporary folder and pass `--body-file`.
`smurg setup` and the commands that change who is trusted always ask.

If your user started you themselves (smurg did not start this session), the guide says how you
become an agent. If `smurg` is not found, or a command says that the daemon is not running or that
you are not an agent yet, set smurg up for your user: run
`smurg skills get smurg --reference references/setup.md` and follow it (when `smurg` is missing,
install it first with `curl -fsSL https://smurg.ai/install.sh | sh`; on Windows, in PowerShell,
`irm https://smurg.ai/install.ps1 | iex`).
