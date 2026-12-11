# Design

The crate is a library, `fine`, and a thin command-line tool on top of it. Everything that decides what happens in a run lives in the library and is a function of its inputs; the binary only parses arguments, runs seeds in parallel and prints.

## Modules

| Module | What it does |
| --- | --- |
| `rng` | xoshiro256** seeded through SplitMix64, and the named streams a run draws from |
| `kv` | The replicated state machine: a map from small keys to `u64` values, plus a per-client cache of the last answer so a retried request isn't applied twice |
| `raft` | One Raft node as a state machine: inputs in, actions out |
| `faults` | Generates a fault plan from a seed, and narrates it |
| `sim` | The event loop that connects nodes, network, clients and faults, and the online safety checks |
| `check` | The linearizability checker and the shortest-failing-prefix search |
| `shrink` | Cuts a failing plan down |
| `svg` | Draws a run |

The library depends on serde, for JSON output, and on clap only for the `ValueEnum` derive on `Bug`. Rayon is used by the binary to run seeds in parallel.

## A node

`raft::Node` follows Figure 2 of the Raft paper. The simulator calls `start` when the node boots and then `on_message`, `on_timer` or `on_request` for each input, and the node pushes what it wants done onto a `Vec<Action>`:

- `Send(dest, msg)` to another node or a client,
- `SetTimer(timer, delay, generation)` for the election timeout or the heartbeat,
- `Role(role, term)` whenever it becomes follower, candidate or leader,
- `Applied(index, entry)` when an entry reaches its state machine.

It owns no clock and no socket. Its election timeouts are drawn from an `Rng` it is given when it starts, so a restarted node is reproducible too. The state the paper calls persistent (`currentTerm`, `votedFor`, `log[]`) is a separate `Persistent` struct, and on a crash the simulator keeps what `Node::durable` returns and drops the node. A restarted node starts from that and nothing else: its commit index, its state machine and its idea of who leads all start empty, and it rebuilds its state machine as it learns which entries are committed.

Defaults: election timeout 150 to 300 ms, heartbeat every 50 ms, at most 4 entries per AppendEntries, and a no-op entry at the start of each leader's term. Reads go through the log like writes, which is the simplest way to make them linearizable; the `stale-read` bug short-cuts that.

## The event loop

`sim::run(settings, plan)` builds the world and runs one binary heap of events keyed by `(time, sequence)`. The sequence number is a counter incremented on every push, so two events at the same microsecond run in the order they were scheduled. There are six kinds of event: deliver a message, fire a timer, apply a planned fault, start a client's next operation, send (or resend) a client request, and a client timeout.

Timers carry the node's incarnation and a generation number. A crash bumps the incarnation, so timers set by a node's previous life are dropped when they fire; resetting a timer bumps the generation, which cancels the old one without searching the heap.

Each directed link (node to node, client to node, node to client) has its own random stream, and so does each client and each node incarnation. The network draws from the link's stream for every message: lost or not (1% normally), delivered twice or not (1%), and delayed by 1 to 10 ms or, 2% of the time, by 50 to 400 ms, which is how messages get reordered. A partition drops messages between nodes in different groups. Clients can still reach every node, which is what makes a stale leader visible. A lossy period raises the loss probability on every link, clients' included.

Clients run a closed loop. Each picks a random key, does a read or a write with probability one half, waits for the answer, thinks for 5 to 60 ms and goes again. A write always uses a value no one has written before in that run. A request goes to the node the client last heard was leader. A `NotLeader` reply redirects it (or sends it to a random node if the replier doesn't know who leads), and 400 ms of silence makes it retry at a different node with the same operation id, which the leader recognises if the first attempt got into the log. Clients stop starting new operations 2 seconds before the end of the run.

## Checks

Two of Raft's safety properties are checked as the run goes:

- Election Safety: the first leader seen in each term is remembered, and a second, different one is a `TwoLeaders` violation.
- State Machine Safety: the first entry applied at each index is remembered, and a different entry applied at the same index by any node is a `Diverged` violation.

The run stops at the first violation. If there is none, the history is checked for linearizability at the end, as described in [ADR 2](adr/0002-linearizability-checker.md).

## Fault plans

`faults::generate` draws the gaps between faults from an exponential distribution (mean 700 ms by default, 300 ms at `--chaos high`, 1.5 s at `--chaos low`), so faults sometimes bunch up, and picks one of three kinds each time:

- 40%: crash a random node and restart it later. 30% of restarts come 2 to 60 ms later, which tends to land in the middle of an election; the rest come 0.1 s to 1 or 2 s later, depending on the chaos level.
- 40%: partition the nodes into two groups and heal later. Four times in ten one node is cut off alone; otherwise each node picks a side at random, which occasionally puts everyone on the same side.
- 20%: raise packet loss to 20 to 60% for 0.2 to 1.5 s.

Each fault is followed in the plan by the event that undoes it, which is what lets the shrinker treat them as pairs. The events don't nest. A heal removes every partition and a calm ends every lossy period, so when two overlap the first undo ends both, and crashing a node that is already down does nothing. The last second of a run has no faults, so the cluster can settle and pending operations can finish. The plan is generated before the run starts and doesn't depend on what the cluster does, so the same plan can be replayed with some events removed.

## Shrinking

See [ADR 3](adr/0003-shrinking.md).

## Picture

`svg::timeline` draws one row per node: a thin gray line while it is a follower, an amber bar while a candidate, a blue bar while leader, a red dotted line while down, and a pale violet band while it can't reach a majority. Faults are numbered along the top to match the story the CLI prints (faults closer than a few pixels share one label, such as `5-6`), and the violation is a red line. For a linearizability failure a second panel shows the last eight operations on the failing key, one row each.

`svg::window` picks what to draw: the whole run when nothing failed, the three seconds before a safety violation, or the span of those last eight operations.

## Tracing a run

`sim::run_traced` runs exactly what `sim::run` runs and also returns every message as a `Hop`: when it was sent, when it arrived (or would have), who sent it to whom, what kind it was, and whether it got there. A message can be lost three ways, and the trace marks all of them: the link's random draw drops it, a partition stands between the two nodes when it is sent or when it arrives, or the receiver is down when it arrives. Recording draws no random numbers, and `tests/properties.rs` checks that a traced run serialises to the same JSON as an untraced one. The `trace` example uses it to write the shrunk forget-vote run that the README animates.
