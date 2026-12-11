//! Deterministic simulation testing for a small Raft key-value store.
//!
//! A Raft cluster, its clients and the network between them run in one
//! thread on simulated time. Every random choice comes from one seed, so a
//! run is a pure function of the seed and its fault plan: any failure can be
//! replayed exactly, and the plan can be shrunk to the few faults that
//! matter.
//!
//! After each run the client-visible history is checked for
//! linearizability, and the cluster is watched for two leaders in one term
//! and for two nodes applying different entries at the same index.
//!
//! ```
//! use fine::faults::{generate, Intensity};
//! use fine::raft::Bug;
//! use fine::sim::{run, Settings};
//!
//! let mut s = Settings::new(36);
//! let plan = generate(s.seed, s.raft.nodes, s.duration, Intensity::default());
//! assert!(run(&s, &plan).violation.is_none());
//!
//! // The same seed with a leader that answers reads without checking it is
//! // still leader.
//! s.raft.bugs.push(Bug::StaleRead);
//! assert!(run(&s, &plan).violation.is_some());
//! ```

pub mod check;
pub mod faults;
pub mod kv;
pub mod raft;
pub mod rng;
pub mod shrink;
pub mod sim;
pub mod svg;
