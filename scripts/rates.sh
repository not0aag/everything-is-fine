#!/bin/sh
# Counts failing seeds for each planted bug. The numbers in the README come
# from this script. Usage: scripts/rates.sh [seeds]
set -eu
seeds=${1:-10000}
cargo build --release --quiet
fine=target/release/fine
row() {
    printf '%-42s ' "$*"
    "$fine" explore --seeds "$seeds" "$@" | head -n 1
}
for chaos in low medium high; do
    for nodes in 3 5; do
        row --chaos "$chaos" --nodes "$nodes"
    done
done
for bug in stale-read skip-log-check forget-vote; do
    for nodes in 3 5; do
        row --bug "$bug" --nodes "$nodes" --chaos high
    done
done
for nodes in 3 5; do
    row --bug commit-old-term --nodes "$nodes" --chaos high
    row --bug commit-old-term --nodes "$nodes" --chaos high --no-noop
done
