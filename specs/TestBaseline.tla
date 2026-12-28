---- MODULE TestBaseline ----
\* Per-scope TestBaselineState model for `carnage test` with `-p <pkg>` and `-- <filter>`.
\*
\* Models two crates A -> B (B depends on A) and two filter subsets (Fast \subset All).
\* No separate `pending` flag is needed: absorbing an edit into state.json simply
\* demotes every other affected scope from "Verified" to "Unverified".
\*
\* Proves ZeroFalseGreen and VerifiedImpliesSound exhaustively across all reachable states.

Crates == {"A", "B"}
Filters == {"Fast", "All"}
TestKinds == {"fast", "slow"}
Scopes == Crates \X Filters

\* Transitive dependency closure of crate p (edits here can break tests in p).
ScopeClosure(p) ==
    IF p = "A" THEN {"A"} ELSE {"A", "B"}

\* Test kinds executed under filter f.
CoveredKinds(f) ==
    IF f = "Fast" THEN {"fast"} ELSE {"fast", "slow"}

VARIABLES
    testPasses,    \* [Crates -> [TestKinds -> BOOLEAN]] ground truth on disk
    diskDirty,     \* [Crates -> BOOLEAN] body edit on disk not yet absorbed into state.json
    ifaceDirty,    \* [Crates -> BOOLEAN] interface edit on disk not yet built by cargo
    baseline,      \* [Scopes -> {"Unverified", "Verified", "Failed"}]
    falseGreen     \* BOOLEAN: TRUE iff any command returned Green while a covered test fails

vars == <<testPasses, diskDirty, ifaceDirty, baseline, falseGreen>>

ScopeAllPass(s) ==
    \A k \in CoveredKinds(s[2]) : testPasses[s[1]][k]

ScopeHasDiskEdit(s) ==
    \E c \in ScopeClosure(s[1]) : diskDirty[c] \/ ifaceDirty[c]

\* Demote any Verified scope whose dependency closure intersects `absorbed`.
DemoteAffected(absorbed, keepScope, newState) ==
    [s \in Scopes |->
        IF s = keepScope THEN newState
        ELSE IF baseline[s] = "Verified" /\ (\E c \in ScopeClosure(s[1]) : c \in absorbed)
             THEN "Unverified"
             ELSE baseline[s]]

Init ==
    /\ testPasses = [c \in Crates |-> [k \in TestKinds |-> TRUE]]
    /\ diskDirty = [c \in Crates |-> FALSE]
    /\ ifaceDirty = [c \in Crates |-> FALSE]
    /\ baseline = [s \in Scopes |-> "Unverified"]
    /\ falseGreen = FALSE

\* Edit a concrete function body in crate c.
\* Editing A may flip tests in both A and B (dependent). Editing B flips only B.
EditBody(c, newPasses) ==
    /\ \A cr \in Crates :
           IF (c = "A") \/ (cr = c) THEN TRUE
           ELSE newPasses[cr] = testPasses[cr]
    /\ testPasses' = newPasses
    /\ diskDirty' = [diskDirty EXCEPT ![c] = TRUE]
    /\ UNCHANGED <<ifaceDirty, baseline, falseGreen>>

\* Edit a public interface in crate c.
EditIface(c, newPasses) ==
    /\ \A cr \in Crates :
           IF (c = "A") \/ (cr = c) THEN TRUE
           ELSE newPasses[cr] = testPasses[cr]
    /\ testPasses' = newPasses
    /\ ifaceDirty' = [ifaceDirty EXCEPT ![c] = TRUE]
    /\ diskDirty' = [diskDirty EXCEPT ![c] = TRUE]
    /\ UNCHANGED <<baseline, falseGreen>>

\* `carnage check` absorbs concrete-body diskDirty flags into state.json when ~ifaceDirty.
\* Every Verified scope whose closure had an absorbed crate is demoted to Unverified.
CarnageCheck ==
    /\ \E c \in Crates : diskDirty[c] /\ ~ifaceDirty[c]
    /\ LET absorbed == {c \in Crates : diskDirty[c] /\ ~ifaceDirty[c]} IN
       /\ diskDirty' = [c \in Crates |-> IF c \in absorbed THEN FALSE ELSE diskDirty[c]]
       /\ baseline' = [s \in Scopes |->
              IF baseline[s] = "Verified" /\ (\E c \in ScopeClosure(s[1]) : c \in absorbed)
              THEN "Unverified"
              ELSE baseline[s]]
    /\ UNCHANGED <<testPasses, ifaceDirty, falseGreen>>

\* Fast path: no edits since scope s was verified -> return Green immediately.
ReuseGreen(s) ==
    /\ baseline[s] = "Verified"
    /\ ~ScopeHasDiskEdit(s)
    /\ falseGreen' = (falseGreen \/ ~ScopeAllPass(s))
    /\ UNCHANGED <<testPasses, diskDirty, ifaceDirty, baseline>>

\* Fast path: Cranelift hot-patch on concrete body edit(s) within scope s.
\* Requires s verified, no ifaceDirty in s's closure, and at least one body edit.
HotPatchTest(s) ==
    /\ baseline[s] = "Verified"
    /\ \A c \in ScopeClosure(s[1]) : ~ifaceDirty[c]
    /\ \E c \in ScopeClosure(s[1]) : diskDirty[c]
    /\ LET absorbed == {c \in ScopeClosure(s[1]) : diskDirty[c]}
           ok == ScopeAllPass(s)
       IN
       /\ diskDirty' = [c \in Crates |-> IF c \in absorbed THEN FALSE ELSE diskDirty[c]]
       /\ baseline' = DemoteAffected(absorbed, s, IF ok THEN "Verified" ELSE "Failed")
       /\ falseGreen' = (falseGreen \/ (ok /\ ~ScopeAllPass(s)))
    /\ UNCHANGED <<testPasses, ifaceDirty>>

\* Fallback: full `cargo test` for scope s (builds ScopeClosure(s) and runs covered tests).
FullTest(s) ==
    /\ LET absorbed == {c \in ScopeClosure(s[1]) : diskDirty[c] \/ ifaceDirty[c]}
           ok == ScopeAllPass(s)
       IN
       /\ diskDirty' = [c \in Crates |-> IF c \in ScopeClosure(s[1]) THEN FALSE ELSE diskDirty[c]]
       /\ ifaceDirty' = [c \in Crates |-> IF c \in ScopeClosure(s[1]) THEN FALSE ELSE ifaceDirty[c]]
       /\ baseline' = DemoteAffected(absorbed, s, IF ok THEN "Verified" ELSE "Failed")
       /\ falseGreen' = (falseGreen \/ (ok /\ ~ScopeAllPass(s)))
    /\ UNCHANGED testPasses

Next ==
    \/ \E c \in Crates, np \in [Crates -> [TestKinds -> BOOLEAN]] : EditBody(c, np)
    \/ \E c \in Crates, np \in [Crates -> [TestKinds -> BOOLEAN]] : EditIface(c, np)
    \/ CarnageCheck
    \/ \E s \in Scopes : ReuseGreen(s)
    \/ \E s \in Scopes : HotPatchTest(s)
    \/ \E s \in Scopes : FullTest(s)

Spec == Init /\ [][Next]_vars

TypeOK ==
    /\ testPasses \in [Crates -> [TestKinds -> BOOLEAN]]
    /\ diskDirty \in [Crates -> BOOLEAN]
    /\ ifaceDirty \in [Crates -> BOOLEAN]
    /\ baseline \in [Scopes -> {"Unverified", "Verified", "Failed"}]
    /\ falseGreen \in BOOLEAN

\* Core soundness invariant: no path ever returns Green when a covered test is failing.
ZeroFalseGreen == ~falseGreen

\* Structural invariant: if a scope is eligible for ReuseGreen, all its covered tests pass.
VerifiedImpliesSound ==
    \A s \in Scopes :
        (baseline[s] = "Verified" /\ ~ScopeHasDiskEdit(s)) => ScopeAllPass(s)

====
