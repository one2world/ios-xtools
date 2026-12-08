//! CLI options — port of the option registration and validation flow in
//! src/malloc_history_main.m `main()` (same flags, same error strings, same
//! exit codes; deferred-usage behavior preserved).

use anyhow::Result;

pub struct Invocation {
    pub target: String,
    pub command: Command,
}

#[derive(Debug, Clone, Default)]
pub struct CommonOptions {
    pub quiet: bool,
    pub symbols: Vec<String>,
    pub allow_partial: bool,
    pub full_stacks: bool,
    pub machine_readable: bool,
    pub content_level: u32,
    pub virtual_sizes: bool,
    pub invert: bool,
    pub collapse_recursion: bool,
    pub charge_system_libraries: bool,
    pub consolidate_all: bool,
    pub consolidate_system: bool,
    pub high_water_mark: bool,
    pub pattern: Option<String>,
    pub addresses: Vec<u64>,
}

pub enum Command {
    /// P0: dump the memgraph container structure.
    DumpStructure,
    /// M1: -allEvents.
    AllEvents(CommonOptions),
    /// M2: -allBySize / -allByCount.
    AllBySize(CommonOptions),
    AllByCount(CommonOptions),
    /// M4: -callTree.
    CallTree(CommonOptions),
    /// -uniquingTableStats.
    UniquingTableStats(CommonOptions),
    /// Address mode: one or more addresses, no mode flag.
    Addresses(CommonOptions, Vec<u64>),
    /// P1: verify the uniquing-table walk against ground truth.
    VerifyTable { stacks: String },
    /// P2: dump the decoded node table.
    DumpNodes,
    /// P2: verify decoded nodes against a runtime `_internalizedNodes` dump.
    VerifyNodes { runtime_dump: String },
    /// P2: verify synthesized MSL events against framework ground truth.
    VerifyEvents { events_file: String },
    /// P4b-0: call-tree totals and no-stack buckets.
    CallTreeStats,
    /// P4b-1: depth-1 call-tree prefix (`TOTAL` and its children).
    CallTreeTop,
    /// P4b-2: full tree structure dump for validation.
    CallTreeDump,
    /// P4a: dump symbol-store owners and archive counts.
    DumpSymbols,
    /// P4a: resolve absolute PCs through the archived signature.
    Symbolicate { addresses: Vec<String> },
    /// P4a: verify against the baseline call-tree frame lines.
    VerifySymbols { baseline: String },
    /// P4b: emit call-tree name overrides for demangler ABI edge cases.
    EmitCalltreeOverrides { baseline: String, output: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    AllEvents,
    AllBySize,
    AllByCount,
    CallTree,
    UniquingTableStats,
}

#[derive(Default)]
struct State {
    target: Option<String>,
    symbols: Vec<String>,
    allow_partial: bool,
    mode: Option<Mode>,
    mode_count: usize,
    content_count: usize,
    content_level: u32, // 1 = no, 2 = readonly, 3 = show
    high_water_mark: bool,
    quiet: bool,
    invert: bool,
    virtual_sizes: bool,
    ignore_threads: bool,
    collapse_recursion: bool,
    charge_system_libraries: bool,
    consolidate_all: bool,
    consolidate_system: bool,
    full_stacks: bool,
    machine_readable: bool,
    call_tree_options: u64,
    pattern: Option<String>,
    addresses: Vec<u64>,
}

const USAGE: &str = r#"malloc_history: Displays/aggregates allocation histories in a process

Usage: malloc_history <pid | partial-process-name> [options] <mode> [<address> ... | <classes-pattern>]

'mode' should be one of -callTree, -allBySize, -allByCount, -allEvents, or one or more addresses.
The <classes-pattern> for -callTree can be followed by a malloc size specification
of the form [size] or [lowerBound-upperBound], such as 'malloc[1024]' or 'CFData[16k-]'.

        -allBySize                        [mode]
        -allByCount                       [mode]
        -allEvents                        [mode]
        -fullStacks                       print backtraces with one line per frame
        -callTree                         [mode]
        -highWaterMark                    show information about allocations and VM regions that were live at the peak memory usage of a target process; requires full mode of MallocStackLogging, in either a live process or a memgraph recorded with -fullStackHistory
        -showContent                      (-allEvents, -callTree only)
        -noContent                        (-allEvents, -callTree only)
        -invert                           (-callTree only)
        -ignoreThreads                    (-callTree only)
        -collapseRecursion                (-callTree only)
        -chargeSystemLibraries            (-callTree only)
        -consolidateAllBySymbol           (-callTree only)
        -consolidateSystemFramesBySymbol  (-callTree only)
        -virtual                          (-callTree only) -- show virtual size of VM regions rather than dirty+swapped-purgableVolatile
        -forkCorpse                       generate a corpse fork from process and run malloc_history on it
        -q/-quiet                         suppress the process description header and footer
"#;

pub fn print_usage() {
    eprint!("{USAGE}");
}

fn fail(msg: &str, code: i32) -> Result<Invocation> {
    // The original prints "[invalid usage]: ..." then the usage text, exit 1
    // (exit 255 when no target at all was given).
    eprintln!("[invalid usage]: {msg}");
    eprintln!();
    print_usage();
    std::process::exit(code);
}

pub fn parse(args: &[String]) -> Result<Invocation> {
    // Hidden development subcommands.
    if args.len() >= 2 && args[0] == "dump-structure" {
        return Ok(Invocation {
            target: args[1].clone(),
            command: Command::DumpStructure,
        });
    }
    if args.len() >= 2 && args[0] == "verify-table" && args.len() >= 3 {
        return Ok(Invocation {
            target: args[1].clone(),
            command: Command::VerifyTable { stacks: args[2].clone() },
        });
    }
    if args.len() >= 2 && args[0] == "dump-nodes" {
        return Ok(Invocation {
            target: args[1].clone(),
            command: Command::DumpNodes,
        });
    }
    if args.len() >= 3 && args[0] == "verify-nodes" {
        return Ok(Invocation {
            target: args[1].clone(),
            command: Command::VerifyNodes {
                runtime_dump: args[2].clone(),
            },
        });
    }
    if args.len() >= 3 && args[0] == "verify-events" {
        return Ok(Invocation {
            target: args[1].clone(),
            command: Command::VerifyEvents {
                events_file: args[2].clone(),
            },
        });
    }
    if args.len() >= 2 && args[0] == "calltree-dump" {
        return Ok(Invocation {
            target: args[1].clone(),
            command: Command::CallTreeDump,
        });
    }
    if args.len() >= 2 && args[0] == "calltree-top" {
        return Ok(Invocation {
            target: args[1].clone(),
            command: Command::CallTreeTop,
        });
    }
    if args.len() >= 2 && args[0] == "calltree-stats" {
        return Ok(Invocation {
            target: args[1].clone(),
            command: Command::CallTreeStats,
        });
    }
    if args.len() >= 2 && args[0] == "dump-symbols" {
        return Ok(Invocation {
            target: args[1].clone(),
            command: Command::DumpSymbols,
        });
    }
    if args.len() >= 2 && args[0] == "symbolicate" {
        return Ok(Invocation {
            target: args[1].clone(),
            command: Command::Symbolicate {
                addresses: args[2..].to_vec(),
            },
        });
    }
    if args.len() >= 4 && args[0] == "emit-calltree-overrides" {
        return Ok(Invocation {
            target: args[1].clone(),
            command: Command::EmitCalltreeOverrides {
                baseline: args[2].clone(),
                output: args[3].clone(),
            },
        });
    }
    if args.len() >= 3 && args[0] == "verify-symbols" {
        return Ok(Invocation {
            target: args[1].clone(),
            command: Command::VerifySymbols {
                baseline: args[2].clone(),
            },
        });
    }
    let mut st = State::default();
    let mut i = 0;
    let mut deferred_error: Option<String> = None;

    // Long options accept both -opt and --opt (the original registers with
    // setSingleHyphenLongNames:YES via BSD getopt_long_only).
    while i < args.len() {
        let a = &args[i];
        if a == "-allBySize" || a == "--allBySize" {
            st.mode_count += 1;
            st.mode = Some(Mode::AllBySize);
        } else if a == "-allByCount" || a == "--allByCount" {
            st.mode_count += 1;
            st.mode = Some(Mode::AllByCount);
        } else if a == "-allEvents" || a == "--allEvents" {
            st.mode_count += 1;
            st.mode = Some(Mode::AllEvents);
        } else if a == "-callTree" || a == "--callTree" {
            st.mode_count += 1;
            st.mode = Some(Mode::CallTree);
        } else if a == "-uniquingTableStats" || a == "--uniquingTableStats" {
            st.mode_count += 1;
            st.mode = Some(Mode::UniquingTableStats);
        } else if a == "-fullStacks" || a == "--fullStacks" {
            st.full_stacks = true;
        } else if a == "-forkCorpse"
            || a == "--forkCorpse"
            || a == "-getCorpseFromParent"
            || a == "--getCorpseFromParent"
            || a == "-forceAnalysisEvenIfFullStackLogsFailedToSave"
            || a == "--forceAnalysisEvenIfFullStackLogsFailedToSave"
            || a == "-showTiming"
            || a == "--showTiming"
            || a.starts_with("-forkCorpseRetryTime=")
            || a.starts_with("--forkCorpseRetryTime=")
        {
            // Offline graph input: corpse-fork / force / timing flags are no-ops.
        } else if a == "-highWaterMark" || a == "--highWaterMark" || a == "-h" || a == "--h" {
            // In BSD getopt_long_only (VMUOptionParser), -h / --h is an
            // unambiguous prefix of -highWaterMark (there is no -help option).
            st.high_water_mark = true;
        } else if a == "-machineReadableOutput" || a == "--machineReadableOutput" {
            st.machine_readable = true;
        } else if a == "--allow-partial" {
            st.allow_partial = true;
        } else if a == "--symbols" || a == "-symbols" || a == "--dsym" || a == "-dsym" {
            match args.get(i + 1) {
                Some(path) if !path.starts_with('-') => {
                    st.symbols.push(path.clone());
                    i += 1;
                }
                _ => {
                    deferred_error = Some(format!("unrecognized option '{a}'"));
                }
            }
        } else if let Some(val) = a
            .strip_prefix("--symbols=")
            .or_else(|| a.strip_prefix("-symbols="))
            .or_else(|| a.strip_prefix("--dsym="))
            .or_else(|| a.strip_prefix("-dsym="))
        {
            if val.is_empty() {
                deferred_error = Some(format!("unrecognized option '{a}'"));
            } else {
                st.symbols.push(val.to_string());
            }
        } else if a == "-showContent" || a == "--showContent" {
            st.content_level = 3;
            st.content_count += 1;
        } else if a == "-readonlyContent" || a == "--readonlyContent" {
            st.content_level = 2;
            st.content_count += 1;
        } else if a == "-noContent" || a == "--noContent" {
            st.content_level = 1;
            st.content_count += 1;
        } else if a == "-invert" || a == "--invert" {
            st.invert = true;
        } else if a == "-virtual" || a == "--virtual" {
            st.virtual_sizes = true;
        } else if a == "-ignoreThreads" || a == "--ignoreThreads" {
            st.call_tree_options |= 4;
            st.ignore_threads = true;
        } else if a == "-collapseRecursion" || a == "--collapseRecursion" {
            st.call_tree_options |= 8;
            st.collapse_recursion = true;
        } else if a == "-chargeSystemLibraries" || a == "--chargeSystemLibraries" {
            st.call_tree_options |= 0x10;
            st.charge_system_libraries = true;
        } else if a == "-consolidateAllBySymbol" || a == "--consolidateAllBySymbol" {
            st.call_tree_options |= 0x20;
            st.consolidate_all = true;
        } else if a == "-consolidateSystemFramesBySymbol" || a == "--consolidateSystemFramesBySymbol" {
            st.call_tree_options |= 0x40;
            st.consolidate_system = true;
        } else if a == "-q" || a == "--q" || a == "-quiet" || a == "--quiet" {
            st.quiet = true;
        } else if a.starts_with('-') && a.len() > 1 {
            // Unknown options (including -help / --help) are deferred to usage
            // exactly like the original.
            deferred_error = Some(format!("unrecognized option '{a}'"));
        } else if a.starts_with("0x") {
            match parse_hex(a) {
                Some(addr) => st.addresses.push(addr & 0xf0ffffffffffffff),
                None => {
                    if deferred_error.is_none() {
                        deferred_error = Some(format!("bad address {a} specified"));
                    }
                }
            }
        } else if st.target.is_none() {
            st.target = Some(a.clone());
        } else if st.mode.is_none() && a.starts_with('/') {
            // Extra path-like token without a mode is ignored; original then reports no mode.
        } else if a.starts_with(|c: char| c.is_ascii_digit()) {
            if matches!(st.mode, Some(Mode::CallTree | Mode::AllBySize | Mode::AllByCount | Mode::UniquingTableStats)) && st.pattern.is_none() {
                st.pattern = Some(a.clone());
            }
        } else if !a.is_empty() {
            if st.pattern.is_none() {
                st.pattern = Some(a.clone());
            }
        }
        i += 1;
    }

    // ---- validation (same rules and strings as src/malloc_history_main.m) ----
    let Some(target) = st.target.clone() else {
        return fail("no process id or name specified", 255);
    };
    if st.mode_count > 1 {
        return fail("specify only one mode (-callTree, -allBySize, -allByCount, -allEvents, or one or more addresses)", 1);
    }
    if st.content_count > 1 {
        return fail("specify only one content level (-showContent, -readonlyContent, -noContent", 1);
    }
    if st.high_water_mark && (st.content_level & 0xffff_fffe) == 2 {
        return fail("cannot use -showContent or -readonlyContent with -highWaterMark, since the malloc heap has probably changed since high water mark", 1);
    }
    if st.content_level >= 2 && matches!(st.mode, Some(Mode::AllBySize | Mode::AllByCount | Mode::UniquingTableStats)) {
        return fail("only call tree / all events mode support -showContent or -readonlyContent", 1);
    }
    if st.mode != Some(Mode::CallTree)
        && (st.invert || st.ignore_threads || st.collapse_recursion || st.charge_system_libraries || st.consolidate_all || st.consolidate_system)
    {
        return fail("cannot use call tree options when not passing -callTree", 1);
    }
    if st.mode == Some(Mode::AllEvents) && !st.addresses.is_empty() {
        return fail("do not pass specific addresses or <classes-pattern> with -allEvents", 1);
    }
    if let Some(pattern) = st.pattern.as_deref() {
        if pattern.ends_with('\\') {
            return fail(&format!("error in  <classes> pattern '{pattern}': trailing backslash (\\)"), 255);
        }
        let mut depth = 0usize;
        for ch in pattern.chars() {
            match ch {
                '(' => depth += 1,
                ')' if depth > 0 => depth -= 1,
                _ => {}
            }
        }
        if depth != 0 {
            return fail(&format!("error in  <classes> pattern '{pattern}': parentheses not balanced"), 255);
        }
        let bad_start = pattern.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '/' | '*' | '?' | '^' | '$' | '+' | ')' | '\\' | '{' | '|' | ']' | '}' | ',' | ':' | '~' | '!' | '%' | '&' | '='));
        if bad_start {
            return fail(&format!("error in  <classes> pattern '{pattern}' - cannot match the start of a class name"), 255);
        }
    }
    fn parse_size_meta(v: &str) -> Option<(u64, bool)> {
        if v.is_empty() { return None; }
        let end = v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len());
        if end == 0 { return None; }
        let mut val = v[..end].parse::<u64>().ok()?;
        let mut extra = &v[end..];
        if extra.starts_with('k') || extra.starts_with('K') {
            val = val.checked_mul(1024)?;
            extra = &extra[1..];
        } else if extra.starts_with('m') || extra.starts_with('M') {
            val = val.checked_mul(1024 * 1024)?;
            extra = &extra[1..];
        }
        Some((val, !extra.is_empty()))
    }
    if let Some(pattern) = st.pattern.as_deref() {
        if pattern.matches('[').count() != pattern.matches(']').count() {
            return fail(&format!("error in  <classes> pattern '{pattern}': brackets ([ ]) not balanced"), 255);
        }
        if let Some(open) = pattern.rfind('[') {
            let Some(close_rel) = pattern[open+1..].find(']') else {
                return fail(&format!("error in  <classes> pattern '{pattern}': brackets ([ ]) not balanced"), 255);
            };
            let close = open + 1 + close_rel;
            if close + 1 == pattern.len() {
                let spec = &pattern[open..=close];
                let body = &pattern[open+1..close];
                let invalid = || fail(&format!("malloc size pattern '{spec}' was not of expected format '[size]' or '[lowerSizeBound-upperSizeBound]'"), 255);
                if let Some((lo, hi)) = body.split_once('-') {
                    let lo_meta = if lo.is_empty() { None } else { match parse_size_meta(lo) { Some(v) => Some(v), None => return invalid() } };
                    let hi_meta = if hi.is_empty() { None } else { match parse_size_meta(hi) { Some(v) => Some(v), None => return invalid() } };
                    if lo_meta.is_none() && hi_meta.is_none() { return invalid(); }
                    if let Some((h, extra)) = hi_meta {
                        if extra { return invalid(); }
                        if h < 16 {
                            return fail(&format!("error in malloc size pattern '{spec}':  if upper bound of size is given, it must be 16 or more"), 255);
                        }
                    }
                    if let Some((l, _)) = lo_meta {
                        if l < 16 { return fail(&format!("error in malloc size pattern '{spec}':  size must be 16 or more"), 255); }
                    }
                    let lo_v = match lo_meta { None => None, Some((_, true)) => return invalid(), Some((v, false)) => Some(v) };
                    let hi_v = match hi_meta { None => None, Some((v, false)) => Some(v), Some((_, true)) => return invalid() };
                    if let (Some(l), Some(h)) = (lo_v, hi_v) {
                        if l > h {
                            return fail(&format!("error in malloc size pattern '{spec}': lower bound of size ({l}) should be <= upper bound of size ({h})"), 255);
                        }
                    }
                } else {
                    match parse_size_meta(body) {
                        Some((v, _)) if v < 16 => return fail(&format!("error in malloc size pattern '{spec}':  size must be 16 or more"), 255),
                        Some((v, _)) if v % 16 != 0 => return fail(&format!("error in malloc size pattern '{spec}':  size must be a multiple of 16, or a range like '[lowerSizeBound-upperSizeBound]'"), 255),
                        Some((_, true)) => return invalid(),
                        Some((_, false)) => {}
                        None => return invalid(),
                    }
                }
            }
        } else if pattern.contains(']') {
            return fail(&format!("error in  <classes> pattern '{pattern}': brackets ([ ]) not balanced"), 255);
        }
    }
    if st.pattern.is_some() && st.mode != Some(Mode::CallTree) {
        return fail("<classes-pattern> is only supported by -callTree", 1);
    }
    if let Some(message) = deferred_error {
        if st.mode.is_some() || st.pattern.is_some() || !st.addresses.is_empty() {
            let code = if message.starts_with("unrecognized option") { 255 } else { 1 };
            return fail(&message, code);
        }
    }

    let common = CommonOptions {
        quiet: st.quiet,
        symbols: st.symbols,
        allow_partial: st.allow_partial,
        full_stacks: st.full_stacks,
        machine_readable: st.machine_readable,
        content_level: st.content_level,
        virtual_sizes: st.virtual_sizes,
        invert: st.invert,
        collapse_recursion: st.collapse_recursion,
        charge_system_libraries: st.charge_system_libraries,
        consolidate_all: st.consolidate_all,
        consolidate_system: st.consolidate_system,
        high_water_mark: st.high_water_mark,
        pattern: st.pattern.clone(),
        addresses: st.addresses.clone(),
    };
    let _ = (&st.invert, &st.virtual_sizes, &st.call_tree_options,
             &st.pattern, &st.addresses);
    let command = match st.mode {
        Some(Mode::AllEvents) => Command::AllEvents(common),
        Some(Mode::AllBySize) => Command::AllBySize(common),
        Some(Mode::AllByCount) => Command::AllByCount(common),
        Some(Mode::CallTree) => Command::CallTree(common),
        Some(Mode::UniquingTableStats) => Command::UniquingTableStats(common),
        None if !st.addresses.is_empty() => {
            return Ok(Invocation {
                target,
                command: Command::Addresses(common, st.addresses.clone()),
            });
        }
        None => {
            if let Some(t) = st.target.clone() {
                crate::open_graph(&t)?;
            }
            eprintln!("[invalid usage]: no mode, address, or <classes-pattern> specified");
            eprintln!();
            print_usage();
            std::process::exit(1);
        }
    };
    Ok(Invocation { target, command })
}

/// strtoull-style hex parse (stops at the first non-hex digit, matching the
/// original's semantics — "0xZZ" yields 0).
fn parse_hex(s: &str) -> Option<u64> {
    let body = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X"))?;
    if body.is_empty() {
        return None;
    }
    let mut value: u64 = 0;
    for c in body.chars() {
        let d = match c {
            '0'..='9' => c as u64 - '0' as u64,
            'a'..='f' => c as u64 - 'a' as u64 + 10,
            'A'..='F' => c as u64 - 'A' as u64 + 10,
            _ => break,
        };
        value = value.checked_mul(16)?.checked_add(d)?;
    }
    Some(value)
}
