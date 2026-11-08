#!/usr/bin/env bash
# Sourced by mise ([env] in mise.toml) for local builds; the workflows (CI is
# set) install only Rust, keep their own cache and get none of this. See
# docs/testing.md.
if [[ -z "${CI:-}" ]]; then
  # Worktrees share compiled dependencies instead of each building them.
  export RUSTC_WRAPPER=sccache
  export SCCACHE_CACHE_SIZE=30G
  # Chromium (CEF) is downloaded once, to $CEF_PATH/<version>, rather than
  # into every target directory. macOS bundles take CEF_PATH as the
  # distribution itself, so it stays unset there.
  if [[ "$(uname -s)" == Linux ]]; then
    export CEF_PATH="${CEF_PATH:-$HOME/.cache/girard/cef}"
  fi
fi
