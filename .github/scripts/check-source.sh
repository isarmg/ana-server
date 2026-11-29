#!/usr/bin/env bash
set -euo pipefail

npm run check:dependencies --prefix web
(
  cd web
  npx playwright install --with-deps chromium firefox
  node tests/browser-acceptance.mjs
  npm run test:startup
)

./scripts/check-workflow-supply-chain.sh
python3 -I -B .github/scripts/test-release-workflow.py
python3 -I -B scripts/test-package-boundary.py
python3 -I -B scripts/test-installed-lifecycle-adapter.py
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --manifest-path tools/install/Cargo.toml --all-targets --locked -- -D warnings
cargo test --workspace --locked -- --test-threads=2
cargo test --manifest-path tools/install/Cargo.toml --locked -- --test-threads=2
