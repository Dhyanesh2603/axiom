//! Content-addressed `.axblob` storage backed by pure-Rust SHA-256 and per-chunk CRC32C.

use std::collections::HashSet;

use axiom_codec::{ByteReader, ByteWriter, crc32c, hex_decode_32, hex_encode, sha256};

use crate::error::StorageError;
use crate::vfs::Vfs;

pub const BLOB_MAGIC: [u8; 4] = *b"AXBL";
pub const BLOB_VERSION: u16 = 1;
pub const BLOB_HEADER_LEN: usize = 56;
pub const DEFAULT_BLOB_CHUNK_SIZE: u32 = 64 * 1024;
pub const DEFAULT_INLINE_BLOB_THRESHOLD: usize = 4 * 1024;

/// Metadata returned by [`BlobStore::put`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlobMeta {
    pub sha256: [u8; 32],
    pub byte_len: u64,
    pub chunk_size: u32,
    pub chunk_count: u32,
    pub deduplicated: bool,
}

/// Summary returned by [`BlobStore::gc_sweep`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlobGcReport {
    pub deleted_blobs: usize,
    pub reclaimed_bytes: u64,
    pub retained_blobs: usize,
}

/// Returns the canonical filename for a content-addressed `.axblob` object.
pub fn blob_filename(hash: &[u8; 32]) -> String {
    format!("blob_{}.axblob", hex_encode(hash))
}

fn parse_blob_filename(name: &str) -> Option<[u8; 32]> {
    let rest = name.strip_prefix("blob_")?;
    let hex = rest.strip_suffix(".axblob")?;
    hex_decode_32(hex).ok()
}

/// Content-addressed blob store layered directly over any [`Vfs`] implementation.
#[derive(Debug, Clone)]
pub struct BlobStore<V: Vfs> {
    vfs: V,
}

impl<V: Vfs> BlobStore<V> {
    pub fn new(vfs: V) -> Self {
        Self { vfs }
    }

    /// Returns `true` if a blob file with digest `hash` exists in the backing `Vfs`.
    pub fn exists(&self, hash: &[u8; 32]) -> bool {
        self.vfs.exists(&blob_filename(hash))
    }

    /// Atomically stores `data` into a chunked, CRC32C-verified `.axblob` file.
    ///
    /// Deduplicates automatically when a valid blob with the same SHA-256 already exists.
    pub fn put(&self, data: &[u8], chunk_size: u32) -> Result<BlobMeta, StorageError> {
        let digest = sha256(data);
        let hex = hex_encode(&digest);
        if chunk_size == 0 {
            return Err(StorageError::CorruptBlob {
                sha256: hex,
                reason: "chunk_size must be > 0".to_owned(),
            });
        }

        let name = blob_filename(&digest);
        let chunk_sz = chunk_size as usize;
        let chunk_count_usize = if data.is_empty() {
            0
        } else {
            data.len().div_ceil(chunk_sz)
        };
        let chunk_count =
            u32::try_from(chunk_count_usize).map_err(|_| StorageError::CorruptBlob {
                sha256: hex.clone(),
                reason: "chunk count exceeds u32::MAX".to_owned(),
            })?;

        if self.vfs.exists(&name)
            && self.get(&digest).is_ok()
            && let Ok(existing_bytes) = self.vfs.read_all(&name)
            && existing_bytes.len() >= BLOB_HEADER_LEN
        {
            let existing_chunk_size =
                u32::from_le_bytes(existing_bytes[8..12].try_into().expect("4 bytes"));
            let existing_chunk_count =
                u32::from_le_bytes(existing_bytes[52..56].try_into().expect("4 bytes"));
            return Ok(BlobMeta {
                sha256: digest,
                byte_len: data.len() as u64,
                chunk_size: existing_chunk_size,
                chunk_count: existing_chunk_count,
                deduplicated: true,
            });
        }

        let mut writer = ByteWriter::with_capacity(
            BLOB_HEADER_LEN + data.len() + chunk_count_usize.saturating_mul(8),
        );
        writer.write_bytes(&BLOB_MAGIC);
        writer.write_u16_le(BLOB_VERSION);
        writer.write_u16_le(0); // flags
        writer.write_u32_le(chunk_size);
        writer.write_u64_le(data.len() as u64);
        writer.write_bytes(&digest);
        writer.write_u32_le(chunk_count);

        for chunk in data.chunks(chunk_sz) {
            let chunk_len = u32::try_from(chunk.len()).map_err(|_| StorageError::CorruptBlob {
                sha256: hex.clone(),
                reason: "chunk length exceeds u32::MAX".to_owned(),
            })?;
            writer.write_u32_le(chunk_len);
            writer.write_bytes(chunk);
            writer.write_u32_le(crc32c(chunk));
        }

        let tmp = format!("{name}.tmp");
        let bytes = writer.into_bytes();
        self.vfs.write_all(&tmp, &bytes)?;
        self.vfs.sync_file(&tmp)?;
        self.vfs.rename(&tmp, &name)?;
        self.vfs.sync_dir()?;

        Ok(BlobMeta {
            sha256: digest,
            byte_len: data.len() as u64,
            chunk_size,
            chunk_count,
            deduplicated: false,
        })
    }

    /// Loads, CRC32C-checks every chunk, and verifies the full SHA-256 of `hash`.
    pub fn get(&self, hash: &[u8; 32]) -> Result<Vec<u8>, StorageError> {
        let hex = hex_encode(hash);
        let name = blob_filename(hash);
        let raw = self.vfs.read_all(&name)?;
        if raw.len() < BLOB_HEADER_LEN {
            return Err(StorageError::CorruptBlob {
                sha256: hex,
                reason: format!("blob shorter than {BLOB_HEADER_LEN}-byte header"),
            });
        }

        let mut reader = ByteReader::new(&raw);
        let magic = reader.read_exact::<4>()?;
        if magic != BLOB_MAGIC {
            return Err(StorageError::CorruptBlob {
                sha256: hex,
                reason: format!("invalid blob magic: {magic:?}"),
            });
        }
        let version = reader.read_u16_le()?;
        if version != BLOB_VERSION {
            return Err(StorageError::CorruptBlob {
                sha256: hex,
                reason: format!("unsupported blob version: {version}"),
            });
        }
        let _flags = reader.read_u16_le()?;
        let chunk_size = reader.read_u32_le()?;
        if chunk_size == 0 {
            return Err(StorageError::CorruptBlob {
                sha256: hex,
                reason: "header chunk_size is zero".to_owned(),
            });
        }
        let total_len = reader.read_u64_le()?;
        let header_hash = reader.read_exact::<32>()?;
        if header_hash != *hash {
            return Err(StorageError::CorruptBlob {
                sha256: hex,
                reason: "header SHA-256 does not match requested digest".to_owned(),
            });
        }
        let chunk_count = reader.read_u32_le()?;

        let cap = usize::try_from(total_len).map_err(|_| StorageError::CorruptBlob {
            sha256: hex.clone(),
            reason: "blob length overflows usize".to_owned(),
        })?;
        if cap > reader.remaining() {
            return Err(StorageError::CorruptBlob {
                sha256: hex,
                reason: format!(
                    "header total_len {cap} exceeds remaining {} bytes",
                    reader.remaining()
                ),
            });
        }
        let expected_chunks = if total_len == 0 {
            0u64
        } else {
            total_len.div_ceil(u64::from(chunk_size))
        };
        if u64::from(chunk_count) != expected_chunks {
            return Err(StorageError::CorruptBlob {
                sha256: hex,
                reason: format!(
                    "header chunk_count {chunk_count} does not match expected {expected_chunks}"
                ),
            });
        }
        let mut out = Vec::with_capacity(cap);
        for chunk_idx in 0..chunk_count {
            let chunk_len = reader.read_u32_le()? as usize;
            if chunk_len > chunk_size as usize {
                return Err(StorageError::CorruptBlob {
                    sha256: hex,
                    reason: format!(
                        "chunk {chunk_idx} length {chunk_len} exceeds chunk_size {chunk_size}"
                    ),
                });
            }
            let chunk = reader.read_slice(chunk_len)?;
            let expected_crc = reader.read_u32_le()?;
            let actual_crc = crc32c(chunk);
            if actual_crc != expected_crc {
                return Err(StorageError::CorruptBlob {
                    sha256: hex,
                    reason: format!(
                        "chunk {chunk_idx} CRC32C mismatch: expected 0x{expected_crc:08x}, found 0x{actual_crc:08x}"
                    ),
                });
            }
            out.extend_from_slice(chunk);
        }
        reader.finish_exact()?;

        if out.len() as u64 != total_len {
            return Err(StorageError::CorruptBlob {
                sha256: hex,
                reason: format!(
                    "decoded byte length {} does not match header total_len {total_len}",
                    out.len()
                ),
            });
        }
        let actual_hash = sha256(&out);
        if actual_hash != *hash {
            return Err(StorageError::CorruptBlob {
                sha256: hex,
                reason: format!("SHA-256 mismatch: computed {}", hex_encode(&actual_hash)),
            });
        }

        Ok(out)
    }

    /// Removes all `.axblob` files whose SHA-256 is not present in `live_hashes`.
    pub fn gc_sweep(&self, live_hashes: &HashSet<[u8; 32]>) -> Result<BlobGcReport, StorageError> {
        let mut deleted_blobs = 0usize;
        let mut reclaimed_bytes = 0u64;
        let mut retained_blobs = 0usize;

        for name in self.vfs.list_dir()? {
            let Some(hash) = parse_blob_filename(&name) else {
                continue;
            };
            if live_hashes.contains(&hash) {
                retained_blobs += 1;
            } else {
                let bytes = self.vfs.file_len(&name).unwrap_or(0);
                self.vfs.remove(&name)?;
                deleted_blobs += 1;
                reclaimed_bytes = reclaimed_bytes.saturating_add(bytes);
            }
        }
        if deleted_blobs > 0 {
            self.vfs.sync_dir()?;
        }

        Ok(BlobGcReport {
            deleted_blobs,
            reclaimed_bytes,
            retained_blobs,
        })
    }
}
