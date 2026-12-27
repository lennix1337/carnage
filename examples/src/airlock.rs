//! Blood-lang equivalent of `airlock.blood.txt`:
//! Exhaustive BFS state-space model checker proving the airlock interlock invariant
//! and emitting the shortest counterexample trace when the interlock is disabled.

use std::collections::{HashSet, VecDeque};

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Door {
    Shut,
    Cleared,
    Open,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct State {
    pub inner: Door,
    pub outer: Door,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Action {
    Inner,
    Outer,
}

#[derive(Debug, Copy, Clone)]
pub struct Airlock {
    pub interlock: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Proved { states_explored: usize },
    Counterexample { trace: Vec<Action>, bad_state: State },
}

fn advance(door: Door, other: Door, interlock: bool) -> Option<Door> {
    match door {
        Door::Shut => {
            if other == Door::Open {
                None
            } else {
                Some(Door::Cleared)
            }
        }
        Door::Cleared => {
            if interlock && other == Door::Open {
                None
            } else {
                Some(Door::Open)
            }
        }
        Door::Open => Some(Door::Shut),
    }
}

fn step(model: Airlock, s: State, a: Action) -> Option<State> {
    match a {
        Action::Inner => Some(State {
            inner: advance(s.inner, s.outer, model.interlock)?,
            outer: s.outer,
        }),
        Action::Outer => Some(State {
            inner: s.inner,
            outer: advance(s.outer, s.inner, model.interlock)?,
        }),
    }
}

pub fn explore(model: Airlock) -> Verdict {
    let init = State {
        inner: Door::Shut,
        outer: Door::Shut,
    };
    let mut visited = HashSet::new();
    let mut queue = VecDeque::new();
    visited.insert(init);
    queue.push_back((init, Vec::new()));

    while let Some((state, trace)) = queue.pop_front() {
        if state.inner == Door::Open && state.outer == Door::Open {
            return Verdict::Counterexample {
                trace,
                bad_state: state,
            };
        }
        for a in [Action::Inner, Action::Outer] {
            if let Some(next_state) = step(model, state, a) {
                if visited.insert(next_state) {
                    let mut next_trace = trace.clone();
                    next_trace.push(a);
                    queue.push_back((next_state, next_trace));
                }
            }
        }
    }
    Verdict::Proved {
        states_explored: visited.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_doors_never_open_together_when_interlocked() {
        let verdict = explore(Airlock { interlock: true });
        assert!(matches!(verdict, Verdict::Proved { states_explored } if states_explored >= 6));
    }

    #[test]
    fn finds_shortest_counterexample_when_interlock_disabled() {
        let verdict = explore(Airlock { interlock: false });
        match verdict {
            Verdict::Counterexample { trace, bad_state } => {
                assert_eq!(
                    bad_state,
                    State {
                        inner: Door::Open,
                        outer: Door::Open
                    }
                );
                // Shortest path: clear inner, clear outer, open inner, open outer (4 steps)
                assert_eq!(trace.len(), 4);
            }
            Verdict::Proved { .. } => panic!("expected counterexample"),
        }
    }
}
