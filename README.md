<p align="center">
  <img src="docs/img/banner.png" alt="everything is fine: a Raft cluster on a fake clock, broken on purpose, with every failure replayable from one number. On the right, five nodes in a ring, two of them leaders of the same term, with a partition drawn between them." width="100%">
</p>

<p align="center">
  <a href="https://github.com/not0aag/everything-is-fine/actions/workflows/ci.yml"><img src="https://github.com/not0aag/everything-is-fine/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://www.rust-lang.org"><img src="https://img.shields.io/badge/rust-1.85%2B-orange" alt="Rust 1.85 or newer"></a>
  <a href="Cargo.toml"><img src="https://img.shields.io/badge/unsafe-forbidden-success" alt="No unsafe code"></a>
  <a href="#license"><img src="https://img.shields.io/badge/license-MIT%20or%20Apache--2.0-blue" alt="MIT or Apache 2.0"></a>
</p>

<p align="center">
  <img src="docs/img/numbers.svg" alt="3.9 s for 10,000 seeds of 20 simulated seconds each on 4 cores; 13,000 times faster than real time, 1.5 ms per run on one core; 136 faults cut to 6 by the shrinker for seed 54159; 4 of 4 planted bugs caught on three nodes at high chaos" width="100%">
</p>

<p align="center"><b><a href="https://not0aag.github.io/try/everything-is-fine">Try it in your browser</a></b>: switch on a bug, replay seed 54159 and watch a second leader appear, with the simulator compiled to WebAssembly.</p>

Distributed systems fail in ways that are hard to see and harder to repeat: a message arrives late, a node restarts at the wrong moment, and two machines both believe they are in charge. This project is a Raft key-value store and a simulator that attacks it. The simulator runs the whole cluster on one thread with a fake clock, throws crashes, partitions, packet loss and slow links at it, and checks everything the clients saw. When something breaks it cuts the run down to the handful of events that caused it and draws them.

Every random choice in a run comes from one seed, so a failure found once can be replayed forever, byte for byte, on any machine.

<p align="center">
  <img src="docs/img/cluster.gif" alt="Animation of a five-node cluster. A partition cuts n1 off; n1 stays leader of term 2. n3 crashes and comes back without remembering its vote, votes for n0, and n0 becomes a second leader of term 2." width="100%">
</p>

*A real failure, replayed from `--seed 54159 --bug forget-vote`. n1 wins term 2 and is then cut off by a partition, still believing it leads. n3 crashes and, because of the planted bug, comes back with no memory that it already voted in term 2. It votes for n0, and n0 becomes a second leader of the same term. Green dots are log entries and heartbeats, blue are votes, red ones die in the partition.*

## Ten thousand universes

Each run is 20 seconds of a cluster under fire, so `fine explore` can try thousands of them in seconds. Below, each square is one seed, a run of three nodes at the highest chaos level, coloured by what went wrong. Correct Raft survives every one. Each planted bug switches off one rule from the [Raft paper](https://raft.github.io/raft.pdf), and some of them hide very well.

<p align="center">
  <img src="docs/img/seed-map.png" alt="Five 100 by 100 grids of seeds. No bug: 0 of 10,000 fail. skip-log-check: 9,736 fail with diverged logs. stale-read: 3,145 fail as not linearizable. commit-old-term without the no-op: 32 fail with diverged logs. forget-vote: 14 fail with two leaders." width="100%">
</p>

A bug that breaks one run in a thousand would almost never show up in a handful of integration tests. Here it shows up in a few seconds, with the seed that reproduces it.

| `--bug` | The rule it breaks | 3 nodes | 5 nodes |
| --- | --- | ---: | ---: |
| `skip-log-check` | Reject AppendEntries if the log has no entry at `prevLogIndex` with `prevLogTerm` (Figure 2) | 9,736 | 9,601 |
| `stale-read` | A leader must check that it hasn't been deposed before answering a read (section 8) | 3,145 | 1,715 |
| `commit-old-term` with `--no-noop` | Only entries from the leader's current term are committed by counting replicas (section 5.4.2) | 32 | 20 |
| `forget-vote` | `votedFor` is persistent state (Figure 2) | 14 | 1 |
| `commit-old-term` | as above, with the usual no-op entry at the start of each term | 1 | 0 |

Failing seeds out of 10,000 at `--chaos high`, from `scripts/rates.sh`. Over 100,000 seeds, `forget-vote` on five nodes fails 17 times, and `commit-old-term` with the no-op fails 5 times on three nodes and twice on five.

The `commit-old-term` numbers surprised me. I expected it to fail about as often as the others, and with the no-op it almost never does. A leader that starts its term by appending a no-op commits that no-op the normal way, which also commits everything before it, so the broken shortcut for older entries rarely gets a chance to matter. It still can: the shortcut only asks whether a majority stores the old entry, and a majority can store it before the no-op behind it arrives. The no-op narrows the window but doesn't close it, which is why the paper's rule is about terms and not about no-ops.

## From 136 faults to 6

A failing seed usually comes with a lot of noise. Seed 54159 planned 136 faults over 20 seconds. The shrinker reruns the seed with faults taken away, keeps every removal that still ends in the same failure, and stops when nothing more can go. Here 27 reruns leave 6 faults, all in the first 1.7 seconds.

<p align="center">
  <img src="docs/img/shrink.png" alt="Top: 136 planned faults spread over 20 seconds, most after the failure at 1.641 s. Bottom: a close-up of the first 1.7 seconds. Of the 11 faults before the failure, 6 are kept: n0 crashes, n0 back, partition, partition, n3 crashes, n3 back." width="100%">
</p>

The shrunk run tells its own story:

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

and draws it, one row per node, with leaders in blue and the side that lost the majority shaded:

<p align="center"><img src="docs/img/two-leaders.svg" alt="Timeline of the same run: n1 becomes leader of term 2 at 1.425 s and n0 becomes leader of the same term at 1.641 s, after n3 restarts" width="100%"></p>

## A read from the past

Not every failure is two leaders. Some only show up in what the clients saw. With `stale-read`, a leader answers reads from its own copy of the data without checking that it is still leader:

<p align="center"><img src="docs/img/stale-read.svg" alt="Timeline of a five-node cluster: n0 stays leader on its own side of a partition while n4 leads the majority, and a client read served by n0 returns a value written before the partition" width="100%"></p>

*`fine shrink --seed 36 --bug stale-read`. One fault is left of the 52 the seed planned: at 0.882 s a partition cuts n0 off from the other four. n0 was leader and nothing tells it otherwise, so it stays leader of a cluster of one (shaded) while the majority elects n4. A read of key 0 that client c1 starts at 2.981 s is answered by n0 with 21, a value written just before the partition. Clients had written key 0 several times since, and no ordering of the 41 operations on it can explain that answer.*

The checker that catches this looks only at the clients' calls and answers. It asks whether there is a single order of the operations, each placed somewhere between its call and its answer, that one copy of the store would have produced. If not, the history is not linearizable, and it reports the shortest prefix of the history that already fails. While the cluster runs, the simulator also watches for two leaders in the same term and for two nodes applying different entries at the same log index.

## How it works

<p align="center">
  <img src="docs/img/pipeline.svg" alt="Seed, then fault plan, then simulator, then checks, then shrinker, then timeline" width="100%">
</p>

The Raft nodes never touch a real clock or a real socket. The simulator hands a node one input at a time (a message, a timer firing, a client request) and gets back a list of actions (send this, set that timer, I applied this entry). It keeps one queue of events ordered by simulated time and runs it on one thread, which is why a 20-second run takes about 1.5 ms.

Every random number comes from the seed, and each network link and each client gets its own stream of them. That detail is what makes shrinking work: with one shared stream, removing a fault would shift every random draw after it and the rest of the run would be a different run. With a stream per link, the parts of the run the fault didn't touch stay exactly the same ([ADR 1](docs/adr/0001-a-random-stream-per-link.md)).

Faults are planned up front from the seed: crashes (30% of them restart within 60 ms), partitions into two groups, and bursts of 20 to 60% packet loss, each followed by the event that undoes it. A crashed node keeps its term, vote and log, which is what Raft says to persist, and loses everything else. On top of that, messages are delayed by 1 to 10 ms, 2% are delayed by up to 400 ms (which reorders them), 1% are lost and 1% are delivered twice.

The linearizability checker is the Wing and Gong search with Lowe's memoisation, the algorithm [Porcupine](https://github.com/anishathalye/porcupine) uses ([ADR 2](docs/adr/0002-linearizability-checker.md)). The shrinker treats a fault and its undo as one episode and runs delta debugging over them ([ADR 3](docs/adr/0003-shrinking.md)). [docs/DESIGN.md](docs/DESIGN.md) walks through the modules and the event loop.

The idea is FoundationDB's: test the real protocol logic inside a fake world you control completely. Will Wilson's talk [Testing Distributed Systems w/ Deterministic Simulation](https://thestrangeloop.com/2014/testing-distributed-systems-w-slash-deterministic-simulation.html) (Strange Loop 2014) is the best introduction.

## Try it

```console
$ cargo install --git https://github.com/not0aag/everything-is-fine
$ fine explore --seeds 10000
0 of 10000 seeds failed (3.89s, 4 threads).
$ fine explore --seeds 10000 --bug stale-read --nodes 3 --chaos high
3145 of 10000 seeds failed (1.67s, 4 threads).
  seed 1: no order of the 48 operations on key 0 up to 9.657s matches what clients saw
  seed 7: no order of the 99 operations on key 2 up to 18.126s matches what clients saw
  seed 15: no order of the 34 operations on key 0 up to 11.356s matches what clients saw
  ...
```

Each seed is a 20-second run of a five-node cluster (by default) with three clients reading and writing three keys. `explore` runs seeds in parallel and lists the ones that failed, `run` shows one seed in full, and `shrink` finds a smaller fault plan that still fails the same way.

The options common to all three are `--nodes` (1 to 9), `--chaos low|medium|high`, `--seconds`, `--no-noop` and `--bug`, which can be given more than once. `run --json` prints the whole run, history and timeline included. The exit code is 0 when everything is fine, 1 when it isn't and 2 for bad arguments.

## Limits

- It tests my Raft in my simulator. It can't be pointed at another system the way [Jepsen](https://jepsen.io/) can, and it doesn't run real code under a simulated runtime the way [madsim](https://github.com/madsim-rs/madsim) or [turmoil](https://github.com/tokio-rs/turmoil) do.
- The disk never lies. There are no lost fsyncs, torn writes or corrupted logs, and no clock skew, because nothing uses a clock. There are no membership changes, snapshots or log compaction either.
- The checker has a step budget per key. A run where it gives up is reported as "probably fine" rather than fine. That didn't happen in any of the 30,000 bug-free runs I checked.
- Shrinking is greedy. Failures that depend on exact timing shrink badly: `--seed 7525 --bug forget-vote --nodes 3 --chaos high` only gets from 128 faults to 72.

## Building and the pictures

Rust 1.85 or newer. `cargo test` runs the unit tests and `tests/properties.rs`, which checks that clean clusters pass, that each bug is caught at a known seed, that a seed replays byte for byte on Linux, macOS and Windows, that tracing a run doesn't change it, and that shrinking keeps the failure.

Every picture here comes from the code. `scripts/figures.sh` redraws them all: the two timelines from `fine shrink --svg`, and the rest from the two examples, which write the traced run and the seed list, and `scripts/readme_images.py` (needs Pillow), which draws them. `scripts/rates.sh` regenerates the table. The 13,000× figure is 20 simulated seconds over the 1.5 ms per run that `RAYON_NUM_THREADS=1 fine explore --seeds 2000` takes on one core.

## License

MIT or Apache-2.0, at your option.
