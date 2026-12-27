//! Blood-lang equivalent of the `pkg/ui` drum machine state machine on blood-lang.org:
//! Pure, GC-free Elm-architecture reducer (`on(state, msg, cmds)`) with generation-guarded timers.

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Platform {
    Web,
    Mac,
    Linux,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Msg {
    Toggle(usize),
    Load(usize),
    Tempo(u64),
    Play,
    Tick(u64),
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Cmd {
    AfterMs { delay_ms: u64, msg: Msg },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DrumState {
    pub os: Platform,
    pub rows: [[u8; 4]; 4],
    pub beat: usize,
    pub step: usize,
    pub bpm: u64,
    pub playing: bool,
    pub generation: u64,
    pub tapped: usize,
}

impl Default for DrumState {
    fn default() -> Self {
        Self {
            os: Platform::Mac,
            rows: [[0; 4]; 4],
            beat: 0,
            step: 0,
            bpm: 120,
            playing: false,
            generation: 0,
            tapped: 0,
        }
    }
}

pub const fn beat_of(bpm: u64) -> u64 {
    15_000 / bpm
}

pub fn on(s: &mut DrumState, msg: Msg, cmds: &mut Vec<Cmd>) {
    match msg {
        Msg::Toggle(i) => {
            let bit = 1u8 << (i % 8);
            s.rows[s.beat][i / 8] ^= bit;
            s.tapped = i;
        }
        Msg::Load(i) => {
            s.beat = i % s.rows.len();
        }
        Msg::Tempo(bpm) => {
            s.bpm = bpm.clamp(60, 180);
        }
        Msg::Play => {
            s.playing = !s.playing;
            s.generation += 1;
            if s.playing {
                cmds.push(Cmd::AfterMs {
                    delay_ms: beat_of(s.bpm),
                    msg: Msg::Tick(s.generation),
                });
            }
        }
        Msg::Tick(g) => {
            if s.playing && g == s.generation {
                s.step = (s.step + 1) % 8;
                cmds.push(Cmd::AfterMs {
                    delay_ms: beat_of(s.bpm),
                    msg: Msg::Tick(s.generation),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drum_machine_toggle_tempo_and_generation_guarded_ticks() {
        let mut s = DrumState::default();
        let mut cmds = Vec::new();

        on(&mut s, Msg::Toggle(3), &mut cmds);
        assert_eq!(s.rows[0][0], 1 << 3);

        on(&mut s, Msg::Tempo(999), &mut cmds);
        assert_eq!(s.bpm, 180);

        on(&mut s, Msg::Play, &mut cmds);
        assert!(s.playing);
        assert_eq!(cmds.len(), 1);

        // Stale tick from an older generation is ignored!
        on(&mut s, Msg::Tick(0), &mut cmds);
        assert_eq!(s.step, 0);

        // Active generation tick advances step and schedules next tick.
        on(&mut s, Msg::Tick(1), &mut cmds);
        assert_eq!(s.step, 1);
        assert_eq!(cmds.len(), 2);
    }
}
