# 3. Shrink by fault episodes, then by single events

## Status

Accepted.

## Context

A failing seed at `--chaos high` typically plans 100 to 150 faults. Most of them have nothing to do with the failure, and reading the whole story to find the two that matter is the part of debugging the tool should do instead.

Faults come in pairs: a crash and its restart, a partition and its heal, a loss burst and its calm. Removing a crash but keeping its restart does nothing useful, and removing a restart but keeping the crash leaves a node down for the rest of the run, which is a different experiment.

## Decision

`shrink::shrink` works in three passes, and accepts a candidate plan only if it still fails with the same kind of violation (two leaders, diverged log, or not linearizable).

1. Group each fault with the first later event that undoes it into an episode. Drop every episode that starts after the violation was detected, since it can't have caused it. For a linearizability failure the detection time is the last answer in the shortest failing prefix.
2. Run delta debugging (Zeller and Hildebrandt, "Simplifying and Isolating Failure-Inducing Input", IEEE TSE 28(2), 2002) over the episodes: try removing chunks, halving the chunk size when no chunk can go.
3. Try removing single events, latest first. This drops undo events that come after the failure, and occasionally a restart or heal whose absence still fails the same way.

## Consequences

- Plans usually shrink to a handful of faults within a few dozen reruns. The README's two examples go from 52 faults to 1 and from 136 to 6.
- Delta debugging stops when no single remaining episode can be removed. That is a local minimum, not the smallest plan that fails.
- Failures that need precise timing shrink poorly, because removing an unrelated fault still moves the timing of everything on the links it touched. The README gives a seed that only goes from 128 faults to 72.
- Each pass reruns the whole simulation. At about 1.5 ms a run that's cheap, so there's no attempt to replay only part of a run.
