//! Blood-lang equivalent of `concurrency.blood.txt`:
//! Deterministic virtual-time structured concurrency (`all`, `race`, `race_ok`, `scope(max_concurrency)`)
//! with structured cancellation and cleanup (`defer`/RAII) completing before return.

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Mirror {
    East,
    Eu,
    West,
    Asia,
}

impl Mirror {
    const ALL: [Mirror; 4] = [Mirror::East, Mirror::Eu, Mirror::West, Mirror::Asia];

    fn latency_ms(self) -> u64 {
        match self {
            Mirror::East => 12,
            Mirror::Eu => 24,
            Mirror::West => 32,
            Mirror::Asia => 38,
        }
    }

    fn close_ms(self) -> u64 {
        match self {
            Mirror::East => 2,
            Mirror::Eu => 4,
            Mirror::West => 4,
            Mirror::Asia => 6,
        }
    }

    fn lane_shift(self) -> u64 {
        match self {
            Mirror::East => 0,
            Mirror::Eu => 8,
            Mirror::West => 16,
            Mirror::Asia => 24,
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum FetchError {
    Down(Mirror),
    Cancelled,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct Reply {
    pub ms: u64,
    pub down: bool,
}

/// Packed virtual-millisecond events across the four mirrors (8 bits each, offset by 1 so 0 means none).
#[derive(Debug, Copy, Clone, Default, PartialEq, Eq)]
pub struct TraceLog {
    pub starts: u64,
    pub fails: u64,
    pub cancels: u64,
    pub closes: u64,
}

impl TraceLog {
    fn record(slot: &mut u64, m: Mirror, ms: u64) {
        *slot |= ((ms + 1) & 0xff) << m.lane_shift();
    }
}

pub trait Network {
    fn reply(&self, m: Mirror) -> Reply;
}

pub struct Healthy;
impl Network for Healthy {
    fn reply(&self, m: Mirror) -> Reply {
        Reply { ms: m.latency_ms(), down: false }
    }
}

pub struct EastSlow;
impl Network for EastSlow {
    fn reply(&self, m: Mirror) -> Reply {
        let ms = match m {
            Mirror::East => 48,
            Mirror::Eu => 10,
            Mirror::West => 14,
            Mirror::Asia => 18,
        };
        Reply { ms, down: false }
    }
}

pub struct EuDown;
impl Network for EuDown {
    fn reply(&self, m: Mirror) -> Reply {
        if m == Mirror::Eu {
            Reply { ms: 16, down: true }
        } else {
            Reply { ms: m.latency_ms(), down: false }
        }
    }
}

pub struct EastDown;
impl Network for EastDown {
    fn reply(&self, m: Mirror) -> Reply {
        if m == Mirror::East {
            Reply { ms: 10, down: true }
        } else {
            Reply { ms: m.latency_ms(), down: false }
        }
    }
}

/// Structured `all`: runs all 4 fetches; on first failure, cancels remaining siblings
/// and waits for every sibling's cleanup (`close_ms`) before returning.
pub fn sync_all(net: &impl Network) -> (Result<[Mirror; 4], FetchError>, u64, TraceLog) {
    let mut log = TraceLog::default();
    let mut replies = [(Mirror::East, Reply { ms: 0, down: false }); 4];
    for (i, &m) in Mirror::ALL.iter().enumerate() {
        TraceLog::record(&mut log.starts, m, 0);
        replies[i] = (m, net.reply(m));
    }

    // Find earliest failing mirror (if any) and when its cleanup finishes (triggering sibling cancel).
    let first_fail = replies
        .iter()
        .filter(|(_, r)| r.down)
        .min_by_key(|(_, r)| r.ms);

    let Some(&(fail_m, fail_r)) = first_fail else {
        let mut dt = 0;
        for &(m, r) in &replies {
            let close_at = r.ms + m.close_ms();
            TraceLog::record(&mut log.closes, m, close_at);
            dt = dt.max(close_at);
        }
        return (Ok(Mirror::ALL), dt, log);
    };

    TraceLog::record(&mut log.fails, fail_m, fail_r.ms);
    let cancel_at = fail_r.ms + fail_m.close_ms();
    let mut dt = cancel_at;

    for &(m, r) in &replies {
        if m == fail_m {
            TraceLog::record(&mut log.closes, m, cancel_at);
        } else if r.ms + m.close_ms() <= cancel_at {
            // Already finished and closed before cancellation arrived
            TraceLog::record(&mut log.closes, m, r.ms + m.close_ms());
        } else {
            TraceLog::record(&mut log.cancels, m, cancel_at);
            let close_at = cancel_at + m.close_ms();
            TraceLog::record(&mut log.closes, m, close_at);
            dt = dt.max(close_at);
        }
    }
    (Err(FetchError::Down(fail_m)), dt, log)
}

/// Structured `race`: returns first completed fetch, cancels all others, waits for cleanup.
pub fn first_reply(net: &impl Network) -> (Result<Mirror, FetchError>, u64, TraceLog) {
    let mut log = TraceLog::default();
    let mut replies = [(Mirror::East, Reply { ms: 0, down: false }); 4];
    for (i, &m) in Mirror::ALL.iter().enumerate() {
        TraceLog::record(&mut log.starts, m, 0);
        replies[i] = (m, net.reply(m));
    }
    let &(win_m, win_r) = replies.iter().min_by_key(|(_, r)| r.ms).unwrap();
    let cancel_at = win_r.ms + win_m.close_ms();
    let mut dt = cancel_at;

    for &(m, _) in &replies {
        if m == win_m {
            TraceLog::record(&mut log.closes, m, cancel_at);
        } else {
            TraceLog::record(&mut log.cancels, m, cancel_at);
            let close_at = cancel_at + m.close_ms();
            TraceLog::record(&mut log.closes, m, close_at);
            dt = dt.max(close_at);
        }
    }
    let res = if win_r.down {
        TraceLog::record(&mut log.fails, win_m, win_r.ms);
        Err(FetchError::Down(win_m))
    } else {
        Ok(win_m)
    };
    (res, dt, log)
}

/// Structured `race_ok`: ignores earlier failures, returns first `Ok` mirror, cancels rest, waits for cleanup.
pub fn first_ok(net: &impl Network) -> (Result<Mirror, FetchError>, u64, TraceLog) {
    let mut log = TraceLog::default();
    let mut replies = [(Mirror::East, Reply { ms: 0, down: false }); 4];
    for (i, &m) in Mirror::ALL.iter().enumerate() {
        TraceLog::record(&mut log.starts, m, 0);
        replies[i] = (m, net.reply(m));
    }
    let &(win_m, win_r) = replies
        .iter()
        .filter(|(_, r)| !r.down)
        .min_by_key(|(_, r)| r.ms)
        .unwrap();
    let cancel_at = win_r.ms + win_m.close_ms();
    let mut dt = cancel_at;

    for &(m, r) in &replies {
        if m == win_m {
            TraceLog::record(&mut log.closes, m, cancel_at);
        } else if r.down && r.ms + m.close_ms() <= cancel_at {
            TraceLog::record(&mut log.fails, m, r.ms);
            TraceLog::record(&mut log.closes, m, r.ms + m.close_ms());
        } else {
            TraceLog::record(&mut log.cancels, m, cancel_at);
            let close_at = cancel_at + m.close_ms();
            TraceLog::record(&mut log.closes, m, close_at);
            dt = dt.max(close_at);
        }
    }
    (Ok(win_m), dt, log)
}

/// Bounded structured concurrency `scope(max_concurrency = 2)`.
pub fn fetch_bounded(net: &impl Network) -> ([Result<Mirror, FetchError>; 4], u64, TraceLog) {
    let mut log = TraceLog::default();
    let mut slot_free_at = [0u64; 2];
    let mut out = [Ok(Mirror::East); 4];

    for (i, &m) in Mirror::ALL.iter().enumerate() {
        let slot = if slot_free_at[0] <= slot_free_at[1] { 0 } else { 1 };
        let start_at = slot_free_at[slot];
        TraceLog::record(&mut log.starts, m, start_at);
        let r = net.reply(m);
        let close_at = start_at + r.ms + m.close_ms();
        if r.down {
            TraceLog::record(&mut log.fails, m, start_at + r.ms);
            out[i] = Err(FetchError::Down(m));
        } else {
            out[i] = Ok(m);
        }
        TraceLog::record(&mut log.closes, m, close_at);
        slot_free_at[slot] = close_at;
    }
    let dt = slot_free_at[0].max(slot_free_at[1]);
    (out, dt, log)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(ms: u64) -> u64 {
        ms + 1
    }
    fn pack(a: u64, b: u64, c: u64, d: u64) -> u64 {
        a | (b << 8) | (c << 16) | (d << 24)
    }

    #[test]
    fn all_eu_fails_west_and_asia_cancel_cleanup_finishes() {
        let (res, dt, log) = sync_all(&EuDown);
        assert_eq!(res, Err(FetchError::Down(Mirror::Eu)));
        assert_eq!(dt, 26);
        assert_eq!(
            log,
            TraceLog {
                starts: pack(at(0), at(0), at(0), at(0)),
                fails: pack(0, at(16), 0, 0),
                cancels: pack(0, 0, at(20), at(20)),
                closes: pack(at(14), at(20), at(24), at(26)),
            }
        );
    }

    #[test]
    fn race_east_answers_first_rest_cancel() {
        let (res, dt, log) = first_reply(&Healthy);
        assert_eq!(res, Ok(Mirror::East));
        assert_eq!(dt, 20);
        assert_eq!(
            log,
            TraceLog {
                starts: pack(at(0), at(0), at(0), at(0)),
                fails: pack(0, 0, 0, 0),
                cancels: pack(0, at(14), at(14), at(14)),
                closes: pack(at(14), at(18), at(18), at(20)),
            }
        );
    }

    #[test]
    fn race_ok_east_fails_first_eu_wins() {
        let (res, dt, log) = first_ok(&EastDown);
        assert_eq!(res, Ok(Mirror::Eu));
        assert_eq!(dt, 34);
        assert_eq!(
            log,
            TraceLog {
                starts: pack(at(0), at(0), at(0), at(0)),
                fails: pack(at(10), 0, 0, 0),
                cancels: pack(0, 0, at(28), at(28)),
                closes: pack(at(12), at(28), at(32), at(34)),
            }
        );
    }

    #[test]
    fn scope_at_most_two_run_at_once_all_four_succeed() {
        let (res, dt, log) = fetch_bounded(&EastSlow);
        assert_eq!(res, [Ok(Mirror::East), Ok(Mirror::Eu), Ok(Mirror::West), Ok(Mirror::Asia)]);
        assert_eq!(dt, 56);
        assert_eq!(
            log,
            TraceLog {
                starts: pack(at(0), at(0), at(14), at(32)),
                fails: pack(0, 0, 0, 0),
                cancels: pack(0, 0, 0, 0),
                closes: pack(at(50), at(14), at(32), at(56)),
            }
        );
    }
}
