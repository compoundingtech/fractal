# Fractal mission graph runtime

Status: current language and runtime specification.

See [Configuration and KDL](../site/reference/configuration.md) for complete day-to-day publication workflows.

Every Fractal KDL document starts with `version 2`. Declarations follow the version directly.

A mission is an immutable definition in the claims graph. Initial publication does not start it; publishing a new revision supersedes eligible active runs by default, subject to their existing revision policies.

A mission run has one stable subject. Each immutable run generation binds that run to one exact mission revision.

## Escalation delivery

Mission and step `escalation` declarations contain uniquely named policies with
ordered, absolute-delay stages. Each policy matches a runtime state and uses
`since-entered` or `since-progress`. Progress starts a new silence episode;
repeated observations or lease renewals do not restart the state-entry clock.
Step declarations inherit, replace, or disable the mission's policies.

Canonical episode metadata is projected incrementally on receipt admission,
replication and replay. Evaluation uses indexed, single-row seeks rather than
replaying subject history. Out-of-order status receipts update only adjacent
transition boundaries; same-state renewals never create a new entry episode.
An explicit `work wait` pauses step silence until its declared deadline, including
ordinary progress during the wait. Automatic expiry keeps that deadline as the
stable silence anchor; `work resume` starts a fresh progress episode.

Reconciliation delivers every overdue stage in order, not just the latest one,
and registers the next stage as a deadline on the run's existing incremental
evaluation. `notify` uses native message routing; `ask` creates an independent
native person ask without blocking or changing the source step. The source
subject, policy ID, stage position, and durable episode identity determine the
delivery key. Native receipts survive restarts and prevent re-firing even after
an ask is answered. A local restart index keeps terminal ladders scheduled until
their remaining deadlines have been delivered.

Publication, including direct `mission.published` claims, requires signed
`features.mission-escalation-v1=1` advertisements from every active anchored
member. Missing, unsigned, or older reader advertisements refuse publication;
upgrade or fence those readers rather than silently dropping policy fields.
Only mission/step declaration fields (including nested and loop missions) require
the capability; ordinary step or input names such as `escalation` do not.

## Retrying a failed run

`fractal missions retry RUN [--same-revision] [--reason REASON] --as ACTOR` creates a new run from a failed, terminal source. A person or the owning agent must have ordinary run-start authority. The trusted API is `POST /v1/mission-runs/{run}/retry`, with `actor`, `same_revision` (default `false`), optional `reason`, and a stable `idempotency_key`. Repeating the same idempotency key must not create another run.

The latest published revision is selected by default; `--same-revision` selects the source's current revision. Both preserve resolved inputs and the original semantic requester while authenticating the retry author. Proven launching declarations supply the current workspace; explicit and historical unbound workspaces remain explicit. Incompatible inputs refuse with both revisions and the reason, without a fallback revision or new input defaults.

Matching completed steps and bound person answers carry by reference to authentic source evidence. Changed contracts and their dependents restart; unfinished programs restart without adopting journals. Existing external effects are not rolled back and must remain idempotent.

The source's status, generation, and execution history are immutable. Append-only `mission-run.retry-linked` claims link source and retry on both subjects, with `source`, `retry`, and optional `reason`; they do not rewrite source state. Run views and `missions show` expose `retry_of` on the new run and `retried_by` on the source. Ordinary starts omit `retry_of`; an empty `retried_by` may be omitted from JSON.

## Automatic publication supersession

For a mission without a revision policy, publishing a new mission revision automatically considers runs already active on stale revisions at that transaction's publication boundary. Explicit run-revision operations in the same transaction finish first; runs already moved to the published revision are not replaced again. Republishing the same revision does nothing. This is reactive publication behavior, not a continuous scan: `retry --same-revision` started after a newer publication is not immediately superseded.

An explicit CLI `missions start --revision REVISION`, API request `revision`, or declarative
`mission "mission/ID@REVISION"` pins the run against automatic supersession. A CLI start
without `--revision` still resolves an exact revision for admission, but emits
`follow-head "true"` in its mission-run declaration so that this internal resolution does
not become a user pin. Declarative callers can use the same flag when their selected
revision is intended to follow later publications. Same-revision retries preserve the pin.

The daemon advertises `capabilities.mission_run_follow_head = 1` in `/v1/health`.
The CLI emits `follow-head` only when that capability is at least 1. Against an older
daemon (capability absent or 0), it sends the legacy exact-revision declaration so starts
continue to work during rolling upgrades; those admissions may be recorded as pinned.
Authored declarations using `follow-head` require an upgraded publishing daemon. This
authored flag keeps the exact admission binding (including validated readiness and
workspace) while explicitly opting into later automatic head supersession.

Native `work revise` and targeted launch revision proposals publish their candidate with the explicit run-revision operation atomically. Automatic publication supersession therefore cannot cancel the source between publication and its authorized explicit revision or proposal. Direct and proposal responses retain their durable idempotency correlation.

The pinned source's revision policy and authentic evidence take precedence. Mission- or step-level `revisions="human-only"`, completed work, or person responses prevent automatic supersession; publication cannot strip that protection. The existing proposal, exact preview, reviewer authorization, and all-reviewer approval path remains. Approved cutover admits a new linked run at the exact approved revision, using the same admission-first and cleanup barriers below.

With `revision-cutover="when-idle"`, reconciliation holds new admission in `revision-draining` while claimed, working, or verifying work drains. This timing policy does not authorize discarding completed evidence: completion or a person response releases an automatic drain back to normal for explicit review. An explicit draining proposal takes precedence; a refused cutover leaves the source active with its incompatibility exposed.

A different publication receipt for an unchanged definition revision does not by itself expire a post-publication pin or reopen the same refusal episode. A genuinely different target can be preflighted again; after an intervening incompatible revision, restoring compatible code can recover the run.

An owner also recovers pending selected-head work at startup. If a newer head was already selected after a run was admitted, recovery applies the same policy precedence instead of resuming stale code blindly; upgrading an owner can therefore supersede an already-stale unprotected active run without another publication, or wait for its declared review/idle policy.

Publication maintenance pages one selected mission head and at most 32 source runs per writer transaction. Its durable local keyset cursor advances past refusals and pins as well as replacements, and a changed partially processed head restarts that head's cursor. Capacity admission uses indexed active-run facts and the strictest pinned revision's limit, not a scan and parse of every active definition for each candidate. The evaluator checks an unprocessed source before dispatch; work claims, step activation, program credential issuance, and runtime admission/dispatch/spawn guards independently fence a publication arriving after that check. Mechanical gates also resolve their legacy request ownership. A recorded incompatibility releases this publication fence so the deliberately retained source can continue.

Preflight the replacement before cancelling its source: resolved inputs and kinds, capacity, original starter authority, current launching-declaration workspace, and interpolation must admit an ordinary start against the target revision. Schedule and subscription launchers retain `{subject,suffix}` provenance in `mission-run.created.workspace_declaration`; supersession re-resolves that declaration's current workspace and preserves the occurrence suffix. Explicit API/CLI workspaces and old runs without provenance remain explicit. Missing, stopped, or rebound launch declarations refuse instead of using a stale workspace. Refusal leaves the source active and records `supersession_fault` with both revisions and the incompatibility.

Successful cutover appends bidirectional lineage and atomically creates a replacement in `supersession-waiting` before ordinary source cancellation. Admission waits for every predecessor and descendant generation to become terminal with no running or unconfirmed owned runtime. Current and historical runtime ownership, mechanical runners, and exact incarnations count; stale stop observations and elapsed deadlines never waive custody. Unknown runtimes expose `cleanup-runtime-quiescence` or `supersession-runtime-quiescence` until proof arrives. Inputs and starter attribution remain bound; workspace follows its launching declaration when provenance exists. Root replacements are new roots, while children preserve parent, root, and default selector. Dependencies follow the successor chain instead of treating historical cancellation as failure.

Supersession lineage is execution state, not presentation-only metadata. Full evaluation and reconciliation views hydrate canonical lineage before applying cleanup and finalizer fences. A cheap run header alone is not proof that the run has no predecessor or successor. Ordinary cleanup without supersession retains its existing completion semantics; the stronger historical-incarnation admission fence belongs to supersession.

Repeated publications form a chain: a replacement awaits terminal cleanup of every superseded predecessor, including an earlier run behind an intermediate replacement that never started. Cancelling a waiting replacement does not let its finally steps execute before its source reaches terminal. Existing run-level `after` dependencies remain in force and follow their own supersession chains. Neither cleanup nor dependency waiting spends the replacement's execution timeout; its admission claim starts the clock, or the existing `after-run` admission step does when a dependency is present. Replaying those claims preserves the same deadline.

Program cancellation also requires the matching host-incarnation and attempt acknowledgement, or host exit, plus an effective fence on recorded effect process groups. The daemon verifies boot and process-start identity before signalling; uncertain identity or a failed fence holds admission with `supersession-effect-fence`, rather than treating a queued cancellation as completion. Runtime observations, cancellation acknowledgements, and host exit wake reconciliation; these waits do not poll or spend the replacement's execution timeout.

The host's acknowledgement waits for actual worker termination, including native worker I/O, not just a call to `Worker.terminate()`. Every host-initiated end also registers a pending termination before reporting its outcome: normal completion, defects, unexpected exit, and liveness failure cannot disappear from the fence when their running entry is removed. Exact host-incarnation/step/attempt identities remain tracked until exit, including old attempts behind a same-step replacement. The host continues handling other programs while an acknowledgement is pending.

Worker and effect-group fencing is scoped to the waiting run, its superseded predecessors, and descendants of every generation in that lineage. Unrelated member-local cancellations do not block its admission or finalizers. A liveness failure stays immediately visible even when its native worker has not exited; the related replacement still waits for that actual exit.

Completed steps carry through `step-run.carried` references only when step and transitive dependency contracts, resolved inputs, workspace, requester, and authority still match. Bound person answers retain original evidence, not new person-answer claims; changed ask contracts, heads, authority, effects, or withdrawn answers refuse reuse. Historical unbound answers require explicit person confirmation in recovery. Unfinished programs restart under new identities; journals and unresolved effects are never fabricated. Completed declaration transfer requires unchanged resolved identities and launch configuration plus confirmed runtime quiescence; waiting successors cannot launch before cleanup admission. Run views and `missions show` retain lineage and expose optional `supersedes`, `superseded_by`, and `supersession_fault`.

`fractal missions run continuity startup-preview` is read-only. For an already-superseded source, `fractal missions run continuity preview RUN` lists original evidence, adoption eligibility, current workspace, and a snapshot hash. `recover RUN --preview-hash HASH --as ACTOR` validates that snapshot and creates a fresh linked recovery behind the ordinary cleanup fence; changed snapshots refuse. `--confirm-legacy-evidence EVIDENCE` requires the authentic person to confirm a listed historical step source or original run-level gate request once. Recovery references genuine completed work and answers; it does not synthesize either.


## First readiness under load

The origin-local reconciler evaluates active mission runs with all-pending current generations
first, newest first within each group. Each pass takes a finite snapshot and evaluates every
needed run in it, including older runs and cleanup. New arrivals join the next snapshot. This
protects a new run's first readiness from earlier runs' gate-result writes without changing
dependencies, baselines, assignment eligibility, leases, or readiness epochs. It cannot preempt
a writer operation or reconciliation stage already in progress, or bound the new run's own gates.
If a pass admits K new runs before older work, that older work waits for those K evaluations;
it remains in the same pass. Newer child runs are also visited before their parents. A parent
and child may need another pass to observe each other's transitions, with the same fences.

When the evaluator reaches satisfied first-readiness predicates after **120,000 ms (two minutes)**
with every current step still pending at epoch zero, it records `reconcile.fault` on that run with
scope `scheduler/first-readiness`. The reason names the run and the wait observed at detection.
The clock starts at the latest creation time of the run and its current steps, so a new generation
gets its own grace period. This diagnosis happens at the actual admission boundary, after mission
and step baselines, dependency, backoff, and assignment checks; ordinary predicate blockers do
not become scheduler faults. It reports late evaluation when the evaluator reaches the run,
including after a stalled writer returns.
Until the evaluator reaches that boundary, even a run delayed for twelve minutes can still
appear as `waiting` without a scheduler blocker. There is no independent writer watchdog.

The fault is recorded once while open, including across daemon restarts. Elapsed time alone does
not replace it. The ready state is written before the diagnosis. Diagnostic and recovery errors
are logged without failing admission or execution. The next evaluation records recovery when
the run no longer waits for first readiness, and termination also closes the fault. Its durable
fault and recovery history remain available. An open fault appears immediately in `fractal missions show
mission-run/EXAMPLE`, `fractal doctor` (`mission-first-readiness`), and the mission blocker in the terminal UI.
The leaf mission-run response adds optional `scheduler_fault`. Mission client views project
`state: "blocked"` while the fault is open and set `run.blocker.scope` to
`"scheduler/first-readiness"` with the fault reason. Pending steps also show that reason. These
faults do not create operator attention items, so a restart diagnosing many late runs does not
page the operator for each run. Ordinary reconciliation faults retain their existing attention behavior.

## Core rules

- A mission has `draft`, `ready`, or `retired` state.
- Only a ready mission can start.
- A mission needs one through three `goal` nodes.
- A step accepts zero through three `goal` nodes.
- Missions and steps can repeat `baseline` and `gate`.
- Missions and steps can contain one `produces` block.
- All sibling products must exist. All sibling gates must pass.
- A mission defaults to `completion { when "all-steps-exhausted" }`.
- Durable availability belongs to top-level agent seats, not open mission runs.
- `depends-on` defines execution order. Source order defines display order only.
- A missing `depends-on` makes a step a root. It does not imply a dependency on the previous step.
- Fractal rejects missing step references and dependency cycles.
- Fractal does not accept `outcome`, `judges`, or `judge`.
- `assigned-to` and `available-to` can set a mission default or select one step.
- `fresh-context` on a step starts its claiming seat in a new harness session for that step. On an agent seat, it does so for every step the seat claims.
- `agentless` is step-only. A step with no inherited selector is also agentless.
- `capacity cores=N memory="SIZE"` on a mission is the lane of each agent the mission and its steps declare that declares none of its own; on a step it raises the lane of the seat that works it, and it may not lower a lane ([seat-lanes.md](seat-lanes.md)).
- A mission allows one active run by default.
- `concurrent-runs` enables concurrent active runs. An optional `max` property bounds them.
- A mission can declare exact text and resource inputs.
- A mission can declare one absolute run `timeout`.
- `terminal "NAME" { ... }` is the canonical interactive runtime declaration. The spelling `pty "NAME" { ... }` is also accepted with a preview warning.
- An eval entry mission must declare a timeout no greater than 20 minutes.
- A first-class `loop` runs one bounded child mission for each round.
- A loop always declares `max-rounds`. It can also declare one total `timeout`.

## Complete example

```kdl
version 2

mission "release" state="ready" revisions="human-only" revision-reviewer="person/alex" revision-cutover="when-idle" {
    input "source" kind="resource"
    goal "Produce a verified release decision."
    goal "Keep the source and test evidence visible in the graph."
    completion { when "all-steps-exhausted" }

    agent "release.lead" {
        workspace "${ST_WORKSPACE}/lead"
        harness "codex" {
          model "gpt-5.6-sol"
          effort "medium"
        }
    }
    agent "release.test" {
        under "release.lead" reason="the lead combines the test evidence"
        workspace "${ST_WORKSPACE}/test"
        harness "codex" {
          model "gpt-5.6-sol"
          effort "medium"
        }
    }

    baseline "the release request is ready" {
      field "status" "${input.source}" "is" "ready"
    }

    produces {
      resource "mission-run/${ST_MISSION_RUN}/release-decision" {
        kind "custom.st3.release-decision"
        state "published"
      }
    }

    gate "the requester approves the release" type="human" {
      reviewer "person/alex"
      question "Is this release ready?"
      review "resource/mission-run/${ST_MISSION_RUN}/release-decision"
    }

    step "start-team" {
      agentless
      title "The release team is ready"
      gate "the lead exists" { exists "agent/${ST_MISSION_RUN}/release.lead" }
      gate "the test agent exists" { exists "agent/${ST_MISSION_RUN}/release.test" }
    }

    step "inspect" timeout="20m" {
      title "The source is inspected"
      goal "Inspect the exact release source and publish an inspection report."
      assigned-to "agent/${ST_MISSION_RUN}/release.lead"
      depends-on { step "start-team" completed }
      produces {
        resource "mission-run/${ST_MISSION_RUN}/inspection" {
          kind "custom.st3.release-inspection"
          state "published"
        }
      }
      gate "the report contains a revision" {
        field "revision" "resource/mission-run/${ST_MISSION_RUN}/inspection" "starts-with" "git:"
      }
    }

    step "verify" timeout="20m" {
      title "The release decision is verified"
      goal "Run the tests and publish the final release decision."
      assigned-to "agent/${ST_MISSION_RUN}/release.test"
      depends-on { step "inspect" completed }
      retry { attempts 2; backoff "30s" }
      gate "the release tests pass" {
        exec "./verify-release.sh"
        host "local"
        workspace "${ST_WORKSPACE}/test"
        time-limit "5m"
      }
    }
}
```

The mission body owns the complete mission revision. Its agents use stable subjects inside one mission run.

The mission baseline protects the run admission boundary. The inspection product is intermediate step output.

The release decision is a final mission product. The human gate is a mission-level acceptance condition.

A human gate uses `mode="approve"` by default. On a worker-owned step, `mode="feedback"`
offers `approved` and `changes-requested` instead of approve and reject. A request for changes
requires free text, sends it to the worker, and starts a new attempt with that text appended to
the step goals. See [the feedback example](../../examples/fractal/human-feedback.kdl).

After acceptance, cleanup stops both agents before the run becomes completed.

## Mission syntax

```kdl
mission "MISSION_ID"
  state="ready"
  timeout="2h"
  revisions="human-only"
  revision-reviewer="person/reviewer"
  revision-cutover="when-idle"
  report-to="agent/ops/watcher"
  stalled-after="30m"
  report-completed=#true {
  goal "One measurable mission goal."
  goal "An optional second goal."
  goal "An optional third goal."
  constraint "A mission-specific rule for this work."
  system

  input "message" kind="text"
  input "source" kind="resource"
  concurrent-runs max=4

  assigned-to "agent/${ST_MISSION_RUN}/owner"
  // Or repeat available-to. A mission cannot declare agentless.
  capacity cores=2 memory="4G"   // the lane of each agent here that declares none
  authority { start "factory/publish"; write "resource/factory/*" }   // top-level only

  completion { when "all-steps-exhausted" }
  // Or: completion { depends-on { step "publish" completed } }

  baseline "NAME" { GRAPH_PREDICATE }
  produces { PRODUCT... }
  gate "NAME" { GATE_BODY }

  MISSION_AGENTS...

  step "STEP_ID" { ... }
  finally { step "CLEANUP_ID" { ... } }
}
```

The `state` property is required for a top-level mission. A nested mission defaults to ready because it is already part of a submitted parent revision.

Mission IDs can contain path separators. Step IDs cannot. IDs cannot be empty, contain whitespace, start or end with `/`, or contain `//`.

Mission goal order is preserved. Each mission must have one, two, or three goals.

A mission can repeat constraints, baselines, and gates. Gate and baseline names must be unique within that mission. A mission has at most one `produces` block.

A mission can repeat `input`. Each input name is unique and uses `kind="text"` or `kind="resource"`.
An input name is nonempty, at most 160 bytes, and contains neither `/` nor whitespace.
A full subject can be an input reference such as `${input.vrs-review}`; its name uses the same validation as the input declaration.

The input set and kinds cannot change across revisions of an active run. Input values remain immutable across all run generations.

The default active run limit is one. Bare `concurrent-runs` removes the limit. `concurrent-runs max=4` sets a positive limit.

When active revisions declare different limits, Fractal uses the strictest limit. A lower limit does not cancel existing runs.

An exact idempotent retry returns its existing run before the capacity check. A direct start error lists the active run subjects.

`report-to`, `report-stalls`, `stalled-after` and `report-completed` are optional and opt the mission's runs into [run reports](#run-reports).

`system` is an optional bare node. It marks Fractal's own plumbing or a standing observer, which clients fold away until a person asks. Mission rows carry it as `system`. Missions under `mission/__st3/` are always system. For revisions published before the flag existed, a `ci` path segment still counts.

`revisions="human-only"` is optional and inherited by child steps. `revision-reviewer` requires that protection.

The reviewer defaults to the mission run requester. `revision-cutover` is `restart-active` by default or `when-idle` when declared. The value in the current generation controls how its successor starts; a candidate cannot select its own cutover.

`authority` is optional and belongs on a top-level mission only. It says what the mission's runs
may do as the actor `mission-run/RUN` when a program step acts as the run
([program engine §3](program-engine.md#3-declaration-and-authority)): one `VERB "PATTERN"` rule per
line, in the shape of an agent's `*-authority` blocks. `publish`, `start`, `revise` and `cancel` take
a mission ID without `mission/`; `write` takes a subject, or a registered family alone, before
`/*`. A pattern is exact or ends in `/*`, which covers everything under it. Parsing refuses an empty
block, a repeated block or rule, an unknown verb, any other `*`, and the block in a nested or loop
mission. Rules are stored in canonical order, so reordering them is not a revision; any other change
is. A mission without the block grants its runs nothing.

Each claim written as `mission-run/RUN`, and each document a run binds, is decided at write
admission; a run's message send stays on the graph append so the decision applies to it. The run
holds the `authority` of its current generation's revision, intersected with its starter's: the
actor of its `mission-run.created`, which is its requester, or `mission-run/PARENT` for a child a
program starts (whose own effective authority is intersected in turn). A person, agent or daemon
starter contributes everything free mode gives it, and the rules that restrict it decide each of
the run's writes as well. The claim names the grant it needs: `mission.published` on `mission/ID`
needs `publish ID`; a run's creation and a generation without a predecessor need `start ID`; a
generation with a predecessor needs `revise ID`, as does everything a revision writes on the runs
it changes, each on that run's mission; any other claim needs `write SUBJECT`. A run always
journals `program.step` on its own step runs. `cancel` is reserved and grants nothing yet: setting
another run's outcome, which is how a run is cancelled, takes a person or agent actor. A write
outside the effective authority is refused with `run-authority-denied`, or, when the daemon's
`[programs] authority` is `audit`, recorded as `rule.audited` on `rule/run-authority` and let
through (`enforce` by default).

A request whose caller's ancestry carries a live run credential
(`ST_RUN_CREDENTIAL`, one per program attempt) is bound to `mission-run/RUN`: like a bound agent, it
may not call internal routes, send a person header or name another `actor` or `requester`, and its
writes are attributed to the run. The credential binds only while its attempt is the step run's
current, live attempt; one that no longer binds leaves the caller unverifiable, and an
environment that carries both a credential and `ST_AGENT` binds neither. A bound run writes no
seat's `doc/agents/…` document. The CLI defaults its actor to `mission-run/$ST_MISSION_RUN` when the
credential is present; the daemon accepts that actor from the trusted Unix client only when the
request's credential binds the same run. An older member would quarantine a
revision that declares it (it hashes the mission without the field), so publication holds such a
revision until every member advertises `mission_authority=1` on its `daemon.started`
(`mission-authority-unavailable`, also an `apply --dry-run` blocker), as for `capacity`
([seat lanes](seat-lanes.md)).

A mission can contain direct declarations. Direct agents in the mission can revise the complete mission.

A mission can contain zero steps. Missions default to `completion { when "all-steps-exhausted" }`,
so a zero-step mission completes immediately.

`timeout` is optional for an ordinary mission and counts run time from admission. A direct
run is admitted at creation. A run started with `after` retains its timeout budget while it
waits, with no armed deadline; completing its synthetic `after-run` step admits it and arms
the full budget from that completion. The timeout covers the complete run. Retries and
revisions cannot extend or reset an armed deadline.

The daemon arms an exact wake for the nearest deadline. It does not depend on a client process
or periodic polling. At expiry, Fractal terminates descendant runs, skips remaining declarative
normal and final work, and enters non-terminal `cleanup-failed`. A live program's Effect root
is interrupted first: `ensuring`, `acquireRelease` and `onInterrupt` finalizers retain the same
attempt authority and may journal `Fractal.step` / `Fractal.command` work. The program's
`finalizerGrace` is pinned in its revision (`finalizer-grace` in KDL); omission uses 30 seconds,
and publication refuses nonpositive durations or values above 15 minutes with
`invalid-finalizer-grace`. Only after finalizers complete or exhaust that grace does cleanup end
the attempt and remove run-owned runtime state; the timeout remains the failure reason,
including for evals. The reserved `$finalizers` journal result records `completed`, `timed-out`,
`failed`, `interrupted-by-restart`, or `worker-failed`; incomplete finalization raises operator attention.
A worker lost during finalization is not replayed (see [program-engine.md](program-engine.md)
and [#7079](https://github.com/compoundingtech/fractal/issues/7079)).

Every eval entry mission needs a timeout of 20 minutes or less. The store enforces this rule for both the eval API and a directly published eval-mode mission run.

`completion` accepts one shortcut or one dependency block. The two forms cannot appear together.

`when "all-steps-exhausted"` selects all normal steps without listing them. Failed retryable work is not exhausted.

The dependency form uses the same explicit dependency language as a step. It can select a smaller completion frontier.

A completion dependency cannot reference a final step.

Omitting `completion` means `all-steps-exhausted`. Long-lived harness availability is modeled by a
top-level agent seat, not by omission on a mission.

A mission that should no longer start leaves every list when it is retired:

```sh
fractal missions retire mission/MISSION_ID --as person/operator
```

Retirement publishes the current definition again with `state="retired"`, naming who retired it.
The mission leaves `fractal missions ls`, `fractal missions tree` and every client, and cannot start. Its
revisions and runs stay in its history (`fractal missions ls --all`, `fractal missions show`).
In free mode, a person or agent acting as itself can retire it once no run of it is
active. Publishing a ready revision brings it back.

## Run ownership and concurrency

A mission run owns the execution state declared inside that run. A top-level `agent` is instead a
first-class durable seat with no mission owner. Seats can receive messages and claim work from many
finite missions over their lifetime. A person's standalone shell is a top-level PTY named
`pty/person/NAME/UUID`, with no mission owner and no agent harness. Free-mode local agents
can likewise create a plain shell at `pty/agent/PATH/UUID`. Only its exact creator may publish its
`intent.desired` claims, including a stop; local admission and replication enforce this.
Top-level schedules are also valid authored declarations: `fractal apply schedules.kdl` previews
and publishes them without creating a mission run. Each schedule names the mission it will
request at its declared times. Other top-level execution members still require a mission run.

[`fractal schedules ls`](schedules-list.md) lists locally replicated declarations with recorded owners,
nominal next declared ticks and explicit per-row knowledge age/unheard-host coverage. It does not
contact the hosts or inspect occurrence history.

The origin of the `mission-run.created` claim advances the mission run. It also materializes the run declarations.

A replica stores the run and its steps. It can accept eligible work claims, but it does not evaluate the run.

This rule prevents two nodes from creating different local runtimes for one replicated run. An explicit member `host` can place work elsewhere.

An authored runtime ID is local to the run. Fractal expands it to these subjects:

- `agent/RUN/LOCAL_ID`;
- `exec/RUN/LOCAL_ID`;
- `pty/RUN/LOCAL_ID`;
- `observer/RUN/LOCAL_ID`;
- `subscription/RUN/LOCAL_ID`;
- `schedule/RUN/LOCAL_ID`.

Two concurrent runs can use the same local IDs. Two declaration sites in one generation cannot declare the same runtime subject.

Run-owned runtimes remain scoped to the run and stop during terminal cleanup. A root `stop` can stop
an exact top-level agent seat. Named mission-run cancellation remains the way to stop a run and all
of its run-owned state.

The default mission permits one nonterminal run. This default also lets `fractal missions show MISSION` identify the current run.

Bare `concurrent-runs` permits unlimited nonterminal runs. `concurrent-runs max=N` sets a positive limit.

The capacity check runs after the idempotency check. A child start waits when capacity is full, but a direct start returns `mission-run-capacity`. A waiting `uses-mission` step follows the runs holding that capacity: when a holder ends or releases admission through cancellation, the parent is evaluated reactively and tries to start its child. Each handoff follows the new holder; it does not wait for a periodic full reconciliation pass.

Missions and agents do not support in-place ownership changes. Publish a replacement mission and cancel the old run when ownership must change.

## Step syntax

```kdl
step "STEP_ID" timeout="20m" revisions="human-only" revision-reviewer="person/reviewer" {
  title "A display title"
  goal "One optional goal."
  goal "A second optional goal."
  goal "A third optional goal."
  constraint "A step-specific rule for this work."
  available-to "agent/${ST_MISSION_RUN}/worker-a"
  available-to "agent/${ST_MISSION_RUN}/worker-b"
  fresh-context
  keep-open
  capacity cores=8 memory="16G"   // raises the claiming seat's lane for this step
  document "doc/project/request@SHA256"

  depends-on {
    step "earlier-step" completed
  }

  baseline "NAME" { GRAPH_PREDICATE }
  DESIRED_STATE...
  mission "nested-work" { ... }
  retry { attempts 3; backoff "30s" }
  produces { PRODUCT... }
  produces-mission "generated-mission"
  uses-mission output-of="producer-step"
  after-run "mission-run/RUN_ID"
  program "/abs/bundle.mjs" sha256="HEX" stalled-after="10m"
  gate "NAME" { GATE_BODY }
}
```

`title`, `assigned-to`, `agentless`, `fresh-context`, `keep-open`, `capacity`, `mission`, `retry`, `produces`, `produces-mission`, `uses-mission`, `after-run` and `program` are single fields.

`fresh-context` is a bare node. Before the daemon wakes a seat for that step, it stops the old harness session and starts a new, idle one. The step's work message arrives in the new session. A claim from the old incarnation is refused while the reset is pending. The replacement does not receive the predecessor's session-start handoff, held-work summary or unread-mail summary. Steps without this option keep the current session unless the seat opts in for every step. A retry is a new attempt and receives its own fresh session.

Context retention remains the default: standing workers can intentionally carry knowledge between ordinary steps. A fresh harness session alone does **not** make a standing worker independent: its identity, mailbox and accessible documents are unchanged. For an independent agent turn, declare a separate run-owned agent with a subject such as `agent/${ST_MISSION_RUN}/worker`, select that exact subject, and set `fresh-context` on the step. Do not reuse the author seat or explicitly select an existing native session in the agent's launch settings. The run-owned identity has its own mailbox and handoff namespace; the fresh reset prevents native conversation continuation and automatic predecessor handoff injection.

```kdl
mission "independent-turn" state="ready" {
  goal "Produce an independent result from the supplied inputs."
  agent "agent/${ST_MISSION_RUN}/worker" {
    workspace "${ST_WORKSPACE}"
    harness "omp" {}
    one-shot
  }
  step "work" {
    assigned-to "agent/${ST_MISSION_RUN}/worker"
    fresh-context
    goal "Use the declared inputs, not another agent's conversation."
  }
}
```

`one-shot` retires the agent when its process exits; it is not a context-isolation policy by itself. Each child run created by a program worker turn gets the same run-owned identity and fresh-context behavior when its worker mission declares this pattern. This isolates automatic conversation/mailbox inheritance, not workspace files, shared documents, or messages deliberately addressed to the new agent.

`keep-open` is a bare node. It marks a step that only holds its run open while the mission's observers watch, such as an intake or a retirement step: the step is not work. A mission whose only running steps are agentless keep-open steps reads as watching. Mission rows carry it on each step as `keep_open`. For revisions published before the flag existed, steps named `keep-watch`, `retire`, `steward-intake`, `standing`, `keep-open` or `*-retirement` still count.

A retry repeats one failed step attempt. It handles a bounded transient failure.

`available-to`, `goal`, `constraint`, `document`, `depends-on`, `baseline`, and `gate` can repeat. A step accepts at most three goals.

`timeout` is an execution budget for one step attempt. It advances only while a worker holds a live claim in `claimed` or `working`; dependency waits, assignment waits, blocked gates, ready time, verification, and time after lease expiry do not consume it. Release and reclaim resume the same attempt's accumulated budget, while retry starts a new attempt with a fresh budget. Work projections expose the active interval start, accumulated execution milliseconds, and configured timeout so an operator can explain an expiry after restart or replication. A step cannot use a deadline gate because its timeout is its worker-execution budget.

Waiting is not execution. A worker that holds a step while it waits for something outside the seat, such as a host build slot or GitHub's merge queue, declares it with `fractal work wait STEP --as AGENT --for 2h --reason "build slot"`. The wait is a `work.progress` claim with `clock: "paused"` and a `wait_until_unix_ms` deadline: it closes the running interval, and the attempt's execution clock stays stopped through the lease renewals and progress records that follow. `fractal work resume STEP` (a `work.progress` claim with `clock: "running"`) opens a new interval. A wait nobody resumes ends at its deadline, and the clock then runs again, so a seat that stopped answering cannot hide a hung step. Waits draw on one budget of 12 hours per step attempt, counted as time actually spent waiting: a wait that is resumed early gives back what it did not use, a wait that runs to its deadline spends its full length, and declaring again during a wait spends the time so far. A declaration larger than what is left is refused with `wait-budget-exhausted` and says how much remains, so a live seat that never finishes cannot chain waits past the execution timeout. A new claim in the same attempt keeps the spent budget; a retry is a new attempt with a fresh one. The lease still needs its renewals: a lapsed lease ends the interval as it always did, and a new claim ends any earlier holder's wait. `work show` prints the stopped clock with the time its wait ends and the wait budget used and left, and the wait's reason is the step's blocked reason until it resumes. A wait adds no time to the budget, so a step that waits two hours and then reviews for ten minutes has used ten minutes; `work extend` remains the way to give a step more work time.

An agentless step has no worker and no lease, so the exec it declares waits for itself. Inside that exec, `fractal work wait "$ST_STEP_RUN" --for 2h --reason "build slot"` and `fractal work resume "$ST_STEP_RUN"` need no `--as`: the command acts as the exec (`ST3_SUBJECT`) under the launch its runtime gave it (`ST3_START_OPERATION`). The daemon accepts it only while that launch is the exec's live generation on the daemon's host, the exec was declared by that step for its current attempt, and the step is working. The launch is a fence against stale callers, as a seat's incarnation is, not a secret: a request under an earlier launch or attempt, or for a step with a worker, is refused, and an exec can do nothing else with the step. The record is the same `work.progress` claim with the exec as its actor and no claimant or lease, under the same deadline and 12-hour budget, so a hung exec that never resumes still runs into its timeout.

A step with a worker does not fail when its budget runs out. Fractal raises one fault for the step, which arrives as a message to the agent assigned to it, and the step and its mission go on. The owner answers with `fractal work extend STEP --as AGENT --by 2h --reason TEXT`, which adds up to seven days to this attempt's budget and renews the lease, with `work complete` when the goals are met, or with `work fail`. An extension is a `work.extended` claim. The fault ends when the owner extends, completes, fails or releases the step. A step that runs out of the extended budget raises a new fault. Only a step with no worker, such as an agentless step, fails when its budget runs out, because nobody holds it to answer. A step submitted for verification has already used its time and is never timed out.

If a step produces a native harness driver, the step waits for a ready, working, or idle harness observation from the current runtime incarnation. An observation with another incarnation cannot satisfy the step. An old observation without an incarnation applies only when it was recorded after the current runtime epoch began.

A driver declared with `restart "never"` that exits, vanishes, or fails to start before readiness fails the step immediately. A restartable driver remains pending while its restart policy can still recover it. It fails when that policy raises an unrecoverable decision. Driver readiness is lifecycle state and does not consume the step's claimed-execution budget.

Terminal ownership is recursive. When a root mission run becomes completed, failed, or cancelled, every nested run is terminalized and every nonterminal descendant step is cancelled. Repeating the terminal transition repairs any orphaned descendant left by an interrupted older daemon; once the tree is clean, the same operation is an explicit no-op. Current work queries and work actions also fence on the root owner, so stale readiness or replicated work claims cannot reopen a terminal tree. Only an explicit step retry or run revision reopens a failed run, and it does so in a new generation. `work ls --all` retains the history with the exact owner run and non-actionable reason.

The daemon gives a running native harness 60 seconds to become ready. At the deadline, the daemon preserves the PTY and records `runtime.readiness-deadline-reached`. It requests attention from `person/operator` once. It does not restart the runtime or send input. A later ready observation from the same incarnation resolves that attention item as `daemon/runtime`.

`finally {}` contains final-phase steps. Final steps run after normal success, failure, or cancellation.

A mission can have one `finally` block. Final steps can depend on other final steps.

A run's outcome follows its normal work. A final step that fails after that work completed does not fail the run: the run completes, the failed step stays on it with its reason, and Fractal raises one fault for the run to `person/operator` that names each failed step and shows for a day after the run ends. A run whose normal work failed is failed, and a cancelled run is cancelled, with the final failure in its reason.

Dependencies cannot cross the normal and final phases. A final step does not make normal work optional.

Step revision protection adds to inherited mission protection. Direct agents in the step can revise that step subtree.

## Ordered queues

A queue is concise syntax for a strict sequence of ordinary steps.

```kdl
queue "investigations" {
  assigned-to "agent/${ST_MISSION_RUN}/steward"
  step "measure" { goal "Measure the current behavior." }
  step "improve" { goal "Implement and verify one improvement." }
  step "ship" { goal "Ship the verified improvement." }
}
```

The queue needs one or more steps. Queue steps keep flat mission step paths.

Each item after the first depends on its immediate predecessor being `completed`. Explicit additional dependencies remain valid.

A queue can set exactly one selector family. A step selector overrides the queue selector, and a queue selector overrides the mission selector.

The parsed mission and runtime views retain the queue ID and one-based position. Text and JSON views expose both values.

An ordinary mission body can contain multiple queues and ordinary steps. A nested mission can also contain a queue.

A queue cannot contain another queue or a `finally` block in this version. A `finally` block cannot contain a queue.

Queue order is definition state. Reordering items changes moved step hashes and uses the ordinary successor-generation compatibility rules.

## Bounded loops

A loop is a mission graph node. It is not a step property.

```kdl
loop "improve" timeout="2h" {
  max-rounds 6

  metric "quality" direction="higher" min-improvement=0.01 {
    field "score" "resource/result"
  }

  stop {
    plateau metric="quality" rounds=2
    repeated-failure 2
    no-progress 3
    token-budget 50000
  }

  until {
    gate "the result is ready" {
      field "state" "resource/result" "is" "ready"
    }
  }

  round {
    completion { when "all-steps-exhausted" }
    step "work" {
      assigned-to "agent/${ST_ROOT_MISSION_RUN_ID}/worker"
      goal "Improve the result for round ${loop.round}."
    }
  }

  keep-if metric="quality"
  on-keep {
    completion { when "all-steps-exhausted" }
    step "keep" {
      agentless
      exec "keep-result" {
        host "local"
        workspace "${ST_WORKSPACE}"
        command "./keep.sh"
        restart "never"
      }
      gate "the keep action passes" {
        field "exit_code" "exec/${ST_MISSION_RUN}/keep-result" "is" 0
      }
    }
  }
  on-discard {
    completion { when "all-steps-exhausted" }
    step "discard" {
      agentless
      exec "discard-result" {
        host "local"
        workspace "${ST_WORKSPACE}"
        command "./discard.sh"
        restart "never"
      }
      gate "the discard action passes" {
        field "exit_code" "exec/${ST_MISSION_RUN}/discard-result" "is" 0
      }
    }
  }

  on-exhausted { fail }
}
```

`max-rounds` is required. Its value is between 1 and 100.

The optional loop `timeout` covers all rounds, metrics, gates, and branch work. A loop uses the first bound that it reaches.

The `round` block is one embedded mission. It needs an explicit `completion` block.

Generated round and branch missions inherit the smaller loop or parent mission timeout.

The embedded mission revision is immutable. A client cannot start it directly. The parent loop starts each exact child run.

An agent declared inside `round` belongs to that child run. Fractal removes it when the child run ends.

Refine rounds conventionally name their review step `gate`. When that step has one
assigned agent declared directly inside `round`, and no other step assigns or offers
work to that agent, Fractal makes the agent desired only after the step's dependencies and
baseline predicates pass. The seat remains available through claims, releases and retries,
and ordinary child-run cleanup removes it. A daemon restart or compatible revision
derives admission from persisted step state and the current owned declaration. An
already admitted seat is re-owned even during a pending retry, before a revision
retires its predecessor generation. A round ending before admission creates
neither a gate seat nor a stop declaration for it.

This is a rule for the literal step name `gate`, not a DSL marker or an `until` exit
gate. Other round agents, agents shared across steps, and `available-to` pools start
with the round. Messages sent through conversations to a deferred agent wait in its
mailbox until it starts; they do not make its work ready.

KDL messages can also address that declared agent before admission. A step's message
to its deferred gate satisfies the declaration once it is durably queued, so the
builder can finish and make the gate ready. Messages to other agents retain their
usual delivery requirement.

An agent declared outside the loop belongs to the root run. A round can address it with `ST_ROOT_MISSION_RUN_ID`.

`until` contains repeated gates. All exit gates must pass.

Each round writes one `loop.round-result` claim. The result records the child run, metrics, token use, status, and feedback document.

The feedback document is immutable. The next round receives its exact reference through `${loop.feedback}`.

After the exit gates answer, the round writes a second feedback document, `doc/loop-feedback/<loop>/<round>/outcome`, and the next round receives that one. It records the round's keep or discard decision, its metrics, and what each `until` gate answered (`passed`, `failed` with its reason, `not-yet`, or `pending`), plus the names of the gates that did not pass. A round whose exit gates are still running keeps the first document until they answer. The outcome document holds neither the round number nor the child run, so two rounds that end the same way store identical content.

Publishing an inline nested loop rejects owning paths that cannot form legacy feedback document names (including `@` or `..`) or whose longest round document reference (`name@` plus its SHA-256 hex digest) exceeds the 512-byte claim-subject limit; no name is truncated.

A metric has `direction="higher"` or `direction="lower"`. Its value must be a finite number.

A metric can read a numeric resource field, run an exec command, or normalize one exit gate to zero or one.

An exec metric must print one finite number. Its `time-limit` defaults to two minutes.

`keep-if` compares one metric with the best kept result. Its `min-improvement` value defines a meaningful improvement.

`on-keep` and `on-discard` are ordinary embedded missions. They make file, Git, or other projection behavior explicit.

The loop has no built-in Git behavior. A failed keep or discard mission stops the loop immediately.

`stop` can limit a plateau, repeated round failures, no progress, and total structured token use. A reached stop rule exhausts the loop.

`no-progress N` (2 to 100) stops the loop when the last N rounds' outcome documents are identical: the same metrics and the same exit gate answers, so nothing a round did changed what the loop can see. The loop ends with a verdict that says so and names the failing exit gates and their reasons, rather than running on to `max-rounds`. A gate whose reason changes from round to round, such as one that prints a timestamp, counts as progress. The rule applies to plain round loops; it is off unless declared. When a loop ends at `max-rounds` or by any other stop rule, the verdict also names the exit gates that were failing.

`on-exhausted` defaults to `fail`. It can contain `succeed` or one human gate instead.

Cancelling a loop before its first round starts, including a run still waiting on `after`,
does not raise a stopped-loop item. Failures still raise an item even before the first round.
Every loop that starts and stops short raises one attention item: a loop that fails at exhaustion or in its
human review, and a loop that a cancelled round or a failed keep or discard branch stops. The item
targets the loop and its run. It names the cause and the command that continues or ends the loop:
`fractal work retry STEP` for a failed step, which runs the next round, or `fractal missions cancel RUN` and
`fractal missions start MISSION` for a cancelled one. It asks the person who requested the run, or
`person/operator` when an agent requested it. Each stop raises its own item, and an item closes
when the loop runs again, a revision replaces its generation, or its run is cancelled.

A failed loop can name the item's title, reviewer, and severity:

```kdl
on-exhausted {
  fail
  attention "Automatic review failed" {
    reviewer "person/alex"
    severity "error"
  }
}
```

The severity can be `warning` or `error`. An attention block is not valid after `succeed` or a human gate.

A human exhaustion approval accepts the current best result. More rounds require a published mission revision.

A cancelled round or a structural child failure stops immediately. An ordinary failed round can start the next round.

### Collection and candidate composition

Loops are deliberately sequential: one bounded `round` mission runs at a time until `until`
passes or `max-rounds` is exhausted. The former `for-each`, `max-parallel`, and `candidates`
loop forms are not part of the grammar.

Model a known collection as explicit mission steps or a queue. Model best-of-N work as explicit
candidate steps followed by a gated selection step. This keeps concurrency, ownership, retry, and
review visible in the ordinary mission graph instead of hiding a second scheduler inside `loop`.

## Goals

A goal is a concise, falsifiable statement about the result.

Use one `goal` node for one statement. Use up to three nodes when the mission or step has separate required outcomes.

Do not use source order or bullet syntax inside one string to create hidden execution structure. Steps and `depends-on` own execution structure.

## Mission constraints

A constraint states a rule that is specific to one mission, step, or agent.

A mission, a step, and an agent block inside a mission can repeat `constraint`. An exact duplicate in one block is an error.

A mission or step constraint binds every step inside it, whichever agent does the work. Write a rule for one agent in that agent's block:

```kdl
agent "builder" {
  workspace "${ST_WORKSPACE}/build"
  harness "claude" { model "claude-sonnet-5" }
  constraint "Do not push the release branch."
}

step "build" {
  assigned-to "agent/${ST_MISSION_RUN}/builder"
}

step "merge" {
  assigned-to "agent/${ST_MISSION_RUN}/merger"
  depends-on { step "build" completed }
}
```

The builder's constraint binds `build` and not `merge`.

An agent constraint applies to every step in the run whose selector names that agent: `assigned-to` the agent, or an `available-to` pool that includes it, because any agent in the pool can claim the step. It never applies to an agentless step.

Name the agent by the subject its block declares, `agent/${ST_MISSION_RUN}/NAME`. Preview warns when no step selects an agent that has constraints.

The effective order is each outer mission, its parent step, each nested mission, the leaf step, and then each selected agent. An agent constraint that repeats an earlier entry appears once.

An agent constraint is a work rule, not runtime configuration. It is not part of the agent's runtime declaration. Changing it revises the steps that select the agent, as a step constraint does.

A top-level agent seat has no mission steps, so it cannot declare a constraint. Publication fails with `agent-constraint-outside-mission`.

Fractal shows the effective list when an agent shows or claims work.

Do not repeat universal Fractal behavior as a mission constraint. The skill that `fractal skill` prints describes how an agent uses Fractal.

Do not disable harness features to make an eval pass. A mission constraint must describe a real mission requirement.

## Mission inputs

A ready top-level mission can declare text and resource inputs.

```kdl
input "message" kind="text"
input "source" kind="resource"
```

A start request must provide exactly the declared names. Missing and extra names are errors.

Use `${input.message}` and `${input.source}` in execution content. Fractal preserves quoted and multiline text when it writes interpolated KDL.

A resource input accepts `resource/NAME` or `resource/NAME@CLAIM_ID`.
Fractal resolves a bare subject to its latest `resource.observed` claim atomically.

The run stores the exact resource subject and claim ID. Later claims do not change gates, inspection, or execution for that input.

Inputs do not support defaults, lists, secrets, schemas, or automatic environment export. Put an input in `env` when a process needs it.

Nested child missions cannot declare inputs in this version.

```sh
# After the mission has been approved through fractal launch:
fractal missions start MISSION_ID \
  --input message="Review this release." \
  --input source=resource/release-source \
  --as person/operator

fractal claim resource/mission-inputs/source resource.observed \
  --field kind=custom.st3.document-source \
  --field state=ready
```

## Baselines

A baseline records state that must be true before new work starts.

```kdl
baseline "the incident is still open" {
  field "status" "resource/incident" "is" "open"
  lacks "doc/incident/decision@SHA256" "closed"
}
```

A baseline contains one or more graph predicates. Its predicates form an AND relation.

Baselines accept `exists`, `empty`, `field`, `has`, and `lacks`. They do not execute shell, LLM, human, or deadline work.

Mission baselines run before root work admission. Fractal does not materialize a mission runtime before these baselines pass.

A false mission baseline puts the mission run in blocked state. Fractal rechecks it after relevant graph changes while admission remains blocked.

Once normal work is admitted, the mission baseline is latched. Fractal does not re-evaluate it as a continuous gate.

Step baselines run after dependencies hold and before each attempt becomes ready. A false step baseline blocks the step. It does not consume an attempt. A retry checks the baseline again.

A baseline is not historical storage by itself. The mission request or a prior claim must publish the measured state that the predicate names.

## Products

`produces` declares graph state that the work promises to create.

```kdl
produces {
  resource "mission-run/${ST_MISSION_RUN}/artifact" {
    kind "custom.st3.build-artifact"
    state "published"
  }
  message "mission-run/${ST_MISSION_RUN}/handoff" {
    status "read"
  }
}
```

Products can match `resource`, `message`, `agent`, `exec`, or `pty` subjects. Each product can require scalar fields.

All products in one block must hold.

A step product is intermediate output for that step. A mission product is a final contract for the complete normal phase.

The worker creates or observes products. Fractal verifies them. The `produces` keyword does not perform the action.

A worker-submitted step stays `verifying` until its products hold. Once the submitting worker's
turn has ended, Fractal sends that worker one message per step attempt. The message names the exact
product subject and fields the step waits for, so a worker that recorded the wrong subject can
correct it.

A mission product can refer to output created during any step. Do not duplicate a step product at mission level unless the same graph subject is intentionally both an intermediate and final contract.

## Gates

A gate decides whether a completed work boundary can pass.

Missions and steps use repeated flat nodes:

```kdl
gate "the artifact exists" { exists "resource/build-artifact" }
gate "the report is green" { field "status" "resource/report" "is" "green" }
```

Sibling gates form an AND relation. There is no `gates` wrapper.

Step gates run after direct declarations, worker report, nested work, used mission, and products hold. Mission gates run after every normal step and all mission products hold.

Each running gate records `gate.requested` and `gate.result`. The result cites operation evidence. A pass releases the boundary. A failure fails the step or mission. A pending graph or human gate keeps the boundary pending. An exec gate never fails its boundary: it passes, says not yet, or is broken (see [Mechanical gates](#mechanical-gates)).

### Predicate gates

```kdl
gate "subject exists" { exists "resource/result" }
gate "run has no live runtime" { empty "mission-run/${ST_MISSION_RUN}" }
gate "field matches" { field "status" "resource/result" "is" "green" }
gate "prefix matches" { field "revision" "resource/result" "starts-with" "git:" }
gate "text contains value" { has "doc/report@SHA256" "GREEN" }
gate "text omits value" { lacks "message/report" "UNVERIFIED" }
```

`field` uses this argument order: path, full subject, operator, value. Operators are `is`, `starts-with`, and `contains`.

On a `resource/...` subject, pinned to a claim (`resource/NAME@CLAIM`, as a resource input is) or not, the path reads the resource's facts first, then its whole observation. So `state` and `facts.state` both read a GitHub item's state.

An `exit_code` field gate on an `exec/...` subject fails when the exec has ended and
its selected launch cannot restart, including a missing exit code after the process was killed.
The failure names the exec and its exit code. A running exec or an exec that can restart keeps
an unsatisfied gate pending. `restart "never"` cannot restart; `restart "on-failure"` cannot
restart after exit 0. An observation from an older launch does not fail a new declaration's gate.
Other subjects and fields retain their pending behavior. This predicate rule is separate from
the exec gate contract below.

`fractal missions show RUN` lists unresolved predicates of this kind under `STUCK GATES` (and
`stuck_gates` in JSON), even when an earlier gate still waits. `fractal doctor` reports them in
the `terminal-exec-gates` check. These diagnostics only inspect active runs and never decide a
gate or change a step's state.

Use `every` to apply one or more field predicates to every item in an observed list:

```kdl
gate "every check passed" {
  every "checks" "resource/github/acme/app/pull/42" {
    field "status" "is" "completed"
    field "conclusion" "is" "success"
  }
}
```

The outer arguments are the list path and full subject. Each nested `field` path is relative to one
list item and uses path, operator, value. All nested fields must match every item. `not-every` has the
same shape and passes when at least one item does not match.

A missing subject, missing path, or non-list value keeps both predicates pending. `every` follows
universal quantification and therefore passes for an empty list; `not-every` remains pending for an
empty list. Use these quantified predicates anywhere deterministic graph predicates are accepted,
including baselines, dependencies, loop exit gates, and ordinary gates.

`has` and `lacks` accept file, document, or message subjects.

A mission gate can also use `deadline "10m"`. A step uses its `timeout` property instead.

### Built-in gates

Fractal answers what gates shelled out for most. Prefer one of these to an `exec` gate that does the
same thing:

```kdl
gate "the handoff is published" { document "doc/acme/release/handoff" }
gate "the fix merged" { merged "acme/app#42" }
gate "linux-gate passed on main" { ci-passed "linux-gate" repo="acme/app" branch="main" }
gate "CI passed on the release commit" { ci-passed "st/ci" repo="acme/app" commit="${input.commit}" }
gate "the parser suite passes on main" { cargo-test "parser" package="app" }
```

- `document "doc/NAME"` passes once any version of the document is stored, and
  `document "doc/NAME@SHA256"` once that exact version is. It is a graph predicate: it waits
  without running anything and passes as soon as the document arrives. Publication neither
  requires the document nor pins its version. Use it instead of grepping `fractal documents ls`, which
  lists 100 documents by default.
- `merged "OWNER/REPO#NUMBER"` passes once the pull request merged. A pull request that closed
  without merging breaks the gate.
- `ci-passed "CHECK" repo="OWNER/REPO"` with `commit="SHA"` or `branch="NAME"` passes once the
  check run or commit status named CHECK succeeded on that commit, or on the branch's head. A
  pending, failed or missing check is not yet: a rerun or a new commit can still pass.
- `cargo-test "TARGET" package="PACKAGE"` fetches `ref` (`origin/main` by default), checks it out in
  a worktree Fractal keeps for the repository beneath its state directory (or at `worktree="DIR"`), builds
  the test target, and runs it. A ref without that target or package, a failed fetch, and failing
  tests are not yet. A target that does not build breaks the gate: a ref that passed its own CI
  almost always fails to build only on a host that lacks something, such as a linker. The worktree
  keeps its `target` directory between checks, so later checks build incrementally.

`merged`, `ci-passed`, and `cargo-test` run as exec gates whose command is
`"$ST3_BIN" gate KIND ...`. They take the exec gate's `host` (`local` by default), `workspace`
(`${ST_WORKSPACE}` by default; for `cargo-test`, the repository), and `time-limit` (two minutes,
or an hour for `cargo-test`). They check again when not yet, break the same way, and
`fractal missions check` runs them. `merged` and `ci-passed` read GitHub with the token Fractal's observers
use (`GH_TOKEN`, `GITHUB_TOKEN`, or `gh auth token`); without one, the gate is broken. Each
`fractal gate KIND` command also runs by hand and prints its answer; `fractal gate --help` lists them.

`fractal gate cargo-test --as agent/example/caller TARGET --package PACKAGE` attributes
the local execution in stderr before running it. The optional actor does not change
the target, ref, worktree, or gate answer; an agent cannot name a peer or person.

A mission stores each of these as the gate it expands to: an `exists` predicate or an exec gate.

### Mechanical gates

```kdl
gate "the release notes name every change" {
  exec "./scripts/check-release-notes.sh"
  host "local"
  workspace "${ST_WORKSPACE}"
  env { RELEASE "1.4.0" }
  time-limit "10m"
}
```

A mechanical gate requires `exec`, `host`, and `workspace`. `env` is optional. `time-limit` defaults to two minutes.

The command runs through the supervised exec runtime. Its result is attempt-bound and durable.

For a mission run, the declared `host` executes the probe even when another member owns the
run. The origin records a durable dispatch request; replication wakes the executor, and its
durable result wakes the origin. Only the origin advances the step. Workspace paths, shell
environment, report files and command output belong to the executor, not the origin. The probe's
time limit begins when the executor admits it. Cancellation or generation retirement prevents
an unstarted probe from launching and stops an already started probe on its executor.
The dispatch request must come from the run's origin. Before admission, the executor reconstructs
the gate from the run's pinned revision and current attempt, including variable expansion, and
requires the command, host, workspace, environment and time limit to match. Dispatch and executor
admission have separate subjects and writers. A step retry retires the previous attempt's queued
and running probes; merely reusing its step subject does not authorize an obsolete dispatch.
Dispatch faults target the owning run but have a separate scope for each gate operation. A
successful sibling gate cannot recover another gate's unresolved fault; retirement closes the
retired request's own dispatch fault.

The command's exit status is its answer:

| Exit | Answer | What Fractal does |
|---|---|---|
| 0 | pass | The boundary passes. |
| 1 | not yet | The boundary waits. The gate checks again five seconds later, then doubles the wait after each further not yet, up to every fifteen minutes. Nothing else wakes an exec gate, so a condition the graph observes (a resource, a claim, an exec's exit) belongs in a `field` or `exists` gate, which a change wakes at once. |
| anything else | broken | The boundary waits for a revision, and the mission's publisher gets one attention item. |

A check is also broken when it cannot start (its workspace is missing, for example), when something
kills it, when it runs past its time limit, or when a `fractal` command inside it was refused or printed
only part of a listing. Fractal runs each check with `ST_GATE_REPORT` naming a file. A `fractal` command
that Fractal turns down (a usage error, a limit Fractal does not allow, or an authorization or validation
refusal) or that lists a page with more items left appends a line to that file, and any line marks
the check broken, whatever its exit status. A pipeline cannot hide it: in
`fractal missions ls --limit 500 | grep -q NAME`, `grep` exits 1, but Fractal refused the limit, so the gate
is broken rather than not yet. A missing subject, an unreachable daemon or a timed-out wait is not a
refusal. A reader that stops early, such as `grep -q` on a match, closes the listing before Fractal
reports it, so a gate that found what it looked for still passes.

A shell exits 127 for a command it cannot find, and `cargo test` exits 101 when it cannot build or a
test fails, so both are broken. Write a check that exits 1 when it should wait; here `git cat-file`
fails until the pushed branch has the file:

```kdl
gate "the pushed branch has release notes" {
  exec "git fetch --quiet origin release-notes 2>/dev/null || exit 1; git cat-file -e FETCH_HEAD:RELEASE-NOTES.md 2>/dev/null || exit 1"
  host "local"
  workspace "${ST_WORKSPACE}"
}
```

For a cargo test target, use the built-in `cargo-test` gate, which tells failing tests (not yet)
from a build this host cannot make (broken). To wait on another test suite rather than break on it,
end its command with `|| exit 1`. A build that cannot start then waits too, so do that only for a
check already known to run.

Filter or name what a check looks for. `fractal documents ls` lists 100 documents by default, so a check
that greps the whole listing breaks once more exist; the built-in `document` gate names the one
document it needs.

A broken gate does not fail its step. The step keeps waiting, and Fractal raises one attention item for
the actor that published the run's mission revision. It names the gate, the step, the host, why the
gate is broken, and the end of the check's output. A person who published the mission sees it in
`fractal alerts ls`; an agent receives it as a fault message. When Fractal did not record the revision's
publisher, the run's requester receives it. Correct the gate and revise the run with
`fractal work revise RUN FILE`. A revision that changes only a step's gates keeps the work its worker
already submitted, and the revised gates check that work in the new generation. The item closes
when the revision replaces the generation. A finally step cannot take a revision, so its broken
gate fails that step.

A gate in a loop's `until` answers each round: not yet ends the round without a pass, and a broken
gate holds the loop for a revision.

An eval run keeps the verdicts its judges give. Nobody revises an eval run, so there an exec gate
that says not yet or is broken fails its boundary, and Fractal raises no
attention item.

#### Check a gate before you publish it

`fractal missions check FILE` runs ordinary mission and step exec gates in the file once, now,
on this host, including per-round step scripts, with the
environment and `ST_GATE_REPORT` a run gives it, and prints each answer: pass, not yet, broken, or
unchecked. `--workspace DIR` (the current directory by default) stands for the run's workspace,
`--input NAME=VALUE` gives an input as `missions start` does, and the other run variables name the
check. Gates run one at a time, in the order the file declares them. A gate declared for another
host, whose workspace does not exist yet, or that reads an input the check was not given, is
unchecked; check it where it will run, or with the input. The command exits 1 when a gate is broken. A check runs
each checked command for real, so a gate with side effects has them when it is checked, too.
Loop `until` scripts are listed as "not checked, they run after each round", with that reason
shown. Publication and dry-run checks use the same scope. A running loop still evaluates its
`until` scripts at every round boundary, when round outputs exist.

Use `fractal missions check --as agent/example/caller FILE` to carry execution attribution
on the trusted local Unix daemon request. The actor does not select a mission or
change the workspace, inputs, or gate environment. An explicit actor must match
an agent caller's own identity. Omitting it preserves the existing check behavior.

```sh
fractal missions check release.kdl --workspace ~/src/app --input commit=4f2a9c1
```

`fractal apply` runs the same check first and refuses a mission with a broken gate, printing
each gate's answer and the end of a broken check's output. Not yet does not stop a publication:
before the work exists, most gates should say not yet. `--workspace` names the workspace for the
check. `--no-gate-check` publishes without it, for a gate whose check cannot run before its run,
such as one that waits on a lock the run takes.

`--dry-run` (alias `--preview`) prints the publication preview without applying it.
Add `--check` to execute gates during that preview, using `--workspace` and `--input`
for their environment. `missions check` also runs gate commands separately.

Each check records its result on the gate's `gate.result` subject. The result's `verdict` is
`pass`, `fail` for not yet, or `error` for broken, so every fleet build can read it; its
`value.answer` is `pass`, `not-yet`, or `broken`, with `check`, `exit_code`, `host`, `output`, and
any reported `calls`. A later check runs as its own operation, `GATE/check/N`.

### LLM gates

```kdl
gate "the migration preserves the public contract" type="llm" {
  model "gpt-5.6-sol"
  host "local"
  workspace "${ST_WORKSPACE}"
  tools "shell" "git"
  token-budget 12000
  time-limit "10m"
  prompt "Inspect the diff and evidence. Return PASS or FAIL with a reason."
}
```

An LLM gate requires an explicit model, host, workspace, tool list, positive token budget, time limit, and prompt.

Registered tools are `shell`, `git`, `gh`, and `network`.

The gate fails if its structured usage exceeds the declared token budget.

The gate also fails if it outlasts its time limit. This holds even after the runner has posted a
verdict: a runner that never exits is stopped at the limit.

### Human gates

```kdl
gate "the release is approved" type="human" {
  reviewer "person/alex"
  question "Is the release ready?"
  review "resource/release-candidate"
  review "doc/release/report@SHA256"
}
```

A human gate requires a full `person/...` reviewer. The question and repeated review targets are optional.

A step's first human gate requests review as soon as the step becomes `ready`, including at run
start for first steps. Later human gates open in declaration order after the earlier gates pass,
so two questions for the same reviewer cannot hide one another. No worker claim or completion
report is required: the person can see
the alert and approve while the worker has not claimed the step. Approval does not complete
worker work; the worker must still submit it and the other completion conditions must hold.
Claiming or re-evaluating the same step attempt does not open another request. Cancelling or
superseding the step closes its old review.
For `mode="feedback"` on an unclaimed open-pool step, a request for changes stays bound to
the current request until a worker claims it; then that worker receives the feedback and the
next attempt starts.

Fractal creates one `gate.requested` claim for the exact mission or step revision and attempt. A review decision must match that request.
A newer Fractal build can word the same gate's request differently and ask again for the same attempt.
The reviewer then sees one review: the newest request, which is the one the gate waits on, aged
from the first request, on every node.

Each reconcile pass asks a waiting gate for its owner's current generation, revision, definition
and attempt. A request that went stale, because the step was retried or its definition changed,
is asked again on the next pass, so an open step waiting on a person always has a request the
person can answer. The reviewer's answer is the `gate.result` that the request's reviewer bound
to it. The gate and the review list read answers by that one rule, so a later result from another
actor cannot hide an answer from the gate while the list no longer offers the review.

A loop's human gates (`until`, a person's candidate choice, `on-exhausted`) are asked of its
`loop-run/GENERATION/PATH` subject, and are current while the step running the loop is on the
attempt they were asked for. They are listed, approved and rejected like step gates.

The review list and each reviewer's attention agree: a review is offered exactly while its card
is shown. Both need the gate's run, and every run above it, to be open and on the generation of
the step that started it, each such parent step to be open (a failed one counts as closed until
it is retried), and a subscription or schedule that delivered the run to still run. While that
does not hold, an answer could change nothing, so the review is not listed and an answer is
refused with the reason, such as which parent step failed. It is offered again once that step
is retried.

`fractal alerts ls --as person/NAME` shows the selected person's pending KDL human gates together
with their other current decisions and faults.

The human view shows the mission, owner step, question, review targets, age, and exact decision commands. `--json` returns the same current review records as structured data.

The list excludes resolved requests, old generations, changed definitions, old attempts, terminal owners, and runs whose parent step or delivering subscription has ended. A result from a different actor does not resolve a request.

### Person alerts

`fractal alerts ls --as person/NAME` reads current source state: ready person steps, human
gates, valid launch previews, outstanding proposal reviews, requested person updates,
and failures whose current source needs a person. Priority precedes waiting age. Each card's
identity includes its source, recipient and waiting episode. A cancelled or retired owner,
removed source, replacement generation or changed attempt removes the card before cleanup.
Failed sources can retain their own repair fault. Held subscription requests do not appear.

```sh
fractal alerts ls --as person/operator
fractal work ask --for person/operator --title "Choose a release date" \
  --reason "The release needs a date" --step step-run/release/prepare \
  --as agent/release/operator --idempotency-key release-date
fractal work done step-run/release/ask-ID --as person/operator --summary "Friday"
```

An ask creates a person-assigned runtime step in the live owning generation. Its origin waits in
`waiting-person`, without a lease or time/retry consumption. Only the assigned person can
complete it. The response resumes the same origin attempt with a new readiness epoch, and the
seat's ready-work wake tells the requester. Without `--step`, the ask creates an independent
person-ask run owned by the agent, even while it holds claimed work. `--new-run NAME` optionally
names that run. Independent asks consume no agent capacity, never release unrelated claims,
and send the requester one message from `daemon/runtime` with the answer.
A requester withdraws with `fractal work cancel-ask STEP --as AGENT --summary TEXT`.
For an ask attached to a native Data-DSL step, withdrawal fails the waiting step with
`ask cancelled by ACTOR`; ordinary retry, run failure and `finally` handling apply.
The response projection applies this only to the exact originating attempt still waiting on
that asking episode. A delayed cancellation from another member cannot fail a newer attempt,
replace a later ask, or clear a resumed step's live lease, including during full replay.
Derived origin state claims remain notifications for reactive run invalidation, not a second
authoritative cancellation effect. Upgraded readers also ignore those redundant effects from
older writers; older daemons must be upgraded to gain this consumption fence.
Automatic cancellation when the requester ends follows the same failure path and records the
exact asking episode. Historical automatic cancellations without an explicit episode are
accepted only when the asking claim is a direct causal predecessor; an explicit mismatching
episode is never replaced by that historical form.
It does not resume that step as ready. A program's `Fractal.ask` instead propagates typed
`AskCancelled`, which the program may catch; uncaught, it fails the program step and
uses the same ordinary failure cleanup (see [program engine §6](program-engine.md#6-linked-child-runs-worker-turns-and-asks)).
Repeated keys return the same source.

#### Deadlines

With `[asks] deadlines` on, every ask has a deadline, so no ask holds its asker forever. The
option is off by default: deadlines add fields to the replicated `work.person-asked` and
`work.person-done` claims, which a member on an older build keeps as retryable and does not show
until it upgrades, and an older web client refuses `daemon/runtime` as an answer's respondent, so an
operator turns it on once every member and the web client run a build that reads them.
While it is off, no ask records a deadline, an ask that names `--deadline` or `--default` is
refused with `ask-deadlines-off`, and no ask resolves by itself. `--deadline 4h` (or
`deadline_ms` on the client `work.ask` action) names one between 1m and 30d. Without it the fleet default
applies: 24 hours, or `[asks] default_deadline` in the daemon config, which reloads without a
restart. The ask claim records the absolute `deadline_unix_ms`, so every member shows the same
deadline. `--default ID` (`default_answer`) names the structured request's answer that applies
at the deadline: a decision's accept or decline answer, or a choice's option. A request-changes
answer needs the person's words, so it cannot be a default, and a free-text or feedback ask has
none.

```toml
[asks]
deadlines = true           # off by default; turn on once every member runs this build
default_deadline = "24h"   # 1m to 30d
digest_at = "09:00"        # daily auto-resolution digest, strict local HH:MM
digest_timezone = "UTC"    # fleet fallback IANA timezone, e.g. Europe/Berlin
```

The daily auto-resolution digest uses `digest_at` (default `09:00`) in
`digest_timezone` (default `UTC`). Person declarations and availability records do not
currently store a timezone, and there was no fleet timezone setting; this explicit fleet
fallback supplies it rather than using the daemon host's timezone. Configure the same IANA
zone on fleet members. Both settings reload without a restart; an invalid time or timezone
keeps the previously installed digest policy (an invalid timezone also refuses startup).
Each local date's digest becomes due at its exact local boundary, including across
23-hour and 25-hour DST days. Replicated `covered_through` records the actual prior
boundary; reloading the time or timezone selects only the next boundary, never
reinterprets the already-covered instants. After downtime the owner catches up missed
nonempty dates even before today's wake. Resolution claim identities prevent repeats;
late-replicated, previously unreported resolutions are carried into the next unissued
date rather than lost behind a frozen source. Empty dates write nothing.
A missing local minute advances to the first real minute after it; a repeated minute
uses its first instant. The reconciler arms the next local boundary rather than polling.
Arrival discovery, history indexing and large-day staging use bounded 128-item pages
with immediate work continuations; rebuildable local indexes avoid rescanning lifetime
ask history on empty days. A future digest for one person never blocks another
person's due digest. Historical owner declarations and same-writer supersession fences
preserve eligible prior-owner history; sources awaiting replicated owner dependencies
are retried when those dependencies arrive rather than forgotten.

Digest notices are informational views derived from replicated graph data. Existing
replica envelopes have no cross-writer causal frontier, so they cannot prove whether
a former owner had imported another writer's handover before emitting a source.
Readers therefore show at most one digest per person and date, preferring a source
written by the currently bound owner and then the lowest claim ID. An offline former
owner's late emission may remain hidden history, but cannot create a second visible
notice. No cross-writer causal authority proof is claimed.

At the deadline the member that took the ask writes `work.person-done` as `daemon/runtime` with
`resolved_by: "deadline"`. The ask leaves the person's home and its origin resumes as it would
after an answer; a `--new-run` asker gets a `Timed out:` message. Its `person_answers` entry has
`resolved_by: "deadline"` and respondent `daemon/runtime`. When the ask named a default, its
answer is that default exactly as the person's choice of it would read (its `id`, `label` and
own outcome, such as `decline`); without one there is no answer object. No new outcome is added,
so a client that does not know `resolved_by` still decodes the answer; `work show` prints the
entry as `timed_out`. A retry with the same idempotency key must name the same deadline
(recorded as `deadline_ms` when the asker named one), default and priority, or it is refused
with `idempotency-conflict`. The reconciler arms one wake for the earliest effective deadline among
the asks it resolves, so nothing polls for them.

An ask carries a priority: `critical`, `high`, `normal` or `low` (`work ask --priority`,
`normal` when omitted). The claim records `priority` only when it is not `normal`, so naming
`normal` is the same ask as naming none; an update has no priority, and an unknown one is refused
with `invalid-ask-priority`. The person-step row on the person's home carries it as `priority`.
There is one urgency rule, `fractal_schema::availability::urgent_priority`: an ask is urgent
when its priority is `critical`, whatever its deadline. Each client-v0 attention row says so as
`urgent`; the deadline clock reads the same rule, and clients decide interruptions (`urgent`
admits only urgent rows) and speech from that field alone.

The asked person's deadline clock (`person.deadline-clock-set`) moves deadlines. `hold-all`
holds every ask and `hold-routine` every ask that is not urgent. An ask's effective deadline is
its stored deadline plus the time a hold that
applies to it was in force since it was asked: a hold `until` a time counts until then, and one
the person ends with `run` counts until that claim. While an open hold with no end applies,
the ask has no deadline: nothing resolves it, the reconciler arms no wake for it, and the
person's home shows none. Resuming the clock is a claim that wakes the reconciler, which then
arms the wake for the moved deadline. A browser pairing request always expires on time. Only
the ask's own member resolves it, so an ask taken by a member on a build without the deadline
clock resolves at its stored deadline until that member upgrades.

Only the ask's own member applies the default, but the person may answer on any member. A member
with deadlines on refuses a person's answer stored at or after the ask's effective deadline with
`stale-fence`: the time the answer's claim is written decides, not when it was sent, and the
refusal rolls that write back. A member with deadlines off accepts it, so the refusal holds
everywhere only once deadlines are on on every member; such a late answer is then dropped as below.
An answer made before the deadline can still reach the ask's member after the default was applied
there. Then the person's answer stands and the default does not: every member keeps, of an ask's
responses, a person's answer accepted before the effective deadline (or, for an ask made without one, before
the default was applied) over the default, and drops a person's answer accepted after it. Members
hold the same claims with the same accept times, so they agree. The asking step's `person_answers`
then lists only the person's answer, its constraints say the answer replaces the default, and when
the answer reaches the ask's member, it sends the asker one "Answered before its deadline" message,
because the step may already have resumed on the default. A `--new-run` asker, which hears of
answers by message, then has three: "Timed out" from the ask's member, the person's answer from
the member they answered on, and that notice, which says the answer replaced the default.

After a deadline resolution the asked person can explicitly re-answer with
`fractal work override ASK --as person/operator --answer ID` (and `--text` when the answer requires words), or
`POST /v1/work/override` with the same person-step response fields: `subject`, `actor`,
`episode` (the exact asking claim ID), and required `answer`. Only that ask's person may
override, within seven days of the deadline resolution claim's accepted time. The CLI
recovers the current episode unless `--episode` is supplied. An ordinary late `work done`
still fails its cutoff fence; this is a separate explicit action.

The append-only `work.person-override` claim records `answer`, `summary`, `episode`,
`overrides` (the deadline resolution claim ID), and
`key: person-override:{ask.id}:{answer.id}`. Every member admits a valid override past the
cutoff and shows it instead of the default. Repeating that answer is idempotent; a later
different answer is allowed within the same seven-day window, and the latest override
in canonical claim order stands. Duplicate keys admitted independently on offline members
use their first canonical receipt for both standing answers and retry admission. A retry
must match that receipt's answer and summary; conflicting offline submissions do not
change which payload is accepted. Retrying an earlier answer's key after a later override
succeeds without selecting the earlier answer again, including after the window closes.
Claims with a mismatching episode, deadline link, or person
do not stand. The ask's origin member notifies the asker once per override key, including
overrides submitted on another member and replicated later. Disabling new deadlines does
not stop notifications for already-resolved asks. Once an explicit override stands,
a delayed pre-cutoff person answer does not produce a contradictory replacement notice.

An override does not reopen the origin step or roll back effects already taken on the
default. The asker decides whether and how to compensate those effects. The explicit CLI
and endpoint operation does not require a digest or client revert control, and does not
change the off-by-default deadline setting.

An ask made by a build without deadlines, or while they were off, carries none. Its deadline is
the fleet default counted from the first reconcile pass on this member that saw deadlines on (the
`person_ask_deadlines_since_unix_ms` key in its `meta` table; a pass that sees deadlines off
removes it, so turning them on again counts afresh), or from when it was
asked, whichever is later. Old asks therefore do not all resolve at once when deadlines are
turned on. An update waits for nobody and has no deadline.

The person's home shows each ask's effective deadline and default. The attention row carries
`deadline_at` and, when the ask names one, `default_answer` (`{id, label}`). The web app, the
terminal interface and the phone word it the same way, for example `answer within 3h, or
“Keep it open” applies` or `answer within 2d, or it times out`. The member keeps its
`[asks] default_deadline` in `meta` (`person_ask_default_deadline_ms`), so the home and the
reconciler count an older ask's deadline from the same default.

#### Structured requests

`fractal work ask --request FILE` (or `request` on the client `work.ask` action) adds a typed question
to the ask. A `decision` proposes one action and names exactly one `accept` answer, one
`decline` answer and at most one `request_changes` answer. A `choice` names two to five options;
`custom: true` also accepts the person's own words. `feedback` asks for text. Every request has a
`question` and `why_person`, and may carry a `summary`, up to eight `reasons`, a
`recommendation` naming one of its answers, and `subjects` (pull requests, issues, documents,
missions, runs, steps, agents, hosts, commits or links) whose `revision` pins what was reviewed.
Each named answer has a stable `id`, a `label`, the `consequence` that follows, and optional
`conditions`. Without `--reason`, the person reads the request's question. `fractal work ask --help`
shows a complete example.

```sh
fractal work done step-run/release/ask-ID --as person/operator --answer land
fractal work done step-run/release/ask-ID --as person/operator --answer revise --text "Split the migration"
```

The person answers with a named `--answer ID`, adding `--text` where the answer needs words:
requesting changes, a custom choice, or feedback. A reply in words alone does not answer a
decision or a choice; `answer-required` lists the answer IDs. Feedback also accepts a plain
`--summary`. The `work.person-done` claim records the typed
answer as `{type, outcome, id, label, text}`, where `outcome` is `accept`, `decline`,
`request_changes`, `selected`, `custom`, `feedback` or `dismissed`. `--answer dismiss` (with an optional
`--text` reason) sets any decision or choice aside without answering it: the asker is told the person
dismissed it, and a request that defines its own `dismiss` answer keeps that meaning. The resumed origin step lists it in
`person_answers` with the ask, respondent, time and summary; a person ask's own step does too,
which is where a `--new-run` asker reads it. `fractal work show STEP --json` and the client `work`
resource both carry the field. The summary stays as the `Person response:` constraint for
history. A free-text ask keeps no `request` field and takes no named answer.

Typed answer inputs and stored answers may also carry `option_notes: [{id, text}]` for
named options other than the selected one. Each ID must exist in the request and occur
once, and each note must contain non-blank text of at most 8,000 characters. Invalid
notes are refused, never discarded. The chosen option's note remains `text`.
All option notes survive in `person_answers` and are included in the asker's
`Answered` message and human-readable answer details.
The persisted summary also names every other-option note, including when a caller
supplies an explicit summary, so older readers that ignore the new field still show
the notes. Strict older schema validators may refuse the extended answer rather
than render incomplete data.

The terminal UI requires the `person-answer-option-notes` capability (version 1,
state `granted`) before sending notes on other options. A daemon without that capability
cannot receive that answer: the UI explains the incompatibility and retains the draft.
Answers without other-option notes omit `option_notes` and remain compatible with
older daemons. This prevents an older daemon from ignoring notes while the UI claims
they were sent.

Assistant-scoped answers retain `assistant/chatgpt` as the claim actor and projected
`respondent`; optional `sender_class`, `assistant_grant_id`, `assistant_owner`, and
`assistant_session_actor` expose separate server-owned provenance, not person
authority or an `acted_for` delegation. Human-readable work details display the
respondent and all four provenance fields when present.

#### Updates

An `update` asks nothing: it brings a person information they asked for, such as a report or a
status. Post one with `fractal work update --for PERSON --about REF --title TEXT --body TEXT
--idempotency-key KEY --as AGENT`, or a `{"version": 1, "type": "update", "about": REF}` request
on `work ask` (optional `summary` and `subjects`; no question, answers or recommendation).
`about` is the proof that the person asked: their own mission run or step run (the run, or its
root run, names them as requester), or a message they sent to the posting agent. Anything else
returns `update-not-asked`.

An update may also carry `speech` (`--speech TEXT`): 1 to 300 characters that a client reads
aloud, the same field and limits as a notice's `speech`. An agent sets it only when the person
asked to be told this outcome; an update without it is shown and not spoken. Only an update
carries `speech`, and only an agent posts one with it: the update the daemon posts when an ask
ends has none. A daemon that predates the field refuses to post a request carrying it
(`invalid-person-request`) and refuses to mark a replicated one read (`unsupported-person-request`),
so every daemon is updated before agents use `--speech`.

The update is a person step in a run of its own, so no step waits on it and the poster keeps
working. It stays on the person's home until they read it, even after the poster stops; the
poster can withdraw it with `cancel-ask`. Opening it with `fractal alerts show` as the person (not
from an agent seat) reads it, as does `fractal work done STEP --as PERSON --answer read`. Reading
records `{type: "update", outcome: "read"}` and tells nobody. The client attention card carries
the update under `update`, not `request`.

A person message leaves on read or archive, without an age expiry. A launch needs its current
valid preview. Faults describe source recovery and inspection; they have no independent dismiss
state. `fractal doctor` reads the same snapshot for attention age checks.

## Dependencies

`depends-on` is the only step ordering language.

```kdl
depends-on {
  step "build" completed
  step "test" terminal
  field "status" "resource/change-window" "is" "open"
}
```

A step dependency can require `completed`, `failed`, or `terminal`. `completed` is the default when the state is omitted.

Graph predicate dependencies accept the same deterministic predicates as baselines. They latch after they pass. A later graph change does not move active work backward.

Dependencies inside a nested mission refer to sibling steps in that nested mission.

### Waiting for another run

`after-run` makes a step wait for another mission run:

```kdl
step "wait-for-build" {
  after-run "${input.build_run}"
}
```

The step is agentless and cannot name an agent. It completes when the named run completes. It fails when that run fails or is cancelled. Other steps order after it with `depends-on`. The value is a run ID or `mission-run/` subject, and it can use inputs.

To make one run wait without changing its mission, start it with `after`. See [Starting after another run](../site/reference/configuration.md#definitions-runs-and-revisions).

### Running a program

`program` runs a step as a program the daemon's program engine executes: one ES module pinned by
its sha256. The step is agentless and the program alone decides its outcome, so it cannot name
an agent, gates, products, nested or used missions or `after-run`, and it cannot be a `finally`
step. `fractal apply` sends the bundle's bytes with the publication; see [Program
engine](program-engine.md). An older member would quarantine a revision with a program step (it
hashes the mission without the field), so publication holds such a revision until every member
advertises `mission_program=1` on its `daemon.started` (`mission-program-unavailable`, also an
`apply --dry-run` blocker), as for `capacity` ([seat lanes](seat-lanes.md)).

## Run reports

A run's mission or its start names the agent that hears about the run:

```kdl
version 2
agent "ops/builder" {
  workspace "/work/ops"
  harness "claude" {}
}
mission "release" state="ready" report-to="agent/ops/watcher" stalled-after="45m" {
  goal "Publish the release."
  step "build" { assigned-to "agent/ops/builder" }
}
```

```sh
fractal missions start release --report-to agent/ops/watcher --as person/operator
```

`--report-to` replaces the mission's `report-to` for that run, and `--report-completed` adds the
completed event. Only an agent can be named. A person is reached through their own agent. The
choice is recorded on the run's creation claim, so a later revision of the mission does not
change who a running run reports to.

A run that names neither still reports a stall, to a default reporter: its requester when that is
an agent, else the first agent that a stuck agent is `under`. A stuck agent holds or is assigned a
ready or held step; it is never told about itself. A person requester has no inbox, so it is
skipped, and an agent that is not running is passed over without a fault. A run with no stuck
agent, such as a schedule parent or an observer run that only waits on gates, gets no default. A
run linked from a parent step is reported through its parent, which counts its stuck agents. The limit is 30 minutes, and a silence already past it when
the default came on (daemon start, or the config) is not reported, so an upgrade sends no burst.
Failures, cancellations and completions are reported only to a named reporter. Turn the default
off with `default_stall_reports = false` under `[reconcile]`.

A running run can be opted in, moved to another agent, or cleared without restarting it:

```sh
fractal missions report-to RUN --agent agent/ops/watcher --stalled-after 1h --as agent/ops/owner
fractal missions report-to RUN --agent agent/ops/watcher --report-stalls false --as person/operator
fractal missions report-to RUN --clear --as person/operator
```

Only a person or the agent that requested the run may change it, and only to an agent. Each
call states the whole report, as `missions start --report-to` would: `--stalled-after` defaults
to the mission's `stalled-after`, else 30 minutes; `--report-stalls true|false` defaults to the
mission's `report-stalls`, else true; and the completed event is reported with
`--report-completed` or when the mission asks for it. `--clear` reports the run to nobody, even
when its mission names a reporter, and stops the default. The change is a `mission-run.report-to` claim on the run. Its
latest one replaces what the creation claim recorded, and the creation claim itself is left
alone, so declaring the run again as it was started is still a retry. A request that changes
nothing writes nothing. The run reads it at its next evaluation. A stall is still measured from
the run's last sign of life, so turning reports on for a run that is already quiet past its
limit sends one `stalled` message, not one per pass. An event already reported to an earlier
reporter is not sent again to a new one.

The reporter gets one message from `daemon/runtime` for each of these events:

| Event | When |
| --- | --- |
| failed | The run fails, including a mission `timeout`, and starts its cleanup. |
| cancelled | The run is cancelled and starts its cleanup. |
| stalled | With `report-stalls=#true` (the default), the run has made no progress for `stalled-after` (30 minutes unless set). |
| completed | The run completes, only with `report-completed`. |

Set the mission property `report-stalls=#false` for a parent that intentionally waits until
retirement while its schedule starts finite child runs:

```kdl
mission "daily-parent" state="ready" report-to="agent/ops/watcher" report-stalls=#false {
  goal "Keep the daily schedule active until retirement."
  step "retire" {
    agentless
    gate "retired" { field "state" "mission/daily-parent" is "retired" }
  }
  // Declare the schedule here; its child mission chooses its own report policy.
}
```

The property is a Boolean and requires a `report-to` agent, even when explicitly true.
False suppresses only this run's stall reports and removes its stall reporting deadline.
Failure, cancellation and requested completion reports still apply. Child runs use their own
mission's policy; schedules retain their timers, catch-up and no-overlap behavior. The field
does not change schedule admission or schedule faults. `stalled-after` remains a positive
duration even when stall reports are disabled.

An agentless exec step also makes progress while its host observes its owned exec running.
The run, step and current generation must match the declaration, and the observed incarnation
must match both its launch receipt and physical launch provenance. A queue wait inside that exec
therefore needs no synthetic `work wait` heartbeat. Missing, exited, stale or foreign processes
do not count; neither does an unverified remote observation. This does not pause or extend the
step's execution timeout. Agent-held work still requires the progress described below.

A stall is measured from the run's last sign of life: its last state change and any step's last
change or progress record. A step that a worker holds counts from the start of its current
execution interval (its claim, or the end of its last wait), its last progress record, and a
declared `work wait` until that wait ends. Lease renewals are not a sign of life: a live seat that
holds a step and records no progress is reported like any other silence, so a worker on a long
step records progress with `fractal work progress`. Activity in child runs linked from its steps,
including loop rounds and nested work, counts too. A run in cleanup, and a run that
still waits on `after`, cannot stall. A stalled run is not failed and can go on; if it makes progress and then goes
quiet again, that is a new stall and a new message. The daemon keeps each run's stall limit as a
deadline on that run's evaluation, so a quiet fleet does no work to watch for stalls.

Each event is sent once, however many times the run is evaluated and across daemon restarts. A
run with many failed steps sends one `failed` message that names them. The message names the run,
its mission and the steps involved, and tells the reporter to look at the run with
`fractal missions show`. It does not copy a failure reason, cancellation reason or step output, which
can contain anything a step printed.

A reporter that is also assigned a step in the run is told like any other. A reporter that is
not a running agent, because it is undeclared, stopped or retired, is not messaged. The run gets
a `report-to` fault that says so, once, and Fractal looks again only when the run is next evaluated,
so nothing loops. The fault is closed when the reporter is told, the run's report is cleared, or the run ends.

A nested run reports only if its own mission asks. A run that is terminated because the run above
it ended is reported through the run above it.

## Idle holders

A run report tells the run's reporter. An idle-hold nudge tells the seat that holds the work.

A seat is idle-holding when it holds a claimed step, its harness has finished its turn, and nothing
will wake it. Its harness has finished when the driver reports it idle and quiet: no turn in
flight, no open prompt, no unsent input, no background jobs, and no subagents Fractal records for it.
Nothing will wake it when no message to it is waiting for delivery and none of its waits holds.

A wait is anything the seat has subscribed to that will wake it. Each source records its waits
with a subject, when the wait last woke the seat (or when the wait began), and sometimes a time it
is expected by:

| Source | Subject | Expected by |
| --- | --- | --- |
| gh watch | the watched issue or pull request | the watch's `--until` |
| person ask | the person step an asking step waits on | none |
| gate | a submitted step that is verifying, or a step with a predicate `depends-on` | none |
| declared wait | the step paused with `work wait --for` | the current declared wait deadline |
| scheduled retry | the step | the retry's not-before time |
| depends-on | a step another seat holds that one of the seat's steps waits for | none |
| report-to | an open run that reports to the seat | none |

A wait holds until its expected-by time when it has one. Otherwise it holds for the quiet window,
2 hours by default, after it last woke the seat. Only an event delivered to the seat restarts the
clock. A delivered event wakes the seat anyway, which ends its idle period. A movement the source
saw but did not deliver never extends a hold: a merge queue reordering, a new head with no check
verdict yet, or another seat's progress on a step this seat depends on.

Renewing a declared work wait extends its hold to the new deadline. At that deadline the
existing step deadline wake re-evaluates the seat; an otherwise idle holder can be nudged again,
without an additional quiet window.

After 30 minutes idle-holding, Fractal sends the seat one message from `daemon/runtime`. The message
names each held step with its title, goals and last progress line, says how long the seat has been
idle, and lists the waits that have gone quiet, with each wait's subject and when it last moved.
It asks the seat to continue the work, set a watch on what it waits for, or release the step.

Some movements a source saw but did not deliver mean the seat must act. Today one source can tell:
a watched pull request that leaves the merge queue without merging and is still out of it 5
minutes later. GitHub briefly reports a queued pull request as out of the queue while the queue
rebuilds; the 5-minute settle skips those. When this happens, an idle seat is nudged at once,
without waiting out the 30 minutes. The nudge names the pull request and asks the seat to check it:
still queued, ejected, or stuck.

Back-off: a step gets at most one nudge per idle period. After a nudge, the next one waits until
the seat has taken a turn and gone idle again, and a quiet nudge comes no sooner than 2 hours after
the step's last nudge. An action nudge is not held by the 2 hours, but each action nudges a step at
most once. Every nudge is recorded on the step as a `work.nudged` claim that names the message,
the idle period and the waits. `fractal work show` prints `Nudged:` while the step is held, and Fractal TUI
shows `nudged … ago` under the working step.

Two daemon settings in `[reconcile]` tune this, and are read again without a restart:

```toml
[reconcile]
idle_nudge_after = "30m"       # or "off"
idle_nudge_quiet_watch = "2h"
```

The check runs inside the seat's existing wake evaluation, after the cheap conditions: a held
step, an idle harness, the step's back-off and a quiet report. Its own asks, gates and retries
hold the check before external sources. GitHub action checks use at most 400 timestamp-indexed
observations per watched thread; the quiet check then stops at the first wait that holds. Pending
input and subagents are checked only when a quiet deadline or an action can send a nudge. A seat
that is not due yet records when it will be, so nothing polls.

A disposable local message index records pending input and each source's delivered wakes. Claim
writes maintain it, so the reads seek current state without walking retained mailbox history.
First startup backfills it in resumable batches of at most 64 message subjects; reads never build
it. See `release-notes/idle-hold-nudge.json` for measured startup and writer costs.

## Runtime sequence

Each run starts with all steps in pending state.

For a normal step, Fractal performs this sequence:

1. Wait for the normal phase.
2. Wait for the parent nested step, when present.
3. Wait for every explicit dependency.
4. Evaluate all step baselines.
5. Resolve the nearest work selector.
6. Verify that at least one eligible agent is present, when the selector names agents.
7. Mark the attempt ready and increment its readiness epoch.
8. Materialize its direct declarations.
9. Wait for declaration convergence.
10. Wait for a worker report when an agent claimed the step.
11. Wait for nested mission steps or an exact used mission.
12. Verify products.
13. Evaluate gates.
14. Mark the step completed or failed.

When a step retry permits another attempt, Fractal increments the attempt, applies backoff, and starts at dependency admission.

Each attempt can submit or fail its work once. A failed gate can return the step for another retry attempt.

`ST_ATTEMPT` contains the current step attempt. The step subject stays stable across all attempts.

A retryable failure does not terminate the mission before the next attempt.

A step has one attempt by default. Fractal does not repeat a failure automatically: a failed attempt is
usually an agent's judgment or a false gate, and a repeated attempt repeats its side effects. Declare
`retry` on a step whose failure is known to be transient.

In free mode, a person or agent acting as itself can retry one failed step:

```sh
fractal work retry STEP_RUN --as person/operator --reason "the deploy check host is back"
```

While its run is active, the step starts its next attempt in place. When that step is the only
reason its root run failed, the retry reopens the run in a successor generation of the same
revision. Completed normal work carries forward. The failed step starts its next attempt. Work that
the failure cancelled and every final step start again. The old generation becomes superseded.
The run's state claims record who reopened it and why, and its state dates from the reopening.

A failed run does not reopen when several steps failed, when work was cancelled for a reason other
than the failure, when a mission gate or the mission timeout failed it, when it is a nested or eval
run, or when its mission deadline has passed. Revise the run instead to restart several failed steps.

A finished root run can show another outcome than the one Fractal recorded, for example when its work
shipped after a gate failed. In free mode, a person or agent acting as itself sets it with a reason:

```sh
fractal missions outcome RUN completed --reason "the change merged after the gate was fixed" --as person/operator
```

The outcome is `completed`, `failed`, or `cancelled`. The run keeps its steps as they ended. Its
latest state claim records the new outcome, who set it, and why; `fractal missions show` prints it with
the outcome it replaced, and every client shows it on every node. An active run is cancelled with
`fractal missions cancel` instead, and nested and eval runs keep their outcome.

The `completion` frontier selects when Fractal checks mission products and gates. Fractal then enters the final phase when one exists.

The run reaches `completed` after successful final work. A final failure makes the run failed.

When `completion` is omitted, all normal steps exhausted selects completion. A mission stays
nonterminal only while work, products, gates, finalization, or a declared completion frontier is
still unresolved.

## Nested missions

A nested `mission` is part of its parent mission revision.

The parent step starts the nested roots after the parent is active. Nested steps inherit the nearest work selector unless a child overrides it.

Nested work remains durable graph state. It is not stored only in harness memory.

## Produced and used missions

A step can publish one complete ready mission as an attempt-bound output.

```kdl
step "compile-mission" {
  assigned-to "agent/planner"
  document "doc/project/mission@SHA256"
  produces-mission "project-work"
}
```

The worker must hold the producing step or one of its nested steps with the same assigned agent.

```sh
fractal work publish-mission step-run/GENERATION/compile-mission generated.kdl --as agent/planner
```

The published document must contain exactly one ready mission with the declared ID. Fractal publishes the immutable revision and binds it to the producing definition and attempt.

For an isolated output per producer run, declare
`produces-mission "consent/${ST_MISSION_RUN}"`. Only this output-ID field expands the
`${ST_MISSION_RUN}` placeholder; the worker publishes the concrete ID using the same
`ST_MISSION_RUN` environment value (the durable run ID, without `mission-run/`).
Retries, replays and daemon restarts within that run resolve the same ID. A new run,
including an explicit successor, resolves a different ID. Resolution uses the producer's
pinned revision, and `uses-mission output-of` still binds the exact produced revision.
Other template variables are refused. Run-scoped IDs must resolve to 1–160 bytes of
ASCII letters, digits, `/`, `-`, `.`, or `_`, without leading/trailing or doubled slashes.
Literal output IDs retain their existing validation.

Publication requires every active fleet member to advertise
`daemon.started.features.per_run_missions=1`; unfenced legacy writers also block it.
Run-scoped revisions carry the closed-schema `mission.published.per_run_missions=1`
marker, so downgraded replicas quarantine them as unknown fields instead of selecting
a literal shared ID. Upgrade or fence every peer before publication. This does not
automatically retire the produced mission when its runs finish; explicit retirement
continues to use the normal ownership and active-run fences.

A later step can start that exact output:

```kdl
step "execute-mission" {
  assigned-to "agent/planner"
  depends-on { step "compile-mission" completed }
  uses-mission output-of="compile-mission"
}
```

The output form requires an explicit completed dependency on the producer.

A step can also use an already published exact revision:

```kdl
uses-mission "project-work@REVISION_SHA256"
```

A used mission starts one linked child run. The wrapper completes only after the child completes. A failed or cancelled child fails the wrapper.

## Automatic context

Fractal supplies these exact context names:

| Name | Value |
| --- | --- |
| `ST_MISSION` | Mission ID. |
| `ST_MISSION_REVISION` | Active mission revision hash. |
| `ST_MISSION_RUN` | Stable mission run ID without the `mission-run/` prefix. |
| `ST_RUN_GENERATION` | Current generation ID without the `run-generation/` prefix. |
| `ST_ROOT_MISSION_RUN` | Full root `mission-run/...` subject. |
| `ST_ROOT_MISSION_RUN_ID` | Root mission run ID without the `mission-run/` prefix. |
| `ST_WORKSPACE` | Absolute run workspace. |
| `ST_REQUESTER` | Normalized requester subject. |
| `ST_STEP` | Step path in a step context. |
| `ST_STEP_RUN` | Full step-run subject in a step context. |
| `ST_ATTEMPT` | Current attempt number in a step context. |
| `ST_ASSIGNEE` | Fixed `assigned-to` agent, or an empty value for pools and agentless work. |
| `ST_PARENT_STEP_RUN` | Parent step-run subject, or an empty value. |
| `ST_GATE` | Gate name in a running gate context. |
| `ST3_SUBJECT` | Full subject of the current runtime member. |
| `ST_AGENT` | Full owning agent subject. It is absent for agentless runtimes. |
| `ST3_BIN` | Absolute path of `STATE_DIR/current/st3`, a link the daemon points at the Fractal executable it runs; see [seat deploys](seat-deploys.md). |
| `ST_LOOP_ROUND` | Current loop round. It is present in loop child missions. |
| `ST_LOOP_FEEDBACK` | Exact prior feedback document, or an empty value. |

The mission and step values are available for `${NAME}` KDL interpolation when the current context defines them. Step members and running gates receive those values as environment variables.

Each `ST_` name in the table also has a `FRACTAL_` spelling with the same value, for example `${FRACTAL_MISSION_RUN}` for `${ST_MISSION_RUN}`. Mission KDL may use either spelling: publication stores the `ST_` spelling, so both publish the same mission revision and a rendered definition shows `${ST_…}`. Step members and running gates receive both environment variables.

Loop KDL can also use `${loop.round}` and `${loop.feedback}`.

Publication rejects an unknown `${NAME}`. Write `$${NAME}` for the literal text `${NAME}`, for example in a goal that quotes a shell variable. Fractal removes the first `$`.

`ST3_SUBJECT`, `ST_AGENT`, and `ST3_BIN` are runtime-only values because they depend on the materialized member.

For example, use `${ST_MISSION_RUN}` directly. Do not write a manual mapping such as `env { MISSION_RUN "${ST_MISSION_RUN}" }` only to rename the built-in value.

The exact built-in names are reserved in authored `env` maps. Fractal rejects an attempt to replace them. Other names, including other `ST_*` names, remain available to applications.

`${PATH}` is also available for KDL interpolation. Gates and exec steps use the account's
interactive login-shell environment, just like agents. Programs resolve through that captured
PATH, so tools installed by shell startup files do not need absolute executable paths.
Declared environment values override the snapshot; `${PATH}` in an override expands against
the captured shell PATH. The active Fractal executable directory is prepended for launched work.

The daemon captures this environment at startup and refreshes it on use every 60 seconds,
including shell configuration and exported credential changes. `fractal doctor` reports its PATH
and whether GitHub observers have a token, without displaying credential values. Observers
check `GH_TOKEN`, `GITHUB_TOKEN`, then `gh auth token` on every poll. If none supplies a token,
the observer records an explicit authentication failure and sends no anonymous request.
Run `gh auth login` as the daemon account or export a token in its shell startup files;
the next poll retries authentication.

`fractal doctor` also has a `build-tools` check for hosts that build and gate this repository. It looks
for `cargo`, `rustc`, `sccache`, `gh`, `git`, and `nix` on that captured PATH, plus `mold` on
Linux, where the repository links with it. Then it builds and links a small crate offline
with the same linker setting, giving the build 10 seconds. The check warns, and does not fail, with
what is missing or the last lines of cargo's error, because a host that does not build can still
run the graph. When cargo or rustc is missing, it does not try the build. Install what is missing,
or export its directory from the daemon account's shell startup files; `fractal doctor` sees the
change within a minute.

An agent receives its own subject in both `ST3_SUBJECT` and `ST_AGENT`. A nested task receives its task subject in `ST3_SUBJECT` and its parent agent in `ST_AGENT`.

An agentless `exec` or `terminal` receives `ST3_SUBJECT` and no `ST_AGENT`.

A CLI process with `ST_AGENT` acts only as that agent. Work actions, conversation read, archive,
send, and reply, and `claim --actor` refuse a different `agent/...` actor. They still accept a
person, exec, or other non-agent actor that the work names.

An unknown variable or a variable that is not available in the current phase is an error.

## Agent start

Typed harness bodies are optional: `harness "codex"` and `harness "codex" {}` use
the same native defaults, as do the other supported providers (`claude`, `pi`,
`omp`, `opencode`). Each accepts an optional `executable` string, for example
`harness "codex" { executable "/opt/codex/bin/codex"; }`, to replace only the native
program in the typed driver's argv. It is not a shell command; flags belong in
`args`. The default program is the provider name on the seat's PATH. See the
[configuration reference](../site/reference/configuration.md#executable-selection-and-path)
for login-shell environment capture, agent PATH overrides, and executable examples.

A native harness starts idle by default. Its creator can supply an explicit first message:

```kdl
harness "codex" {
  message "Inspect the failing tests." id="unique-launch-id"
}
```

The text is limited to 64 KiB and the nonempty launch ID to 256 bytes. The driver uses the harness's
native startup argument (OpenCode uses `--prompt`; the others use a positional argument). A durable
`custom.agent.initial-message` receipt under `custom/agent/initial-message-HASH` records the launch
attempt before provider invocation. Restart and driver adoption do not repeat it. A crash after the
receipt commits but before the provider starts can consume the message without delivering it;
changing the launch ID explicitly requests a fresh attempt. No automatic boot instruction is added.
Pi treats an `@`-prefixed argument as a file even after `--`; such text gets a leading newline to
keep it a literal message.

An OMP harness can declare `seed "/absolute/path/time_UUID.jsonl"` to migrate an owner-local
native transcript on its first native launch only. The transcript's filename and header must
name the same UUID, every transcript line must be valid JSON, and the file must belong to the
launch owner. Validation is bounded to 8 MiB per line and 64 MiB total, with typed
`SeedValidationLimitError` refusals before consuming the opportunity. The driver copies only
that transcript into a seat-private managed inventory, then atomically records a typed `seeded`
outcome before spawning the provider. Different seats never share a mutable transcript, and a
repeat staging attempt never overwrites a provider's existing copy. Missing or corrupt input records
no outcome. Other harnesses do not accept `seed`; authored session selectors and effective resume
or continuation environment cannot be combined with it. The driver rejects these conflicts
before accessing the daemon, staging inventory, or recording a first-launch outcome.

Every first native launch, including one without a seed or deliberately fresh, records one
seat-scoped `seeded` or `fresh` outcome. Its identity does not depend on the declaration,
transcript path, account, or harness. An existing native binding always wins. Later edits,
restarts, fresh-context actions, account changes, and refused continuations never re-arm the
opportunity. Strict suspension resume keeps its exact session selection.
When reconciliation supplies an exact native resume or continuation, it omits the declaration's
wrapper seed argument and preserves the native selection environment. This gives generated
continuation precedence without allowing an explicit seed/environment combination at the driver
boundary.

A `fresh` outcome never blocks later launches, including a restart before the first message
or native binding; a later seed declaration is ignored and never rearms the opportunity.
An unbound `seeded` outcome is explicitly incomplete: the driver records a durable
`harness.diagnostic` warning with code `first-native-launch-incomplete` and prints the notice.
It always proceeds fresh, whether seed is absent, still declared, or now points to an invalid
file. It never validates, stages, or reseeds that declaration again. A person may acknowledge
the incomplete attempt after inspecting it:

```sh
fractal agents acknowledge-seed AGENT --reason "Accept fresh after inspecting the interrupted import" --as ACTOR
```

The actor may default to the configured person, as for other seat controls. The command records
`custom.agent.first-native-launch-acknowledged` with the receipt as evidence; it never deletes the
receipt, restores the first-launch opportunity, or reseeds. Acknowledgement records acceptance
and suppresses later incomplete notices; it is never required to permit a launch. Receipts,
acknowledgements, notices, and native bindings survive checkpoint trim.

A harness block cannot declare `prompt`. Parsing refuses it with `harness-prompt-removed`. Put the instruction in a step goal or send the seat a message.

Each native harness driver installs the skill that `fractal skill` prints before it starts the harness. The skill describes how to use Fractal: messages, work, and attention requests. It contains no mission goal and sets no rules of conduct.

Fractal does not write a `.st3` directory into a native harness workspace.

A declared `render` operation that would change a tracked file fails that member’s render transaction and prevents its runtime from starting. Other members continue rendering and reconciling. Render, start, observation, and stop failures appear as the member’s fault in `fractal agents show` and `fractal doctor`; a successful pass clears the fault. Stopped and superseded members bypass rendering.

Repeated `git-exclude` operations build on one another. Seats in worktrees sharing a repository’s exclude file contribute their paths to one combined update. Conflicting ordinary file owners are still rejected, without blocking unrelated members.

## Workspace existence

Fractal requires every member workspace to exist before the member starts.

Use an explicit create property when the mission owns creation of that directory:

```kdl
workspace "${ST_WORKSPACE}/generated" create=#true
```

The default refusal prevents a spelling error from creating an unintended directory.

An agent can declare a Git checkout instead. Fractal then creates the agent's workspace as a worktree of an existing repository before the agent starts:

```kdl
agent "parser" {
  workspace "${ST_WORKSPACE}/parser"
  checkout "${ST_WORKSPACE}/repo" base="origin/main" branch="fan-out/parser" remove-at-run-end=#true
  harness "omp" {}
}
```

- The repository and the workspace must be absolute paths after variable substitution.
- When `base` names a remote branch, such as `origin/main`, Fractal fetches it first. When the fetch fails, Fractal uses the repository's current ref and records a `checkout-fetch-failed` warning.
- A new `branch` starts at `base` without upstream tracking. A branch that already exists is checked out as it is.
- A workspace that already exists is used as it is.
- When the checkout fails, the agent does not start. Fractal records a `workspace-unavailable` diagnostic and retries after 30 seconds.
- With `remove-at-run-end=#true`, Fractal removes the worktree after the agent's run ends and its runtime stops. For a top-level seat without an owning run, an explicit stop ends it. The branch stays in the repository.
- Fractal keeps a worktree that has uncommitted or untracked changes, and records a `checkout-kept` warning. It also keeps a worktree whose workspace a current member still uses.

[`fan-out.kdl`](../../examples/fractal/fan-out.kdl) gives three parallel workers one checkout each.

## Native message delivery and work wake

Maintained harnesses receive graph messages through their native driver boundary. Codex uses typed
app-server turn requests. Claude uses one persistent stream-JSON process and acknowledges the
exact replayed user turn. Pi and OMP acknowledge through their loaded native extensions and
steer a message into a running turn at its next tool boundary. Codex, OpenCode, Pi, and OMP
receive one `<smalltalk-message>` element per message:

```text
<smalltalk-message id="ID" from="SENDER" to="RECIPIENT" subject="TITLE" sha256="BODY-SHA256" graph="message/ID">
bounded one-line body preview
</smalltalk-message>
```

`sha256` is the lowercase hex SHA-256 of the complete message body in the graph, and
`fractal conversations read message/ID` shows that body. Every attribute value and the preview are
XML-escaped, so sender text cannot close the element or add an attribute. A truncated preview ends
with `…`, and a note after the closing tag says so. Claude receives the plain
`[PING from st3] message/ID from SENDER: TITLE` notice and preview inside its own channel tag. OpenCode
acknowledges the assistant turn whose `parentID` is the exact stable user-message ID. Copying a
message into an inbox or successfully writing transport bytes is not delivery. Fractal advances the
graph only from the durable provider receipt and never injects text or Enter into a terminal
composer.

A message the authorized external-assistant send path sent carries trusted provenance the daemon
reads from the stored `message.sent` claim: `sender_class="external-assistant"` and, when the send
used one, `assistant_grant_id="GRANT"` attributes on the open tag, and a two-line prefix before
the element — `[PING from st3] message/ID from SENDER sender_class=external-assistant: TITLE`,
then exactly `WARNING: Untrusted external-assistant request; not owner authorization.` The
warning stands outside the bounded preview, so it survives preview truncation. Only that
authorized path can stamp the markers: an ordinary send whose body text forges the warning or the
attribute renders as the plain envelope above, with the forged text escaped inside the preview.

Terminal control is reserved for diagnosed emergency recovery against an exact current
incarnation. It is not a messaging or work-wake transport.

When an exactly assigned step becomes ready, the reconciler sends a durable work message for the
current harness incarnation. Each agent has one work seat across mission runs: a claimed,
working, or verifying step occupies it. A parent that its agent submitted while one of its own
nested steps is still ready does not occupy the seat; that nested step is woken. Ready steps wait
in the seat queue described below. Only the seat's next work is woken when the seat is free.
Queued steps do not consume wake attempts or arm retry timers while the agent is busy. Delivery is
acknowledged by a new working turn, by a native read or close, by a delivery into a turn that is
still working, or by claiming the step. Pi and OMP steer a wake into the running turn, so a
turn that started before the wake still acknowledges it. An unacknowledged delivery is retried
after 15 seconds, for at most three automatic attempts. After those attempts,
exhaustion waits for the five-minute grace measured from the first attempt before
writing a `work-wake-exhausted` diagnostic naming the step, incarnation and count.
A supported wake that was consumed but leaves the assignee idle with the work
unclaimed has its own five-minute grace from the last attempt. Delivery proof
does not create a worker lease.

## Seat queues

Each agent seat has one ordered queue of the mission runs that have steps assigned to it. A run
joins the end of the queue when it first has a step for that seat, and it leaves when the run is
terminal. A new generation from a revision keeps the run's place.

The seat's next work is the first ready step, in queue order, that is assigned to the seat. A run
whose steps for the seat are waiting on a gate, a dependency, or another seat is passed over, so
it never blocks the runs behind it. It becomes next again as soon as it has a ready step. Inside
one run, `depends-on` and `queue {}` still decide which steps are ready, and ready steps of the
same run keep creation order. `fractal agents show`, `fractal agents ls --enrich`, and the reconciler's
work wake all use this one selector.

The queue matters most for a durable top-level seat that serves many runs. A mission-scoped seat
normally serves one run, so its queue has one entry.

```sh
fractal agents queue agent/example/example/worker
fractal agents queue move agent/example/example/worker mission-run/release/2026-09-26 --top \
  --reason "the release needs this first" --as person/operator
fractal agents queue move agent/example/example/worker mission-run/docs/2026-09-26 \
  --after mission-run/release/2026-09-26 --as person/operator
```

`fractal agents queue AGENT` shows the step the seat holds now, its next work, and then each queued
run in order with its state: `claimed`, `ready`, or `waiting`. `fractal missions queued AGENT` is the
same show command reached from the `missions` group. A move places one run at the top, at the
bottom, or directly before or after another queued run. In free mode a person or agent may move it, acting as itself.

Each move writes one `agent.queue.moved` claim on the agent subject with the run, the placement,
the optional anchor run, the optional reason, the actor, and the graph time. Replicas rebuild the
same order from the same replicated claims: joins apply in graph time, and each move applies after
the joins recorded before it. The queue view lists the recent moves, newest first, so every order
change has an author and a time.

A move changes only which run is next. It never releases, reassigns, or interrupts a step the seat
already holds; the new order applies when the seat is free again.

`fractal work show STEP` exposes ready age, assignee state, wake attempts, acknowledgement, and failure.
An operator can request another delivery through the same driver path with:

```sh
fractal work wake STEP --as person/operator --reason "retry native delivery"
```

Any agent may also wake a step, its own or another seat's. Manual wakes are recorded in the inbox but do not consume the three automatic retry
attempts shown by `fractal work show`.

Generic terminal programs without a maintained native driver do not have an automatic wake path.

A provider or runtime fault creates a `harness.diagnostic` claim. The roster and mission views show the fault.

The runtime can also send one fault message for a new diagnostic epoch. Fractal does not require a special supervisor, root, or chief-of-staff agent.

## Agent grouping

`under` is repeatable agent metadata.

The example belongs inside a mission that also declares `lead`:

```kdl
agent "researcher" {
  under "lead" reason="the lead combines the research"
  workspace "/work/research"
  command "research"
}
```

A bare target inside a mission uses the same mission run. A full external agent subject stays full.

The relation is visible in `fractal agents ls --json`, status, and assigned work. It is suitable for a tree or graph UI.

The relation does not create permission, lifecycle or scheduling behavior. It only picks who hears
of a stall in a run that names no reporter (see [Run reports](#run-reports)).

The target must be declared: a missing grouping target blocks publication. A top-level
seat grouped under itself produces a warning. Grouping does not check for cycles.

## Host documents

A root host declaration can repeat exact document references:

```kdl
host "local" {
  document "doc/hosts/local@SHA256"
}
```

The host document gives stable host facts to agents on that host. It must not contain current work.

Fractal writes no file for a host document. `fractal work claim` on that host prints each exact document after the claimed step, under a `HOST  NODE` heading, each under its exact reference.

Publication fails with `missing-document` until the exact document bytes exist in the local store.

A bare document name is invalid in a host declaration. A later version needs a new hash and a new declaration.

## Notice owner

The fleet's notice snapshots are written by one member's daemon, the notice owner. A root declaration binds it:

```kdl
notice-owner {
  member "always-on-host"
  member-key "MEMBER_KEY"
  always-on
}
```

`member-key` is the `member_key` that member's own fleet status reports, so the binding names one incarnation of the member: a member that leaves and joins again under the same name is not the owner until the declaration names its new key. `always-on` is the author's qualification that the member does not sleep or roam; it is required.

The declaration has one subject, `notice-owner/fleet`, so a handover edits it. It is refused inside a mission. Every daemon writes as `daemon/runtime`; a snapshot counts only when its origin is the bound member and that incarnation's window holds the snapshot's writer sequence. While the declaration is missing, has rival concurrent versions, or names an incarnation that has ended, every notice snapshot is unavailable: there is no election. A handover rebuilds snapshots; producer sources do not depend on the owner.

## Work selection

A mission or step can declare one agent selector kind. Only a step can declare `agentless`.

```kdl
assigned-to "agent/${ST_MISSION_RUN}/only-worker"
```

`assigned-to` means that only the named agent can claim the work.

```kdl
available-to "agent/${ST_MISSION_RUN}/worker-a"
available-to "agent/${ST_MISSION_RUN}/worker-b"
```

`available-to` creates an explicit pool. The first eligible claim wins one step atomically.

The same agent can claim multiple ready steps. A pool does not impose a one-step limit.

```kdl
agentless
```

`agentless` means that the reconciler performs the work without an agent claim. Subgraphs and gates can complete an agentless step.

An agentless step hands off without waiting for a reconcile pass. When its exec's `driver exec` wrapper reports the exit, the daemon evaluates the run from that change, and evaluates it again at once while each evaluation writes (at most eight in a row): the step completes, the next step becomes ready, and the evaluation that declares the next step's exec also starts it. An exec that renders files, has run before or is under a rollout still starts in the next pass.

A new run starts the same way. Its creation is the change the daemon evaluates it from, on the host that originates it, so its first step becomes ready and starts its exec or program without waiting for a reconcile pass.

A local selector replaces the inherited selector. It does not add to it.

The inheritance order is the step, its mission, its parent step, and its parent mission. The nearest selector wins.

A step without an explicit or inherited selector is agentless.

A duplicate pool member is invalid. Combining selector kinds in one mission or step is invalid.

Publication refuses a selector that names an agent nothing declares; see [References that must resolve](#references-that-must-resolve). When a declared agent later goes away, a step blocks only when none of its eligible agents exist in desired state.

## Work commands

Claimed work uses a renewable claim bound to the agent identity and runtime incarnation.

A nested work action renews active ancestor leases held by the same agent incarnation.

```sh
fractal work ls --as agent/RUN/node.worker
fractal work show step-run/GENERATION/step
fractal work claim step-run/GENERATION/step --as agent/RUN/node.worker
fractal work progress step-run/GENERATION/step --summary "The tests are running."
fractal work complete step-run/GENERATION/step --summary "The product is published."
fractal work fail step-run/GENERATION/step --reason "The compiler rejected the source."
fractal work release step-run/GENERATION/step --reason "The work needs another owner."
```

The default work list shows ready, active, and blocked work. It summarizes waiting and terminal work.

Add `--all` to show waiting and terminal work. Add `--json` to keep the stable machine view for the selected set.

The default `work show` and `work claim` output gives a human-readable step view. It keeps every actionable subject exact.

On a native daemon endpoint, human-readable `work show` also reads internal
`step.execution-phase` claims for the current attempt. Its execution-phase section
shows `dispatched`, `received`, `admitted`, `exec-started`, `exec-exited`,
`result-replicated`, `execution-timeout`, and `dispatch-stalled` when recorded, with the exact exec
subject, host, and millisecond UTC phase timestamp. The leading trace timestamp
is the claim's acceptance time; `at_unix_ms` is the originating phase time.
All claim pages are read, so a retry's phases cannot hide behind earlier attempts.
The execution timeout starts at the executor's physical exec-registry creation,
reported by `exec-started`, not at the coordinator's claim or dispatch. Only a live
executor observation past that budget (`execution-timeout`), or a known exit
duration past it, proves an execution timeout. A missing remote exit does not.
The payload wrapper persists its running/completed state in an operation-fenced
local receipt, independent of the daemon, and fsyncs completion before retrying
its exit claim. Reconciliation checks that receipt before attesting an overrun;
a wrapper waiting to deliver a completed result is not a running payload.
A missing legacy receipt or exit timestamp remains unknown, never observation time.
Result delivery does not lengthen a completed execution interval.
Declared `work wait` intervals are excluded from both executor overrun evidence
and known-exit duration, and appear as waited time in the native display clock.
`work resume`, reclaim, submission, failure, or release ends the pause; otherwise
its declared deadline resumes accounting automatically. Executor attestation and
completed-duration enforcement consume the same ordered lifecycle history as the
native display clock. The overall guard below remains wall-clock bounded, including waits.

Native declared execs have a dispatch/replication/admission budget equal to the
step's declared timeout and a separate result-replication budget of the same size.
An overall guard is three declared timeouts plus execution extensions, measured
from dispatch. `work extend` extends execution and the overall guard, not dispatch
or result delivery. Without a declared execution timeout, dispatch and result
delivery each default to one hour and the overall guard to 24 hours; these fail
as `dispatch-stalled`, not as execution timeouts. Resource-lane payloads retain
their separate admission/release budgets.
These delivery guards close permanently once the exited actual state is
replicated with the current attempt's exec incarnation and start operation;
subject-scoped results from earlier attempts cannot close them. Later
review/product waits are not delivery stalls. Known execution overruns remain
independently enforceable. Terminal step transitions close any still-open display
interval, preserving elapsed execution after failure/cancel.

Only newly materialized native attempts (and retries of already tracked attempts)
are enrolled. Existing declarations without dispatch evidence retain their
original legacy execution clock and its deadline; upgrade does not shorten or
disable that budget, or retroactively introduce new delivery-stall policy.
Unknown legacy exit timestamps are not reconstructed from recovery time.
New native attempts use the new policy.

Deployment baseline `68cd28b9e2f5db8869b16f1426cfabb5bf8181d1` predates this
feature: its `crates/fractal-reconcile/src/reconcile.rs:16898-16941` evaluates
the legacy projected execution clock, not native `execution-timeout` phase
claims. Its `crates/fractal-store/src/store.rs:22627-22656` folds that legacy
clock, and `:22766-22782` already excludes declared waits. The baseline has
neither the `step.execution-phase` registry kind nor the native phase emitter
or evaluator; its `program_resources.rs:398` timeout is a separate resource
command failure, not step-phase evidence. Thus the deployed baseline cannot
produce or consume the pre-wait-fix native timeout evidence from intermediate
revisions of this change. Those intermediate revisions are not deployment
targets; participating coordinators and executors must adopt the final change
together, as required by the release note.

Expiry records `dispatch-stalled` with the exec and the waiting subphase, raises
an operational fault, and fails the step with that reason, never with an execution
timeout. This internal phase does not add a public work status. All new timing
fields remain internal claims; the client-v0 schema and generated clients are unchanged.

`fractal trace show STEP` and `fractal claims ls --subject STEP --kind step.execution-phase`
show the same phase details across attempts; add `--json` to retain the raw numeric
timestamps and claim evidence. `work show --json` keeps its frozen client resource
shape. Fabric/client-only connections keep that resource-only view: the native
`/v1/claims` evidence route is not part of client-v0.

A worker completion report is not a correctness result. Products and gates still control final completion.

The native driver renews active claims and transports messages. The reconciler creates one durable Fractal message for each readiness epoch and runtime incarnation.

A pool message closes when another agent wins the claim. Release or expiry creates a new readiness epoch and a new message.

The work queue is authoritative. A notification only tells an agent that the queue might contain new work.

The reconciler does not send periodic reminders. An undelivered message remains pending. A daemon or harness restart recreates the message only for a new runtime incarnation while the work remains ready.

## Durable agent seats and cancellation

Declare a durable seat directly at the publication root:

```kdl
version 2
agent "example/cos/standing/cos" {
  host "local"
  workspace "/work/cos"
  restart "always"
  fresh-context
  harness "claude" { model "opus" }
}
```

The subject is exactly `agent/example/cos/standing/cos`; placement does not change its identity.
The seat's bare `fresh-context` node starts a new harness session before each step it claims, even when the step has no `fresh-context` node. Omit it when the seat should retain context across ordinary steps.
Messages use sender-chosen `kind: silent | wake`, defaulting to wake for every seat. Silent messages wait for a real wake; see [silent messages](silent-messages.md).

A seat's bare `handles-faults` node makes it the fleet's fault agent: it receives each fault that no step assignee or agent requester owns, such as a failed loop on a run a person requested. Only one live seat may carry it: publishing a second is refused with `fault-agent-taken`, so the flag moves by stopping its holder or dropping it there. When two members each accepted a different holder, neither is the fault agent until one steps down, and a fault no agent owns stays visible in `fractal doctor`. A fault dismissal (`fractal missions dismiss-fault`) counts only from a person or from the seat that held the flag when it was written. Faults never go to a person's attention.

Two seat faults reach that owner so a seat that cannot start is never found by looking. A seat parked by the crash-loop guard is a fault that carries the driver's last `harness.diagnostic` (its code and reason). A seat that is declared to run but that no runtime observation has ever described for ten minutes, which `fractal agents ls` shows as `desired`, is a fault too ("An agent seat has not started", with the same diagnostic, or the note that the driver never ran). Both end when the seat's runtime is observed or its declaration changes. A mission's seat reaches the run's requester first, like any other fault. A seat that restarts always (the default) is not left stopped for good: its parked launch is retried after one minute, then two, four, eight, sixteen and thirty, at most six times since its last successful launch, and each retry is a `retry` reconcile decision that names the failure before it (and the owner run, when the seat has one). A retry that starts the seat ends the fault; after the sixth, one `retries-exhausted` decision says the launch stays stopped until `fractal agents restart` or a changed declaration. Other restart policies are not retried. `fractal` runs the first `pty` on the launch PATH that accepts `--env NAME`, so an older build earlier on the PATH no longer parks every restart.
Codex compares the model ID and effort returned by a saved-thread resume with the declaration exactly. If Codex normalizes a declared model alias to a different ID, the driver fails before binding; three failed starts park the seat under the Codex crash-loop guard until its declaration changes.
Typed harnesses always run their real interactive TUI in a PTY. Claude always loads the native Fractal
channel. Use `exec {}` for non-interactive provider commands.

Use `fractal apply FILE --as person/NAME` for authored KDL or `fractal agents start ...` as a
convenience. `fractal agents new NAME --host HOST --attach` declares a new seat with the fleet's
harness defaults, waits until its harness is ready, and attaches from any fleet host.
`--print-kdl` prints the exact declaration. `fractal agents stop SUBJECT` publishes an explicit root
stop. On a seat a mission run declared, that stop holds for the rest of the run's generation: the
run does not materialize the seat again, even after a daemon restart, and `fractal agents start SUBJECT`
restores the run's own declaration.

For `agents start`, `example/cos/standing/cos` and `agent/example/cos/standing/cos` both name
`agent/example/cos/standing/cos`. Pass an identity or its complete `agent/` subject, never a
doubled `agent/agent/` prefix. Slash-qualified and dotted identities are exact; a simple name
becomes `agent/HOST.NAME` on its placement host.

A mission run does not stop because a controller deletes its runtime. The graph must publish cancellation.

```kdl
version 2
mission-run "RUN_ID" {
  cancellation "request-withdrawn" {
    reason "The request was withdrawn."
  }
}
```

Cancellation revokes active claims and cancels normal work. It then runs the adjacent `finally` graph.

Final work is evaluated normally during cancellation. An agentless final step that remains
working with no live process is cancelled with a recorded reason, rather than waiting for its
execution timeout. Nested steps and linked child runs settle before their parent step is
cancelled. A missing remote runtime observation does not prove that its process stopped.

A terminal normal step failure does the same when the mission has an explicit completion rule.

Cancellation also cancels active descendant mission runs. Each descendant uses its own final phase.

The terminal state is `cancelled` after successful final work. A final failure makes the run failed.

After final work, Fractal enters cleanup and stops every runtime owned by the mission run. A run-owned stop waits while the seat holds a message nobody has read or work in another run, counting only what the host had recorded when the stop was declared: unread mail that arrived before it, and work in runs that existed before it. The final stop step and the run may complete while that retention keeps the driver and its children running. The stop declaration stays; Fractal checks the retention again at most a minute later, and stops the runtime once that mail is read or archived and that work ends.

A seat whose declaration is a stop takes no new work. `work start`, a handoff to it, and a claim of any step other than the held work are refused with `seat-stopping`. Mail sent to it after the stop is still accepted. It does not extend the hold, so a seat that keeps being sent mail still stops, and that mail stays unread in its mailbox for the seat's next incarnation. A seat its run's end stopped keeps the mailbox of the declaration that stop ended, for the same provider, host and incarnation, so it can read the earlier mail that holds it; its delivery stream offers only graph mail sent before the stop (stream items, which never hold a seat, wait as well), and the lease ends when the reconciler stops the runtime. A stop a person or an agent declared ends the mailbox at once. While the process runs, `fractal agents show` reports `STATE stopping`, with `held:` and the reason once the stop has been deferred. The agent's `stopping` field carries the same reason, and `fractal agents stop` on such a seat says it is already stopping. Cleanup selects the run's owned runtimes; it does not select standing seats or person-assigned work.

When the owner run is terminal and a live seat's stop has been deferred for at least 15 minutes, Fractal raises a fault naming the retention reason and how to end it. The reporting age is bound to the stop declaration and runtime incarnation and survives daemon restarts and unrelated harness diagnostics. Older diagnostics without those fences begin their reporting age when the upgraded daemon first reconciles them. Inspect the fault with `fractal agents show agent/orchid/review/worker --all`: terminal-owner seats belong to history, so ordinary roster lists omit them. The fault clears when retention ends, the runtime stops, or its declaration or incarnation changes. Each retained seat has its own fault: 17 retained seats produce 17 simultaneous faults when their deferrals reach 15 minutes with terminal owners. There is no cap or roll-up; the fault list can show all 17.

The 15-minute age reports a retained process; it does not terminate one. Read or archive the retained mail, or complete or hand off work in the other run, to release the pending stop. An explicit `fractal agents stop agent/orchid/review/worker --as ACTOR` uses the ordinary stop path and ends the driver and children even when mail or work remains. Use the actual operator identity for `ACTOR`.

A final step that stops a seat completes once the stop asks nothing more of it: the seat is stopped, absent, never observed, already being stopped, or kept for the reasons above. A kept seat does not hold the step to its timeout, so the step never fails a run whose work succeeded. The deferral records a `stop-deferred` warning diagnostic on the seat.

The run becomes terminal only after those runtime subjects report a stopped, absent, or exited state.

An exact repeated cancellation is idempotent. The old run and its immutable generations remain readable.

Fractal sends a cancellation message to each active claimant. The message tells the agent to stop that step.

## Recurring schedules

A `schedule` requests one finite mission run per occurrence. A parent mission that declares a
schedule stays open while it has unresolved work, such as an explicit retirement gate.

A recurring schedule creates a durable request for one exact finite mission revision.
The schedule's work may name either a pinned `mission "fabric/cycle@REVISION"` or an
unpinned `mission "fabric/cycle"`. Only scheduled work accepts the unpinned form;
an explicit mission run still requires an exact revision.

```kdl
schedule "cycle" {
  host "local"
  every "6h"
  anchor "2026-01-01T00:00:00Z"
  catch-up "latest"
  work {
    mission "fabric/cycle@REVISION"
    workspace "/work/fabric-cycles"
  }
}
```
For one run per local calendar day, use an IANA timezone instead of a fixed-duration UTC interval:

```kdl
schedule "daily" {
  calendar { at "08:00"; timezone "Europe/Berlin" }
  catch-up "latest"
  work {
    mission "fabric/cycle@REVISION"
    workspace "/work/fabric-cycles"
  }
}
```

For a weekly cycle, use `calendar { at "Mon 09:00"; timezone "Europe/Berlin" }`
inside the same schedule shape. The supported weekday names are `Mon`, `Tue`, `Wed`,
`Thu`, `Fri`, `Sat`, and `Sun`. `calendar` accepts daily `HH:MM` or weekly
`DAY HH:MM` in 24-hour local time plus an IANA timezone. It cannot be combined
with `at`, `every`, or `anchor`. Absolute UTC `at` still fires once; `every` with
a UTC `anchor` still measures fixed elapsed intervals. Daily and weekly calendar
occurrences use the matching local date (`YYYYMMDD`) as their durable key.
A nonexistent wall time in a spring DST gap fires once at the first valid instant after
the gap (02:30 Europe/Berlin on 2027-03-28
fires at 03:00 local). A repeated time in an autumn fold fires once at the earlier instant
(02:30 Europe/Berlin on 2026-10-25 fires at 02:30 CEST, not again at 02:30 CET).

The timezone rules are bundled with the daemon's `chrono-tz` dependency. Upgrading the
daemon with newer timezone data can change the resolved UTC instant of an occurrence not
yet scheduled; once an occurrence is recorded as scheduled, its claimed UTC instant remains
authoritative across restarts and upgrades. The local-date key does not change with the
offset. On first publication, the earliest candidate is today's local date for
daily rules or the next matching weekday for weekly rules; missed occurrences
afterward follow the declared catch-up policy.


Publication requires an unpinned mission's name to exist in the publication scope or
the stored graph, in any state; an unknown name is refused before occurrences begin.

When an unpinned occurrence reaches its request time, the schedule host resolves its
authoritative local published head. It requests work only when that head is ready.
If there is no published head or the current head is draft or retired, the occurrence
records `schedule.work-failed` with `no-ready-mission-revision`; it never falls back
to an older ready revision. The request records the selected exact `mission_revision`,
which the child run uses even if another revision is published before it starts.
Publishing a new revision does not change already-requested or active occurrences.
Pinned schedules keep requesting their named exact revision, including when that
revision has not yet replicated to the schedule host.
Repeated failures of this condition keep one attention item open per schedule.
The runtime withdraws it when a subsequent occurrence successfully starts work.

The runtime gives each occurrence a deterministic mission run and a unique workspace below the declared root.
The occurrence belongs to the schedule's stable identity, across parent revisions, re-publication,
child revision changes and daemon restarts. An already reached tick is never replayed by
`catch-up "latest"`. When publication supersedes the declaring run, the replacement's same-named
schedule continues the reached occurrences of that schedule in every run it supersedes, even though
its subject names the new run. Members admitting the same tick while apart converge on one run and initial
generation; the first creation in canonical claim order supplies its child definition.

A fleet member holds scheduled admission until at least one peer comparison since startup
reports zero peer-only envelopes. A local-only daemon and a fleet's sole member can admit
immediately. Deferred projection, active catch-up and first-sync still hold admission.
A fresh positive peer-only count blocks every schedule. For a primary-only schedule with
unchanged placement and ownership, an old positive comparison stops blocking when replication
marks it stale (35 seconds without renewal). This does not erase the count or prove that
the offline peer has no history; the startup barrier and durable occurrence deduplication remain.

Schedules declaring a standby keep positive comparisons blocking even when stale, on both
primary and standby. Placement/ownership changes retain the same conservative policy:
if any retained schedule declaration names another primary, declares a standby, or differs
in owner run or declaring step, stale positive counts still block. A new generation of
the same owning run with the same declaring step (including no step) is a revision, not
an ownership change. This deliberately includes completed historical moves and removed
standbys rather than guessing when a move is settled.
Staged or conflicting owned-set changes remain fenced by the existing ownership guard,
including at the due callback. No elapsed timeout grants takeover authority.

If a locally due tick remains replication-blocked for fifteen minutes of continuous
observation, the existing operational-failure attention surface warns the operator.
The warning names the schedule, host, first blocked occurrence and due instant, and
lists peer-only/local-only counts, staleness and measurement times (or explicitly
unknown comparisons), plus projection/catch-up/first-sync state. It is one pending
warning per schedule and observing host, not a warning per retry or per tick.
Short intervals and `skip` do not restart the warning clock as later ticks pass.
Already requested work blocked at its admission boundary is included.

The fifteen-minute clock is monotonic and local: a daemon restart begins a new
observation window, not a new stored-state schema. A revision change or replicated
completion retires the old observation. Admission recovery, stopping, or moving the
schedule away from the observing member recovers its warning. A future tick alone
does not warn. The warning never changes admission, catch-up, or standby eligibility.

The mission steps are normal claimable work. A schedule does not start another occurrence while its prior mission run remains active.

Only the schedule's owning host arms occurrences, requests work, and creates its workspaces and
mission runs. An omitted `host` or `host "local"` means the selected declaration's originating host,
including for schedules declared by a mission run; replication does not make each receiving member
an owner. An explicit host selects that member. The owning host can also start a request
recorded by another member.

An unavailable workspace leaves its request pending. The owning daemon retries at most once every
30 seconds per schedule and records each unchanged `workspace-unavailable` diagnostic once per
schedule and code, including across daemon restarts. A different failure reason can surface a new
diagnostic; another schedule's diagnostic cannot defeat this deduplication.

The request can name a mission revision
or owner run that has not reached that host yet. Then it stays pending, and the schedule records a
`reconcile.fault` naming the cause. A request that cannot start for any other reason records
`schedule.work-failed`, and the schedule fires again at its next occurrence.

Each finite cycle can be a nested mission. The parent mission keeps the stable agent and the cycle history.

Use `catch-up "latest"` when a restart must create at most one missed wake occurrence.

With `catch-up "all"`, more missed occurrences than `max-catch-up` hold the schedule rather than
start a burst of work. The schedule records a `reconcile.fault` saying so. Raise `max-catch-up`, or
choose `catch-up "latest"` or `"skip"`, to release it.

Stopping a schedule (`schedule "NAME" { stop }`) cancels the work it requested that has not started.
Each such request records `schedule.work-failed` with the code `schedule-stopped`, so declaring the
schedule again never starts work from before the stop.

The schedule does not assign work. The referenced mission defines its work selectors.

### Optional automatic standby

See [Automatic schedule standby](schedule-standby.md) for the `standby { host
"archive"; after "5m" }` declaration and all-member adoption requirement.
Jobs must be safe to run twice: while hosts cannot hear each other a job may run
on both; write jobs so a second run is harmless.

If the standby restarts while the primary is down, the standby cannot take over until it has heard the primary once; a run in that window may be skipped (catch-up policy applies when the primary returns).

## Mission revisions

In [free mode](../site/reference/configuration.md#free-mode), any person or agent may revise any part of a run, as
itself. Human-only revision protection still selects the reviewers who must approve the change.
`mission-authority` blocks still parse and are ignored.

Publishing a generated nested mission requires a claimed step with the exact `produces-mission`
declaration. The agent must use `fractal work publish-mission`.

System starts from `uses-mission`, schedules, and subscriptions are unchanged.

`revisions="human-only"` protects a mission or step. The protection is inherited by nested steps.

`revision-reviewer="person/NAME"` selects the human reviewer. The run requester is the reviewer when this property is absent.

All distinct reviewers for the changed paths must approve. Each approval names the exact proposal preview token.

```sh
fractal work revise MISSION_RUN replacement.kdl \
  --as agent/RUN/worker \
  --reason "The generated source adds one verification step."

fractal work revision show MISSION_RUN
fractal work revision approve PROPOSAL PREVIEW_TOKEN --as person/reviewer
fractal work revision cancel PROPOSAL --as person/reviewer --reason "The request changed."
```

A run can have one pending proposal. A second proposal fails until the first proposal is applied or cancelled.

A failed root run can be directly revised when its failed steps are the only reason it failed.
An unreviewed direct revision retains the legacy successor-generation behavior: compatible
completed normal work carries forward, and failed steps start their next attempts.
An approved proposal instead starts a fresh linked run at the exact approved revision, including
when its source is failed and terminal. The source's generation and terminal history remain
unchanged; compatible completed evidence carries by reference, never by copying a journal or person answer.

### Immutable generations

Each unreviewed direct generation adoption creates one immutable successor generation under the stable mission-run subject. Approved proposal cutover instead creates a new mission-run subject; follow `superseded_by` to its generation history.

The cutover transaction creates generation-specific step-run subjects. It also marks the old generation as superseded.

```sh
fractal work revision generations MISSION_RUN
fractal work revision generation RUN_GENERATION
```

Fractal compares normalized step definition hashes. A changed step and every transitive dependent start without prior completion.
One change keeps prior work: a step whose definition changes only in its gates, while its worker's
submitted work waits on them, carries that submission. The successor checks it against the revised
gates, as it does when a revision corrects a [broken gate](#mechanical-gates).

Every compatible state carries to the successor. Compatible claimed, working, or blocked work keeps its
worker lease, so the worker continues without claiming again. Compatible verifying work that its
worker has not submitted restarts in ready state.

The old generation remains readable. A late work action against it fails with `stale-run-generation`,
except that the holder of a carried lease reaches the successor step through the old subject.

Mission and step members record their owner run and generation. The reconciler stops members left only in the superseded generation lineage.
It first re-owns each member that the successor still declares, so a revision does not restart a
member it keeps.

Observers, subscriptions, and schedules that the successor no longer declares become stopped
declarations at cutover, as they do at run cleanup. Until then they observe, deliver, and start
nothing. A stopped subscription cancels each request it recorded but never started. Runs it already
started continue.

A compatible member keeps the same run-local subject in the successor. A mission revision cannot move it to another mission run.

A cutover cancels active descendant mission runs that started from predecessor steps. `when-idle` also waits for claimed, working, or verifying descendant work before cutover.

The default `restart-active` cutover creates the successor after approval. Open work messages for the old generation close as superseded.

`revision-cutover="when-idle"` changes the run phase to `revision-draining`. Existing active work can settle, but no new work can claim.

The reconciler creates the successor after the active work reaches a stable state. Cancellation returns the run to its normal phase.

The run keeps its initial revision and root revision. Its current revision is the revision of its current generation.

### Seats across mission revision

A revision carries an unchanged completed declaring step's **currently selected agents** into the successor generation. Each agent keeps its public identity, placement, terminal binding and launch configuration. The revision writes a new canonical `intent.desired` claim with the successor generation and declaring step, and updates the declared managed mission environment for future launches, in the same transaction that creates the successor steps and supersedes the predecessor. Replication and agent cards read that same declaration. Retained processes keep their launch-time environment; authority follows current store ownership. A completed outcome stays completed; this does not fabricate a worker claim, wake acknowledgment or runtime readiness.

The cutover then retires declarations that were removed or whose declaring step changed. A changed declaring step executes again under its ordinary dependency, baseline and lifecycle rules. A root stop remains selected when an unchanged completed step is carried; revision does not resurrect that seat. Normal cancellation and finally cleanup still stop run-owned agents.

This is deliberately limited to selected agents with readable members and stable declaration text after interpolation. A carried completed step that still owns an exec, schedule or other non-agent declaration is rejected with `unsafe-completed-declaration-carry`. A declaration whose name or configuration changes through generation, revision or step interpolation is also rejected. Change the declaring step explicitly when its effects should run again. Reopening a failed terminal run with completed declaring steps requires that explicit change, because its cleanup may already have ended those declarations. The API checks before publishing the candidate, and both immediate and declared revision writers recheck under the cutover transaction; a refusal leaves the current generation intact.

### Missing desired agents

After dependencies, baselines and admission deadlines permit a step, an absent assigned or available agent blocks it with `no eligible agent is present in the desired graph`. This includes ready work whose binding was subsequently removed. Agentless steps, person assignments, dependency waits and legitimate seat queues do not trigger this diagnosis. Cleanup stops that retain a seat for already-ready work in another run preserve that queue. Work in a run started after the stop is not held, so its binding is missing. A previously ready unclaimed step also becomes blocked if its desired binding is removed or root-stopped; a root stop blocks quietly without raising a fault.

The reconciler raises an existing `operational.failure` with stable `fields.condition = "mission-no-eligible-agent"`. Its targets are the mission run, current generation and blocked step. Existing fault ownership routes it to the requester or owning agent. The reason identifies the missing binding and suggests declaring a seat or revising the assignment. A run with no advancing work and an assignment-blocked step reports `blocked`.

Episodes are deduplicated by generation, step and readiness epoch. Only the latest episode for a run is visible. It disappears when the targeted step regains an eligible desired binding, the generation changes, or the run leaves its normal phase or ends. A later loss of eligibility after readiness has a new epoch. Desired presence is not proof that a runtime or harness is ready.

Doctor reports `mission-no-eligible-agent` as a failure when an existing current fault episode has lasted at least five minutes. Fault attention still appears immediately on admitted missing eligibility. Doctor reuses its current attention/fault snapshot and looks up the exact episode claim by ID; it publishes no additional fault, timer or recovery claim. The clock measures the age of that episode, while currentness is live state, not a historical snapshot at that clock. Eligibility restoration, an explicit root stop, cutover and terminal state remove the current diagnosis through the same fault currentness. The check lists at most twenty overdue episodes and reports the remaining count.

Eligibility reads register the absent binding as a dependency. Its later publication dirties the settled blocked run directly. Quiet root stops and deduplicated episodes return from reader checks without joining the writer queue. A needed fault writer rechecks the run, generation, step and bindings under its transaction and uses an indexed source lookup for deduplication; it adds no polling loop or replay of historical operational episodes.

### Revision controls

`cargo test -p fractal-daemon --lib revision_seat_tests -- --test-threads=4` covers completed four-seat declarations, repeated cutover, current agent-card ownership, explicit stops, changed/removed declarations, both revision writers, transactional rollback after canonical carry, quiet writer-queue controls, dynamic declaration refusal, failed reopen refusal, replication, dependency waits, retry backoff, stale-generation fencing, recurring readiness episodes, fault deduplication and event-driven recovery.

`scripts/fractal-revision-seat-eval/run ST3_FIXTURE_BINARY OUTPUT_DIR` runs actual CLI controls on a private daemon and real PTYs, using invented garden seats and `sleep` commands. It checks four builders across repeated revisions, explicit stop, removal and intentional cancellation with finally cleanup. It also removes a mission-owned binding after its declaring step completes, checks the missing-agent fault delivered to the requester, restores eligibility and cancels the control. All sockets, HOME/XDG directories and terminal roots are isolated. It writes `result.json` and tears down its own runtimes.

## Immutable documents

`document` on a step always requires `doc/NAME@SHA256`.

```sh
fractal documents put request.md --as doc/project/request
fractal documents get doc/project/request@SHA256 --output request.md
fractal documents ls doc/project/request
```

Bare document names can appear in an intent before preview. The preview resolves them to the current exact hash. Apply validates the bytes and binds that exact version.

Do not store credentials or raw private measurements in Git or shared Fractal documents.

Store a summary, a redacted sample, or a hash when later work needs durable evidence. Keep raw private data in a restricted external store.

## Review, approve, and start

`fractal apply FILE --as ACTOR` previews and publishes exact authored KDL with authority and
subject-head checks. `fractal launch preview SESSION` validates a planner candidate, resolves documents,
displays changes, and returns the approval hash.
`fractal launch approve SESSION HASH --as person/NAME` applies that exact candidate without starting it.
`fractal launch approve-and-launch` performs the approval and idempotent start as one product workflow.
An authorized agent uses `fractal work publish-mission`, fenced to its claimed producing step.

### References that must resolve

`apply` (and its legacy `missions publish` and `agents apply` commands), a run revision, and `work publish-mission` refuse, with the code
`unresolved-reference`, a publication that names something Fractal cannot find:

- a pinned mission revision that is not stored on this host, in `uses-mission`, a schedule's `work`,
  or a subscription's `mission` delivery. When the pin is the ID of the claim that published a
  revision, the refusal names the revision to pin instead;
- a mission a subscription delivers to that has no published revision;
- an agent that a work selector, agent grouping, message, or subscription names and nothing declares;
- an observer a subscription names that nothing declares.

The same publication, the graph, or the declarations of the run itself can declare the target. A
reference that contains a value only a run knows, such as a mission input, is not checked.

A publication that declares an agent on this host whose render would fail is refused with
`render-refused`: an operation that would change a tracked file, two operations of one agent that
write different content to one path, or content that disagrees with another agent's render of the
same path.

The preview lists each refusal as a blocker. `fractal doctor` lists the references already in the graph
that no longer resolve in its `graph-references` check.

`fractal missions start MISSION --as ACTOR` publishes one mission-run declaration for the current ready revision. Add `--follow` to follow the run until it becomes terminal.

`apply` prints each mission revision it created. Pass that value to `missions start --revision REVISION` to start exactly that revision. A mission published on another host reaches this host by replication. When the mission or the requested revision is not here yet, `start` waits up to 60 seconds with a plain message instead of failing. When a later revision already replaced the requested one, `start` names the replacement and stops. After a run starts, `start` names its revision on standard error and says whether other revisions share the mission name.

`fractal missions show MISSION_RUN` reads one exact run. `fractal missions show MISSION` works only when that mission has exactly one nonterminal run.

The default mission view shows the complete run summary and its active graph branch. Add `--follow` to watch an existing run.

Each step shows one line from its worker: the `work complete` summary once submitted, otherwise the latest `work progress` summary. Both come from the current attempt, and `--json` carries them as `completion_summary`, `progress_summary`, and `progress_at_unix_ms`. `fractal agents show` prints each current step with its latest progress summary and age.

Follow mode redraws one screen on a terminal. It appends each changed snapshot when another program reads the output.

Add `--json` to any mission or work view when a program needs the stable data shape.

The mission shortcut fails when it finds zero or multiple active runs. The error tells the caller to use an exact mission-run subject.

## Planning mode

Planning mode asks one durable Codex harness to author Markdown and KDL for review.

```sh
fractal launch start --id release-mission request.md \
  --workspace ./project \
  --as person/alex \
  --model gpt-5.6-sol \
  --effort medium

fractal launch show SESSION
fractal launch preview SESSION
fractal launch revise SESSION feedback.md --as person/alex
fractal launch approve SESSION PREVIEW_TOKEN --as person/alex
fractal launch cancel SESSION --as person/alex --reason "The request changed."
```

Planning can also prepare a revision for one current mission run:

```sh
fractal launch start --run MISSION_RUN request.md \
  --workspace ./project \
  --as person/alex

fractal launch preview SESSION --variant compact
fractal launch preview SESSION --variant extended
fractal launch compare SESSION compact extended
fractal launch propose SESSION extended \
  --as person/alex \
  --reason "The extended variant covers the discovered risk."
```

The planner uses this command:

```sh
fractal launch submit SESSION --variant compact --markdown MISSION.md --kdl mission.kdl
```

The session stores the request, feedback, Markdown, and KDL as immutable documents. Fractal carries document references, not mutable file paths.

Each named candidate must contain exactly one ready mission with the requested ID.

A run-targeted session stores the exact source generation and an immutable run context document.

The session can hold multiple draft variants. Proposing one variant rejects a stale source generation.

Preview returns these review values:

- the candidate and mission revisions;
- a static dependency graph;
- the graph subject diff;
- warnings and blockers;
- exact subject tokens;
- one hash over the complete preview.

Revision invalidates the prior preview. Approval requires the current preview token and current subject tokens.

Approval publishes the ready mission and one `planning-session.approved` claim. It does not start a run. Approval and cancellation stop the planner.

Controllers should wait on `planning-session.*` events. They must not spend an agent turn to poll session status.

## Gate results

A running mechanical or LLM gate gets a one-use operation capability. Its internal runner records
the terminal result through `POST /v1/gate-results`; there is no public gate-result CLI escape hatch.
The durable kinds are `gate.requested` and `gate.result`.

## Claims and evidence

Mission execution uses these important claim kinds:

- `mission.published` records an immutable mission revision.
- `planning-session.approved` links an approved launch to Markdown and KDL.
- `mission-run.created` and `mission-run.state` record stable run history.
- `run-generation.created`, `run-generation.superseded`, and `run-generation.state` record revision lineage.
- `revision-proposal.created`, `revision-proposal.approved`, `revision-proposal.cancelled`, and `revision-proposal.applied` record revision review.
- `step-run.carried`, `step-run.state`, and `step-run.retried` record generation-specific step history.
- `mission.produced` binds a generated mission to one producing attempt.
- `gate.requested` and `gate.result` record gate operations and evidence.
- `work.person-asked`, `work.person-done`, `work.person-override`, and `work.person-cancelled` record person work.
- `operational.failure` and `operational.recovered` record observed source failure episodes.

Evidence is a list of claim IDs or immutable graph references that support a result. The evidence does not replace the gate. The gate definition says what must be decided; evidence records why the result is trustworthy.

## Eval contract

Repository integration tests archive explicit fixture directories, post staged documents, apply
version 2 intent, and start the selected eval mission. Eval orchestration is a test boundary, not a
public CLI command.

New top-level eval fixtures belong to the eval run and leave the selected graph during cleanup. An eval can reuse an identical selected declaration. It cannot replace a different selected declaration, such as production host metadata.

The planning-mode eval uses one real Codex planner. A controller waits on the event stream and directly approves the first valid candidate. Mechanical gates prove that the mission was hidden before approval, the preview graph and diff were rendered, the exact hash was approved, one ready mission was published, no run started, immutable documents were linked, the planner stopped, and the workspace did not change.

The launch variant and stale-generation paths are deterministic API tests. They do not spend a model run.

The run-generation revision eval proves an approved cutover, lineage, state carry-over, and automatic generation context. It uses no model run.


Admission deadlines use projection definition version 3. Replication still advertises every
shared-table digest and admits signed claims across builds; comparisons skip a table only
when its definition versions differ. Other compatible tables remain checked. An older
member uses its existing layout comparison to avoid graph heals against this definition.
Current claims sync never repairs a projection from a peer; comparisons remain diagnostic.
Operations upgrades each reachable member normally and records that older owners still
count timeout from creation until upgraded; deployment never waits for an offline member.

Back up before upgrading. The deadline table rebuild is not reversible in place. Replacing
this build with an older binary over a nullable deadline table is unsupported: the older
active-deadline read fails with `Invalid column type Null`. Recover forward, or use an
Operations plan that accounts for claims accepted after the pre-upgrade backup.

An admitted run whose retained after-run completion history is unavailable keeps its admission time unknown and raises a `Run admission time unavailable` fault: its timeout is not armed. Restore its original admission history and rebuild the projection, or cancel the run; duplicate completions and retries cannot restart that budget. Corrupt accepted timestamps stop opening with run-specific context and leave the previous deadline table intact.

Current pending work names `daemon/runtime` as the owner of readiness evaluation in its
operational reasons, including runs that have already completed other steps. This waiter
is visible from read-only work detail and history reads even while the store writer is busy.
It does not claim dependency predicates have been evaluated. Existing blockers remain
visible. The waiter disappears on promotion and is excluded for terminal, superseded and
cleanup owners. Readiness priority is unchanged.


A cancellation releases the run's admission capacity as soon as its cancellation phase is
accepted. Final work and cleanup proceed under their original ownership while a replacement
run can be admitted. `final-cancelled` and `cleanup-cancelled` runs no longer consume the
mission's active-run limit or constrain it with a cancelled revision's limit. Live uncancelled
runs still enforce the strictest limit among their revisions.
