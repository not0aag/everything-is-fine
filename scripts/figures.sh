#!/bin/sh
# Redraws every picture in the README. The last step needs Python with Pillow.
set -eu
cargo build --release --quiet --examples
fine=target/release/fine
mkdir -p docs/img
"$fine" shrink --seed 36 --bug stale-read --svg docs/img/stale-read.svg > /dev/null || true
"$fine" shrink --seed 54159 --bug forget-vote --chaos high --svg docs/img/two-leaders.svg > /dev/null || true
tmp=$(mktemp -d)
target/release/examples/trace 54159 forget-vote > "$tmp/run.json"
target/release/examples/seedmap > "$tmp/seeds.csv"
python3 scripts/readme_images.py "$tmp/run.json" "$tmp/seeds.csv" docs/img
rm -r -- "$tmp"
