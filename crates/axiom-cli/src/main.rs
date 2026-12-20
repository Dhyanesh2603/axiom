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

struct ParsedFlags {
    values: Vec<(String, String)>,
    bools: Vec<String>,
}

impl ParsedFlags {
    fn parse(args: &[String], value_flags: &[&str], bool_flags: &[&str]) -> Result<Self, String> {
        let mut values = Vec::new();
        let mut bools = Vec::new();
        let mut i = 0;
        while i < args.len() {
            let arg = args[i].as_str();
            if value_flags.contains(&arg) {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| format!("missing value for {arg}"))?;
                values.push((arg.to_owned(), val.clone()));
                i += 2;
            } else if bool_flags.contains(&arg) {
                bools.push(arg.to_owned());
                i += 1;
            } else {
                return Err(format!("unexpected argument or unknown flag '{arg}'"));
            }
        }
        Ok(Self { values, bools })
    }

    fn get(&self, flag: &str) -> Option<&str> {
        self.values
            .iter()
            .rev()
            .find(|(k, _)| k == flag)
            .map(|(_, v)| v.as_str())
    }

    fn has(&self, flag: &str) -> bool {
        self.bools.iter().any(|k| k == flag)
    }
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
            ParsedFlags::parse(&args[2..], &[], &[])?;
            inspect::run_inspect(dir)
        }
        "verify" => {
            let dir = args
                .get(1)
                .ok_or_else(|| "usage: axiom verify <dir> [--db-id <label>]".to_owned())?;
            let flags = ParsedFlags::parse(&args[2..], &["--db-id"], &[])?;
            verify::run_verify(dir, flags.get("--db-id"))
        }
        "profile" => {
            let dir = args
                .get(1)
                .ok_or_else(|| "usage: axiom profile <dir> [--db-id <label>]".to_owned())?;
            let flags = ParsedFlags::parse(&args[2..], &["--db-id"], &[])?;
            profile::run_profile(dir, flags.get("--db-id"))
        }
        "compact" => {
            let dir = args
                .get(1)
                .ok_or_else(|| "usage: axiom compact <dir> [--db-id <label>]".to_owned())?;
            let flags = ParsedFlags::parse(&args[2..], &["--db-id"], &[])?;
            compact::run_compact(dir, flags.get("--db-id"))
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
                    let flags = ParsedFlags::parse(&args[4..], &["--db-id"], &[])?;
                    blob::run_blob_put(dir, file, flags.get("--db-id"))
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
                    let flags = ParsedFlags::parse(&args[5..], &["--db-id"], &[])?;
                    blob::run_blob_get(dir, hex, out, flags.get("--db-id"))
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
            let flags = ParsedFlags::parse(&args[2..], &["--addr", "--db-id"], &[])?;
            let addr = flags.get("--addr").unwrap_or("127.0.0.1:7420");
            serve::run_serve(dir, addr, flags.get("--db-id"))
        }
        "studio" => {
            let dir = args.get(1).ok_or_else(|| {
                "usage: axiom studio <dir> [--addr 127.0.0.1:7421] [--db-id <label>] [--demo]"
                    .to_owned()
            })?;
            let flags = ParsedFlags::parse(&args[2..], &["--addr", "--db-id"], &["--demo"])?;
            let addr = flags.get("--addr").unwrap_or("127.0.0.1:7421");
            studio::run_studio(dir, addr, flags.get("--db-id"), flags.has("--demo"))
        }
        "query" => {
            let dir = args
                .get(1)
                .ok_or_else(|| "usage: axiom query <dir> \"<AQL>\" [--db-id <label>]".to_owned())?;
            let aql = args
                .get(2)
                .ok_or_else(|| "usage: axiom query <dir> \"<AQL>\" [--db-id <label>]".to_owned())?;
            let flags = ParsedFlags::parse(&args[3..], &["--db-id"], &[])?;
            query::run_query(dir, aql, flags.get("--db-id"))
        }
        "repl" => {
            let dir = args
                .get(1)
                .ok_or_else(|| "usage: axiom repl <dir> [--db-id <label>]".to_owned())?;
            let flags = ParsedFlags::parse(&args[2..], &["--db-id"], &[])?;
            repl::run_repl(dir, flags.get("--db-id"))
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
            let flags = ParsedFlags::parse(&args[4..], &["--db-id"], &[])?;
            sync::run_sync(dir, remote, frame, flags.get("--db-id"))
        }
        "bench" => {
            let flags = ParsedFlags::parse(&args[1..], &["--count", "--mode"], &[])?;
            let count = match flags.get("--count") {
                Some(raw) => raw
                    .parse::<usize>()
                    .map_err(|_| format!("invalid --count value: {raw}"))?,
                None => 1_000,
            };
            let mode = flags.get("--mode").unwrap_or("mem");
            let use_os_vfs = match mode {
                "mem" => false,
                "os" => true,
                other => return Err(format!("invalid --mode value '{other}' (expected mem|os)")),
            };
            bench::run_bench(count, use_os_vfs)
        }
        "sim" => {
            let flags = ParsedFlags::parse(&args[1..], &["--seeds", "--steps"], &[])?;
            let seeds = match flags.get("--seeds") {
                Some(raw) => raw
                    .parse::<u64>()
                    .map_err(|_| format!("invalid --seeds value: {raw}"))?,
                None => 100,
            };
            let steps = match flags.get("--steps") {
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
