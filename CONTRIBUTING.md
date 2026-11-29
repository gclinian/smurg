# Contributing to smurg

Thank you for helping. Bugs and ideas: open an issue. Security problems: see [SECURITY.md](SECURITY.md), never a
public issue.

smurg 0.8.0 is a Rust rewrite and a prototype. The design is [docs/design/v0.8.0/DESIGN.md](docs/design/v0.8.0/DESIGN.md);
setup, layout and tests are in [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md).

## Before a pull request

```sh
scripts/bootstrap-tools.sh     # once: the repo's own pnpm, into .tools/
source scripts/env.sh          # in every shell
pnpm install
pnpm check                     # = pnpm check:ui && pnpm check:rust
```

`pnpm check:rust` is `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test --workspace` and the WASM check of the relay. `pnpm check:ui` is the interface's type check, tests and
build. Both must pass. If you changed a type of the local API in `smurg-proto`, regenerate the TypeScript types
(`cargo test -p smurg-proto --features ts --test export_ts`) and commit them.

You need neither Claude Code nor a Claude account: the tests use the stand-in `smurg-test-claude` and the dev
relay's dev login.

## Style

- Rust: `rustfmt` with the repository's `rustfmt.toml`; no `unsafe`; no `unwrap`/`expect` outside tests.
- TypeScript: strict mode (`tsconfig.base.json`); exact dependency versions.
- Write plainly: short sentences, words a newcomer knows, in code comments and documents alike.
- Say what you verified and what you did not, in the pull request and in the commit message.
- Follow the working rules in [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md#working-rules): never signal a process
  you did not start, no real credentials or real `claude` in tests, nothing global.

## Commit messages

Look at `git log` for the style. A short subject line that names the part and the change, then a body in plain
sentences: what changed, why, and what was and was not tested. For example:

```
smurg 0.8.0, step 3: machine to machine

Login at the relay, the room socket per workspace, invites and the join over Noise XXpsk3, ...
Tested with a relay and two or three daemons in one test, a hostile peer included; TLS to a real
relay and the device login against Google were not exercised.
```
