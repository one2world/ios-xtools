use std::process::ExitCode;

#[derive(Debug, PartialEq, Eq)]
enum Action {
    Help,
    Run {
        pid: Option<i32>,
        out: String,
        graph: bool,
        dvt: bool,
        udid: Option<String>,
        bundle: Option<String>,
    },
}

const USAGE: &str = "\
usage: xmsl-collector --pid <pid> --out <file> [--graph]
       xmsl-collector --dvt --udid <udid> --pid <pid> --out <file>
       xmsl-collector --dvt --udid <udid> --bundle <id> --out <file>";

fn parse_pid(raw: &str) -> Result<i32, String> {
    match raw.parse::<i32>() {
        Ok(p) if p > 0 => Ok(p),
        _ => Err(format!("invalid --pid value '{raw}': expected positive integer")),
    }
}

fn next_value<I: Iterator<Item = String>>(flag: &str, args: &mut I) -> Result<String, String> {
    match args.next() {
        Some(v) if !v.is_empty() && !v.starts_with('-') => Ok(v),
        Some(v) => Err(format!("missing value for {flag} (got '{v}')")),
        None => Err(format!("missing value for {flag}")),
    }
}

fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Action, String> {
    let mut pid: Option<i32> = None;
    let mut out: Option<String> = None;
    let mut graph = false;
    let mut dvt = false;
    let mut udid: Option<String> = None;
    let mut bundle: Option<String> = None;

    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--help" | "-h" => return Ok(Action::Help),
            "--graph" => graph = true,
            "--dvt" => dvt = true,
            "--pid" => {
                let raw = match iter.next() {
                    Some(v) if !v.is_empty() => v,
                    _ => return Err("missing value for --pid".into()),
                };
                pid = Some(parse_pid(&raw)?);
            }
            "--out" => out = Some(next_value("--out", &mut iter)?),
            "--udid" => udid = Some(next_value("--udid", &mut iter)?),
            "--bundle" => bundle = Some(next_value("--bundle", &mut iter)?),
            _ if arg.starts_with("--pid=") => {
                let raw = &arg["--pid=".len()..];
                if raw.is_empty() {
                    return Err("missing value for --pid".into());
                }
                pid = Some(parse_pid(raw)?);
            }
            _ if arg.starts_with("--out=") => {
                let v = &arg["--out=".len()..];
                if v.is_empty() {
                    return Err("missing value for --out".into());
                }
                out = Some(v.to_string());
            }
            _ if arg.starts_with("--udid=") => {
                let v = &arg["--udid=".len()..];
                if v.is_empty() {
                    return Err("missing value for --udid".into());
                }
                udid = Some(v.to_string());
            }
            _ if arg.starts_with("--bundle=") => {
                let v = &arg["--bundle=".len()..];
                if v.is_empty() {
                    return Err("missing value for --bundle".into());
                }
                bundle = Some(v.to_string());
            }
            _ => return Err(format!("unrecognized option '{arg}'")),
        }
    }

    let Some(out) = out else {
        return Err(String::new());
    };
    if dvt {
        if udid.is_none() {
            return Err("--dvt requires --udid".into());
        }
        if pid.is_none() && bundle.is_none() {
            return Err("--dvt requires --pid or --bundle".into());
        }
    } else if pid.is_none() {
        return Err("--pid is required unless --dvt --bundle is used".into());
    }

    Ok(Action::Run {
        pid,
        out,
        graph,
        dvt,
        udid,
        bundle,
    })
}

fn main() -> ExitCode {
    match parse_args(std::env::args().skip(1)) {
        Ok(Action::Help) => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Err(msg) => {
            if !msg.is_empty() {
                eprintln!("xmsl-collector: {msg}");
            }
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
        Ok(Action::Run {
            pid,
            out,
            graph,
            dvt,
            udid,
            bundle,
        }) => {
            let result = if dvt {
                let udid = udid.expect("checked in parse_args");
                xmsl_collector::capture_dvt(&udid, &out, pid.unwrap_or(0), bundle.as_deref())
            } else {
                let pid = pid.expect("checked in parse_args");
                if graph {
                    xmsl_collector::capture_graph(pid, &out)
                } else {
                    xmsl_collector::collect(pid, &out)
                }
            };
            match result {
                Ok(n) => {
                    println!("wrote {n} bytes to {out}");
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("xmsl-collector: {e}");
                    ExitCode::FAILURE
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vec_s(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn help_succeeds() {
        assert_eq!(parse_args(vec_s(&["--help"])), Ok(Action::Help));
        assert_eq!(parse_args(vec_s(&["-h"])), Ok(Action::Help));
    }

    #[test]
    fn rejects_unknown_and_malformed_args() {
        assert!(parse_args(vec_s(&[])).is_err());
        assert!(parse_args(vec_s(&["--bogus"])).unwrap_err().contains("unrecognized option"));
        assert!(parse_args(vec_s(&["--pid", "123", "--out", "a.bin", "--bogus"]))
            .unwrap_err()
            .contains("unrecognized option"));
        assert!(parse_args(vec_s(&["--pid"])).unwrap_err().contains("missing value for --pid"));
        assert!(parse_args(vec_s(&["--out"])).unwrap_err().contains("missing value for --out"));
        assert!(parse_args(vec_s(&["--udid"])).unwrap_err().contains("missing value for --udid"));
        assert!(parse_args(vec_s(&["--bundle"])).unwrap_err().contains("missing value for --bundle"));
        assert!(parse_args(vec_s(&["--pid", "abc", "--out", "a.bin"]))
            .unwrap_err()
            .contains("invalid --pid"));
        assert!(parse_args(vec_s(&["--pid", "0", "--out", "a.bin"]))
            .unwrap_err()
            .contains("invalid --pid"));
        assert!(parse_args(vec_s(&["--out", "--graph"]))
            .unwrap_err()
            .contains("missing value for --out"));
    }

    #[test]
    fn parses_valid_invocations() {
        assert_eq!(
            parse_args(vec_s(&["--pid", "42", "--out", "/tmp/out.bin", "--graph"])),
            Ok(Action::Run {
                pid: Some(42),
                out: "/tmp/out.bin".into(),
                graph: true,
                dvt: false,
                udid: None,
                bundle: None,
            })
        );
        assert_eq!(
            parse_args(vec_s(&[
                "--dvt",
                "--udid",
                "00008030-001",
                "--bundle",
                "com.example.app",
                "--out",
                "/tmp/out.memgraph"
            ])),
            Ok(Action::Run {
                pid: None,
                out: "/tmp/out.memgraph".into(),
                graph: false,
                dvt: true,
                udid: Some("00008030-001".into()),
                bundle: Some("com.example.app".into()),
            })
        );
    }
}
