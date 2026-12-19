# 01 — Vision, First Principles & Paradigm Analysis

> **Purpose:** Captures the foundational vision, first-principles critique of existing databases, four candidate storage paradigms, architectural comparison, and the core abstraction chosen for Axiom.

---

## 1. Project Vision & Constraints

- **Goal:** Invent a **new data model** and a **new storage paradigm**—a new category of storage engine where relationships, evolution, and identity are first-class concepts rather than optional features.
- **Core Question:** *"If databases were invented today for modern software systems, how would they be designed?"*
- **Non-Clone Constraint:** Do **not** intentionally recreate PostgreSQL, MySQL, SQLite, MongoDB, Cassandra, Redis, Neo4j, RocksDB, or LevelDB. Similarities that emerge naturally from objective optimality are acceptable, but cloning an existing architecture is not the goal.
- **Scope:** A long-term flagship systems project capable of reaching 100k+ lines of code, involving deep work in storage engine design, file formats, memory management, indexing, query execution, algorithms, concurrency, recovery, compression, caching, and systems programming.

### Design Philosophy

- Originality over familiarity
- Systems engineering over application development
- Long-term extensibility
- Performance and efficient storage
- Novel indexing techniques
- Clean internal architecture
- Strong theoretical foundation

### The Core Problem

Modern databases specialize in a single shape of data: relational stores understand tables, document stores understand JSON, graph stores understand relationships, time-series stores understand events over time, and vector stores understand embeddings. Real-world systems simultaneously contain **objects, relationships, history, versions, metadata, events, hierarchies, references, and context**—today smeared across multiple databases and fragile application logic.

---

## 2. Six Problems Current Databases Fail to Solve Elegantly

1. **Amnesia by Default (The State vs. History Split)**
   - OLTP databases treat *current state* as truth and *history* as disposable exhaust (WALs/binlogs get truncated).
   - Event-sourced systems invert this, treating *history* as truth and making *current state* expensive to materialize, index, and query.
   - Neither treats **state** and **evolution** as dual, equally fast views of the same underlying structure.
2. **The Identity vs. Value Paradox**
   - In relational systems, identity is a meaningless surrogate key (`id = 42`); relationships are fragile string/integer matches with no structural awareness.
   - In document stores, nested objects have *no independent identity*—they cannot be referenced, shared, or evolved independently without denormalization nightmares.
   - In graph databases, nodes have identity, but relationships are forced into **binary edges** (`A -> B`), even though real-world facts are usually *n-ary* (*"Alice approved Document D for Project P under Policy V at time T"*).
3. **The Myth of a Single Flat Reality**
   - Almost every database assumes one global, linear "present."
   - Real applications constantly need **multiple coexisting realities**: *bitemporality* (when something happened in the world vs. when the system learned it vs. retroactive corrections), *counterfactuals & branching* (draft workspaces, staging overlays, simulations, "what-if" diffs, per-tenant overrides), and *epistemic context* (who asserted a fact, from what source, with what confidence, under what visibility scope).
   - Today engineers bolt these on with `deleted_at`, `version`, `tenant_id`, `status = 'draft'`, and shadow tables—polluting every query and index.
4. **The Multi-Model Impedance Mismatch**
   - A single domain object (a codebase, medical record, financial order, collaborative design) is simultaneously an **entity**, a **node** in a causal/semantic web, a **hierarchy** of parts, and a **timeline** of transitions.
   - "Multi-model" databases usually glue separate engines together behind a query router rather than discovering a **unifying primitive**.
5. **Schema Rigidity vs. Schema Chaos**
   - Rigid schemas punish domain evolution (migrations lock tables, break old versions).
   - Schemaless blobs punish storage engines (no structural locality, weak invariants, bloated repeated keys).
   - Databases do not treat *structure itself* as an evolving, first-class dimension of the data.
6. **Inability to Query Causality and Change**
   - Asking *"What changed in the subgraph reachable from X between T1 and T2, and which causal chain produced each change?"* is painful in SQL, Mongo, and Neo4j alike. Change is treated as a side effect, not a queryable citizen.

---

## 3. Challenging Conventional Assumptions

| Conventional Assumption | First-Principles Challenge |
| :--- | :--- |
| **The storage unit is a mutable record (row/doc).** | What if the storage unit is an **immutable, causally-linked assertion**, and "records" are incrementally maintained projections? |
| **Time is a user-defined column.** | What if **causality and time are structural coordinates** of the storage engine itself—as fundamental as primary keys? |
| **Relationships are binary (`A → B`).** | What if relationships are **n-ary hyper-relations** with named roles, where binary edges and attributes are just special cases? |
| **History is a single linear timeline.** | What if the database is a **branchable, composable DAG of realities** (like version control, but queryable and indexed at O(1) branch cost)? |
| **Logical model = physical layout.** | What if tables, documents, trees, graphs, and event logs are **read lenses** over one unified physical substrate? |
| **Queries are pull-based point-in-time reads.** | What if **differential / incremental views** (computing only what changed along a causal delta) are as native as point lookups? |

---

## 4. Four New Storage Paradigms Explored

### Paradigm A: The Causal Hypergraph Engine (Spacetime Incidence Store)

- **Idea:** No tables, documents, or binary edges. Everything is an **Identity** participating in **n-ary Assertions (Hyperedges)** arranged on a **Causal DAG**.
- **Unification:** An attribute is a 2-role assertion `(Entity: e1, Value: "Ada", Role: name)`; a hierarchy is a containment assertion `(Parent: p1, Child: c1)`; a graph/event is an n-ary assertion `(Actor: u1, Action: approve, Target: d1, Policy: p2)`; history is the causal ancestry of assertions.
- **Physical Essence:** A multi-axis incidence engine indexing across `(Identity, Role, Assertion, Causal-Coordinate)`.

### Paradigm B: The Differential Morphism Fabric (Algebraic State Engine)

- **Idea:** Inspired by functional persistence and incremental dataflow. Stores **states and the typed transformations (morphisms)** that derive one state from another.
- **Unification:** Raw facts, materialized views, indexes, and derived computations live in the same dependency graph; changing an input propagates minimal deltas through the fabric.
- **Physical Essence:** Content-addressed, structurally shared persistent trees (page-level copy-on-write) coupled with an incremental computation runtime.

### Paradigm C: The Epistemic Multi-Reality Ledger (Contextual Fact Store)

- **Idea:** Rejects the "single global truth" model. Every stored unit is a **Claim** carrying `(Fact, Provenance, Validity-Window, Context-Scope)`. Conflicting claims coexist without destructive overwrite.
- **Unification:** "Current state" exists only **through a Resolution Lens** (e.g., *"resolve as of time T, trusting source A over B, overlaying draft branch D onto main"*).
- **Physical Essence:** Append-only stratified fact logs paired with fast lattice-based conflict resolution and context-filtered indexes.

### Paradigm D: The Unified Topology–Time–Metric Field

- **Idea:** Queries span three spaces simultaneously: **topology** (relationships/hierarchies), **causality** (time/versions), and **metric/semantic space** (spatial/vector proximity).
- **Unification:** Physical storage clusters data using **multi-dimensional locality** combining graph neighborhood, temporal epoch, and metric coordinates.
- **Physical Essence:** Hybrid space-filling / multi-axis partitioning so compound queries (*"semantically similar to X, connected to Y, evolved after T"*) touch contiguous storage extents.

---

## 5. Architectural Comparison Matrix

| Dimension | A: Causal Hypergraph | B: Differential Morphism | C: Epistemic Ledger | D: Topology–Time–Metric Field |
| :--- | :--- | :--- | :--- | :--- |
| **Core Primitive** | Identity + N-ary Assertion + Causal DAG | Immutable State + Typed Derivation | Contextual Claim + Resolution Lens | Multi-space Point + Incidence |
| **Strength** | Extreme unification: rows, docs, trees, graphs, events collapse cleanly into one model. | Blazing incremental views, zero-copy branching, deterministic provenance. | Solves multi-reality, conflicts, offline sync, and auditability natively. | Unmatched for hybrid semantic + structural + temporal workloads. |
| **Hardest Systems Problem** | Multi-axis indexing & avoiding pointer-chasing / join explosion on hyperedges. | Garbage collection / compaction of derivation graphs without losing lineage. | Making lens-resolved reads as fast as direct key-value lookups. | Curse of dimensionality in physical clustering; maintaining locality under writes. |
| **Primary Risk** | Becoming "just an EAV/triplestore with extra steps" if physical layout isn't innovative. | Becoming a streaming/dataflow engine rather than a general storage engine. | Resolution overhead making simple OLTP reads too slow. | Over-specializing around embeddings/geometry at the cost of core data modeling. |
| **Long-Term Depth (100k+ LOC)** | Very high: novel file formats, emergent-schema packing, causal indexing, hypergraph query planner. | Very high: persistent page store, incremental engine, algebraic optimizer. | High: lattice storage, multi-version visibility bitmaps, policy compiler. | High: custom spatial-topological indexes, hybrid cost-based optimizer. |

---

## 6. Selected Core Abstraction: The Causal Hyper-Fabric

The strongest foundation synthesizes **Paradigm A (Causal Hypergraph)** and **Paradigm C (Multi-Reality Contexts)**, powered internally by **Paradigm B (Incremental Materialization)**:

1. **Identity (`Id`)** — Eternal, immutable, content-independent anchor with no intrinsic schema, type, or mutable payload.
2. **Assertion (`Fact` / `Hyper-Claim`)** — Immutable, n-ary binding of Identities and/or literal values via named Roles, stamped with causal parents, temporal coordinates (valid time + assertion time), and provenance.
3. **Frame (`Context` / `World`)** — First-class, lightweight, composable reality boundary defined by a causal frontier cut, optional local overlay, and conflict resolution policy.

### Why This Is a New Category (Not Just a Triplestore)

1. **Emergent-Shape Physical Packing** — Dynamically detects co-occurring Roles and compacts them into columnar schema-packed Archetype Blocks on disk (relational scan speeds without rigid upfront tables).
2. **Frame-Aware Multi-Axis Indexing** — Persistent / delta-layered index structures resolving visibility across thousands of Frames via compact causal intervals or roaring-style causal bitmaps.
3. **Dual-Strata Storage** — Hot Materialized Frontier for O(1)/O(log N) OLTP reads paired with Cold Causal Strata of delta-compressed historical extents.
4. **Causal Concurrency Control** — Transactions run as ephemeral Frames merging into parent Frames via causal-DAG validation (strict serializability or conflict-free/semantic merges).
5. **Differential Query Execution** — Native structural diffs between Frames and causal lineage tracing without full scans.

---

## Open Strategic Questions (Deferred / Ongoing)

- **Primary Center of Gravity:** Operational workloads vs. analytical/knowledge workloads vs. hybrid frontier/strata split from day one.
- **Default Conflict Philosophy:** Strict rejection vs. coexistence vs. configurable per-role semantics (modeled as configurable per-Frame/per-Kind policy in v1 spec).
- **Metric / Semantic Axis:** Currently planned as a v5 optional core extension; could be pulled forward if hybrid vector/spatial workloads become a priority.
