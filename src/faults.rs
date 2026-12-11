//! Fault plans: what goes wrong, when, and how the run narrates it.
//!
//! A plan is generated from the seed up front, before the run starts. That
//! separation is what makes shrinking possible: the shrinker removes faults
//! from the plan and replays, and because every other source of randomness
//! has its own stream (see [`crate::rng::Rng::stream`]), the rest of the run
//! stays as close as the changed behaviour allows.

use serde::{Deserialize, Serialize};

use crate::raft::NodeId;
use crate::rng::{Rng, Stream};

/// One thing that goes wrong.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "fault", rename_all = "kebab-case")]
pub enum Fault {
    /// Split the cluster: `groups[n]` is node n's side. Nodes on different
    /// sides cannot talk; clients can still reach every node.
    Partition {
        /// Side of each node.
        groups: Vec<u8>,
    },
    /// Remove every partition.
    Heal,
    /// Stop a node. Its log, term and vote survive; everything else is lost.
    Crash {
        /// Node.
        node: NodeId,
    },
    /// Start a crashed node again.
    Restart {
        /// Node.
        node: NodeId,
    },
    /// Drop this percentage of messages until [`Fault::Calm`].
    Lossy {
        /// Percent of messages dropped.
        percent: u8,
    },
    /// Back to the baseline loss rate.
    Calm,
}

/// A fault at a time (microseconds of simulated time).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Planned {
    /// When.
    pub at: u64,
    /// What.
    #[serde(flatten)]
    pub fault: Fault,
}

/// How hard to shake the cluster.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Intensity {
    /// Mean time between fault episodes, microseconds.
    pub mean_gap: u64,
    /// Longest a node stays down, microseconds.
    pub max_down: u64,
    /// Longest a partition lasts, microseconds.
    pub max_split: u64,
}

impl Default for Intensity {
    fn default() -> Intensity {
        Intensity {
            mean_gap: 700_000,
            max_down: 2_000_000,
            max_split: 2_500_000,
        }
    }
}

impl Intensity {
    /// Fewer, shorter faults.
    pub const LOW: Intensity = Intensity {
        mean_gap: 1_500_000,
        max_down: 1_000_000,
        max_split: 1_500_000,
    };
    /// Faults every few hundred milliseconds. Rare bugs show up several
    /// times more often here than at the default.
    pub const HIGH: Intensity = Intensity {
        mean_gap: 300_000,
        max_down: 1_000_000,
        max_split: 1_500_000,
    };
}

/// Generates a plan for `nodes` nodes over `duration` microseconds.
pub fn generate(seed: u64, nodes: usize, duration: u64, intensity: Intensity) -> Vec<Planned> {
    let mut rng = Rng::stream(seed, Stream::Faults);
    let mut plan = Vec::new();
    let mut t = 300_000 + rng.range(0, intensity.mean_gap);
    // Leave the last second quiet so the cluster can recover and pending
    // client operations can finish.
    let end = duration.saturating_sub(1_000_000);
    while t < end {
        match rng.range(0, 10) {
            0..=3 => {
                let node = rng.index(nodes);
                // 30% of crashes are quick restarts, as when a supervisor
                // brings a process straight back; those land mid-election.
                let down = if rng.chance(0.3) {
                    rng.range(2_000, 60_000)
                } else {
                    rng.range(100_000, intensity.max_down)
                };
                plan.push(Planned {
                    at: t,
                    fault: Fault::Crash { node },
                });
                plan.push(Planned {
                    at: (t + down).min(end),
                    fault: Fault::Restart { node },
                });
            }
            4..=7 => {
                let groups = if rng.chance(0.4) {
                    // Isolate one node, often the leader-to-be.
                    let lone = rng.index(nodes);
                    (0..nodes).map(|n| u8::from(n == lone)).collect()
                } else {
                    (0..nodes).map(|_| rng.range(0, 2) as u8).collect()
                };
                let lasts = rng.range(200_000, intensity.max_split);
                plan.push(Planned {
                    at: t,
                    fault: Fault::Partition { groups },
                });
                plan.push(Planned {
                    at: (t + lasts).min(end),
                    fault: Fault::Heal,
                });
            }
            _ => {
                let percent = rng.range(20, 60) as u8;
                let lasts = rng.range(200_000, 1_500_000);
                plan.push(Planned {
                    at: t,
                    fault: Fault::Lossy { percent },
                });
                plan.push(Planned {
                    at: (t + lasts).min(end),
                    fault: Fault::Calm,
                });
            }
        }
        // Exponential gaps: faults bunch up sometimes, as in real life.
        t += rng.exponential(intensity.mean_gap) + 1;
    }
    plan.sort_by_key(|p| p.at);
    plan
}

/// A sentence describing a fault, chosen deterministically from its time.
pub fn narrate(p: &Planned) -> String {
    let pick = |options: &[&str]| options[(p.at / 7 % options.len() as u64) as usize].to_string();
    match &p.fault {
        Fault::Partition { groups } => {
            let side = |g: u8| {
                groups
                    .iter()
                    .enumerate()
                    .filter(|(_, x)| **x == g)
                    .map(|(n, _)| format!("n{n}"))
                    .collect::<Vec<_>>()
                    .join(",")
            };
            let (a, b) = (side(0), side(1));
            if a.is_empty() || b.is_empty() {
                return pick(&[
                    "Someone trips over a cable. Luckily it was not plugged into anything.",
                    "A partition is declared, but everyone ends up on the same side.",
                ]);
            }
            let how = pick(&[
                "A raccoon chews through the cable between",
                "A network engineer \"tidies up\" the switch between",
                "A firewall rule nobody remembers writing separates",
                "Cosmic rays flip the one bit in the routing table between",
                "The status page stays green while a bad route cuts off",
            ]);
            format!("{how} {{{a}}} and {{{b}}}.")
        }
        Fault::Heal => pick(&[
            "The partition heals. Nobody admits anything.",
            "Every node can reach every other node again, for now.",
            "The network comes back as if nothing happened.",
        ]),
        Fault::Crash { node } => {
            let why = pick(&[
                "runs out of memory",
                "is restarted by an over-eager deploy script",
                "loses power when the cleaner needs the socket",
                "kernel panics, gracefully",
                "is migrated to a cheaper instance mid-sentence",
            ]);
            format!("n{node} {why}.")
        }
        Fault::Restart { node } => {
            format!("n{node} comes back with its disk intact and no memory of the last few seconds.")
        }
        Fault::Lossy { percent } => format!("The network starts dropping {percent}% of messages. Everything is fine."),
        Fault::Calm => "Packet loss returns to normal.".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans_are_reproducible_sorted_and_inside_the_run() {
        let a = generate(9, 5, 20_000_000, Intensity::default());
        let b = generate(9, 5, 20_000_000, Intensity::default());
        assert_eq!(a, b);
        assert!(!a.is_empty());
        assert!(a.windows(2).all(|w| w[0].at <= w[1].at));
        assert!(a.iter().all(|p| p.at <= 19_000_000));
        assert_ne!(a, generate(10, 5, 20_000_000, Intensity::default()));
    }

    #[test]
    fn every_fault_has_a_story() {
        for p in generate(1, 5, 30_000_000, Intensity::default()) {
            assert!(!narrate(&p).is_empty());
        }
    }
}
