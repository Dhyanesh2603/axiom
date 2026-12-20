//! Generation-numbered atomic Manifest (`.axman`) tracking active segments and Frames.

use std::collections::BTreeSet;

use axiom_codec::{ByteReader, ByteWriter, CodecError, crc32c};
use axiom_core::{AssertionId, CausalFrontier, Frame, FrameId, Identity, PolicyId};

use crate::error::StorageError;
use crate::vfs::Vfs;

pub const MANIFEST_MAGIC: [u8; 4] = *b"AXMN";
pub const MANIFEST_VERSION: u16 = 1;
const MANIFEST_PREFIX: &str = "manifest-";
const MANIFEST_SUFFIX: &str = ".axman";

/// Returns the canonical filename for manifest generation `gen`.
pub fn manifest_filename(generation: u64) -> String {
    format!("{MANIFEST_PREFIX}{generation:016}{MANIFEST_SUFFIX}")
}

fn manifest_tmp_filename(generation: u64) -> String {
    format!("{MANIFEST_PREFIX}{generation:016}{MANIFEST_SUFFIX}.tmp")
}

/// Parses the generation number from `manifest-<16 digits>.axman`.
pub fn parse_manifest_generation(name: &str) -> Option<u64> {
    let inner = name
        .strip_prefix(MANIFEST_PREFIX)?
        .strip_suffix(MANIFEST_SUFFIX)?;
    if inner.len() != 16 {
        return None;
    }
    inner.parse::<u64>().ok()
}

/// Serializable metadata snapshot of a [`Frame`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameDescriptor {
    pub fid: FrameId,
    pub base: Option<FrameId>,
    pub cut: Vec<AssertionId>,
    pub overlay: Vec<AssertionId>,
    pub valid_at: Option<i64>,
    pub policy: PolicyId,
    pub read_only: bool,
}

impl FrameDescriptor {
    pub fn from_frame(frame: &Frame) -> Self {
        Self {
            fid: frame.fid,
            base: frame.base,
            cut: frame.cut.iter().copied().collect(),
            overlay: frame.overlay.iter().copied().collect(),
            valid_at: frame.valid_at,
            policy: frame.policy,
            read_only: frame.read_only,
        }
    }

    pub fn into_frame(self) -> Frame {
        Frame {
            fid: self.fid,
            base: self.base,
            cut: CausalFrontier::from_tips(self.cut),
            overlay: self.overlay.into_iter().collect::<BTreeSet<_>>(),
            valid_at: self.valid_at,
            policy: self.policy,
            read_only: self.read_only,
        }
    }

    pub fn encode_into(&self, out: &mut ByteWriter) {
        out.write_identity(self.fid.as_identity());
        match self.base {
            Some(base) => {
                out.write_u8(1);
                out.write_identity(base.as_identity());
            }
            None => out.write_u8(0),
        }
        out.write_uvarint(self.cut.len() as u64);
        for aid in &self.cut {
            out.write_identity(aid.as_identity());
        }
        out.write_uvarint(self.overlay.len() as u64);
        for aid in &self.overlay {
            out.write_identity(aid.as_identity());
        }
        match self.valid_at {
            Some(ts) => {
                out.write_u8(1);
                out.write_i64_le(ts);
            }
            None => out.write_u8(0),
        }
        out.write_identity(self.policy.as_identity());
        out.write_u8(u8::from(self.read_only));
    }

    pub fn decode_from(reader: &mut ByteReader<'_>) -> Result<Self, CodecError> {
        let fid = FrameId::from_identity(reader.read_identity()?);
        let base = match reader.read_u8()? {
            0 => None,
            1 => Some(FrameId::from_identity(reader.read_identity()?)),
            other => {
                return Err(CodecError::InvalidTag {
                    context: "frame_base_opt",
                    tag: other,
                });
            }
        };
        let cut_len =
            usize::try_from(reader.read_uvarint()?).map_err(|_| CodecError::LengthOverflow)?;
        reader.checked_capacity(cut_len, 16)?;
        let mut cut = Vec::with_capacity(cut_len);
        for _ in 0..cut_len {
            cut.push(AssertionId::from_identity(reader.read_identity()?));
        }
        let overlay_len =
            usize::try_from(reader.read_uvarint()?).map_err(|_| CodecError::LengthOverflow)?;
        reader.checked_capacity(overlay_len, 16)?;
        let mut overlay = Vec::with_capacity(overlay_len);
        for _ in 0..overlay_len {
            overlay.push(AssertionId::from_identity(reader.read_identity()?));
        }
        let valid_at = match reader.read_u8()? {
            0 => None,
            1 => Some(reader.read_i64_le()?),
            other => {
                return Err(CodecError::InvalidTag {
                    context: "frame_valid_at_opt",
                    tag: other,
                });
            }
        };
        let policy = PolicyId::from_identity(reader.read_identity()?);
        let read_only = match reader.read_u8()? {
            0 => false,
            1 => true,
            other => {
                return Err(CodecError::InvalidTag {
                    context: "frame_read_only",
                    tag: other,
                });
            }
        };
        Ok(Self {
            fid,
            base,
            cut,
            overlay,
            valid_at,
            policy,
            read_only,
        })
    }
}

/// Atomic database state manifest persisted in `manifest-<gen>.axman`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub db_id: Identity,
    pub generation: u64,
    pub checkpoint_lsn: u64,
    pub wal_epoch: u32,
    pub next_segment_id: u64,
    pub segments: Vec<u64>,
    pub frames: Vec<FrameDescriptor>,
}

impl Manifest {
    pub fn initial(db_id: Identity) -> Self {
        Self {
            db_id,
            generation: 1,
            checkpoint_lsn: 0,
            wal_epoch: 1,
            next_segment_id: 1,
            segments: Vec::new(),
            frames: Vec::new(),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut body = ByteWriter::new();
        body.write_bytes(&MANIFEST_MAGIC);
        body.write_u16_le(MANIFEST_VERSION);
        body.write_u16_le(0); // reserved flags
        body.write_identity(self.db_id);
        body.write_u64_le(self.generation);
        body.write_u64_le(self.checkpoint_lsn);
        body.write_u32_le(self.wal_epoch);
        body.write_u64_le(self.next_segment_id);
        body.write_uvarint(self.segments.len() as u64);
        for &seg_id in &self.segments {
            body.write_u64_le(seg_id);
        }
        body.write_uvarint(self.frames.len() as u64);
        for frame in &self.frames {
            frame.encode_into(&mut body);
        }
        let body_bytes = body.into_bytes();
        let crc = crc32c(&body_bytes);

        let mut out = ByteWriter::with_capacity(body_bytes.len() + 4);
        out.write_bytes(&body_bytes);
        out.write_u32_le(crc);
        out.into_bytes()
    }

    pub fn decode(input: &[u8]) -> Result<Self, CodecError> {
        if input.len() < 4 {
            return Err(CodecError::UnexpectedEof {
                needed: 4,
                remaining: input.len(),
            });
        }
        let body_slice = &input[..input.len() - 4];
        let stored_crc = u32::from_le_bytes(
            input[input.len() - 4..]
                .try_into()
                .expect("4 trailing bytes"),
        );
        let computed = crc32c(body_slice);
        if stored_crc != computed {
            return Err(CodecError::ChecksumMismatch {
                expected: computed,
                found: stored_crc,
            });
        }

        let mut reader = ByteReader::new(body_slice);
        let magic = reader.read_exact::<4>()?;
        if magic != MANIFEST_MAGIC {
            return Err(CodecError::InvalidMagic {
                expected: MANIFEST_MAGIC,
                found: magic,
            });
        }
        let version = reader.read_u16_le()?;
        if version != MANIFEST_VERSION {
            return Err(CodecError::UnsupportedVersion {
                expected: MANIFEST_VERSION,
                found: version,
            });
        }
        let _flags = reader.read_u16_le()?;
        let db_id = reader.read_identity()?;
        let generation = reader.read_u64_le()?;
        let checkpoint_lsn = reader.read_u64_le()?;
        let wal_epoch = reader.read_u32_le()?;
        let next_segment_id = reader.read_u64_le()?;

        let seg_count =
            usize::try_from(reader.read_uvarint()?).map_err(|_| CodecError::LengthOverflow)?;
        reader.checked_capacity(seg_count, 8)?;
        let mut segments = Vec::with_capacity(seg_count);
        let mut seen_segs = std::collections::BTreeSet::new();
        for _ in 0..seg_count {
            let seg_id = reader.read_u64_le()?;
            if !seen_segs.insert(seg_id) {
                return Err(CodecError::NonCanonicalOrder {
                    context: "manifest_segments",
                });
            }
            segments.push(seg_id);
        }

        let frame_count =
            usize::try_from(reader.read_uvarint()?).map_err(|_| CodecError::LengthOverflow)?;
        reader.checked_capacity(frame_count, 36)?;
        let mut frames = Vec::with_capacity(frame_count);
        let mut seen_frames = std::collections::BTreeSet::new();
        for _ in 0..frame_count {
            let desc = FrameDescriptor::decode_from(&mut reader)?;
            if !seen_frames.insert(desc.fid) {
                return Err(CodecError::NonCanonicalOrder {
                    context: "manifest_frames",
                });
            }
            frames.push(desc);
        }
        reader.finish_exact()?;

        Ok(Self {
            db_id,
            generation,
            checkpoint_lsn,
            wal_epoch,
            next_segment_id,
            segments,
            frames,
        })
    }
}

/// Writes `manifest` to `manifest-<gen>.axman` atomically via temp-file -> `sync_file` ->
/// `rename` -> `sync_dir`, then removes obsolete older manifest generations.
pub fn write_manifest<V: Vfs>(vfs: &V, manifest: &Manifest) -> Result<(), StorageError> {
    let encoded = manifest.encode();
    let tmp_name = manifest_tmp_filename(manifest.generation);
    let final_name = manifest_filename(manifest.generation);

    vfs.write_all(&tmp_name, &encoded)?;
    vfs.sync_file(&tmp_name)?;
    vfs.rename(&tmp_name, &final_name)?;
    vfs.sync_dir()?;

    // Prune older generations strictly after the new manifest is durable.
    for name in vfs.list_dir()? {
        if let Some(generation) = parse_manifest_generation(&name)
            && generation < manifest.generation
        {
            let _ = vfs.remove(&name);
        }
    }
    let _ = vfs.sync_dir();
    Ok(())
}

/// Scans `vfs` in descending generation order, skipping `.tmp` and corrupt files,
/// returning the highest valid `Manifest` (or `None` if no valid manifest exists yet).
pub fn load_latest_manifest<V: Vfs>(vfs: &V) -> Result<Option<Manifest>, StorageError> {
    let mut candidates: Vec<(u64, String)> = vfs
        .list_dir()?
        .into_iter()
        .filter_map(|name| parse_manifest_generation(&name).map(|g| (g, name)))
        .collect();
    candidates.sort_by_key(|a| std::cmp::Reverse(a.0));

    let has_candidates = !candidates.is_empty();
    for (gen_from_name, name) in candidates {
        let Ok(bytes) = vfs.read_all(&name) else {
            continue;
        };
        let Ok(manifest) = Manifest::decode(&bytes) else {
            continue;
        };
        if manifest.generation != gen_from_name {
            continue;
        }
        return Ok(Some(manifest));
    }
    if has_candidates {
        return Err(StorageError::CorruptManifest(
            "all existing .axman manifest file(s) failed validation".to_owned(),
        ));
    }
    Ok(None)
}
