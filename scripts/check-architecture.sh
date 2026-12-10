#!/usr/bin/env bash
# Structural rules that clippy cannot express. Run by the pre-commit hook and CI.
set -euo pipefail
cd "$(dirname "$0")/.."
fail=0
err() { echo "check-architecture: $*" >&2; fail=1; }

# Dependencies point inwards: tenaz-core depends on no other tenaz crate and
# holds no process, network or HTTP code (that belongs in an adapter behind a port).
if grep -nE '^tenaz-' crates/core/Cargo.toml; then
  err "tenaz-core must not depend on other tenaz crates"
fi
if grep -nE '^(reqwest|hyper|hyper-util|axum|rmcp|agent-client-protocol|landlock)\b' crates/core/Cargo.toml; then
  err "tenaz-core must not depend on network, protocol or OS crates"
fi
# child_env builds the commands the adapters start, and starts none.
if grep -rnE 'tokio::process|std::net::|tokio::net::' crates/core/src \
  || grep -rnE 'Command::new' crates/core/src --exclude=child_env.rs \
  || grep -nE '\.(spawn|output|status|exec)\(' crates/core/src/child_env.rs; then
  err "tenaz-core must not spawn processes or open sockets; add a port and an adapter"
fi

# No process a run starts inherits an endpoint's key (ADR 0049): every
# command is built by tenaz_core::child_env::command, which leaves the keys
# out, and the ACP library's launch goes through
# child_env::env_wrapper_without in the one file it is built in. The adapters' testing.rs is exempt only as
# long as it is compiled for tests and the `testing` feature, which no
# production build enables.
if grep -rnE 'Command::new\(|Command as |AcpAgentConfig::new|AcpAgent::(from_args|from_str)|parse::<AcpAgent>' crates/*/src \
  | grep -vE '^(crates/core/src/child_env\.rs|crates/adapters/src/testing\.rs):' \
  | grep -vE '^crates/acp/src/lib\.rs:[0-9]+:.*AcpAgentConfig::new'; then
  err "build every command with tenaz_core::child_env::command (ADR 0049)"
fi

# Tests on the virtual clock (every orchestrator scenario uses it) run under
# paused time (ADR 0006): without it the clock runs in real time and timers
# fire in whatever order the machine allows.
while IFS= read -r f; do
  if grep -nE '^[[:space:]]*#\[tokio::test' "$f" | grep -v 'start_paused = true'; then
    err "$f: use #[tokio::test(start_paused = true)] (ADR 0006)"
  fi
done < <(grep -rlE 'VirtualClock' crates/core/src)

# Only the binary may use anyhow; libraries return thiserror enums.
for toml in crates/*/Cargo.toml; do
  [ "$toml" = crates/cli/Cargo.toml ] && continue
  if sed -n '/^\[dependencies\]/,/^\[/p' "$toml" | grep -qE '^anyhow\b'; then
    err "$toml: anyhow is only for the binary (crates/cli)"
  fi
done

# Every crate inherits the workspace lints and takes its versions from the workspace.
for toml in crates/*/Cargo.toml; do
  if ! grep -qE '^\[lints\]' "$toml" || ! sed -n '/^\[lints\]/,/^\[/p' "$toml" | grep -q 'workspace = true'; then
    err "$toml: needs [lints] workspace = true"
  fi
  if sed -n '/dependencies\]/,/^\[[^d]/p' "$toml" | grep -E '^[a-z0-9_-]+ *= *("|\{ *version)' ; then
    err "$toml: declare dependency versions in the root Cargo.toml and use workspace = true"
  fi
done

# The binary's HTTP client speaks TLS, for endpoints at https:// (ADR
# 0049). CI builds only with tests, where a dev-dependency of tenaz-mcp
# gives reqwest TLS anyway; without `rustls`, a plain `cargo build -p tenaz`
# does not compile, so only the release would find out.
if tree=$(cargo tree -p tenaz -e normal,features -i reqwest --locked); then
  grep -q 'reqwest feature "rustls"' <<<"$tree" ||
    err "the tenaz binary's reqwest must have the rustls feature (ADR 0049)"
else
  err "cargo tree failed; cannot check that reqwest has the rustls feature"
fi

exit $fail
