---- MODULE CarnageGate ----
\* Collapsed boolean-quotient model of the `carnage` gate state machine.
\* By bisimulation over (ifaceVer = targetIface) and (bodyVer = targetBody),
\* this finite quotient proves the invariants for all version counts 0..infinity.

VARIABLES
    ifaceDirty,    \* TRUE iff source interface differs from Cargo target/
    bodyDirty,     \* TRUE iff source concrete body differs from Cargo target/
    hasTypeErr,    \* TRUE iff the edited body has a type/borrow error
    lastCheckOk,   \* Result of last check
    lastAction     \* Last transition name

vars == <<ifaceDirty, bodyDirty, hasTypeErr, lastCheckOk, lastAction>>

Init ==
    /\ ifaceDirty = FALSE
    /\ bodyDirty = FALSE
    /\ hasTypeErr = FALSE
    /\ lastCheckOk = TRUE
    /\ lastAction = "Init"

EditConcreteBody(err) ==
    /\ bodyDirty' = TRUE
    /\ hasTypeErr' = err
    /\ UNCHANGED <<ifaceDirty, lastCheckOk>>
    /\ lastAction' = "EditConcreteBody"

EditInterface ==
    /\ ifaceDirty' = TRUE
    /\ hasTypeErr' = FALSE
    /\ UNCHANGED <<bodyDirty, lastCheckOk>>
    /\ lastAction' = "EditInterface"

FastCheck ==
    /\ ~ifaceDirty
    /\ lastCheckOk' = ~hasTypeErr
    \* Fast-path check NEVER clears bodyDirty (never mutates Cargo target/)
    /\ UNCHANGED <<ifaceDirty, bodyDirty, hasTypeErr>>
    /\ lastAction' = "FastCheck"

FullCargoBuild ==
    /\ ifaceDirty' = FALSE
    /\ bodyDirty' = FALSE
    /\ lastCheckOk' = ~hasTypeErr
    /\ UNCHANGED <<hasTypeErr>>
    /\ lastAction' = "FullCargoBuild"

Next ==
    \/ EditConcreteBody(FALSE)
    \/ EditConcreteBody(TRUE)
    \/ EditInterface
    \/ FastCheck
    \/ FullCargoBuild

Spec == Init /\ [][Next]_vars

\* Invariant 1: Fast-path check never reports Ok when a type/borrow error exists.
ZeroFalseGreen ==
    (lastAction = "FastCheck" /\ hasTypeErr) => ~lastCheckOk

\* Invariant 2: Fast-path check only runs when interface matches target/ (fail-closed).
InterfaceMatchesOnFastPath ==
    (lastAction = "FastCheck") => ~ifaceDirty

\* Invariant 3: After a full Cargo build, target/ is completely synced with source.
TargetNotStaleAfterFullBuild ==
    (lastAction = "FullCargoBuild") => (~ifaceDirty /\ ~bodyDirty)

====
