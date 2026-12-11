//! The replicated key-value store and its operations.

use serde::Serialize;

use crate::raft::{ClientId, Entry, NodeId};

/// Key type: a handful of keys makes conflicts likely.
pub type Key = u8;
/// Value type. Every write in a run uses a distinct value.
pub type Value = u64;

/// A command in the log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum Command {
    /// Set `key` to `value`.
    Put {
        /// Key.
        key: Key,
        /// Value.
        value: Value,
    },
    /// Read `key`.
    Get {
        /// Key.
        key: Key,
    },
    /// Appended by a new leader to commit earlier entries.
    Noop,
}

/// Result of a command, or a redirect.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "reply", content = "value", rename_all = "kebab-case")]
pub enum Reply {
    /// A write succeeded.
    Ok,
    /// A read returned this value (`None` if the key was never written).
    Value(Option<Value>),
    /// This node is not the leader; maybe this one is.
    NotLeader(Option<NodeId>),
}

/// Key-value state plus the last reply sent to each client, so that a
/// retried operation is applied at most once.
#[derive(Debug, Clone, Default)]
pub struct StateMachine {
    data: Vec<Option<Value>>,
    last: Vec<Option<(u64, Reply)>>,
}

impl StateMachine {
    /// Current value of `key`.
    pub fn get(&self, key: Key) -> Option<Value> {
        self.data.get(usize::from(key)).copied().flatten()
    }

    /// The reply already given for `(client, op)`, if it was applied.
    pub fn cached(&self, client: ClientId, op: u64) -> Option<Reply> {
        match self.last.get(client) {
            Some(Some((last_op, reply))) if *last_op == op => Some(reply.clone()),
            _ => None,
        }
    }

    /// Applies a committed entry and returns its result.
    pub fn apply(&mut self, e: &Entry) -> Reply {
        if let Some((client, op)) = e.origin {
            if let Some(Some((last_op, reply))) = self.last.get(client) {
                if op <= *last_op {
                    return reply.clone();
                }
            }
        }
        let reply = match e.cmd {
            Command::Put { key, value } => {
                let k = usize::from(key);
                if self.data.len() <= k {
                    self.data.resize(k + 1, None);
                }
                self.data[k] = Some(value);
                Reply::Ok
            }
            Command::Get { key } => Reply::Value(self.get(key)),
            Command::Noop => Reply::Ok,
        };
        if let Some((client, op)) = e.origin {
            if self.last.len() <= client {
                self.last.resize(client + 1, None);
            }
            self.last[client] = Some((op, reply.clone()));
        }
        reply
    }
}
