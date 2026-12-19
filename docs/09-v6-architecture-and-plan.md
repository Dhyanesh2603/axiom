# 09 — v6 Architecture Specification: RGA Sequences, `.axblob` CAS, Incremental `PatternTrie`s & Compaction

> **Goal:** Deepen Axiom's single-substrate thesis with **zero external runtime dependencies** and `#![forbid(unsafe_code)]` preserved across `axiom-concurrency`, `axiom-query`, `axiom-net`, and `axiom-cluster`: pure-Rust FIPS 180-4 SHA-256 content-addressed binary blobs (`.axblob`) with `Literal::BlobRef`, causal ordered sequences via an RGA CRDT with tombstone anchoring over homoiconic assertions, mutable incremental WCOJ `PatternTrie`s inside `IncrementalView`, atomic multi-segment `.axseg` v2 merge compaction, and `axiom blob` / `axiom compact` CLI commands.

---

## 1. Five v6 Milestones

1. **M6.1 — v6 Architecture Specification:** `docs/09-v6-architecture-and-plan.md` + Notion Doc 10.
2. **M6.2 — Pure-Rust SHA-256, `Literal::BlobRef` & `.axblob` Content-Addressed Store:**
   - Pure-Rust FIPS 180-4 SHA-256 (`crates/axiom-codec/src/sha256.rs`) verified against NIST test vectors, plus lowercase hex encode/decode.
   - `Literal::BlobRef { sha256: [u8; 32], byte_len: u64, chunk_size: u32 }` (`TAG_BLOB_REF = 11`) encoded canonically across `axiom-core`, `axiom-codec` (including proptests), and all downstream crates.
   - `.axblob` CAS (`crates/axiom-storage/src/blob.rs`): magic `AXBL`, version `1`, 56-byte header (`magic: 4B, version: u16, flags: u16, chunk_size: u32, total_len: u64, sha256: 32B, chunk_count: u32`), followed by `chunk_count` CRC32C-protected chunks `[chunk_len: u32][chunk_bytes][chunk_crc32c: u32]`. Atomic `.tmp` + `sync_file` + `rename`, deduplication on matching verified hash, full SHA-256 + chunk CRC32C verification on read, and `gc_sweep`.
   - `AxiomEngine::{put_blob, put_blob_forced, get_blob}` (inlining `<= 4 KiB` as `Literal::Bytes`, storing larger payloads as `.axblob`) plus automatic orphaned-blob reclamation inside `AxiomEngine::gc_compact`.
3. **M6.3 — Causal Ordered Sequences (RGA CRDT over Assertions):**
   - Homoiconic sequence primitives (`crates/axiom-core/src/sequence.rs`): `kind_seq_elem()` (`axiom:seq:elem`), `role_seq_id()` (`axiom:seq:id`), `role_seq_after()` (`axiom:seq:after`), and `role_seq_value()` (`axiom:seq:value`).
   - Deterministic `materialize_rga` preserving tombstones for deleted elements so descendants remain anchored, ordering concurrent siblings deterministically by descending `(t_assert, aid)` via iterative DFS (zero recursion overflow risk).
   - `AxiomEngine::{seq_insert_after, seq_push_front, seq_push_back, seq_delete, project_sequence}` with CRDT convergence regardless of fork merge order.
4. **M6.4 — Incremental `PatternTrie`s (`axiom-query`) & Multi-Segment Compaction (`axiom-storage` / `axiom-engine`):**
   - Mutable `PatternTrie` in `crates/axiom-query/src/wcoj.rs` supporting `insert_tuple` (binary-search insert into `sorted_keys`) and `remove_tuple` (decrement multiplicity and prune empty branches bottom-up), plus `wcoj_with_cached_tries` executing Leapfrog intersection directly over `&[&PatternTrie]` with zero cloning or full trie rebuilds.
   - `IncrementalView` stores `cached_tries: Vec<PatternTrie>` and maintains them incrementally on every `refresh()`.
   - `StorageManager::compact_segments` and `AxiomEngine::compact_segments` merge multiple `.axseg` segments into a single unified `.axseg` v2 segment with fresh deduplicated `SymbolTable` and emergent archetypes, atomically swap the `.axman` manifest preserving `checkpoint_lsn`, unlink superseded segments, refresh `BufferPool`, and sweep orphaned `.axblob` files.
5. **M6.5 — `axiom blob` & `axiom compact` CLI, v6 Benchmarks & `v0.6.0` Release:**
   - Add `axiom blob put <dir> <file>`, `axiom blob get <dir> <sha256_hex> <out_file>`, and `axiom compact <dir>` subcommands.
   - Add `sequence_rga_edit`, `blob_cas_put_get`, and `segment_compact` release benchmarks alongside all v1–v5 benchmarks (20 benchmarks total).
   - Bump workspace to `0.6.0`, update `README.md`, tag **`v0.6.0`**, push to GitHub, and sync all Notion pages.
