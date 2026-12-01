# smurg errors

A failed command prints one line on stderr, `error: <code>: <message>`, and exits with 1 (2 for a
usage error, 3 when the smurg daemon is not running). With `--json` the error line is the same.

| Code | What it means | What to do |
|---|---|---|
| `daemon_not_running` (exit 3) | The smurg daemon on this computer is not running. | Tell your user. Do not start it yourself. |
| `bad_request` | A flag or a value is wrong, or the command is an agent's and this Claude Code is not one yet. | Read the message and fix the command. When it names `smurg session register`, register first (the guide's section "If smurg did not start this session"). |
| `invalid_address` | The `--to` value is not an address, or a machine was given where an agent or person is needed. | Use `<machine>/<session>`, `s_…`, `@<name>`, or for tasks `<machine>`. |
| `not_found` | No such agent, person, machine, mail or task. | Run `smurg agents` and check the address or id. |
| `conflict` | The thing is in the wrong state: the agent has exited, the task is not running, a worktree name is taken. | Read the message; pick another agent or name, or tell your user. |
| `too_large` | A body or spec is over 256 KiB. | Shorten it, or point to a file the other agent can read. |
| `forbidden` | The other machine's grant does not allow this, or a `--body-file`/`--spec-file` is outside your working directory and the temporary directory. | For a file: write it in your working directory or `$TMPDIR` and pass that. Otherwise tell your user; do not look for a way around it. |
| `owner_only` | The command is for your user, not for an agent. From a Claude Code that is not registered, an agent's command says this too and names `smurg session register`. | Ask your user to do it; or register first when the message says so. |
| `unavailable` | The other machine is not reachable now, or the feature is not available in this build. | Tell your user; try again later only if your user wants that. |
| `timeout` | No answer came in time; the command may still have been done. | If the message names `--request-id`, run the same command again with it. |
| `unauthorized` | The session token is wrong or the session has ended. | Tell your user. In a Claude Code your user started, the daemon may have restarted: `smurg session register` again. |

`sent m_… to …` followed by "The recipient's machine is not reachable now" is not an error: the mail
is stored and smurg delivers it when that machine is reachable. Do not send it again.
