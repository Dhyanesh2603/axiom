# 07 — v4 Architecture Specification: Hyper-Fabric Query Engine, WCOJ & Differential Execution

> **Goal:** Build Axiom's native first-principles query engine (`crates/axiom-query`, `#![forbid(unsafe_code)]`, zero external runtime dependencies) featuring **AQL (Axiom Query Language)**, a **Cost-Based Hypergraph Query Optimizer with Worst-Case Optimal Joins (WCOJ)**, **Archetype-Aware Vectorized Columnar Execution**, and **Native Differential & Continuous Incremental Views** driven directly by `CausalBitmap` deltas.

---

## 1. Design Philosophy: First-Principles Causal Hyper-Fabric Queries

Rather than bolting SQL tables onto a hypergraph, **AQL** operates natively on Axiom's three primitives (`Identity`, n-ary `Assertion`, composable `Frame`):

```text
-- N-ary hypergraph pattern + cyclic triangle join + filter + projection
FIND ?a, ?b, ?c
IN OVERLAY("frame:main", "frame:draft")
WHERE
  (kind: "rel:edge", parent: ?a, child: ?b),
  (kind: "rel:edge", parent: ?b, child: ?c),
  (kind: "rel:edge", parent: ?c, child: ?a)
ORDER BY ?a ASC
LIMIT 100

-- Vectorized aggregation with predicate pushdown
FIND COUNT(?u), SUM(?score)
IN "frame:main"
WHERE
  (kind: "user:score", subject: ?u, value: ?score)
FILTER ?score >= 50

-- First-class causal/temporal operators
DIFF("frame:main", "frame:draft")
LINEAGE(@"a_final" IN "frame:main")
IMPACT(@"a_root" IN "frame:main")
TIMELINE(@"Entity#1" IN "frame:main")
EXPLAIN FIND ?x WHERE (kind: "doc:title", subject: ?x, value: "Axiom")
```

---

## 2. Five v4 Milestones

1. **M4.1 — v4 Architecture Specification:** `docs/07-v4-architecture-and-plan.md` + Notion Doc 08.
2. **M4.2 — AQL Frontend & Algebraic IR (`crates/axiom-query`):**
   - Zero-dep lexer with exact line/column spans, recursive-descent parser, typed AST, semantic/variable-binding validator, and Algebraic IR (`LogicalPlan`).
3. **M4.3 — Cost-Based Hypergraph Optimizer & WCOJ Engine *(Signature Innovation #4)*:**
   - **`stats.rs`:** Live cardinality & selectivity estimation directly from `MultiAxisIndex` (`IncidenceIndex` bucket sizes + `FrameCache` closure density).
   - **`planner.rs`:** Cost-based physical planner selecting between `IncidenceProbe`, `ArchetypeVectorScan`, and `WcojLeapfrog` with automatic lowest-cardinality-first variable elimination ordering and `EXPLAIN` output.
   - **`wcoj.rs`:** True **Worst-Case Optimal Join (Leapfrog / Galloping Multi-Way Intersection)** eliminating intermediate result explosion on cyclic hypergraph queries (triangles, cliques, n-ary hyperedges) across single Frames or multi-layer `FrameStack`s.
4. **M4.4 — Vectorized Columnar Execution & Differential Incremental Views *(Signature Innovation #5)*:**
   - **`vectorized.rs`:** Columnar `ColumnBatch` (1,024-row batches + late-materialization selection vectors) for predicate filters, projections, `ORDER BY`, `LIMIT`, and `COUNT`/`SUM`/`MIN`/`MAX` aggregates.
   - **`differential.rs`:** `IncrementalView` maintaining Z-set multiset multiplicities (`+1` / `-1`) and refreshing in **O(Δ)** via `CausalBitmap::difference_iter` + semi-naive differential WCOJ — zero full re-scans!
   - **`executor.rs`:** Unified `QueryEngine::execute(&engine, aql)` supporting `FIND`, `DIFF`, `LINEAGE`, `IMPACT`, `TIMELINE`, and `EXPLAIN`.
5. **M4.5 — `axiom-cli` `query` Command, v4 Benchmarks & `v0.4.0` Release:**
   - Add `axiom query <store-dir> "<AQL>"` CLI subcommand.
   - Extend `axiom bench` with `wcoj_triangle`, `vec_aggregate`, and `diff_view_refresh` while keeping all v1–v3 benchmarks apples-to-apples comparable.
   - Bump workspace to `0.4.0`, update `README.md`, tag `v0.4.0`, and sync Notion.
