# 04 — v1 Storage Engine Paper Design & Implementation Plan

> **Goal:** Translate the [v1 Formal Data Model & 10 Axioms](03-v1-formal-data-model.md) into an implementable, crash-safe, zero-copy embedded Rust storage engine (**~18k–28k total LOC** across 7 crates and 7 milestones).

---

## 1. Technology Stack & Toolchain Prerequisites

- **Language:** **Rust** (latest stable toolchain installed via `rustup`, edition `2024`).
- **Dependency Philosophy:** Minimal, systems-grade dependencies in core crates—explicit binary layouts, custom CRC32C/checksum framing, custom virtual filesystem trait, and zero hidden ORM/serialization magic inside the storage path.
- **Testing & Verification:**
  - Unit & integration tests per crate (`cargo test`).
  - Property-based testing (`proptest`) for round-trip codec, Slot-Key conflict detection, and Frame algebra laws.
  - Deterministic fault-injection simulator (`axiom-sim`) modeling torn writes, reordered flushes, power loss, bit-flips, and concurrent branch divergence.
- **Local Toolchain Note:** Rust (`rustc` / `cargo`) is not yet installed locally (`llvm-mingw` `clang`/`g++` and `gh` CLI are present). Installing `rustup` is the prerequisite for **M1.1**.

---

## 2. Cargo Workspace Architecture (7 Crates)

```text
axiom/
├── Cargo.toml
└── crates/
    ├── axiom-core/        # Pure formal model & invariant evaluator (no I/O)
    ├── axiom-codec/       # Canonical zero-copy binary format, CRC32C, SymbolTable
    ├── axiom-storage/     # Vfs, .axwal, .axseg, .axman, group commit, recovery
    ├── axiom-index/       # v1 Multi-Axis Indexes & checkpoint/rebuild
    ├── axiom-engine/      # Embedded AxiomEngine API, Frame algebra, projections
    ├── axiom-sim/         # Deterministic simulation, crash & fuzz harness
    └── axiom-cli/         # Developer CLI: inspect, verify, bench
```

### Crate Responsibilities & Dependency Graph

| Crate | Responsibilities | Allowed Workspace Deps |
| :--- | :--- | :--- |
| **`axiom-core`** | `Identity` (128-bit), `AssertionId`, `FrameId`, `HlcTimestamp`, `ValidInterval`, `Atom`, `Assertion`, `SlotKey`, `Frame`, `ResolutionPolicy`, 4-condition Active State Evaluator, Axiom 1–10 invariant checkers. | *(none — pure core)* |
| **`axiom-codec`** | Canonical little-endian binary codec, `uvarint` encoding, zero-copy slice readers, CRC32C checksums, interned `SymbolTable` (`RoleId` / `KindId` ↔ `u32`). | `axiom-core` |
| **`axiom-storage`** | `Vfs` trait (real OS I/O + deterministic in-memory fault-injecting FS), Write-Ahead Log (`.axwal`), immutable Causal Segments (`.axseg`), Manifest (`.axman`), group commit + `fsync`, crash recovery & torn-write truncation. | `axiom-core`, `axiom-codec` |
| **`axiom-index`** | v1 Multi-Axis Indexes: `IdentityIndex`, `IncidenceIndex`, `CausalDagIndex`, `SlotKeyIndex`, plus checkpoint snapshots and deterministic rebuild from `.axseg` segments. | `axiom-core`, `axiom-codec`, `axiom-storage` |
| **`axiom-engine`** | Public embedded `AxiomEngine` API: `open`, `append`, `fork`, `pin`, `overlay`, `diff`, `merge` (`Strict`, `LastWriteWins`, `Coexist`, `Lattice`), `project_document`, `project_hypergraph`, `project_timeline`. | `axiom-core`, `axiom-codec`, `axiom-storage`, `axiom-index` |
| **`axiom-sim`** | Seeded deterministic simulation harness: virtual clock, virtual FS with torn writes / bit-flips / power-loss injection, randomized workload generator checking Axioms 1–10 on every step and restart. | all library crates |
| **`axiom-cli`** | Developer tooling: `axiom inspect` (dump `.axseg`/`.axwal`/`.axman`), `axiom verify` (checksum & Axiom audit), `axiom bench` (v1 microbenchmarks). | `axiom-engine`, `axiom-storage`, `axiom-codec` |

---

## 3. On-Disk File Format Specification (v1)

All multi-byte integers are **little-endian**. Every block and record carries a **CRC32C** checksum computed over its header/payload bytes before trailer/next record.

### 3.1 Write-Ahead Log (`.axwal`)

Sequentially appended, crash-safe log of committed mutations and Frame lifecycle events before flush/seal into immutable `.axseg` segments.

```text
WalFile = WalHeader | WalRecord*

WalHeader (32 bytes, fixed):
  [0..4]    magic:          [u8; 4] = "AXWL"
  [4..6]    format_version: u16     = 1
  [6..8]    flags:          u16     = 0
  [8..24]   db_id:          [u8; 16]
  [24..28]  wal_epoch:      u32
  [28..32]  header_crc32c:  u32

WalRecord (variable length, framed):
  [0..4]    record_len:     u32     // length of body (excluding len + crc)
  [4]       record_kind:    u8      // 1=BatchCommit, 2=FrameCreate, 3=FrameMerge, 4=CheckpointMarker
  [5..13]   lsn:            u64     // strictly monotonic log sequence number
  [13..N]   payload:        [u8]    // canonical axiom-codec payload
  [N..N+4]  record_crc32c:  u32     // CRC32C over [record_kind..payload]
```

- **Durability rule:** A `BatchCommit` is acknowledged only after its `WalRecord` is written and `sync_data()` / `fsync()` completes (group commit batches concurrent writers into a single sync in later milestones).
- **Torn-write rule:** During recovery, reading stops cleanly at the first record with a truncated length, invalid `record_kind`, non-monotonic `lsn`, or CRC32C mismatch; the log tail is truncated to the last valid record offset.

### 3.2 Immutable Causal Segment (`.axseg`)

Write-once, sorted/batched immutable file produced when the active write buffer seals or checkpoints. Never modified after atomic rename into place.

```text
SegmentFile = SegmentHeader | AssertionBlock+ | SymbolTableBlock | SegmentFooter

SegmentHeader (64 bytes, fixed):
  [0..4]    magic:           [u8; 4] = "AXSG"
  [4..6]    format_version:  u16     = 1
  [6..8]    flags:           u16     = 0 (bitflags reserved for v2 compression/archetypes)
  [8..16]   segment_id:      u64
  [16..32]  min_hlc:         [u8; 16] // (physical_ms: u64, logical: u32, node_id: u32)
  [32..48]  max_hlc:         [u8; 16]
  [48..60]  reserved:        [u8; 12] // zero-filled (forward-compatible v2 metadata)
  [60..64]  header_crc32c:   u32

AssertionBlock (variable, alignment-friendly 64B boundary optional):
  block_len:      u32
  entry_count:    u32
  entries:        CanonicalAssertion[entry_count]
    - aid:           [u8; 16]
    - kind_sym:      u32 (interned in SymbolTableBlock)
    - op:            u8  (0=Assert, 1=Retract)
    - binding_count: uvarint
    - bindings:      (role_sym: u32, atom_tag: u8, atom_bytes)* // sorted by role_sym
    - sup_count:     uvarint
    - supersedes:    [u8; 16][sup_count]                         // sorted by aid
    - cause_count:   uvarint
    - causes:        [u8; 16][cause_count]                       // sorted by aid
    - v_start:       i64
    - v_end:         i64                                         // i64::MAX = +inf
    - t_assert:      [u8; 16]
    - provenance:    [u8; 16]
  block_crc32c:   u32

SymbolTableBlock:
  block_len:      u32
  symbol_count:   u32
  entries:        (sym_id: u32, full_id: [u8; 16], label_len: uvarint, utf8_label)*
  block_crc32c:   u32

SegmentFooter (72 bytes, fixed):
  [0..8]    block_dir_offset:    u64  // reserved for v2 archetype/block directory
  [8..16]   symbol_table_offset: u64
  [16..24]  assertion_count:     u64
  [24..32]  block_count:         u64
  [32..64]  frontier_digest:     [u8; 32] // Merkle/hash digest of segment causal tips
  [64..68]  footer_crc32c:       u32
  [68..72]  trailing_magic:      [u8; 4] = "GSAX"
```

### 3.3 Manifest (`.axman`)

Atomic pointer file recording the exact committed state of the engine:
- `db_id`, `manifest_gen: u64`, active immutable `segment_id` list, `checkpoint_lsn: u64`, root and active `Frame` descriptors (id, base, cut, policy), and CRC32C.
- Updated strictly via **write-to-temp → `fsync` → atomic rename → parent-dir `fsync`**.

---

## 4. Write Path, Read Path & Crash Recovery Protocols

### 4.1 Write Path (`append` to Frame `F`)

1. Validate incoming `Assertion`s against pure invariants in `axiom-core`: non-empty bindings, `v_start < v_end` (Axiom 7), no duplicate roles, `t_assert` strictly exceeds all `supersedes`/`causes` (Axiom 6).
2. Check **causal closure & acyclicity** (Axioms 2 & 3) via `CausalDagIndex`: every `aid ∈ supersedes` must exist in `F`'s reachable closure; self/cycle links are rejected immediately.
3. Check **Slot-Key conflicts** (Axiom 8) via `SlotKeyIndex` when `F.policy == Strict`; return exact conflicting Assertion pairs if violated.
4. Intern any unseen `kind` and `RoleId` values via `SymbolTable`.
5. Encode canonical `BatchCommit` `WalRecord`, append to `.axwal`, and `fsync` through `Vfs`.
6. Update in-memory write buffer, `IdentityIndex`, `IncidenceIndex`, `CausalDagIndex`, `SlotKeyIndex`, and `F.overlay` / `F.cut` atomically.
7. When write buffer exceeds threshold, seal an immutable `.axseg` via temp-write → `fsync` → atomic rename, update `.axman` with new `segment_id` and `CheckpointMarker` LSN, and truncate superseded WAL prefix.

### 4.2 Read Path (Projections & O(1) Branching)

- **Fork (`fork(F)`):** Allocate a new `Frame` struct with `base = Some(F.fid)`, `cut = F.current_frontier()`, `overlay = ∅`. Write `FrameCreate` WAL record. **O(1) time, zero data copied.**
- **Document Projection (`project_document(F, id)`):** Query `IdentityIndex` for candidate `AssertionId`s referencing `id`; filter through the **4-Condition Active State Rule** (Reachable, Unsuperseded, Domain-Valid, Non-Retraction); fold active bindings into a canonical field map.
- **Hypergraph Neighborhood (`project_hypergraph(F, role, atom)`):** Query `IncidenceIndex` for matching `(role_sym, atom)` pairs; apply the same 4-Condition filter; return participating n-ary Assertions with full role bindings.
- **Timeline / Lineage (`project_timeline(F, id)`):** Walk `IdentityIndex` + `CausalDagIndex` ordered by `t_assert` / `t_valid`, including both `Assert` and `Retract` entries and traversing `causes` edges without conflating them with `supersedes`.
- **Diff (`diff(F1, F2)`):** Compute symmetric frontier delta via `CausalDagIndex` without scanning shared causal ancestry; classify entries into `(Added, Retracted, Superseded)`.

### 4.3 Crash Recovery Protocol (`AxiomEngine::open`)

1. Load and checksum-verify `.axman` (fallback to previous generation if a crash interrupted temp rename).
2. Open and validate every referenced `.axseg` header + footer magic/CRC32C (verify segment directory consistency).
3. Rebuild (or load valid checkpoint of) `SymbolTable`, `IdentityIndex`, `IncidenceIndex`, `CausalDagIndex`, and `SlotKeyIndex` from committed segments up to `checkpoint_lsn`.
4. Replay `.axwal` records strictly after `checkpoint_lsn`, stopping cleanly at the first truncated or CRC-invalid tail record; truncate corrupt tail (Axiom 9).
5. Run startup invariant sanity checks on recovered Frame frontiers before accepting new writes.

---

## 5. Phased v1 Milestones (M1.1 – M1.7)

| Milestone | Scope | Target LOC (Code + Tests) | Concrete Exit Criteria |
| :--- | :--- | :---: | :--- |
| **M1.1 — Workspace & `axiom-core`** | Initialize Cargo workspace; implement `Identity`, `HlcTimestamp`, `ValidInterval`, `Atom`, `Assertion`, `SlotKey`, `Frame`, 4-condition Active State Evaluator, Axiom 1–10 validators. | 2.0k – 3.0k | `cargo test -p axiom-core` passes; full unification walkthrough (Doc/Tree/Hypergraph/State/Branch) verified purely in memory. |
| **M1.2 — `axiom-codec` & Symbol Table** | Canonical binary layout, `uvarint`, CRC32C, zero-copy decoders, `SymbolTable` interning (`u32`). | 1.8k – 2.8k | Round-trip `proptest` passes across 10k+ random Assertions; bit-flip corruption caught 100% of the time. |
| **M1.3 — `axiom-storage` (`Vfs`, WAL, Segments, Manifest)** | `Vfs` trait (`OsVfs` + `MemVfs`), `.axwal`, `.axseg`, `.axman` temp-rename protocol, group-commit foundation, recovery & tail truncation. | 3.5k – 5.0k | Deterministic torn-write tests recover exact committed prefix across all cut points. |
| **M1.4 — `axiom-index` Multi-Axis Indexes** | `IdentityIndex`, `IncidenceIndex`, `CausalDagIndex`, `SlotKeyIndex`, rebuild from `.axseg` + WAL replay. | 3.0k – 4.5k | Exact match between rebuilt indexes and live indexes after arbitrary insert/update/retract/fork sequences. |
| **M1.5 — `axiom-engine` Embedded API** | `AxiomEngine`: `open`, `append`, `fork`, `pin`, `overlay`, `diff`, `merge` (`Strict`, `LWW`, `Coexist`, `Lattice`), 3 projections (`document`, `hypergraph`, `timeline`). | 3.5k – 5.5k | All 5 Frame Algebra operations & bitemporal retroactive corrections pass end-to-end tests. |
| **M1.6 — `axiom-sim` Fault-Injection Harness** | Seeded deterministic simulation loop with virtual clock, random power loss, torn writes, bit-flips, concurrent branching/merging, Axiom 1–10 oracle. | 2.5k – 4.0k | 1,000+ seeded crash-recovery runs complete with zero Axiom violations. |
| **M1.7 — `axiom-cli` & v1 Benchmarks** | `inspect`, `verify`, `bench` commands; baseline v1 latency/throughput numbers published to Notion & README. | 1.7k – 3.2k | Clean `cargo clippy --all-targets`, full v1 verification report recorded, tag `v0.1.0`. |
| **v1 Total** | **Complete Immutable Causal Core** | **18k – 28k LOC** | Crash-safe embedded engine with O(1) branching & full formal model. |

---

## 6. Forward Hooks for v2 – v5 (Preventing Rewrites)

v1 stays deliberately clean, yet reserves **four structural seams** so later versions plug in cleanly:

1. **`Vfs` Abstraction (`axiom-storage`):** v2's Buffer Pool and async/direct I/O layer slot straight under `axiom-storage` without rewriting WAL or segment logic.
2. **Reserved Header Flags & `block_dir_offset` (`.axseg`):** v2's Emergent-Shape Archetype Blocks, column compression, and Dual-Strata metadata occupy new block types and directory pointers inside the same `.axseg` framing.
3. **Interned `SymbolTable` (`u32` Role/Kind IDs):** v2's archetype fingerprinting and v4's vectorized columnar operators work directly over compact `u32` symbol IDs instead of 128-bit UUIDs.
4. **`SlotKeyIndex` & `PolicyId` Trait Boundary:** v3's optimistic causal concurrency control, lattice/CRDT merge resolvers, and ephemeral transaction Frames extend the exact interfaces established in M1.4–M1.5.
