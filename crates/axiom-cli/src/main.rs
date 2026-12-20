//! Developer CLI (`axiom`) for inspecting, verifying, benchmarking, and simulating Axiom stores.

mod bench;
mod blob;
mod compact;
mod inspect;
mod profile;
mod query;
mod repl;
mod serve;
mod sim;
mod studio;
mod sync;
mod verify;

use std::env;
use std::process::ExitCode;

fn print_usage() {
    eprintln!("Axiom CLI v{}", env!("CARGO_PKG_VERSION"));
    eprintln!("Usage:");
    eprintln!("  axiom inspect <dir>");
    eprintln!("  axiom verify <dir> [--db-id <label>]");
    eprintln!("  axiom profile <dir> [--db-id <label>]");
    eprintln!("  axiom compact <dir> [--db-id <label>]");
    eprintln!("  axiom blob put <dir> <file> [--db-id <label>]");
    eprintln!("  axiom blob get <dir> <sha256_hex> <out_file> [--db-id <label>]");
    eprintln!("  axiom query <dir> \"<AQL>\" [--db-id <label>]");
    eprintln!("  axiom repl <dir> [--db-id <label>]");
    eprintln!("  axiom serve <dir> [--addr 127.0.0.1:7420] [--db-id <label>]");
    eprintln!("  axiom studio <dir> [--addr 127.0.0.1:7421] [--db-id <label>] [--demo]");
    eprintln!("  axiom sync <dir> <remote_addr> <frame> [--db-id <label>]");
    eprintln!("  axiom bench [--count <n>] [--mode mem|os]");
    eprintln!("  axiom sim [--seeds <n>] [--steps <n>]");
    eprintln!("  axiom --help");
}

fn parse_flag_value(args: &[String], flag: &str) -> Result<Option<String>, String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == flag {
            let val = args
                .get(i + 1)
                .ok_or_else(|| format!("missing value for {flag}"))?;
            return Ok(Some(val.clone()));
        }
        i += 1;
    }
    Ok(None)
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() || args[0] == "--help" || args[0] == "-h" {
        print_usage();
        return Ok(());
    }

    match args[0].as_str() {
        "inspect" => {
            let dir = args
                .get(1)
                .ok_or_else(|| "usage: axiom inspect <dir>".to_owned())?;
            inspect::run_inspect(dir)
        }
        "verify" => {
            let dir = args
                .get(1)
                .ok_or_else(|| "usage: axiom verify <dir> [--db-id <label>]".to_owned())?;
            let db_id_label = parse_flag_value(&args[2..], "--db-id")?;
            verify::run_verify(dir, db_id_label.as_deref())
        }
        "profile" => {
            let dir = args
                .get(1)
                .ok_or_else(|| "usage: axiom profile <dir> [--db-id <label>]".to_owned())?;
            let db_id_label = parse_flag_value(&args[2..], "--db-id")?;
            profile::run_profile(dir, db_id_label.as_deref())
        }
        "compact" => {
            let dir = args
                .get(1)
                .ok_or_else(|| "usage: axiom compact <dir> [--db-id <label>]".to_owned())?;
            let db_id_label = parse_flag_value(&args[2..], "--db-id")?;
            compact::run_compact(dir, db_id_label.as_deref())
        }
        "blob" => {
            let sub = args
                .get(1)
                .map(String::as_str)
                .ok_or_else(|| "usage: axiom blob <put|get> ... (try --help)".to_owned())?;
            match sub {
                "put" => {
                    let dir = args.get(2).ok_or_else(|| {
                        "usage: axiom blob put <dir> <file> [--db-id <label>]".to_owned()
                    })?;
                    let file = args.get(3).ok_or_else(|| {
                        "usage: axiom blob put <dir> <file> [--db-id <label>]".to_owned()
                    })?;
                    let db_id_label = parse_flag_value(&args[4..], "--db-id")?;
                    blob::run_blob_put(dir, file, db_id_label.as_deref())
                }
                "get" => {
                    let dir = args.get(2).ok_or_else(|| {
                        "usage: axiom blob get <dir> <sha256_hex> <out_file> [--db-id <label>]"
                            .to_owned()
                    })?;
                    let hex = args.get(3).ok_or_else(|| {
                        "usage: axiom blob get <dir> <sha256_hex> <out_file> [--db-id <label>]"
                            .to_owned()
                    })?;
                    let out = args.get(4).ok_or_else(|| {
                        "usage: axiom blob get <dir> <sha256_hex> <out_file> [--db-id <label>]"
                            .to_owned()
                    })?;
                    let db_id_label = parse_flag_value(&args[5..], "--db-id")?;
                    blob::run_blob_get(dir, hex, out, db_id_label.as_deref())
                }
                other => Err(format!(
                    "unknown blob subcommand '{other}' (expected put|get)"
                )),
            }
        }
        "serve" => {
            let dir = args.get(1).ok_or_else(|| {
                "usage: axiom serve <dir> [--addr 127.0.0.1:7420] [--db-id <label>]".to_owned()
            })?;
            let addr = parse_flag_value(&args[2..], "--addr")?
                .unwrap_or_else(|| "127.0.0.1:7420".to_owned());
            let db_id_label = parse_flag_value(&args[2..], "--db-id")?;
            serve::run_serve(dir, &addr, db_id_label.as_deref())
        }
        "studio" => {
            let dir = args.get(1).ok_or_else(|| {
                "usage: axiom studio <dir> [--addr 127.0.0.1:7421] [--db-id <label>] [--demo]"
                    .to_owned()
            })?;
            let addr = parse_flag_value(&args[2..], "--addr")?
                .unwrap_or_else(|| "127.0.0.1:7421".to_owned());
            let db_id_label = parse_flag_value(&args[2..], "--db-id")?;
            let demo = args[2..].iter().any(|a| a == "--demo");
            studio::run_studio(dir, &addr, db_id_label.as_deref(), demo)
        }
        "query" => {
            let dir = args
                .get(1)
                .ok_or_else(|| "usage: axiom query <dir> \"<AQL>\" [--db-id <label>]".to_owned())?;
            let aql = args
                .get(2)
                .ok_or_else(|| "usage: axiom query <dir> \"<AQL>\" [--db-id <label>]".to_owned())?;
            let db_id_label = parse_flag_value(&args[3..], "--db-id")?;
            query::run_query(dir, aql, db_id_label.as_deref())
        }
        "repl" => {
            let dir = args
                .get(1)
                .ok_or_else(|| "usage: axiom repl <dir> [--db-id <label>]".to_owned())?;
            let db_id_label = parse_flag_value(&args[2..], "--db-id")?;
            repl::run_repl(dir, db_id_label.as_deref())
        }
        "sync" => {
            let dir = args.get(1).ok_or_else(|| {
                "usage: axiom sync <dir> <remote_addr> <frame> [--db-id <label>]".to_owned()
            })?;
            let remote = args.get(2).ok_or_else(|| {
                "usage: axiom sync <dir> <remote_addr> <frame> [--db-id <label>]".to_owned()
            })?;
            let frame = args.get(3).ok_or_else(|| {
                "usage: axiom sync <dir> <remote_addr> <frame> [--db-id <label>]".to_owned()
            })?;
            let db_id_label = parse_flag_value(&args[4..], "--db-id")?;
            sync::run_sync(dir, remote, frame, db_id_label.as_deref())
        }
        "bench" => {
            let count = match parse_flag_value(&args[1..], "--count")? {
                Some(raw) => raw
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --count value: {raw}"))?,
                None => 1_000,
            };
            let mode = parse_flag_value(&args[1..], "--mode")?.unwrap_or_else(|| "mem".to_owned());
            let use_os_vfs = match mode.as_str() {
                "mem" => false,
                "os" => true,
                other => return Err(format!("invalid --mode value '{other}' (expected mem|os)")),
            };
            bench::run_bench(count, use_os_vfs)
        }
        "sim" => {
            let seeds = match parse_flag_value(&args[1..], "--seeds")? {
                Some(raw) => raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --seeds value: {raw}"))?,
                None => 100,
            };
            let steps = match parse_flag_value(&args[1..], "--steps")? {
                Some(raw) => raw
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --steps value: {raw}"))?,
                None => 50,
            };
            sim::run_sim_cli(seeds, steps)
        }
        other => Err(format!("unknown subcommand '{other}' (try --help)")),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
