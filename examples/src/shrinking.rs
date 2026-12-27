//! Blood-lang equivalent of `shrinking.blood.txt`:
//! Deterministic property testing with automatic minimal counterexample shrinking.

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Action {
    Deposit(u8),
    Withdraw(u8),
    Lock,
}

#[derive(Debug, Copy, Clone, Default, PartialEq, Eq)]
pub struct Vault {
    pub balance: u64,
    pub locked: bool,
}

/// Deliberately buggy `apply` (matches Blood's shrinking example: `Withdraw` ignores `v.locked`).
pub fn apply_buggy(v: &mut Vault, action: Action) {
    match action {
        Action::Deposit(n) => {
            if !v.locked {
                v.balance += u64::from(n);
            }
        }
        Action::Withdraw(n) => {
            let n = u64::from(n);
            if v.balance >= n {
                v.balance -= n;
            }
        }
        Action::Lock => {
            v.locked = true;
        }
    }
}

pub fn check_locked_balance_never_decreases(actions: &[Action]) -> bool {
    let mut v = Vault::default();
    for &a in actions {
        let before = v;
        apply_buggy(&mut v, a);
        if before.locked && v.balance < before.balance {
            return false;
        }
    }
    true
}

/// Deterministic xorshift64 generator + delta-debugging / value shrinker.
pub fn find_and_shrink_counterexample(seed: u64, max_trials: usize) -> Option<Vec<Action>> {
    let mut state = seed.max(1);
    let mut next_u64 = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };

    let mut failing = None;
    for _ in 0..max_trials {
        let len = (next_u64() % 10) as usize + 1;
        let mut trace = Vec::with_capacity(len);
        for _ in 0..len {
            let tag = next_u64() % 3;
            let amt = (next_u64() % 256) as u8;
            trace.push(match tag {
                0 => Action::Deposit(amt),
                1 => Action::Withdraw(amt),
                _ => Action::Lock,
            });
        }
        if !check_locked_balance_never_decreases(&trace) {
            failing = Some(trace);
            break;
        }
    }

    let mut best = failing?;
    // Phase 1: shrink sequence length
    let mut changed = true;
    while changed {
        changed = false;
        for i in 0..best.len() {
            let mut cand = best.clone();
            cand.remove(i);
            if !check_locked_balance_never_decreases(&cand) {
                best = cand;
                changed = true;
                break;
            }
        }
    }
    // Phase 2: shrink numeric payloads toward 1
    let mut shrunk_vals = true;
    while shrunk_vals {
        shrunk_vals = false;
        for i in 0..best.len() {
            let reduced = match best[i] {
                Action::Deposit(n) if n > 1 => Some(Action::Deposit(n / 2)),
                Action::Withdraw(n) if n > 1 => Some(Action::Withdraw(n / 2)),
                _ => None,
            };
            if let Some(a) = reduced {
                let mut cand = best.clone();
                cand[i] = a;
                if !check_locked_balance_never_decreases(&cand) {
                    best = cand;
                    shrunk_vals = true;
                    break;
                }
            }
        }
    }
    Some(best)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrinks_buggy_vault_to_minimal_3_step_counterexample() {
        let minimal = find_and_shrink_counterexample(0xBEEF, 2000).unwrap();
        assert_eq!(
            minimal,
            vec![Action::Deposit(1), Action::Lock, Action::Withdraw(1)]
        );
    }
}
