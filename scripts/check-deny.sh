#!/bin/sh
# Apply deny.toml to the library with each TLS provider and to every interop harness.
set -eu
cd "$(dirname "$0")/.."
for provider in aws-lc-rs ring; do
    cargo deny --locked --features "mqtt,eebus-pairing,$provider" check
done
for manifest in interop/*/Cargo.toml; do
    cargo deny --locked --manifest-path "$manifest" --config deny.toml check
done
