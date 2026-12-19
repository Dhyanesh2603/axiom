# 03 — v1 Formal Data Model & The 10 Axioms

> **Authoritative Spec (v1):** Every storage structure, index, compaction pass, and query operator across v1–v5 is derived from these formal definitions and invariants. Status: **Locked as v1 baseline**.

---

## 1. The Formal Primitives

The entire system is built on **four atomic concepts** (three primary primitives + one physical/logical bridge):

### 1.1 `Identity` (`Id`)

An immutable, globally unique 128-bit opaque identifier.

- Carries **no embedded type, no schema, and no mutable payload**.
- Purely a permanent anchor of sameness across time, structural evolution, and branches.
- **Self-Describing Property (Homoiconicity):** Roles, Relation Kinds, Provenance Actors, Frames, and even Assertions themselves are addressable by `Id`. Schemas, permissions, and metadata are stored and versioned using the exact same engine as user data.

### 1.2 `Atom` (What a Role Can Bind To)

Every role inside an Assertion binds to an `Atom`, which is either:

- **`Ref(Id)`** — A reference to any Identity (an entity, a role, a frame, or another Assertion's `aid` for higher-order claims).
- **`Lit(Val)`** — An immutable typed literal value: `Null`, `Bool`, `Int64`, `UInt64`, `Float64`, `Decimal128`, `Timestamp`, `UTF8`, `Bytes`, `Vec<Float32>`.

### 1.3 `Assertion` (`A`)

The **sole unit of stored information**—an immutable, n-ary fact:

```text
Assertion A = {
    aid:        Id,                       // Globally unique immutable Assertion ID
    kind:       Id,                       // Relation/fact type (interned to compact u32/u64 on disk)
    op:         Assert | Retract,         // Whether this establishes or retires state
    bindings:   Map<RoleId, Atom>,        // Non-empty canonical set of (Role -> Atom) pairs
    supersedes: Set<AssertionId>,         // Prior assertion(s) retired by this transition
    causes:     Set<AssertionId>,         // Causal lineage (why created; does NOT retire them)
    t_valid:    Interval[v_start, v_end), // Domain validity window (default: [t_assert, +inf))
    t_assert:   HlcTimestamp,             // Monotonic hybrid-logical assertion time
    provenance: Id,                       // Actor / source / session Identity
}
```

> **Critical Design Choice — Separating `supersedes` from `causes`:** Most temporal/event systems conflate *state replacement* with *causal provenance*. Separating them yields two clean graphs over the same data: the **`supersedes` graph** drives *frontier materialization* (active vs. historical), and the **`causes` graph** drives *lineage & impact queries* (*"which upstream facts caused this decision?"*) without retiring upstream facts.

### 1.4 `Frame` (`F`)

A first-class, lightweight, composable **reality boundary**:

```text
Frame F = {
    fid:      Id,                       // Unique Frame Identity
    base:     Option<FrameId>,          // Parent Frame (forms a DAG/tree of realities)
    cut:      CausalFrontier,           // Inherited causal cut of the base Frame
    overlay:  Set<AssertionId>,         // Local assertions written directly in F
    valid_at: Option<Timestamp>,        // Domain-time evaluation point (None = latest valid)
    policy:   PolicyId,                 // Conflict resolution rules per kind
}
```

---

## 2. State, Mutation, Retraction & Slot Keys

Because Assertions are strictly immutable, "mutation" and "deletion" are modeled as **causal state transitions**.

### 2.1 The 4-Condition Active State Rule

An Assertion `A` is **Active** in Frame `F` if and only if **all four** conditions hold:

1. **Reachable:** `A` belongs to the causal closure of `F` (either in `F.overlay` or inherited through `F.base` at `F.cut`).
2. **Unsuperseded:** There exists **no** reachable Assertion `A'` in `F` such that `A.aid ∈ A'.supersedes`.
3. **Domain-Valid:** If `F.valid_at` is set, `F.valid_at ∈ A.t_valid`.
4. **Non-Retraction:** `A.op == Assert` (a `Retract` assertion never projects into active state; its sole active effect is superseding its targets, while remaining queryable in history/audit).

### 2.2 Operations as Pure Transitions

- **Create:** Emit `A_1` (`op = Assert`, `supersedes = ∅`).
- **Update:** Emit `A_2` (`op = Assert`, `supersedes = {A_1.aid}`). In `F`, `A_1` leaves the Active Frontier and becomes history; any older Frame pinned before `A_2` still sees `A_1`.
- **Delete (Retract):** Emit `A_3` (`op = Retract`, `supersedes = {A_2.aid}`). `A_2` leaves the Active Frontier while preserving timestamp, provenance, and causal reason.
- **Retroactive Bitemporal Correction:** Emit `A_4` (`op = Assert`, `supersedes = {A_1.aid}`, `t_valid = [old_start, old_end)`, `t_assert = now`). Querying *as of last week* (`cut = last_week`) shows what the system believed then; querying *now about last week* (`cut = now, valid_at = last_week`) shows the corrected truth.

### 2.3 Slot Keys (Unifying Attributes, Sets, Unique Constraints & Logs)

Each `kind` has a declarative **Slot Key** — a subset of its Roles defining a unique logical slot for conflict detection:

| Pattern | Example `kind` | Bindings | Slot Key | Concurrency Behavior |
| :--- | :--- | :--- | :--- | :--- |
| **Single-Valued Attribute** | `user:email` | `(subject: u1, value: "a@x.com")` | `{subject}` | Two concurrent emails for `u1` **conflict** (resolved by Frame policy). |
| **Multi-Valued Set / Edge** | `org:member` | `(org: o1, user: u1, role: "admin")` | `{org, user}` | Adding `u1` and `u2` concurrently **never conflicts**; changing `u1`'s role concurrently **conflicts**. |
| **Append-Only Event / Log** | `audit:approval` | `(actor: u1, doc: d1, policy: p1)` | `{aid}` | **Never conflicts**; every assertion occupies its own unique slot. |
| **Global Uniqueness** | `user:handle` | `(subject: u1, value: "@ada")` | `{value}` | Two users claiming `@ada` concurrently **conflict**. |

If no Slot Key is explicitly declared for a new `kind`, the engine falls back to a safe default (e.g., `{subject}` if a `subject` role is present, else all `Ref` roles)—giving **schemaless ergonomics with opt-in strictness**.

---

## 3. Composable Frame Algebra

Frames obey **five core algebraic operations**:

1. **Fork (`F' = fork(F)`) — O(1):** Creates a child Frame with `base = F`, `cut = current_frontier(F)`, `overlay = ∅`. Zero data is copied.
2. **Pin (`F' = pin(F, t_assert, t_valid)`) — O(1):** Creates a read-only historical Frame anchored to a specific assertion-time cut and/or domain valid-time.
3. **Overlay (`F_comp = F_base ⊕ F_top`):** Stacks `F_top` over `F_base`. Assertions in `F_top` take precedence when superseding or competing on the same Slot Key (multi-tenant overrides, feature flags, draft workspaces, active transactions).
4. **Diff (`Δ = diff(F_1, F_2)`):** Computes the exact minimal set of `(Added, Retracted, Superseded)` Assertions between two Frames by walking only the symmetric difference of their causal frontiers—never scanning shared ancestry.
5. **Merge (`F_merged = merge(F_target, F_source)`):**
   - Finds the Lowest Common Ancestor (LCA) frontier of `F_target` and `F_source`.
   - Applies non-conflicting Assertions from `F_source` cleanly.
   - For any Slot Key where *both* Frames have unsuperseded Assertions diverged after the LCA, invokes `F_target.policy`:
     - **`Strict`:** Abort merge and return the exact conflicting Assertion pairs.
     - **`LastWriteWins`:** Pick highest `(t_assert, aid)` and emit a resolution Assertion superseding the loser.
     - **`Coexist`:** Keep both Assertions active (multi-value epistemic truth).
     - **`Lattice(op)`:** Compute deterministic merge value (e.g., CRDT set-union, max, counter sum) and emit a merged Assertion superseding both.

---

## 4. Concrete Unification Walkthrough

Five traditionally separate database models collapsing into **one tiny set of Assertions** in the exact same store:

1. **Document / Entity Attributes:**
   - `A1: kind=attr:title, {subject: Doc#9, value: "Q4 Architecture"}`
   - `A2: kind=attr:status, {subject: Doc#9, value: "draft"}`
2. **Hierarchy / Tree:**
   - `A3: kind=rel:contains, {parent: Folder#2, child: Doc#9, order: 1}`
3. **N-ary Hypergraph Event (with Causal Lineage):**
   - `A4: kind=event:review, {reviewer: User#4, target: Doc#9, policy: Policy#7, verdict: "approved"}` *(causes: `{A1, A2}`)*
4. **State Transition (Update caused by the review):**
   - `A5: kind=attr:status, {subject: Doc#9, value: "published"}` *(supersedes: `{A2}`, causes: `{A4}`)*
5. **Branch / Sandbox Experiment:**
   - `F_draft = fork(Main)`
   - Inside `F_draft`: `A6: kind=attr:title, {subject: Doc#9, value: "Q4 Architecture (Revised)"}` *(supersedes: `{A1}`)*

### Resulting Projections Over the Same Substrate

- **Document Projection of `Doc#9` in `Main`:** `{ title: "Q4 Architecture", status: "published" }`
- **Document Projection of `Doc#9` in `F_draft`:** `{ title: "Q4 Architecture (Revised)", status: "published" }`
- **Tree Projection of `Folder#2`:** `[ Doc#9 ]`
- **Lineage Query on `Doc#9.status`:** `A5 ("published") <- caused by A4 (User#4 approved under Policy#7)`
- **Diff(`Main`, `F_draft`):** `{ Doc#9.title: "Q4 Architecture" -> "Q4 Architecture (Revised)" }`

No foreign keys. No shadow history tables. No separate graph DB. No manual draft flags.

---

## 5. The 10 Storage-Engine Invariants (The Axioms)

Non-negotiable laws enforced across v1–v5 and verified by deterministic crash/fuzz testing on every operation:

1. **Immutability Axiom:** Once committed, an Assertion's bytes are never modified in place. Every mutation is a new Assertion.
2. **Causal Acyclicity Axiom:** Both the `supersedes` graph and the `causes` graph are strictly acyclic (DAGs). No Assertion may supersede or cause itself or any of its descendants.
3. **Referential Existence Axiom (Causal Closure):** If Assertion `A` is visible in Frame `F`, every `aid ∈ A.supersedes` must already exist in `F`'s causal closure (no dangling supersessions).
4. **Frame Isolation Axiom:** Writing to a child Frame `F_child` never alters the observable state of its parent Frame `F_base` or any sibling Frame until an explicit `merge`.
5. **Deterministic Projection Axiom:** Given the same `(Frame cut, overlay, valid_at, policy)`, projecting any Identity or query must yield the exact same logical result regardless of compaction state, segment layout, or cache state.
6. **Monotonicity of Assertion Time:** If `A_2` supersedes or is caused by `A_1`, then `A_2.t_assert > A_1.t_assert`.
7. **Valid-Time Well-Formedness:** For every Assertion, `v_start < v_end` (no inverted or empty validity intervals).
8. **Slot-Key Conflict Completeness:** Within a `Strict`-policy Frame, at most one active Assertion may exist per `(kind, slot_key)` at any single `valid_at` instant.
9. **Crash Atomicity & Prefix Durability:** After any crash or power loss, recovery restores an exact prefix of committed Frame frontiers—never a half-written Assertion, partial transaction Frame, or corrupted index.
10. **Lineage Preservation under GC:** Compaction and garbage collection may only physically reclaim Assertions that are unreachable from *every* pinned Frame and *every* active retention policy.
