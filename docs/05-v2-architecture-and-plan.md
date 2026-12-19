# 05 — v2 Architecture Specification: Dual-Strata, Buffer Pool, Emergent Archetypes & Frame Indexes

> **Goal:** Eliminate every bottleneck exposed by the [v1 (`v0.1.0`) Baseline Benchmarks](../README.md) while keeping zero external runtime dependencies, 100% v1 `.axseg` backward compatibility, and ironclad Axiom 1–10 guarantees.

---

## 1. v1 (`v0.1.0`) Bottlenecks Targeted by v2

Real `--release` measurements from `v0.1.0` (`80f972f`) revealed four concrete systems opportunities:

| Metric (`v0.1.0` `--release`) | Root Cause in v1 | v2 Architectural Solution |
| :--- | :--- | :--- |
| **`fork`: 8.98 ms (`MemVfs`) / 16.06 ms (`OsVfs`)** | Recomputed full causal closure on every fork and wrote thousands of tip IDs to WAL. | Incremental `frontier_tips` + `Arc`-shared copy-on-write `CausalBitmap` cloning in **O(1)**. |
| **`project_document`: 411 µs (`MemVfs`) / 138 µs (`OsVfs`)** | Ran BFS `reachable_ids` over the entire causal DAG on every single read probe. | Dense `SeqId(u32)` + cached per-frame `(closure, superseded)` bitmaps -> **O(1)** visibility check. |
| **`diff`: 1,048 µs (`MemVfs`) / 438 µs (`OsVfs`)** | Materialized two full `BTreeSet<AssertionId>` closures and diffed sets element-by-element. | Bitwise chunked `CausalBitmap::difference_iter` (`a & !b` with `trailing_zeros()`). |
| **Segment size: 110.3 – 112.6 B/assertion** | Raw row-oriented `AssertionBlock` repeating `kind`, `role_sym`, `provenance`, full 16B HLCs, and 16B bounds on every record. | **Emergent-Shape Archetype Compactor (`.axseg` v2)** with columnar packing, dictionaries, zigzag/FoR ints, HLC deltas, and bit-packed bools. |
| **No page/block memory budget or dead-branch GC** | Full-segment reads with no bounded cache; dropped ephemeral frames stayed on disk forever. | **`axiom-cache` (S3-FIFO `BufferPool`)** + **Dual-Strata tracking** + **Axiom 10 `drop_frame` & `gc_compact`**. |

---

## 2. M2.2 — `crates/axiom-cache` (S3-FIFO Buffer Pool & Arenas)

Pure-Rust, zero-dependency, byte-budgeted block cache inspired by **S3-FIFO**:

- **Small FIFO Queue (10% of byte budget):** Absorbs one-hit sequential scans without polluting hot working sets.
- **Main FIFO Queue (90% of byte budget):** Holds hot reused blocks; entries carry a saturating access counter (`0..=3`). On eviction attempt, `freq > 0` decrements and reinserts at the tail (second-chance promotion).
- **Ghost FIFO Queue (keys only):** Tracks recently evicted Small-queue keys so a second access immediately admits the block to Main.
- **`BufferPool<V: Vfs>`:** Caches immutable `Arc<[u8]>` segment slices keyed by `BlockKey { segment_id, block_offset, block_len }`, with strict byte budget enforcement, hit/miss/eviction telemetry, and `invalidate_segment(segment_id)` for GC/compaction.
- **`ScratchArena`:** Reusable `Vec<u8>` buffer pool minimizing heap churn on decode/compaction paths.

---

## 3. M2.3 — Emergent-Shape Archetype Compactor & `.axseg` v2

### 3.1 `ArchetypeSignature`

During segment sealing, Axiom automatically discovers structural shape—with **zero upfront table schemas**:

```text
ArchetypeSignature = (
    kind_sym:   u32,
    role_syms:  Vec<u32>,   // sorted ascending interned role symbols
    atom_tags:  Vec<u8>,    // matching Atom type tags for each role column
)
```

- Assertions sharing an `ArchetypeSignature` with group size **`>= 4`** are compacted into a columnar **`ArchetypeBlock`**.
- Rare/singleton shapes fall back cleanly to raw `AssertionBlock`s inside the same segment.

### 3.2 `.axseg` v2 File Layout (Backward Compatible with v1)

```text
SegmentFileV2 =
    SegmentHeader (64B, format_version = 2, flags |= SEG_FLAG_ARCHETYPE_PACKED)
  | DataBlock+    (mix of Raw AssertionBlocks and columnar ArchetypeBlocks)
  | BlockDirectory (CRC32C-framed, referenced by footer.block_dir_offset)
  | SymbolTableBlock (CRC32C-framed, referenced by footer.symbol_table_offset)
  | SegmentFooter (72B, trailing magic "GSAX")
```

- **BlockDirectory Entry:** `(offset: u64, len: u32, kind: BlockKind [Raw=1 | Archetype=2], entry_count: u32)`.
- **Backward Compatibility:** `read_segment` inspects `header.format_version` (`1` = v1 raw blocks with `block_dir_offset == 0`; `2` = v2 directory-indexed mixed Raw + Archetype blocks).

### 3.3 Columnar Compression Inside `ArchetypeBlock`

- **Fixed-Shape Elision:** `kind_sym`, `role_syms[]`, and `atom_tags[]` are stored **once** in the block header, not repeated per assertion.
- **Bit-Packed Header Columns:** `op` (`Assert`/`Retract`), `v_end == UNBOUNDED_END` flag, and `Bool` atom columns packed 8 values per byte.
- **Delta / Frame-of-Reference (FoR) + Zigzag LEB128:**
  - `HlcTimestamp.physical_ms` delta-encoded from the block's `min_physical_ms` + `logical`/`node_id` dictionary or varint.
  - `v_start`, finite `v_end`, `Int64`, and `Timestamp` columns FoR/zigzag-varint encoded.
- **Per-Block Dictionaries:** `provenance`, `Atom::Ref(Identity)`, and `Atom::Lit(Utf8)` columns store unique values once per block and encode rows as compact `uvarint` indices.
- **Sparse Causal Columns:** `supersedes` and `causes` store a presence count/index only for assertions that actually have links.

---

## 4. M2.4 — Dense `SeqId`, Copy-on-Write `CausalBitmap` & O(1) Forks

To eliminate BFS closure walks on reads, diffs, and forks:

- **Dense `SeqId(pub u32)`:** `CausalDagIndex` assigns a dense monotonic integer `SeqId` to every indexed `AssertionId` (`aid_to_seq` + `seq_to_aid`).
- **Chunked Copy-on-Write `CausalBitmap`:** `BTreeMap<u32, Arc<[u64; 64]>>` where each chunk holds **4,096 bits (512 bytes)**.
  - **`clone()`** is **O(chunks)** of `Arc::clone` — thousands of forked Frames share unchanged chunks with zero bit copying!
  - **`contains(seq)`** is **O(log chunks)** (typically 1 map lookup + 1 bit shift).
  - **`insert(seq)`** uses `Arc::make_mut` so only the single modified 512B chunk copies on write.
  - **`difference_iter(&other)`** computes `a & !b` word-by-word using hardware `trailing_zeros()`.
- **Per-Frame Cached State (`FrameState`):**
  - Each `Frame` caches `(closure: CausalBitmap, superseded: CausalBitmap, frontier_tips: BTreeSet<AssertionId>)`.
  - On `append`: insert `new_seq` into `closure`, insert `supersedes` seqs into `superseded`, update `frontier_tips` incrementally (`remove` parents, `insert` child).
  - On `fork`: clone `Arc`-shared `(closure, superseded, frontier_tips)` in O(1); write compact `FrameCreate` record.
  - On `project_document` / `project_hypergraph` / `project_timeline`: check `closure.contains(seq) && !superseded.contains(seq)` directly — zero graph traversal!
  - On `diff(left, right)`: iterate `right.closure.difference_iter(&left.closure)` directly!

---

## 5. M2.5 — Dual-Strata Storage & Axiom 10 Ephemeral-Frame GC

- **Dual-Strata Telemetry:** Tracks `hot_active_count` (unsuperseded `Assert` assertions reachable from live frames) vs. `cold_historical_count` (superseded or retracted historical assertions).
- **`WalRecordKind::FrameDrop = 5`:** Durably records deletion of an ephemeral writable branch (rejecting `Main` and `read_only` pinned frames).
- **`gc_compact()` (Strict Axiom 10 Enforcement):**
  1. Computes the union `live_bitmap = ⋃ frame.closure` across **every** remaining live and pinned frame.
  2. Retains strictly every assertion with `live_bitmap.contains(seq)` — zero reachable lineage can ever be lost.
  3. Physically drops unreachable assertions belonging exclusively to dropped ephemeral frames.
  4. Rewrites retained assertions into a freshly compacted `.axseg` v2 Archetype segment via `StorageManager::replace_segments`, writes next-gen `.axman`, invalidates obsolete segment entries in `BufferPool`, deletes superseded `.axseg` files safely after manifest `sync_dir`, and rebuilds `MultiAxisIndex` + dense `SeqId` bitmaps cleanly.
