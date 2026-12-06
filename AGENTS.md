# AGENTS.md

Guidance for coding agents working in this repository.

## Project

`acts` — a fast, lightweight, extensible workflow engine (Rust, edition 2024).

- `crates/` — core engine (`acts`, `acts-expr`, `acts-channel`, `acts-proto`, `acts-store`, `acts-server`)
- `packages/` — workflow packages (http, shell, state, nats, javascript)
- `plugins/` — integrations (grpc, web, nats)
- `examples/` — example packages/plugins

Dependency versions are declared **only** in `[workspace.dependencies]` of the
root `Cargo.toml`; members must use `workspace = true` and may only add
features. `deny.toml` + `cargo deny check` enforce this (single-version policy,
MSRV 1.91, license/advisory gates).

## Commit requirements (mandatory)

Every commit MUST pass all gates **before** you commit. Run them from the
repository root:

```sh
cargo clippy --all-targets --all-features --workspace --locked -- -D warnings
cargo fmt
cargo deny --locked check
cargo audit --ignore RUSTSEC-2023-0071 --ignore RUSTSEC-2026-0459 --ignore RUSTSEC-2025-0057 --ignore RUSTSEC-2024-0384 --ignore RUSTSEC-2026-0543
```

- Clippy runs exactly what CI runs (`.github/workflows/rust.yml`); any warning
  fails the build (`-D warnings`). Fix the code — never silence a lint with
  `#[allow(...)]` without a written justification at the attribute.
- `cargo fmt` formats all code; CI verifies with `cargo fmt --check`. If you
  want to verify without rewriting files, run `cargo fmt --check`.
- `--locked` means: if you changed any `Cargo.toml`, run `cargo update -p <crate>`
  (or `cargo check`) first so `Cargo.lock` is in sync, or the `--locked`
  commands above will fail on the lockfile check.
- `cargo deny --locked check` runs the `deny` job
  (`.github/workflows/supply-chain.yml`) with `deny.toml`: advisories, duplicate
  versions, licenses and sources over the all-features graph of the shipped
  platforms. It also warns about a `skip`/`skip-tree` entry the graph no longer
  matches, so refresh the baseline when dependencies move.
- `cargo audit` parses `Cargo.lock` directly, including crates no feature set
  enables. Its `--ignore` list MUST match the `audit` job in
  `.github/workflows/supply-chain.yml`, whose comments carry the review for
  each entry.
- The RustSec advisory database must be current. If the fetch fails, use the
  cached-database forms instead of skipping the gate:
  `cargo deny --offline --locked check` and
  `cargo audit -n --stale …` with the same ignores.

## Tests

Run the same per-crate suites CI runs (`.github/workflows/test.yml`) — every
`-p` invocation below must pass before delivery; do not substitute a single
`--workspace` run; if you encounter resource failure issues, add the parameter `-j 2 `to rerun:

```sh
cargo test -p acts --lib
cargo test -p acts --doc
cargo test -p acts --all-features
cargo test -p acts-expr --lib --all-features
cargo test -p acts-channel --lib
cargo test -p acts-plugin-* --lib
cargo test -p acts-package-* --lib
cargo test -p acts-store --lib --features sled,sqlite,postgres
cargo test -p acts-cli --lib
cargo test -p acts-server --lib
```

- `cargo test -p acts --features acl,snap` is the former `acts-acl` suite plus
  the secure-variable one: the user registry (`UserAcl`) lives behind `acts`'s
  `acl` feature and the snap registry behind its `snap` feature; their
  end-to-end cases are `crates/acts/tests/acl_users.rs` and
  `crates/acts/tests/snap_fetch.rs`. The run carries `assign` too: the
  assignment-surface cells (`act:transfer`/`act:delegate`/`act:undelegate`/
  `act:remind` through the wire table and the typed executor) are
  `assign`-gated and run with the feature on. The other commands run the
  default-feature builds.
- `cargo test -p acts --features delivery,assign` runs the ack-channel delivery
  surface (`ChannelOptions.ack`, the durable delivery rows, the persisted
  subscriptions, the retry timer and the `msg:*` actions) plus the
  assignment-restart cells, which need both features. The grpc/web/nats
  plugins and `acts-server` enable the features in their own manifests; a
  default `acts` build has no delivery machinery at all — channels are
  transient and the `msg:*` actions answer the feature refusal — and no
  assignment actions either: `act:transfer`/`act:delegate`/`act:undelegate`/
  `act:remind` answer the same one explicit refusal.
- `acts-store`'s postgres suite (`tests/postgres.rs`) needs a Postgres 16 on
  `localhost:5433` (password `yao`, db `tests`); the broker-backed suites of
  `acts-channel`/`acts-plugin-nats`/`acts-server` need NATS with JetStream on
  `127.0.0.1:4222`. Without these services the run is not green — CI starts
  both, so mirror that locally or say plainly which suites you could not run.
- Prefer extending an existing test near the changed code over creating new
  test files.

## Commits

Follow the existing style: conventional prefix (`feat`, `fix`, `test`,
`chore`, `build`, `security`), optional scope (`feat(acts-store): ...`),
imperative subject, lower-case start.
