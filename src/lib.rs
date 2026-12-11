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

pub mod faults;
pub mod kv;
pub mod raft;
pub mod rng;
pub mod sim;
