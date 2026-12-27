---- MODULE CarnageGate ----
\* Minimal exact boolean-quotient model of the `carnage` gate state machine (2^3 = 8 states).
\* No history variables: all safety invariants are checked directly on transitions.

VARIABLES
    ifaceDirty,    \* TRUE iff source interface differs from Cargo target/
    bodyDirty,     \* TRUE iff source concrete body differs from Cargo target/
    hasTypeErr     \* TRUE iff the current source has a type/borrow error

vars == <<ifaceDirty, bodyDirty, hasTypeErr>>

Init ==
    /\ ifaceDirty = FALSE
    /\ bodyDirty = FALSE
    /\ hasTypeErr = FALSE

EditConcreteBody(dirty, err) ==
    /\ bodyDirty' = dirty
    /\ hasTypeErr' = err
    /\ UNCHANGED ifaceDirty

EditInterface(dirty, err) ==
    /\ ifaceDirty' = dirty
    /\ hasTypeErr' = err
    /\ UNCHANGED bodyDirty

\* FastCheck only runs when ~ifaceDirty, NEVER mutates target/ (bodyDirty unchanged),
\* and returns ok = ~hasTypeErr (ZeroFalseGreen).
FastCheck ==
    /\ ~ifaceDirty
    /\ UNCHANGED <<ifaceDirty, bodyDirty, hasTypeErr>>

\* FullCargoBuild clears dirty flags ONLY when ~hasTypeErr.
FullCargoBuild ==
    /\ IF ~hasTypeErr
       THEN /\ ifaceDirty' = FALSE
            /\ bodyDirty' = FALSE
       ELSE UNCHANGED <<ifaceDirty, bodyDirty>>
    /\ UNCHANGED hasTypeErr

Next ==
    \/ \E d \in BOOLEAN, e \in BOOLEAN : EditConcreteBody(d, e)
    \/ \E d \in BOOLEAN, e \in BOOLEAN : EditInterface(d, e)
    \/ FastCheck
    \/ FullCargoBuild

Spec == Init /\ [][Next]_vars

TypeOK ==
    /\ ifaceDirty \in BOOLEAN
    /\ bodyDirty \in BOOLEAN
    /\ hasTypeErr \in BOOLEAN

\* Action property: FastCheck never clears bodyDirty (never mutates Cargo target/).
FastCheckPreservesTarget ==
    [][FastCheck => UNCHANGED bodyDirty]_vars

====
