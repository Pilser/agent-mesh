# Change Requests & Bugs

Use this folder when a work package needs something outside its ownership. Do not edit another
WP's crate and do not silently diverge.

## `CR-<nnn>.md` — contract change

```markdown
# CR-<nnn> — <short title>

- Requested by: WP-M<nn>
- Affects: <crates / docs / WPs>
- Contract: <type / fn signature / route / env var / envelope field>
- Current: <what exists>
- Proposed: <exact diff or signature>
- Why: <the need, with the failing case>
- Migration: <what other WPs must change>
- Risk: <what could break, especially convergence or delivery>
- Decision: proposed | approved | rejected   (orchestrator fills)
```

Rules:

- Additive changes (a new optional envelope field, a new crate-internal helper) are fast-tracked.
- Any change to the **meaning** of an envelope field, class, route, or env var needs a note in the
  contract doc it came from, plus a migration step.
- Wave 0 contracts are frozen. A post-freeze CR must cite a concrete failure, not a preference.
- A CR touching the envelope or op shape must state its effect on `S-1` (convergence).

## `BUG-<nnn>.md` — cross-WP defect

```markdown
# BUG-<nnn> — <short title>

- Reported by: WP-M<nn>
- Owner: WP-M<mm>
- Test: <failing test name, or the compiler error verbatim>
- Expected / actual:
- Minimal repro:
- Impact:
```

The owning WP fixes it; the reporter does not patch across ownership.

## Rules of evidence

Bugs here are usually one of three kinds; state which before writing the mechanism section.

1. **A real defect** — reproducible from the code or a test.
2. **A measurement artefact** — the observation was taken before the event. An absence in a log or
   a DB snapshot is **not** evidence unless the observation point is known to be after the event.
3. **A convergence anomaly** — two nodes disagree. Always attach both `op_log` tails and both
   `user_version`s; "they should match" is not a repro.

> Worked example: a full-mesh test "lost" a message because the pull watermark was read before the
> push landed. The grep was correct; the conclusion (data loss) was wrong. Order of observation is
> part of the claim.
