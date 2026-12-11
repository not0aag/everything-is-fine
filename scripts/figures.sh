#!/bin/sh
# Regenerates the timelines shown in the README.
set -eu
cargo build --release --quiet
fine=target/release/fine
mkdir -p docs/img
"$fine" shrink --seed 36 --bug stale-read --svg docs/img/stale-read.svg > /dev/null || true
"$fine" shrink --seed 54159 --bug forget-vote --chaos high --svg docs/img/two-leaders.svg > /dev/null || true
