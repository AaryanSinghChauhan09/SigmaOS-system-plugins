#![forbid(unsafe_code)]
// SPDX-License-Identifier: GPL-3.0-or-later
//! sigmaos-system-plugins — plugin discovery and registry CLI.

use std::process::ExitCode;
use system_plugins as lib;

fn usage() -> ! {
    eprintln!("usage: sigmaos-system-plugins <cmd> [args]");
    eprintln!("  scan [dir...]       discover manifests (default plugin dirs)");
    eprintln!("  resolve [dir...]    resolve load order + diagnostics");
    eprintln!("  report [dir...]     human-readable registry report");
    std::process::exit(2);
}

fn dirs_from(args: &[String]) -> Vec<std::path::PathBuf> {
    if args.is_empty() {
        lib::default_dirs()
    } else {
        args.iter().map(std::path::PathBuf::from).collect()
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        usage();
    }
    let cmd = args[0].as_str();
    let dirs = dirs_from(&args[1..]);
    match cmd {
        "scan" => match lib::discover(&dirs) {
            Ok(ms) => {
                for m in &ms {
                    println!(
                        "{:<7} {:<20} v{:<10} {}  ({})",
                        if m.is_valid() { "ok" } else { "bad" },
                        m.name,
                        m.version,
                        m.description,
                        m.source.display()
                    );
                }
                eprintln!("{} manifests", ms.len());
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        "resolve" => match lib::discover(&dirs) {
            Ok(ms) => {
                let reg = lib::resolve(&ms);
                for n in &reg.load_order {
                    println!("{n}");
                }
                for w in &reg.warnings {
                    eprintln!("warn: {w}");
                }
                for e in &reg.errors {
                    eprintln!("err:  {e}");
                }
                if reg.errors.is_empty() {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                }
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        "report" => match lib::discover(&dirs) {
            Ok(ms) => {
                let reg = lib::resolve(&ms);
                print!("{}", lib::render_report(&reg, &ms));
                if reg.errors.is_empty() {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                }
            }
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::FAILURE
            }
        },
        _ => usage(),
    }
}
