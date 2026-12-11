# 2. Check linearizability per key with the Wing and Gong search, and report the shortest failing prefix

## Status

Accepted.

## Context

Raft's own safety properties (one leader per term, no two different entries applied at the same index) can be checked as the run goes. They don't cover everything a client can see. The `stale-read` bug breaks neither of them: the stale leader never appends anything, it just answers from old state. The property clients care about is linearizability, and checking it is NP-complete in general (Gibbons and Korach, 1997).

## Decision

After the run, check each key's history separately. Linearizability is local (Herlihy and Wing, 1990), so a history of independent keys is linearizable exactly when each key's sub-history is, and three short histories are far cheaper to search than one long one.

For each key, run the Wing and Gong backtracking search over a list of call and return events, with Lowe's memoisation: remember every (set of operations linearized, state) pair already explored and never explore it twice. The set is a bitset, the state is the key's current value. This is the algorithm Porcupine uses.

Writes always carry values no one has written before, so a read's answer names the one write it must come after.

Operations that never returned may have taken effect or not: a pending write can be placed anywhere after its call, and a pending read is dropped because it constrains nothing.

When a key fails, binary search over the return times for the earliest cut of the history that already fails, treating operations still running at the cut as pending. A prefix of a linearizable history is linearizable, so failing is monotone in the cut and the search is valid. The CLI and the picture show the end of that prefix, which is where the impossible answer is.

The search has a budget of 20 million steps per key. If it runs out, the key is recorded as undecided, the run is reported as "probably fine", and `explore` counts such seeds separately.

## Consequences

- A 20-second run has a few hundred operations per key, and the whole run, check included, takes about 1.5 ms. The budget was never reached in the 30,000 bug-free runs measured for the README.
- The reported prefix can still be long (the README's example has 41 operations), but the last few lines always contain the read that can't be explained.
- The checker assumes a register per key. It would need a different model for anything richer, such as compare-and-set.
