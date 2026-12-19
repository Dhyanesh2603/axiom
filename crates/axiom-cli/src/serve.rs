//! `axiom serve <dir> [--addr 127.0.0.1:7420] [--db-id <label>]` — starts the `AXNP` v1 TCP server.

use axiom_concurrency::ConcurrentAxiom;
use axiom_core::Identity;
use axiom_engine::EngineConfig;
use axiom_net::AxiomServer;
use axiom_storage::{OsVfs, load_latest_manifest};

pub fn run_serve(dir: &str, addr: &str, db_id_label: Option<&str>) -> Result<(), String> {
    let vfs = OsVfs::open(dir).map_err(|e| format!("open dir '{dir}': {e}"))?;
    let db_id = match db_id_label {
        Some(label) => Identity::from_label(label),
        None => match load_latest_manifest(&vfs).map_err(|e| format!("read manifest: {e}"))? {
            Some(m) => m.db_id,
            None => Identity::from_label("db:axiom-server"),
        },
    };
    let db = ConcurrentAxiom::open(vfs, EngineConfig::new(db_id))
        .map_err(|e| format!("open concurrent engine: {e}"))?;
    let server = AxiomServer::bind(addr, db).map_err(|e| format!("bind '{addr}': {e}"))?;
    println!(
        "Axiom AXNP v1 server listening on {} (db_id={db_id})",
        server.local_addr()
    );
    println!("Press Ctrl+C to shut down.");
    loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
    }
}
