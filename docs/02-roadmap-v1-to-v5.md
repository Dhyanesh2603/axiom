# 02 — Master Roadmap (v1 → v5) & LOC Estimates

> **Strategy:** Every version from v1 through v5 must be a **self-contained, benchmarkable breakthrough**—never a pile of half-finished abstractions. Total projected scope: **~100k–140k Core Engine LOC** (**~150k–215k Total LOC** including tests, fuzzers, benchmarks, and tools) over **~12–15 months** of dedicated solo building.

---

## Version 1 — The Immutable Causal Core

**Theme:** *Prove the data model on disk with ironclad durability and O(1) branching.*

- **Core Primitives Engine:** Formal representation of `Identity` (immutable 128-bit anchor), `Assertion` (n-ary role-bound claim with causal parents, valid-time, assertion-time, provenance), and `Frame` (causal frontier + local overlay).
- **Custom Zero-Copy Disk Format:** Alignment-aware binary layout, checksummed blocks, interned Role/Symbol dictionaries, varint & delta headers.
- **Log-Structured Causal Segment Store:** Append-only immutable segments, write-ahead commit log, deterministic crash recovery, and corruption verification.
- **Foundational Multi-Axis Indexes:**
  - *Identity Index* (`Identity -> Assertions`) for object/document projections.
  - *Incidence Index* (`Role + Target -> Assertions`) for hypergraph traversals.
  - *Causal DAG Index* for ancestry checks, frontier cuts, and O(1) child Frame creation.
- **Projection Layer (Embedded API):** Read any Frame through three native lenses: **Object/Document view**, **Hypergraph neighborhood**, and **Temporal Timeline**.
- **Deterministic Crash & Fuzz Harness:** Simulated torn writes, power loss, and property-based invariant checking from day one.

> **v1 Milestone:** A crash-safe, embedded storage engine where documents, graphs, hierarchies, and time-series are modeled with one primitive, entire-database branching is O(1), and time-travel is clean.

---

## Version 2 — Dual-Strata Storage & Emergent-Shape Packing

**Theme:** *Kill the "triplestore performance penalty" and solve State vs. History at the file-format level.*

- **Custom Buffer Pool & Memory Arenas:** Page/extent cache with scan-resistant eviction (e.g., S3-FIFO / CLOCK-Pro), zero-allocation read paths, strict memory budgets.
- **Emergent-Shape Archetype Compactor** *(Signature Innovation #1)*:
  - Background compactor discovers which Roles frequently co-occur on Identities and automatically packs them into **columnar, schema-dense Archetype Blocks** on disk.
  - Delivers relational/columnar scan speeds *without* rigid upfront table schemas.
- **Structural & Causal Compression:** Dictionary encoding, bit-packing, frame-of-reference (FoR), and causal delta-encoding along assertion chains.
- **Dual-Strata Architecture:**
  - *Hot Frontier Stratum:* Materialized active state for O(1)/O(log N) OLTP reads.
  - *Cold Causal Strata:* Heavily compressed, causally-indexed historical extents.
- **Frame-Aware Persistent Indexes** *(Signature Innovation #2)*:
  - Copy-on-write / delta-layered index structures with **causal visibility bitmaps** so thousands of Frames (branches, drafts, historical cuts) share ~99% of index pages without duplicating indexes.
- **Compaction & Ephemeral-Frame GC:** Safe space reclamation for discarded/unpinned Frames while preserving pinned causal lineage.

> **v2 Milestone:** Matches or beats traditional stores on read/scan throughput and compression while retaining full causal history and cheap branching.

---

## Version 3 — Causal Concurrency & Multi-Reality Engine

**Theme:** *Make concurrent transactions, branching, merging, and multi-reality overlays industrial-strength.*

- **Transactions as Ephemeral Frames:** Every transaction executes inside a lightweight child Frame and commits by merging into its parent Frame.
- **Hybrid Causal Concurrency Control** *(Signature Innovation #3)*:
  - Optimistic causal-DAG validation for strict serializable Roles.
  - Pluggable **Lattice / CRDT & Semantic Merge Policies** per Role (last-writer-wins, multi-value coexistence, set-union, monotonic counters, custom resolvers) for concurrent branches.
- **Composable Frame Algebra:**
  - Stack arbitrary Frames (`Production ⊕ Tenant_Overlay ⊕ Draft_Branch ⊕ Tx`) with fast resolution caches.
  - Native **three-way causal merge**, **rebase**, **cherry-pick**, and **conflict inspection** between Frames.
- **Full Bitemporal & Epistemic Support:**
  - Indexed valid-time vs. assertion-time intervals (retroactive corrections without rewriting history).
  - Provenance chains and Frame-scoped visibility/permission filters.
- **High-Concurrency Internals:** Epoch-based memory reclamation (EBR), lock-free/latch-crabbing index reads, and group-commit write pipelines.

> **v3 Milestone:** Multi-threaded, transactional, branch-and-merge capable storage engine with native multi-tenancy, sandboxes, and bitemporal auditability.

---

## Version 4 — The Hyper-Fabric Query Engine & Differential Execution

**Theme:** *Invent a first-principles query language, hypergraph optimizer, and native incremental/diff execution.*

- **Native Query Language & Algebraic IR:**
  - Designed around **Identities, N-ary Role Patterns, Frame Expressions (`AT`, `OVERLAY`, `DIFF`, `LINEAGE`), and Projections**—not bolted-on SQL.
  - Full frontend: lexer, parser, AST, semantic/role validator, algebraic intermediate representation.
- **Cost-Based Hypergraph Query Optimizer** *(Signature Innovation #4)*:
  - **Worst-Case Optimal Join (WCOJ)** execution for n-ary hypergraph patterns (eliminating intermediate-result explosion of binary relational joins).
  - Archetype-aware physical planner (chooses automatically between columnar Archetype scans, incidence probes, and Frontier caches).
  - Hypergraph cardinality estimation & selectivity sketches.
- **Vectorized Execution Engine:** Batch/columnar operators over Archetype Blocks, predicate pushdown, late materialization.
- **Native Differential & Reactive Queries** *(Signature Innovation #5)*:
  - `DIFF(FrameA, FrameB)` computed directly from causal deltas without full scans.
  - `LINEAGE(Identity)` for native causal provenance tracing.
  - **Continuous Incremental Views:** Live queries that update incrementally as new Assertions enter a Frame.

> **v4 Milestone:** A complete, standalone queryable engine answering relational, document, graph, temporal, diff, and lineage queries through one unified optimizer.

---

## Version 5 — Distributed Causal Fabric & Production Ecosystem

**Theme:** *Scale beyond one machine, add hybrid metric/semantic space, and harden to production quality.*

- **Network Server & Binary Wire Protocol:** Multiplexed streaming protocol supporting live incremental view subscriptions and bulk Frame synchronization.
- **Causal Frontier Replication & Sharding:**
  - Replication works via **Merkle-DAG / causal-frontier sync** instead of fragile WAL shipping.
  - Subgraph/Identity-aware partitioning and distributed Frame coordination.
- **Metric / Semantic Axis (Optional Core Extension):**
  - Store embeddings/spatial coordinates as native Assertions with Frame-aware approximate nearest-neighbor (ANN) indexing—enabling single-engine *structural + causal + semantic* queries.
- **Introspection, Profiler & Self-Tuning:**
  - Visual/CLI inspector for the Frame DAG, Emergent Archetypes, compaction pressure, and `EXPLAIN ANALYZE` query plans.
- **Benchmarking & Verification Suite:**
  - Comprehensive comparative benchmarks (OLTP, graph traversal, temporal/bitemporal, branching/diffing) and Jepsen-style fault-injection verification.

> **v5 Milestone:** Flagship distributed systems project with publishable benchmarks, novel storage internals, and an ecosystem around it.

---

## Estimated Lines of Code (Full Project)

*Assumes Rust with explicit storage, memory, and concurrency control (excluding generated code and third-party crates).*

| Version | Focus | Core Engine LOC | Tests, Fuzzers, Benchmarks & Tools | Version Total |
| :--- | :--- | :---: | :---: | :---: |
| **v1** | Immutable Causal Core, Disk Format, Segments, Basic Indexes | 12k – 18k | 6k – 10k | **18k – 28k** |
| **v2** | Buffer Pool, Emergent Archetypes, Compression, Dual-Strata, Frame Indexes | 20k – 28k | 10k – 14k | **30k – 42k** |
| **v3** | Causal Concurrency, Frame Algebra, Merges, Bitemporal, EBR | 18k – 25k | 10k – 14k | **28k – 39k** |
| **v4** | Query Language, WCOJ Hypergraph Optimizer, Vectorized & Differential Engine | 25k – 35k | 12k – 18k | **37k – 53k** |
| **v5** | Wire Protocol, Causal Replication/Sharding, Metric Axis, Profiler, Fault-Testing | 25k – 35k | 12k – 18k | **37k – 53k** |
| **Total** | **Full Flagship System (v1 → v5)** | **~100k – 140k LOC** | **~50k – 74k LOC** | **~150k – 215k LOC** |

---

## Realistic Pacing (Solo Dedicated Builder)

| Phase | Duration | Focus |
| :--- | :--- | :--- |
| **v1** | ~1.5 – 2 months | Formal model, disk format, crash-testing harness |
| **v2** | ~2 – 3 months | Buffer pool, emergent archetypes, compression, frame indexes |
| **v3** | ~2 – 2.5 months | Concurrency, merge semantics, bitemporality, EBR |
| **v4** | ~3 – 4 months | Query language, WCOJ optimizer, vectorized + differential engine |
| **v5** | ~3 – 4 months | Networking, distributed causal sync, hardening & benchmarks |
| **Total** | **~12 – 15 months** | Demoable, open-source-worthy **v1–v2** ready in months **1–5** |
