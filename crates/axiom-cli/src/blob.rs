//! `axiom blob put|get` — content-addressed `.axblob` storage CLI commands.

use std::fs;

use axiom_codec::{hex_decode_32, hex_encode};
use axiom_core::Identity;
use axiom_engine::{AxiomEngine, EngineConfig};
use axiom_storage::{DEFAULT_BLOB_CHUNK_SIZE, OsVfs, load_latest_manifest};

fn open_engine(dir: &str, db_id_label: Option<&str>) -> Result<AxiomEngine<OsVfs>, String> {
    let vfs = OsVfs::open(dir).map_err(|e| format!("open dir '{dir}': {e}"))?;
    let manifest = load_latest_manifest(&vfs)
        .map_err(|e| format!("read manifest: {e}"))?
        .ok_or_else(|| format!("no valid manifest found in '{dir}'"))?;
    let db_id = match db_id_label {
        Some(label) => Identity::from_label(label),
        None => manifest.db_id,
    };
    AxiomEngine::open(vfs, EngineConfig::new(db_id)).map_err(|e| format!("open engine: {e}"))
}

pub fn run_blob_put(dir: &str, input_file: &str, db_id_label: Option<&str>) -> Result<(), String> {
    let engine = open_engine(dir, db_id_label)?;
    let bytes = fs::read(input_file).map_err(|e| format!("read '{input_file}': {e}"))?;
    let meta = engine
        .storage()
        .blob_store()
        .put(&bytes, DEFAULT_BLOB_CHUNK_SIZE)
        .map_err(|e| format!("store blob: {e}"))?;
    println!("sha256       : {}", hex_encode(&meta.sha256));
    println!("byte_len     : {}", meta.byte_len);
    println!("chunk_size   : {}", meta.chunk_size);
    println!("chunk_count  : {}", meta.chunk_count);
    println!("deduplicated : {}", meta.deduplicated);
    Ok(())
}

pub fn run_blob_get(
    dir: &str,
    sha256_hex: &str,
    out_file: &str,
    db_id_label: Option<&str>,
) -> Result<(), String> {
    let engine = open_engine(dir, db_id_label)?;
    let hash = hex_decode_32(sha256_hex).map_err(|e| format!("invalid sha256 hex: {e}"))?;
    let bytes = engine
        .storage()
        .blob_store()
        .get(&hash)
        .map_err(|e| format!("read blob: {e}"))?;
    fs::write(out_file, &bytes).map_err(|e| format!("write '{out_file}': {e}"))?;
    println!("restored {} bytes to {out_file}", bytes.len());
    Ok(())
}
