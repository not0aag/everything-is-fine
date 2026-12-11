# 1. A random stream per link, client and node

## Status

Accepted.

## Context

A run has to be a pure function of the seed, the fault plan and the settings, or a failing seed is useless. That part is easy with one generator: draw from it in event order and the run replays.

Shrinking needs more. The shrinker removes faults from a plan and reruns it, hoping the failure survives. With one generator shared by the whole network, removing a crash at 3 s means the messages that node would have sent are never sent, so fewer random numbers are drawn, and every delay and loss decision after 3 s comes out different. The shrunk run isn't the original run minus one fault; it's a new run, and whether it fails is close to a coin toss.

## Decision

Every consumer of randomness gets its own stream, derived from the seed and a `Stream` value: one per directed link, one per client, one per node incarnation (for election timeouts) and one for planning faults. A stream is xoshiro256** seeded through SplitMix64 from `seed ^ id * K`, where `id` encodes the kind of stream in its top bits and the indices below them, and `K` is odd, so distinct streams in one run never start from the same state.

The generator is written out in `rng.rs` rather than taken from a crate, so that a seed printed today replays the same run with any future version of the dependencies.

## Consequences

- Removing a fault only changes the draws on the links and nodes it actually affected. Messages on other links keep their delays, so the rest of the run stays close to the original.
- A node gets a fresh stream each time it restarts, so the timeouts of its second life don't depend on how many it drew in the first.
- An early version derived node streams as `1000 + node * 1000 + incarnation` and client streams as `2000 + client`, which made node 1's first life share a stream with client 0. No test caught it; I found it while writing the design notes. The `Stream` enum makes that kind of collision impossible; changing it changed every run, so the seeds quoted in the README come from after the change.
- The only maths-library function the simulation needs is a logarithm, for exponentially distributed gaps between faults. `f64::ln` calls the platform's maths library, which can differ in the last bit between operating systems, so `rng.rs` has its own logarithm built from addition, multiplication and division, which IEEE 754 rounds identically everywhere. A test fingerprints a whole run, and CI runs it on Linux, macOS and Windows.
