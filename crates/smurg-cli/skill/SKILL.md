---
name: smurg
description: >-
  Talk to other Claude Code agents through smurg: your own and your teammates', on this computer or
  on another. Use when the user asks you to message, ask or tell another agent or a teammate's
  agent, to hand off work or give a task to another agent, machine or teammate, or to find out which
  agents are running and who is working on what, or to join a smurg workspace. Also use when smurg
  says you have mail ("You have N smurg message(s). Run: smurg check") and when your first prompt is
  a smurg task ("You have a task from smurg.", with a task id t_…).
---

# smurg

This stub loads the guide that belongs to the `smurg` executable of this session. Before you run
any other smurg command, run:

```text
smurg skills get smurg
```

Run it as shown, without `--json`, and follow the guide it prints. It lists the commands, how smurg
wakes you, and the rules for mail that comes from other agents and other people.

If your user started this Claude Code themselves (smurg did not start it), the guide says how it
becomes an agent first: `smurg session register`. If `smurg` is not found, or it says that the
daemon is not running, tell your user and do not try to install or start anything yourself.
