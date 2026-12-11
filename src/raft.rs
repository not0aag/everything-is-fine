//! A Raft node replicating a key-value store.
//!
//! The node is a pure state machine: the simulator hands it one input at a
//! time (a message, a timer, a client request) and it returns the actions
//! it wants taken (messages to send, timers to set, entries it applied).
//! It never reads a clock, a random source or the network itself, which is
//! what makes whole-cluster runs reproducible from a seed.
//!
//! The protocol follows Ongaro and Ousterhout, "In Search of an
//! Understandable Consensus Algorithm" (USENIX ATC 2014), Figure 2. Each
//! rule that a [`Bug`] switches off is marked in the code.

use serde::Serialize;

use crate::kv::{Command, Reply, StateMachine};
use crate::rng::Rng;

/// Node identifier, 0-based.
pub type NodeId = usize;
/// Client identifier, 0-based.
pub type ClientId = usize;
/// Raft term.
pub type Term = u64;
/// 1-based log index; 0 means "before the first entry".
pub type Index = u64;

/// Deliberate protocol bugs, for showing that the simulator finds them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Bug {
    /// Commit an entry from an earlier term once a majority stores it
    /// (the scenario of Figure 8 in the Raft paper).
    CommitOldTerm,
    /// Keep `voted_for` only in memory, so a restarted node can vote twice
    /// in the same term.
    ForgetVote,
    /// Let a leader answer reads from its own state without confirming it
    /// is still leader.
    StaleRead,
    /// Accept AppendEntries without checking the previous entry's term.
    SkipLogCheck,
}

/// One log entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Entry {
    /// Term in which a leader created the entry.
    pub term: Term,
    /// The command.
    pub cmd: Command,
    /// Client and operation id, for replying and deduplicating.
    pub origin: Option<(ClientId, u64)>,
}

/// Messages between nodes and between clients and nodes.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum Msg {
    /// RequestVote RPC.
    RequestVote {
        /// Candidate's term.
        term: Term,
        /// Candidate.
        candidate: NodeId,
        /// Index of the candidate's last entry.
        last_index: Index,
        /// Term of the candidate's last entry.
        last_term: Term,
    },
    /// RequestVote reply.
    Vote {
        /// Voter's term.
        term: Term,
        /// Whether the vote was granted.
        granted: bool,
    },
    /// AppendEntries RPC (also the heartbeat).
    Append {
        /// Leader's term.
        term: Term,
        /// Leader.
        leader: NodeId,
        /// Index of the entry before `entries`.
        prev_index: Index,
        /// Term of that entry.
        prev_term: Term,
        /// Entries to store (empty for a heartbeat).
        entries: Vec<Entry>,
        /// Leader's commit index.
        commit: Index,
    },
    /// AppendEntries reply.
    AppendReply {
        /// Follower's term.
        term: Term,
        /// Whether the entries were accepted.
        success: bool,
        /// On success, the index of the last entry the follower now matches.
        /// On failure, a hint for where to retry from.
        index: Index,
    },
    /// A client's request.
    Request {
        /// Client.
        client: ClientId,
        /// The client's operation id.
        op: u64,
        /// Command.
        cmd: Command,
    },
    /// Answer to a client.
    Response {
        /// Client.
        client: ClientId,
        /// Operation id.
        op: u64,
        /// Result.
        reply: Reply,
    },
}

/// Where a message goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Dest {
    /// Another node.
    Node(NodeId),
    /// A client.
    Client(ClientId),
}

/// Timer kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Timer {
    /// Start an election if nothing is heard from a leader.
    Election,
    /// Leader's heartbeat.
    Heartbeat,
}

/// What a node asks the simulator to do.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum Action {
    /// Send a message.
    Send(Dest, Msg),
    /// Arm a timer; a later timer of the same kind replaces it.
    SetTimer(Timer, u64, u64),
    /// The node changed role.
    Role(Role, Term),
    /// The node applied the committed entry at this index.
    Applied(Index, Entry),
}

/// Raft roles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Follower.
    Follower,
    /// Candidate.
    Candidate,
    /// Leader.
    Leader,
}

/// Timing and behaviour settings shared by all nodes.
#[derive(Debug, Clone, Serialize)]
pub struct Config {
    /// Cluster size.
    pub nodes: usize,
    /// Election timeout range, microseconds.
    pub election_timeout: (u64, u64),
    /// Heartbeat interval, microseconds.
    pub heartbeat: u64,
    /// Most entries in one AppendEntries.
    pub max_batch: usize,
    /// Append a no-op entry on becoming leader.
    pub noop_on_election: bool,
    /// Bugs switched on.
    pub bugs: Vec<Bug>,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            nodes: 5,
            election_timeout: (150_000, 300_000),
            heartbeat: 50_000,
            max_batch: 4,
            noop_on_election: true,
            bugs: Vec::new(),
        }
    }
}

/// State that survives a crash.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Persistent {
    /// Latest term seen.
    pub term: Term,
    /// Candidate voted for in `term`.
    pub voted_for: Option<NodeId>,
    /// The log.
    pub log: Vec<Entry>,
}

/// A Raft node.
#[derive(Debug, Clone)]
pub struct Node {
    /// This node's id.
    pub id: NodeId,
    cfg: Config,
    /// Durable state.
    pub p: Persistent,
    /// Current role.
    pub role: Role,
    /// Highest index known committed.
    pub commit: Index,
    applied: Index,
    /// The replicated key-value store.
    pub sm: StateMachine,
    leader_hint: Option<NodeId>,
    votes: Vec<bool>,
    next_index: Vec<Index>,
    match_index: Vec<Index>,
    timer_gen: [u64; 2],
    rng: Rng,
}

impl Node {
    fn peers(&self) -> impl Iterator<Item = NodeId> + use<> {
        let me = self.id;
        (0..self.cfg.nodes).filter(move |&p| p != me)
    }

    /// A fresh node, or one restarting from `p`.
    pub fn new(id: NodeId, cfg: Config, p: Persistent, rng: Rng) -> Node {
        let n = cfg.nodes;
        Node {
            id,
            cfg,
            p,
            role: Role::Follower,
            commit: 0,
            applied: 0,
            sm: StateMachine::default(),
            leader_hint: None,
            votes: vec![false; n],
            next_index: vec![1; n],
            match_index: vec![0; n],
            timer_gen: [0; 2],
            rng,
        }
    }

    fn bug(&self, b: Bug) -> bool {
        self.cfg.bugs.contains(&b)
    }

    /// Called once when the node (re)starts.
    pub fn start(&mut self, out: &mut Vec<Action>) {
        out.push(Action::Role(Role::Follower, self.p.term));
        self.reset_election_timer(out);
    }

    /// State a crash keeps. With [`Bug::ForgetVote`] the vote is lost.
    pub fn durable(&self) -> Persistent {
        let mut p = self.p.clone();
        if self.bug(Bug::ForgetVote) {
            p.voted_for = None;
        }
        p
    }

    fn last_index(&self) -> Index {
        self.p.log.len() as Index
    }

    fn term_at(&self, i: Index) -> Term {
        if i == 0 {
            0
        } else {
            self.p.log.get(i as usize - 1).map_or(0, |e| e.term)
        }
    }

    fn majority(&self) -> usize {
        self.cfg.nodes / 2 + 1
    }

    fn reset_election_timer(&mut self, out: &mut Vec<Action>) {
        self.timer_gen[0] += 1;
        let (lo, hi) = self.cfg.election_timeout;
        let after = self.rng.range(lo, hi);
        out.push(Action::SetTimer(Timer::Election, after, self.timer_gen[0]));
    }

    fn set_heartbeat(&mut self, out: &mut Vec<Action>) {
        self.timer_gen[1] += 1;
        out.push(Action::SetTimer(
            Timer::Heartbeat,
            self.cfg.heartbeat,
            self.timer_gen[1],
        ));
    }

    fn step_down(&mut self, term: Term, out: &mut Vec<Action>) {
        let changed = term > self.p.term || self.role != Role::Follower;
        if term > self.p.term {
            self.p.term = term;
            self.p.voted_for = None;
        }
        if changed {
            self.role = Role::Follower;
            out.push(Action::Role(Role::Follower, self.p.term));
        }
    }

    /// A timer fired. `generation` identifies which arming it was.
    pub fn on_timer(&mut self, t: Timer, generation: u64, out: &mut Vec<Action>) {
        match t {
            Timer::Election if generation == self.timer_gen[0] && self.role != Role::Leader => {
                self.start_election(out);
            }
            Timer::Heartbeat if generation == self.timer_gen[1] && self.role == Role::Leader => {
                self.broadcast_append(out);
                self.set_heartbeat(out);
            }
            _ => {}
        }
    }

    fn start_election(&mut self, out: &mut Vec<Action>) {
        self.p.term += 1;
        self.role = Role::Candidate;
        self.p.voted_for = Some(self.id);
        self.leader_hint = None;
        self.votes = vec![false; self.cfg.nodes];
        self.votes[self.id] = true;
        out.push(Action::Role(Role::Candidate, self.p.term));
        self.reset_election_timer(out);
        let msg = Msg::RequestVote {
            term: self.p.term,
            candidate: self.id,
            last_index: self.last_index(),
            last_term: self.term_at(self.last_index()),
        };
        for peer in self.peers() {
            out.push(Action::Send(Dest::Node(peer), msg.clone()));
        }
        if self.cfg.nodes == 1 {
            self.become_leader(out);
        }
    }

    fn become_leader(&mut self, out: &mut Vec<Action>) {
        self.role = Role::Leader;
        self.leader_hint = Some(self.id);
        out.push(Action::Role(Role::Leader, self.p.term));
        if self.cfg.noop_on_election {
            self.p.log.push(Entry {
                term: self.p.term,
                cmd: Command::Noop,
                origin: None,
            });
        }
        self.next_index = vec![self.last_index() + 1; self.cfg.nodes];
        self.match_index = vec![0; self.cfg.nodes];
        self.match_index[self.id] = self.last_index();
        self.broadcast_append(out);
        self.set_heartbeat(out);
        self.advance_commit(out);
    }

    fn broadcast_append(&mut self, out: &mut Vec<Action>) {
        for peer in self.peers() {
            self.send_append(peer, out);
        }
    }

    fn send_append(&mut self, peer: NodeId, out: &mut Vec<Action>) {
        let next = self.next_index[peer].clamp(1, self.last_index() + 1);
        let prev_index = next - 1;
        let end = (prev_index as usize + self.cfg.max_batch).min(self.p.log.len());
        let entries = self.p.log[prev_index as usize..end].to_vec();
        out.push(Action::Send(
            Dest::Node(peer),
            Msg::Append {
                term: self.p.term,
                leader: self.id,
                prev_index,
                prev_term: self.term_at(prev_index),
                entries,
                commit: self.commit,
            },
        ));
    }

    /// A message arrived from node `from` (or from a client).
    pub fn on_message(&mut self, from: Dest, msg: Msg, out: &mut Vec<Action>) {
        match msg {
            Msg::RequestVote {
                term,
                candidate,
                last_index,
                last_term,
            } => {
                if term > self.p.term {
                    self.step_down(term, out);
                }
                let my_last = self.last_index();
                let up_to_date =
                    last_term > self.term_at(my_last) || (last_term == self.term_at(my_last) && last_index >= my_last);
                let free = self.p.voted_for.is_none() || self.p.voted_for == Some(candidate);
                let granted = term == self.p.term && free && up_to_date;
                if granted {
                    self.p.voted_for = Some(candidate);
                    self.reset_election_timer(out);
                }
                out.push(Action::Send(
                    Dest::Node(candidate),
                    Msg::Vote {
                        term: self.p.term,
                        granted,
                    },
                ));
            }
            Msg::Vote { term, granted } => {
                let Dest::Node(voter) = from else { return };
                if term > self.p.term {
                    self.step_down(term, out);
                    self.reset_election_timer(out);
                    return;
                }
                if self.role == Role::Candidate && term == self.p.term && granted {
                    self.votes[voter] = true;
                    if self.votes.iter().filter(|&&v| v).count() >= self.majority() {
                        self.become_leader(out);
                    }
                }
            }
            Msg::Append {
                term,
                leader,
                prev_index,
                prev_term,
                entries,
                commit,
            } => self.on_append(term, leader, prev_index, prev_term, entries, commit, out),
            Msg::AppendReply { term, success, index } => {
                let Dest::Node(peer) = from else { return };
                if term > self.p.term {
                    self.step_down(term, out);
                    self.reset_election_timer(out);
                    return;
                }
                if self.role != Role::Leader || term != self.p.term {
                    return;
                }
                if success {
                    if index > self.match_index[peer] {
                        self.match_index[peer] = index;
                    }
                    self.next_index[peer] = self.match_index[peer] + 1;
                    self.advance_commit(out);
                    if self.next_index[peer] <= self.last_index() {
                        self.send_append(peer, out);
                    }
                } else {
                    self.next_index[peer] = index.max(1).min(self.next_index[peer].saturating_sub(1).max(1));
                    self.send_append(peer, out);
                }
            }
            Msg::Request { client, op, cmd } => self.on_request(client, op, cmd, out),
            Msg::Response { .. } => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn on_append(
        &mut self,
        term: Term,
        leader: NodeId,
        prev_index: Index,
        prev_term: Term,
        entries: Vec<Entry>,
        commit: Index,
        out: &mut Vec<Action>,
    ) {
        if term < self.p.term {
            out.push(Action::Send(
                Dest::Node(leader),
                Msg::AppendReply {
                    term: self.p.term,
                    success: false,
                    index: 0,
                },
            ));
            return;
        }
        if term > self.p.term || self.role != Role::Follower {
            self.step_down(term, out);
        }
        self.leader_hint = Some(leader);
        self.reset_election_timer(out);

        // Rule: reject unless our log has prev_index with prev_term.
        let have_prev = prev_index <= self.last_index();
        let prev_ok = have_prev && (self.bug(Bug::SkipLogCheck) || self.term_at(prev_index) == prev_term);
        if !prev_ok {
            let hint = if have_prev { prev_index } else { self.last_index() + 1 };
            out.push(Action::Send(
                Dest::Node(leader),
                Msg::AppendReply {
                    term: self.p.term,
                    success: false,
                    index: hint,
                },
            ));
            return;
        }
        // Rule: delete conflicting entries and everything after them, then
        // append what is new. Entries that already match are kept, so a
        // delayed, shorter AppendEntries never truncates a longer log.
        let mut i = prev_index;
        for e in entries {
            i += 1;
            if i <= self.last_index() {
                if self.term_at(i) == e.term {
                    continue;
                }
                self.p.log.truncate(i as usize - 1);
            }
            self.p.log.push(e);
        }
        if commit > self.commit {
            self.commit = commit.min(i);
            self.apply(out);
        }
        out.push(Action::Send(
            Dest::Node(leader),
            Msg::AppendReply {
                term: self.p.term,
                success: true,
                index: i,
            },
        ));
    }

    fn on_request(&mut self, client: ClientId, op: u64, cmd: Command, out: &mut Vec<Action>) {
        if self.role != Role::Leader {
            let reply = Reply::NotLeader(self.leader_hint.filter(|&l| l != self.id));
            out.push(Action::Send(Dest::Client(client), Msg::Response { client, op, reply }));
            return;
        }
        if let (Command::Get { key }, true) = (&cmd, self.bug(Bug::StaleRead)) {
            let reply = Reply::Value(self.sm.get(*key));
            out.push(Action::Send(Dest::Client(client), Msg::Response { client, op, reply }));
            return;
        }
        // A retry of an operation that was already applied gets the same
        // answer; one still in the log is not appended a second time.
        if let Some(reply) = self.sm.cached(client, op) {
            out.push(Action::Send(Dest::Client(client), Msg::Response { client, op, reply }));
            return;
        }
        let already = self.p.log[self.applied as usize..]
            .iter()
            .any(|e| e.origin == Some((client, op)));
        if already {
            return;
        }
        self.p.log.push(Entry {
            term: self.p.term,
            cmd,
            origin: Some((client, op)),
        });
        self.match_index[self.id] = self.last_index();
        if self.cfg.nodes == 1 {
            self.advance_commit(out);
        } else {
            for peer in self.peers() {
                if self.next_index[peer] == self.last_index() {
                    self.send_append(peer, out);
                }
            }
        }
    }

    fn advance_commit(&mut self, out: &mut Vec<Action>) {
        let mut n = self.last_index();
        while n > self.commit {
            let stored = self.match_index.iter().filter(|&&m| m >= n).count();
            // Rule (§5.4.2): only entries from the current term are
            // committed by counting replicas.
            let term_ok = self.bug(Bug::CommitOldTerm) || self.term_at(n) == self.p.term;
            if stored >= self.majority() && term_ok {
                self.commit = n;
                self.apply(out);
                return;
            }
            n -= 1;
        }
    }

    fn apply(&mut self, out: &mut Vec<Action>) {
        while self.applied < self.commit {
            self.applied += 1;
            let e = self.p.log[self.applied as usize - 1].clone();
            let reply = self.sm.apply(&e);
            out.push(Action::Applied(self.applied, e.clone()));
            if let (Role::Leader, Some((client, op))) = (self.role, e.origin) {
                out.push(Action::Send(Dest::Client(client), Msg::Response { client, op, reply }));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(nodes: usize, bugs: &[Bug]) -> Config {
        Config {
            nodes,
            noop_on_election: false,
            bugs: bugs.to_vec(),
            ..Config::default()
        }
    }

    fn put(term: Term, value: u64) -> Entry {
        Entry {
            term,
            cmd: Command::Put { key: 0, value },
            origin: None,
        }
    }

    fn replies(out: &[Action]) -> Vec<&Msg> {
        out.iter()
            .filter_map(|a| match a {
                Action::Send(_, m) => Some(m),
                _ => None,
            })
            .collect()
    }

    fn ask_vote(node: &mut Node, term: Term, candidate: NodeId) -> bool {
        let mut out = Vec::new();
        let msg = Msg::RequestVote {
            term,
            candidate,
            last_index: 0,
            last_term: 0,
        };
        node.on_message(Dest::Node(candidate), msg, &mut out);
        replies(&out)
            .iter()
            .any(|m| matches!(m, Msg::Vote { granted: true, .. }))
    }

    #[test]
    fn one_vote_per_term() {
        let mut n = Node::new(0, cfg(3, &[]), Persistent::default(), Rng::new(1));
        assert!(ask_vote(&mut n, 1, 1));
        assert!(!ask_vote(&mut n, 1, 2));
        assert!(
            ask_vote(&mut n, 1, 1),
            "a repeated request from the same candidate is granted again"
        );
        assert!(ask_vote(&mut n, 2, 2));
    }

    #[test]
    fn the_vote_survives_a_crash_unless_forgotten() {
        for (bugs, kept) in [(vec![], Some(1)), (vec![Bug::ForgetVote], None)] {
            let mut n = Node::new(0, cfg(3, &bugs), Persistent::default(), Rng::new(1));
            assert!(ask_vote(&mut n, 1, 1));
            let disk = n.durable();
            assert_eq!(disk.voted_for, kept);
            let mut again = Node::new(0, cfg(3, &bugs), disk, Rng::new(2));
            assert_eq!(ask_vote(&mut again, 1, 2), kept.is_none());
        }
    }

    #[test]
    fn append_checks_the_previous_entry() {
        for (bugs, accepted) in [(vec![], false), (vec![Bug::SkipLogCheck], true)] {
            let p = Persistent {
                term: 1,
                voted_for: None,
                log: vec![put(1, 10)],
            };
            let mut n = Node::new(0, cfg(3, &bugs), p, Rng::new(1));
            let mut out = Vec::new();
            let msg = Msg::Append {
                term: 2,
                leader: 1,
                prev_index: 1,
                prev_term: 2,
                entries: vec![put(2, 20)],
                commit: 0,
            };
            n.on_message(Dest::Node(1), msg, &mut out);
            let ok = replies(&out)
                .iter()
                .any(|m| matches!(m, Msg::AppendReply { success: true, .. }));
            assert_eq!(ok, accepted);
        }
    }

    /// Figure 8 of the Raft paper in miniature: a leader of term 3 must not
    /// commit an entry from term 2 just because a majority stores it.
    #[test]
    fn entries_from_older_terms_are_not_committed_by_counting() {
        for (bugs, committed) in [(vec![], 0), (vec![Bug::CommitOldTerm], 1)] {
            let p = Persistent {
                term: 2,
                voted_for: None,
                log: vec![put(2, 10)],
            };
            let mut n = Node::new(0, cfg(3, &bugs), p, Rng::new(1));
            let mut out = Vec::new();
            n.start(&mut out);
            let generation = out
                .iter()
                .find_map(|a| match a {
                    Action::SetTimer(Timer::Election, _, g) => Some(*g),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("no election timer"));
            n.on_timer(Timer::Election, generation, &mut out);
            n.on_message(Dest::Node(1), Msg::Vote { term: 3, granted: true }, &mut out);
            assert_eq!(n.role, Role::Leader);
            let reply = Msg::AppendReply {
                term: 3,
                success: true,
                index: 1,
            };
            n.on_message(Dest::Node(1), reply, &mut out);
            assert_eq!(n.commit, committed);
        }
    }
}
