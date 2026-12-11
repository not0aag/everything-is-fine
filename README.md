# Everything is fine

[![CI](https://github.com/not0aag/everything-is-fine/actions/workflows/ci.yml/badge.svg)](https://github.com/not0aag/everything-is-fine/actions/workflows/ci.yml)

A deterministic simulator for a Raft key-value store. It runs a cluster through crashes, network partitions, packet loss and slow links on one thread with a fake clock, checks what the clients saw for linearizability, and when something breaks, cuts the fault plan down to the few events that caused it and draws the timeline. A seed is a complete description of a run, so every failure replays exactly.

<p align="center"><img src="docs/img/stale-read.svg" alt="Timeline of a five-node cluster: n0 stays leader on its own side of a partition while n4 leads the majority, and a client read served by n0 returns a value written before the partition" width="100%"></p>

*`fine shrink --seed 36 --bug stale-read`. One fault is left of the 52 the seed planned: at 0.882 s a partition cuts n0 off from the other four. n0 was leader and nothing tells it otherwise, so it stays leader of a cluster of one (shaded) while the majority elects n4. With the planted bug, a leader answers reads from its own copy of the data without checking that it is still leader, so a read of key 0 that client c1 starts at 2.981 s is answered by n0 with 21, a value written just before the partition. Clients had written key 0 several times since, and no ordering of the 41 operations on it can explain that answer.*

## Running it

```console
$ cargo install --git https://github.com/not0aag/everything-is-fine
$ fine explore --seeds 10000
0 of 10000 seeds failed (3.75s, 4 threads).
$ fine explore --seeds 10000 --bug stale-read --nodes 3 --chaos high
3145 of 10000 seeds failed (1.64s, 4 threads).
  seed 1: no order of the 48 operations on key 0 up to 9.657s matches what clients saw
  seed 7: no order of the 99 operations on key 2 up to 18.126s matches what clients saw
  seed 15: no order of the 34 operations on key 0 up to 11.356s matches what clients saw
  ...
```

Each seed is a 20-second run of a five-node cluster (by default) with three clients doing reads and writes on three keys. `explore` runs seeds in parallel and lists the ones that failed. `run` shows one seed in full, and `shrink` finds a smaller fault plan that still fails the same way:

```console
$ fine shrink --seed 54159 --bug forget-vote --chaos high --svg two-leaders.svg
seed 54159: 136 faults cut to 6 in 27 runs

   1    0.314s  n0 is migrated to a cheaper instance mid-sentence.
   2    0.475s  n0 comes back with its disk intact and no memory of the last few seconds.
   3    1.221s  A network engineer "tidies up" the switch between {n0,n4} and {n1,n2,n3}.
   4    1.428s  The status page stays green while a bad route cuts off {n0,n2,n3,n4} and {n1}.
   5    1.582s  n3 is restarted by an over-eager deploy script.
   6    1.624s  n3 comes back with its disk intact and no memory of the last few seconds.

35 entries committed, 34 of 37 client operations answered, 3 elections, 51 of 584 messages lost.
Everything is not fine: two leaders in term 2: n1 and n0 (at 1.641s).
```

The first partition lets n1, n2 and n3 elect n1 in term 2. The second one moves n1 to the other side, alone, still leader. Then n3 crashes, and because the `forget-vote` bug keeps `votedFor` in memory instead of on disk, it comes back with no record that it already voted in term 2. It votes for n0, which with n4 and itself has three votes out of five.

<p align="center"><img src="docs/img/two-leaders.svg" alt="Timeline of the same run: n1 becomes leader of term 2 at 1.425 s and n0 becomes leader of the same term at 1.641 s, after n3 restarts" width="100%"></p>

Options common to all three commands: `--nodes` (1 to 9), `--chaos low|medium|high`, `--seconds`, `--no-noop` and `--bug`, which can be given more than once. `run --json` prints the whole run, history and timeline included. The exit code is 0 when everything is fine, 1 when it isn't and 2 for bad arguments.

## What it checks

While the cluster runs, the simulator watches for two leaders in the same term (Election Safety in the Raft paper) and for two nodes applying different entries at the same log index (State Machine Safety). After the run it checks every key's history for linearizability: is there a single order of the operations, each placed somewhere between its call and its answer, that a single copy of the store would have produced? If not, it reports the shortest prefix of the history that already fails.

## The planted bugs

Each bug switches off one rule from the [Raft paper](https://raft.github.io/raft.pdf). The numbers are failing seeds out of 10,000 at `--chaos high`, from `scripts/rates.sh`.

| `--bug` | The rule it breaks | 3 nodes | 5 nodes |
| --- | --- | ---: | ---: |
| `skip-log-check` | Reject AppendEntries if the log has no entry at `prevLogIndex` with `prevLogTerm` (Figure 2) | 9,736 | 9,601 |
| `stale-read` | A leader must check that it hasn't been deposed before answering a read (section 8) | 3,145 | 1,715 |
| `commit-old-term` with `--no-noop` | Only entries from the leader's current term are committed by counting replicas (section 5.4.2) | 32 | 20 |
| `forget-vote` | `votedFor` is persistent state (Figure 2) | 14 | 1 |
| `commit-old-term` | as above, with the usual no-op entry at the start of each term | 1 | 0 |

Over 100,000 seeds, `forget-vote` on five nodes fails 17 times, and `commit-old-term` with the no-op fails 5 times on three nodes and twice on five. Without any bug, all six combinations of chaos level and cluster size pass 10,000 seeds each.

The `commit-old-term` numbers surprised me. I expected it to fail about as often as the others, and with the no-op it almost never does. A leader that starts its term by appending a no-op commits that no-op the normal way, which also commits everything before it, so the broken shortcut for older entries rarely gets a chance to matter. It still can: the shortcut only asks whether a majority stores the old entry, and a majority can store it before the no-op behind it arrives. The no-op narrows the window but doesn't close it, which is why the paper's rule is about terms and not about no-ops.

## How it works

The nodes are pure state machines. The simulator hands a node one input at a time (a message, a timer firing, a client request) and gets back a list of actions (send this, set that timer, I applied this entry). Nodes never read a clock or a socket, and the random numbers they need for election timeouts come from a generator the simulator gives them. The simulator keeps one event queue ordered by simulated time in microseconds, with ties broken by insertion order, and runs it on one thread. A 20-second run of five nodes takes about 1.5 ms on one core.

Every random choice comes from a seeded [xoshiro256**](https://prng.di.unimi.it/) generator, and each network link and each client has its own stream. With one shared stream, removing a fault from the plan would change how many random numbers get drawn before every later event, and the rest of the run would be a different run. With a stream per link, the parts of the run the fault didn't touch stay the same, which is what lets the shrinker remove faults and keep the failure. ([ADR 1](docs/adr/0001-a-random-stream-per-link.md))

Faults are planned up front from the seed: crashes (30% of them restart within 60 ms), partitions into two groups, and bursts of 20 to 60% packet loss, each followed by the event that undoes it. A crashed node keeps its term, vote and log, which are what Raft says to persist, and loses everything else. On top of the faults, messages are delayed by 1 to 10 ms, 2% are delayed by up to 400 ms (which reorders them), 1% are lost and 1% are delivered twice.

The linearizability checker is the Wing and Gong search with Lowe's memoisation of (operations linearized, state) pairs, the algorithm [Porcupine](https://github.com/anishathalye/porcupine) uses. Keys are independent, so each key is checked on its own. Writes carry unique values, so a read can only be explained by one write. ([ADR 2](docs/adr/0002-linearizability-checker.md))

The shrinker treats a fault and its undo as one episode, drops episodes that start after the failure, runs delta debugging over the rest, and then tries removing single events from the end. A candidate counts only if it fails the same way (two leaders stays two leaders). ([ADR 3](docs/adr/0003-shrinking.md))

[docs/DESIGN.md](docs/DESIGN.md) goes through the modules and the event loop in more detail.

## Limits

- It tests my Raft in my simulator. It can't be pointed at another system the way [Jepsen](https://jepsen.io/) can, and it doesn't run real code under a simulated runtime the way [madsim](https://github.com/madsim-rs/madsim) or [turmoil](https://github.com/tokio-rs/turmoil) do.
- The disk never lies. There are no lost fsyncs, torn writes or corrupted logs, and no clock skew, because nothing uses a clock. There are no membership changes, snapshots or log compaction either.
- The checker has a step budget per key. A run where it gives up is reported as "probably fine" rather than fine. That didn't happen in any of the 30,000 bug-free runs I checked.
- Shrinking is greedy. Failures that depend on exact timing shrink badly: `--seed 7525 --bug forget-vote --nodes 3 --chaos high` only gets from 128 faults to 72.

The idea is FoundationDB's: test the real protocol logic under a fake world that you control completely, so that a failure found once can be replayed forever. Will Wilson's talk [Testing Distributed Systems w/ Deterministic Simulation](https://thestrangeloop.com/2014/testing-distributed-systems-w-slash-deterministic-simulation.html) (Strange Loop 2014) is the best introduction.

## Building

Rust 1.85 or newer. `cargo test` runs the unit tests and `tests/properties.rs`, which checks that clean clusters pass, that each bug is caught at a known seed, that a seed replays byte for byte, and that shrinking keeps the failure. `scripts/rates.sh` regenerates the table above, and `scripts/figures.sh` the two timelines.

## License

MIT or Apache-2.0, at your option.
