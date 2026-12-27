---- MODULE CarnageGate ----
EXTENDS Naturals, FiniteSets

CONSTANTS MaxVer

VARIABLES
    ifaceVer,      \* Current source interface version
    bodyVer,       \* Current source concrete body version
    targetIface,   \* Last interface version built into Cargo target/
    targetBody,    \* Last body version built into Cargo target/
    hasTypeErr,    \* Whether the edited body has a type/borrow error
    lastCheckOk,   \* Result of last check
    lastAction     \* Name of last transition

vars == <<ifaceVer, bodyVer, targetIface, targetBody, hasTypeErr, lastCheckOk, lastAction>>

Init ==
    /\ ifaceVer = 0
    /\ bodyVer = 0
    /\ targetIface = 0
    /\ targetBody = 0
    /\ hasTypeErr = FALSE
    /\ lastCheckOk = TRUE
    /\ lastAction = "Init"

EditConcreteBody(err) ==
    /\ bodyVer < MaxVer
    /\ bodyVer' = bodyVer + 1
    /\ hasTypeErr' = err
    /\ UNCHANGED <<ifaceVer, targetIface, targetBody, lastCheckOk>>
    /\ lastAction' = "EditConcreteBody"

EditInterface ==
    /\ ifaceVer < MaxVer
    /\ ifaceVer' = ifaceVer + 1
    /\ hasTypeErr' = FALSE
    /\ UNCHANGED <<bodyVer, targetIface, targetBody, lastCheckOk>>
    /\ lastAction' = "EditInterface"

FastCheck ==
    /\ ifaceVer = targetIface
    /\ lastCheckOk' = ~hasTypeErr
    \* Fast-path check NEVER mutates Cargo target/
    /\ UNCHANGED <<ifaceVer, bodyVer, targetIface, targetBody, hasTypeErr>>
    /\ lastAction' = "FastCheck"

FullCargoBuild ==
    /\ targetIface' = ifaceVer
    /\ targetBody' = bodyVer
    /\ lastCheckOk' = ~hasTypeErr
    /\ UNCHANGED <<ifaceVer, bodyVer, hasTypeErr>>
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
    (lastAction = "FastCheck") => (ifaceVer = targetIface)

\* Invariant 3: Whenever source body is ahead of target/, Cargo still sees it as dirty.
TargetNotStaleAfterFullBuild ==
    (lastAction = "FullCargoBuild") => (targetIface = ifaceVer /\ targetBody = bodyVer)

====
