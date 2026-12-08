use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
usage: xsymbols index [--input] <path>... --out <store_dir>
       xsymbols inspect <memgraph | dSYM | macho | sym | store_dir>
       xsymbols check [--memgraph] <file.memgraph> [--symbols <url|dir|file> ...]";

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Help,
    Index {
        inputs: Vec<PathBuf>,
        out_dir: PathBuf,
    },
    Inspect {
        target: PathBuf,
    },
    Check {
        memgraph: PathBuf,
        symbols: Vec<String>,
    },
}

fn parse_cli<I: IntoIterator<Item = String>>(args: I) -> Result<Command, String> {
    let mut it = args.into_iter();
    let Some(sub) = it.next() else {
        return Err(String::new());
    };
    match sub.as_str() {
        "-h" | "--help" | "help" => Ok(Command::Help),
        "index" => {
            let mut inputs = Vec::new();
            let mut out_dir: Option<PathBuf> = None;
            while let Some(arg) = it.next() {
                match arg.as_str() {
                    "-h" | "--help" => return Ok(Command::Help),
                    "-i" | "--input" => {
                        let v = it
                            .next()
                            .filter(|s| !s.is_empty() && !s.starts_with('-'))
                            .ok_or_else(|| "missing value for --input".to_string())?;
                        inputs.push(PathBuf::from(v));
                    }
                    "-o" | "--out" => {
                        let v = it
                            .next()
                            .filter(|s| !s.is_empty() && !s.starts_with('-'))
                            .ok_or_else(|| "missing value for --out".to_string())?;
                        out_dir = Some(PathBuf::from(v));
                    }
                    _ if arg.starts_with("--input=") => {
                        let v = &arg["--input=".len()..];
                        if v.is_empty() {
                            return Err("missing value for --input".into());
                        }
                        inputs.push(PathBuf::from(v));
                    }
                    _ if arg.starts_with("--out=") => {
                        let v = &arg["--out=".len()..];
                        if v.is_empty() {
                            return Err("missing value for --out".into());
                        }
                        out_dir = Some(PathBuf::from(v));
                    }
                    _ if !arg.starts_with('-') => {
                        inputs.push(PathBuf::from(arg));
                    }
                    _ => return Err(format!("unrecognized option '{arg}'")),
                }
            }
            if inputs.is_empty() {
                return Err("index requires at least one --input <path>".into());
            }
            let Some(out_dir) = out_dir else {
                return Err("index requires --out <store_dir>".into());
            };
            Ok(Command::Index { inputs, out_dir })
        }
        "inspect" => {
            let mut target: Option<PathBuf> = None;
            for arg in it {
                if arg == "-h" || arg == "--help" {
                    return Ok(Command::Help);
                }
                if arg.starts_with('-') {
                    return Err(format!("unrecognized option '{arg}'"));
                }
                if target.is_some() {
                    return Err("inspect accepts a single target path".into());
                }
                target = Some(PathBuf::from(arg));
            }
            let Some(target) = target else {
                return Err("inspect requires a target path".into());
            };
            Ok(Command::Inspect { target })
        }
        "check" => {
            let mut memgraph: Option<PathBuf> = None;
            let mut symbols: Vec<String> = Vec::new();
            while let Some(arg) = it.next() {
                match arg.as_str() {
                    "-h" | "--help" => return Ok(Command::Help),
                    "-m" | "--memgraph" => {
                        let v = it
                            .next()
                            .filter(|s| !s.is_empty() && !s.starts_with('-'))
                            .ok_or_else(|| "missing value for --memgraph".to_string())?;
                        memgraph = Some(PathBuf::from(v));
                    }
                    "-s" | "--symbols" | "--dsym" => {
                        let v = it
                            .next()
                            .filter(|s| !s.is_empty())
                            .ok_or_else(|| format!("missing value for {arg}"))?;
                        symbols.push(v);
                    }
                    _ if arg.starts_with("--memgraph=") => {
                        let v = &arg["--memgraph=".len()..];
                        if v.is_empty() {
                            return Err("missing value for --memgraph".into());
                        }
                        memgraph = Some(PathBuf::from(v));
                    }
                    _ if arg.starts_with("--symbols=") => {
                        let v = &arg["--symbols=".len()..];
                        if v.is_empty() {
                            return Err("missing value for --symbols".into());
                        }
                        symbols.push(v.to_string());
                    }
                    _ if arg.starts_with("--dsym=") => {
                        let v = &arg["--dsym=".len()..];
                        if v.is_empty() {
                            return Err("missing value for --dsym".into());
                        }
                        symbols.push(v.to_string());
                    }
                    _ if !arg.starts_with('-') && memgraph.is_none() => {
                        memgraph = Some(PathBuf::from(arg));
                    }
                    _ => return Err(format!("unrecognized option '{arg}'")),
                }
            }
            let Some(memgraph) = memgraph else {
                return Err("check requires --memgraph <file.memgraph>".into());
            };
            Ok(Command::Check { memgraph, symbols })
        }
        _ => Err(format!("unrecognized subcommand '{sub}'")),
    }
}

fn run_inspect(target: &Path) -> anyhow::Result<()> {
    if !target.exists() {
        anyhow::bail!("path does not exist: {}", target.display());
    }
    if target.is_dir() {
        let manifest = target.join("manifest.tsv");
        if manifest.is_file() {
            let text = std::fs::read_to_string(&manifest)?;
            let mut count = 0usize;
            let mut syms = 0usize;
            for l in text.lines() {
                if l.starts_with('#') || l.trim().is_empty() {
                    continue;
                }
                count += 1;
                if let Some(n) = l.split('\t').nth(3).and_then(|s| s.parse::<usize>().ok()) {
                    syms += n;
                }
                println!("{l}");
            }
            println!("Total indexed images: {count}, total symbols: {syms}");
            return Ok(());
        }
        // Check if it's a `.dSYM` bundle
        let dwarf_dir = target.join("Contents").join("Resources").join("DWARF");
        if dwarf_dir.is_dir() {
            for entry in std::fs::read_dir(dwarf_dir)?.flatten() {
                let imgs = xsym::extract_all_from_file(&entry.path(), &HashMap::new())?;
                for img in imgs {
                    println!(
                        "{}\t{}\tbundle={}\tsegs={}\tsymbols={}",
                        xsym::format_uuid_hex(&img.uuid),
                        img.name,
                        img.bundle_id.as_deref().unwrap_or("-"),
                        img.segments.len(),
                        img.symbols.len()
                    );
                }
            }
            return Ok(());
        }
        anyhow::bail!(
            "{} is a directory without manifest.tsv (use `xsymbols index` to build a symbol store)",
            target.display()
        );
    }

    let bytes = std::fs::read(target)?;
    if let Ok(owners) = xsym::formats::inspect_memgraph_owners(&bytes) {
        let mut with_syms = 0usize;
        for (uuid, path, tot, red) in &owners {
            let valid = tot.saturating_sub(*red);
            if valid > 0 {
                with_syms += 1;
            }
            println!(
                "{}\tsymbols={:<7}\tredacted={:<6}\t{}",
                xsym::format_uuid_hex(uuid),
                tot,
                red,
                path
            );
        }
        println!(
            "Summary: {with_syms}/{} owners carry valid archived symbols",
            owners.len()
        );
        return Ok(());
    }

    let imgs = xsym::extract_all_from_file(target, &HashMap::new())?;
    if imgs.is_empty() {
        anyhow::bail!("no symbols found in {}", target.display());
    }
    for img in imgs {
        println!(
            "{}\t{}\tbundle={}\tsegs={}\tsymbols={}",
            xsym::format_uuid_hex(&img.uuid),
            img.name,
            img.bundle_id.as_deref().unwrap_or("-"),
            img.segments.len(),
            img.symbols.len()
        );
    }
    Ok(())
}

fn run_check(memgraph: &Path, cli_symbols: &[String]) -> anyhow::Result<()> {
    let bytes = std::fs::read(memgraph)?;
    let owners = xsym::formats::inspect_memgraph_owners(&bytes)?;
    let sources = xsym::collect_symbol_sources(cli_symbols);

    let mut need_external = Vec::new();
    let mut embedded_ok = 0usize;
    for (uuid, path, tot, red) in &owners {
        if tot.saturating_sub(*red) == 0 {
            need_external.push((*uuid, path.clone()));
        } else {
            embedded_ok += 1;
        }
    }

    let loaded = xsym::load_symbols_for_owners(&sources, &need_external)?;
    let mut resolved_ext = 0usize;
    let mut missing = Vec::new();
    for (uuid, path) in &need_external {
        if let Some(img) = loaded.images.get(uuid) {
            if !img.symbols.is_empty() {
                resolved_ext += 1;
                continue;
            }
        }
        missing.push((*uuid, path.clone()));
    }

    println!(
        "Memgraph owners: {} total ({} embedded, {} resolved via --symbols, {} unresolved)",
        owners.len(),
        embedded_ok,
        resolved_ext,
        missing.len()
    );
    for (u, p) in &missing {
        println!("  MISSING  {}  {}", xsym::format_uuid_hex(u), p);
    }
    Ok(())
}

fn main() -> ExitCode {
    match parse_cli(std::env::args().skip(1)) {
        Ok(Command::Help) => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Err(msg) => {
            if !msg.is_empty() {
                eprintln!("xsymbols: {msg}");
            }
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
        Ok(Command::Index { inputs, out_dir }) => match xsym::index_inputs_to_store(&inputs, &out_dir)
        {
            Ok(stats) => {
                println!(
                    "indexed {} images ({} symbols, {} files scanned) -> {}",
                    stats.images_indexed,
                    stats.symbols_indexed,
                    stats.files_scanned,
                    out_dir.display()
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("xsymbols: {e:#}");
                ExitCode::FAILURE
            }
        },
        Ok(Command::Inspect { target }) => match run_inspect(&target) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("xsymbols: {e:#}");
                ExitCode::FAILURE
            }
        },
        Ok(Command::Check { memgraph, symbols }) => match run_check(&memgraph, &symbols) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("xsymbols: {e:#}");
                ExitCode::FAILURE
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|x| (*x).to_string()).collect()
    }

    #[test]
    fn cli_parses_index_inspect_and_check() {
        assert_eq!(parse_cli(s(&["--help"])), Ok(Command::Help));
        assert!(parse_cli(s(&[])).is_err());
        assert!(parse_cli(s(&["index"])).is_err());
        assert_eq!(
            parse_cli(s(&["index", "--input", "App.dSYM", "--out", "store"])),
            Ok(Command::Index {
                inputs: vec![PathBuf::from("App.dSYM")],
                out_dir: PathBuf::from("store")
            })
        );
        assert_eq!(
            parse_cli(s(&[
                "check",
                "--memgraph",
                "a.memgraph",
                "--symbols=http://localhost:8080"
            ])),
            Ok(Command::Check {
                memgraph: PathBuf::from("a.memgraph"),
                symbols: vec!["http://localhost:8080".into()]
            })
        );
    }
}
