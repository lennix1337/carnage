---------------------------- MODULE DepSeed ----------------------------
(*
 * Formal TLA+ model of `carnage`'s Registry-Only CoW Seed (`crates/carnage/src/seed.rs`).
 *
 * Models 2 concurrent worktrees (W = {0, 1}), 2 seed keys (K = {0, 1} representing
 * distinct (Cargo.lock, rustc -vV, profile, RUSTFLAGS, target) tuples), crashes
 * mid-stage and mid-clone, older-mtime broken checkouts, and CoW inode isolation.
 *
 * Mirrored 1:1 by exhaustive BFS + 5 mutant baits in `crates/carnage/src/nemesis_tests.rs`.
 *)
EXTENDS Naturals, FiniteSets

CONSTANTS
    Worktrees,   \* {0, 1}
    Keys         \* {0, 1}

VARIABLES
    seedStore,       \* [Keys -> {"Absent", "Published"}]
    seedHasWsFp,     \* [Keys -> BOOLEAN]  -- whether a published seed leaked a workspace fingerprint
    wtKey,           \* [Worktrees -> Keys]
    wtWsValid,       \* [Worktrees -> BOOLEAN]
    wtWsOlderMtime,  \* [Worktrees -> BOOLEAN] -- adversarial older mtime <= seed timestamp
    wtTarget,        \* [Worktrees -> {"Empty", "HalfWritten", "Ready"}]
    wtTargetKey,     \* [Worktrees -> Keys]
    wtTargetHasWsFp, \* [Worktrees -> BOOLEAN]
    wtTargetWsOk,    \* [Worktrees -> BOOLEAN]
    wtSharesInode,   \* [Worktrees -> BOOLEAN] -- TRUE only if hardlinks were used
    staging,         \* [Worktrees -> {"None", "Building", "Sanitized"}]
    stagingKey,      \* [Worktrees -> Keys]
    falseGreen,      \* BOOLEAN -- cargo check returned ok=TRUE on broken workspace code
    seedCorrupted,   \* BOOLEAN -- mutation in one worktree corrupted shared seed/inode
    partialObserved, \* BOOLEAN -- cargo check observed a half-written target after crash
    wrongKeyUsed     \* BOOLEAN -- worktree cloned a seed for the wrong toolchain/lock key

vars == <<
    seedStore, seedHasWsFp, wtKey, wtWsValid, wtWsOlderMtime,
    wtTarget, wtTargetKey, wtTargetHasWsFp, wtTargetWsOk, wtSharesInode,
    staging, stagingKey, falseGreen, seedCorrupted, partialObserved, wrongKeyUsed
>>

Init ==
    /\ seedStore       = [k \in Keys |-> "Absent"]
    /\ seedHasWsFp     = [k \in Keys |-> FALSE]
    /\ wtKey           = [w \in Worktrees |-> 0]
    /\ wtWsValid       = [w \in Worktrees |-> TRUE]
    /\ wtWsOlderMtime  = [w \in Worktrees |-> FALSE]
    /\ wtTarget        = [w \in Worktrees |-> "Empty"]
    /\ wtTargetKey     = [w \in Worktrees |-> 0]
    /\ wtTargetHasWsFp = [w \in Worktrees |-> FALSE]
    /\ wtTargetWsOk    = [w \in Worktrees |-> FALSE]
    /\ wtSharesInode   = [w \in Worktrees |-> FALSE]
    /\ staging         = [w \in Worktrees |-> "None"]
    /\ stagingKey      = [w \in Worktrees |-> 0]
    /\ falseGreen      = FALSE
    /\ seedCorrupted   = FALSE
    /\ partialObserved = FALSE
    /\ wrongKeyUsed    = FALSE

\* Local edit in an existing worktree advances mtime (`wtWsOlderMtime = FALSE`).
EditWorkspace(w, valid) ==
    /\ wtWsValid'      = [wtWsValid EXCEPT ![w] = valid]
    /\ wtWsOlderMtime' = [wtWsOlderMtime EXCEPT ![w] = FALSE]
    /\ UNCHANGED <<seedStore, seedHasWsFp, wtKey, wtTarget, wtTargetKey,
                   wtTargetHasWsFp, wtTargetWsOk, wtSharesInode, staging, stagingKey,
                   falseGreen, seedCorrupted, partialObserved, wrongKeyUsed>>

\* Adversarial fresh worktree: checked out BEFORE another worktree built the seed,
\* so its target is Empty and its source files have an older mtime than the seed.
CheckoutOlderWorktree(w, valid) ==
    /\ wtTarget[w] = "Empty"
    /\ wtWsValid'      = [wtWsValid EXCEPT ![w] = valid]
    /\ wtWsOlderMtime' = [wtWsOlderMtime EXCEPT ![w] = TRUE]
    /\ UNCHANGED <<seedStore, seedHasWsFp, wtKey, wtTarget, wtTargetKey,
                   wtTargetHasWsFp, wtTargetWsOk, wtSharesInode, staging, stagingKey,
                   falseGreen, seedCorrupted, partialObserved, wrongKeyUsed>>

\* Worktree changes Cargo.lock, rust-toolchain.toml, or RUSTFLAGS.
ChangeKey(w, k) ==
    /\ wtKey' = [wtKey EXCEPT ![w] = k]
    /\ UNCHANGED <<seedStore, seedHasWsFp, wtWsValid, wtWsOlderMtime, wtTarget, wtTargetKey,
                   wtTargetHasWsFp, wtTargetWsOk, wtSharesInode, staging, stagingKey,
                   falseGreen, seedCorrupted, partialObserved, wrongKeyUsed>>

\* Start building a seed in a private PID-scoped staging directory.
StartStage(w) ==
    /\ staging[w] = "None"
    /\ staging'    = [staging EXCEPT ![w] = "Building"]
    /\ stagingKey' = [stagingKey EXCEPT ![w] = wtKey[w]]
    /\ UNCHANGED <<seedStore, seedHasWsFp, wtKey, wtWsValid, wtWsOlderMtime, wtTarget,
                   wtTargetKey, wtTargetHasWsFp, wtTargetWsOk, wtSharesInode,
                   falseGreen, seedCorrupted, partialObserved, wrongKeyUsed>>

\* Process crashes mid-stage; private staging dir is discarded, seedStore unaffected.
CrashStage(w) ==
    /\ staging[w] \in {"Building", "Sanitized"}
    /\ staging' = [staging EXCEPT ![w] = "None"]
    /\ UNCHANGED <<seedStore, seedHasWsFp, wtKey, wtWsValid, wtWsOlderMtime, wtTarget,
                   wtTargetKey, wtTargetHasWsFp, wtTargetWsOk, wtSharesInode, stagingKey,
                   falseGreen, seedCorrupted, partialObserved, wrongKeyUsed>>

\* Sanitize staging (strip workspace crates, path deps, incremental, locks).
SanitizeStage(w) ==
    /\ staging[w] = "Building"
    /\ staging' = [staging EXCEPT ![w] = "Sanitized"]
    /\ UNCHANGED <<seedStore, seedHasWsFp, wtKey, wtWsValid, wtWsOlderMtime, wtTarget,
                   wtTargetKey, wtTargetHasWsFp, wtTargetWsOk, wtSharesInode, stagingKey,
                   falseGreen, seedCorrupted, partialObserved, wrongKeyUsed>>

\* Atomically rename sanitized staging into seedStore[k] (discard if another won race).
PublishSeed(w) ==
    /\ staging[w] = "Sanitized"
    /\ LET k == stagingKey[w] IN
       /\ staging' = [staging EXCEPT ![w] = "None"]
       /\ IF seedStore[k] = "Absent"
          THEN /\ seedStore'   = [seedStore EXCEPT ![k] = "Published"]
               /\ seedHasWsFp' = [seedHasWsFp EXCEPT ![k] = FALSE]
          ELSE UNCHANGED <<seedStore, seedHasWsFp>>
    /\ UNCHANGED <<wtKey, wtWsValid, wtWsOlderMtime, wtTarget, wtTargetKey,
                   wtTargetHasWsFp, wtTargetWsOk, wtSharesInode, stagingKey,
                   falseGreen, seedCorrupted, partialObserved, wrongKeyUsed>>

\* Atomically CoW-clone seedStore[wtKey[w]] into an empty worktree target (zero hardlinks).
CloneSeed(w) ==
    /\ wtTarget[w] = "Empty"
    /\ seedStore[wtKey[w]] = "Published"
    /\ LET k == wtKey[w] IN
       /\ wtTarget'        = [wtTarget EXCEPT ![w] = "Ready"]
       /\ wtTargetKey'     = [wtTargetKey EXCEPT ![w] = k]
       /\ wtTargetHasWsFp' = [wtTargetHasWsFp EXCEPT ![w] = seedHasWsFp[k]]
       /\ wtTargetWsOk'    = [wtTargetWsOk EXCEPT ![w] = seedHasWsFp[k]]
       /\ wtSharesInode'   = [wtSharesInode EXCEPT ![w] = FALSE]
       /\ wrongKeyUsed'    = (wrongKeyUsed \/ (k # wtKey[w]))
    /\ UNCHANGED <<seedStore, seedHasWsFp, wtKey, wtWsValid, wtWsOlderMtime,
                   staging, stagingKey, falseGreen, seedCorrupted, partialObserved>>

\* Run `cargo check` in worktree w.
CargoCheck(w) ==
    /\ LET staleFalseGreen ==
               /\ wtTarget[w] = "Ready"
               /\ wtTargetHasWsFp[w]
               /\ wtTargetWsOk[w]
               /\ wtWsOlderMtime[w]
               /\ ~wtWsValid[w]
           corrupt == wtSharesInode[w]
           partial == (wtTarget[w] = "HalfWritten")
       IN
       /\ falseGreen'      = (falseGreen \/ staleFalseGreen)
       /\ seedCorrupted'   = (seedCorrupted \/ corrupt)
       /\ partialObserved' = (partialObserved \/ partial)
       /\ wtTarget'        = [wtTarget EXCEPT ![w] = "Ready"]
       /\ wtTargetKey'     = [wtTargetKey EXCEPT ![w] = wtKey[w]]
       /\ wtTargetHasWsFp' = [wtTargetHasWsFp EXCEPT ![w] = TRUE]
       /\ wtTargetWsOk'    = [wtTargetWsOk EXCEPT ![w] = wtWsValid[w]]
       /\ wtWsOlderMtime'  = [wtWsOlderMtime EXCEPT ![w] = FALSE]
       /\ wtSharesInode'   = [wtSharesInode EXCEPT ![w] = FALSE]
    /\ UNCHANGED <<seedStore, seedHasWsFp, wtKey, wtWsValid, staging, stagingKey, wrongKeyUsed>>

\* Clean worktree target (or spin up a fresh worktree).
CleanTarget(w) ==
    /\ wtTarget[w] # "Empty"
    /\ wtTarget'        = [wtTarget EXCEPT ![w] = "Empty"]
    /\ wtTargetHasWsFp' = [wtTargetHasWsFp EXCEPT ![w] = FALSE]
    /\ wtTargetWsOk'    = [wtTargetWsOk EXCEPT ![w] = FALSE]
    /\ wtSharesInode'   = [wtSharesInode EXCEPT ![w] = FALSE]
    /\ UNCHANGED <<seedStore, seedHasWsFp, wtKey, wtWsValid, wtWsOlderMtime, wtTargetKey,
                   staging, stagingKey, falseGreen, seedCorrupted, partialObserved, wrongKeyUsed>>

Next ==
    \E w \in Worktrees :
        \/ \E v \in BOOLEAN : EditWorkspace(w, v)
        \/ \E v \in BOOLEAN : CheckoutOlderWorktree(w, v)
        \/ \E k \in Keys : ChangeKey(w, k)
        \/ StartStage(w)
        \/ CrashStage(w)
        \/ SanitizeStage(w)
        \/ PublishSeed(w)
        \/ CloneSeed(w)
        \/ CargoCheck(w)
        \/ CleanTarget(w)

Spec == Init /\ [][Next]_vars

\* --- Safety Invariants ---
NoFalseGreen          == ~falseGreen
NoSeedCorruption      == ~seedCorrupted
NoPartialObservation  == ~partialObserved
NoWrongKeyClone       == ~wrongKeyUsed
SeedNeverHasWsFp      == \A k \in Keys : seedStore[k] = "Published" => ~seedHasWsFp[k]
NeverSharesInode      == \A w \in Worktrees : ~wtSharesInode[w]

Safety ==
    /\ NoFalseGreen
    /\ NoSeedCorruption
    /\ NoPartialObservation
    /\ NoWrongKeyClone
    /\ SeedNeverHasWsFp
    /\ NeverSharesInode
========================================================================
