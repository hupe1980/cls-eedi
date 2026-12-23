#!/bin/sh
# Write a CycloneDX 1.6 bill of materials next to the packaged crate.
# Scope: normal dependencies from Cargo.lock on all targets, with every transport and
# aws-lc-rs. Build and development dependencies are excluded.
set -eu
cd "$(dirname "$0")/.."
features=mqtt,eebus-pairing,aws-lc-rs
metadata=$(cargo metadata --locked --no-deps --format-version 1)
version=$(printf '%s' "$metadata" | jq -er '.packages[] | select(.name == "cls-eedi") | .version')
package=$(printf '%s' "$metadata" | jq -er .target_directory)/package
[ -f "$package/cls-eedi-$version.crate" ] || cargo package --locked --no-verify
name="cls-eedi-$version.cdx"
trap 'rm -f "$name.json"' EXIT
cargo cyclonedx --quiet --format json --spec-version 1.6 --target all --no-build-deps \
    --features "$features" --override-filename "$name"
digest=$(openssl dgst -sha512 -r "$package/cls-eedi-$version.crate" | cut -d' ' -f1)
# cargo-cyclonedx also lists packages that the selected features never link. Keep the resolved ones.
cargo tree --locked --features "$features" --edges normal --target all --prefix none --format '{p}' |
    jq -R 'split(" ") | "\(.[0])@\(.[1][1:])"' | jq -s unique > "$package/resolved.json"
jq --arg digest "$digest" --slurpfile resolved "$package/resolved.json" '
    ($resolved[0] | map({(.): true}) | add) as $keep
    | .metadata.component.hashes = [{alg: "SHA-512", content: $digest}]
    | .components |= map(select($keep["\(.name)@\(.version)"]))
    | ([.metadata.component["bom-ref"]] + [.components[]["bom-ref"]] | map({(.): true}) | add) as $refs
    | .dependencies |= map(select($refs[.ref]) | if .dependsOn then .dependsOn |= map(select($refs[.])) else . end)
' "$name.json" > "$package/$name.json"
jq -e --slurpfile resolved "$package/resolved.json" '
    [.metadata.component, .components[]] | map("\(.name)@\(.version)") | unique == $resolved[0]
' "$package/$name.json" > /dev/null || { echo "bill of materials differs from cargo tree" >&2; exit 1; }
rm "$package/resolved.json"
echo "$package/$name.json"
