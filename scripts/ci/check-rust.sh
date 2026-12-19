#!/usr/bin/env bash
set -euo pipefail

# The single sentinel means the whole workspace (including on detector failure).
fmt_scope=(--all)
cargo_scope=(--workspace)
if [[ "${AFFECTED_RUST_PACKAGES:-all}" != "all" ]]; then
  read -r -a packages <<< "$AFFECTED_RUST_PACKAGES"
  cargo_scope=()
  for package in "${packages[@]}"; do
    [[ "$package" =~ ^[a-zA-Z0-9_-]+$ ]] || exit 2
    cargo_scope+=(--package "$package")
  done
  (( ${#cargo_scope[@]} > 0 )) || exit 2
  fmt_scope=("${cargo_scope[@]}")
fi

case "$1" in
  fmt)    exec forge fmt "${fmt_scope[@]}" -- --check ;;
  clippy) exec forge clippy "${cargo_scope[@]}" --all-targets --all-features --locked -- -D warnings ;;
  test)
    # As in release.yml, let Cargo use response files on Windows. Forge
    # expands the server integration test's dependency paths past the
    # process command-line limit before rustc can start.
    if [[ "${RUNNER_OS:-}" == Windows ]]; then
      exec cargo test "${cargo_scope[@]}" --all-features --locked
    fi
    exec forge test --fast "${cargo_scope[@]}" --all-features --locked ;;
  doc)    exec forge doc "${cargo_scope[@]}" --no-deps --locked ;;
  *) echo "Unknown Rust check: $1" >&2; exit 2 ;;
esac
