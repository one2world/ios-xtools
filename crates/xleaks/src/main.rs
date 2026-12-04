mod autorelease;
mod calltree_name_overrides;
mod debug;
mod detector;
mod domtree;
mod format;
mod images;
mod maphash;
mod memgraph;
mod msl;
mod name_overrides;
mod nodes;
mod reftree;
mod regions;
mod signature;
mod trace;
mod uniquing;

use anyhow::Result;
use debug::{DebugOptions, DebugStackCtx};
use detector::{LeakDetectorOptions, LeakStackCtx};
use domtree::DominatorFilter;
use memgraph::{node_is_root, ClassPatternMatcher, MemGraph, ProcessObjectGraph};
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

/// Exact port of Symbolication `symbolicatedBacktraceForFrames:frameCount:options:` when
/// `options & 0x10 != 0` (`--debug=stacks`): preserves ObjC `+[...]` / `-[...]` methods and
/// truncates C++/C/Swift symbols at the first `(` or `<`.
pub fn format_debug_sym(s: &str) -> String {
    if s.starts_with('+') || s.starts_with('-') {
        s.to_string()
    } else {
        let end = s.find(['(', '<']).unwrap_or(s.len());
        s[..end].to_string()
    }
}

enum TraceRequest {
    SingleAddr(u64),
    TreeAddr(u64),
}

enum DominatorRequest {
    Unfiltered,
    Raw(String),
}

fn parse_hex_address(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    let body = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if body.is_empty() || !body.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(body, 16).ok()
}

fn parse_c_strtoull_hex_prefix(raw: &str) -> Option<u64> {
    let lower = raw.starts_with("0x");
    let upper = raw.starts_with("0X");
    let body = if lower || upper { &raw[2..] } else { raw };
    let end = body
        .find(|c: char| !c.is_ascii_hexdigit())
        .unwrap_or(body.len());
    if end == 0 {
        if lower || upper {
            Some(0)
        } else {
            None
        }
    } else {
        u64::from_str_radix(&body[..end], 16).ok()
    }
}

fn invalid_usage(msg: &str) -> ! {
    eprintln!("[invalid usage]: {msg}");
    eprintln!();
    eprint!("{}", include_str!("help.txt"));
    std::process::exit(255);
}

fn main() {
    match run() {
        Ok(code) => std::process::exit(code),
        Err(e) => handle_open_error(e),
    }
}

fn extract_diff_arg() -> Option<String> {
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        if let Some(v) = a.strip_prefix("--diffFrom=").or_else(|| a.strip_prefix("-diffFrom=")) {
            return Some(v.to_string());
        }
        if a == "--diffFrom" || a == "-diffFrom" {
            return it.next();
        }
    }
    None
}

fn handle_open_error(e: anyhow::Error) -> ! {
    let text = format!("{e:#}");
    let my_pid = std::process::id();
    if let Some(d) = extract_diff_arg().filter(|d| !d.is_empty()) {
        if text.contains("diffFrom_error:") {
            if text.contains("File does not contain a memory graph")
                || text.contains("isn’t in the correct format")
            {
                eprintln!("leaks[{my_pid}]: [fatal] Invalid memgraph format passed in to --diffFrom: The data couldn’t be read because it isn’t in the correct format.");
                std::process::exit(255);
            }
            if text.contains("Is a directory") {
                let base = Path::new(&d)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&d);
                eprintln!("leaks[{my_pid}]: [fatal] unable to read input graph: The file “{base}” couldn’t be opened.");
                std::process::exit(255);
            }
            if text.contains("No such file or directory") {
                let base = Path::new(&d)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&d);
                eprintln!("leaks[{my_pid}]: [fatal] unable to read input graph: The file “{base}” couldn’t be opened because there is no such file.");
                std::process::exit(255);
            }
        }
    }
    if text.contains("Permission denied") {
        let target = std::env::args()
            .skip(1)
            .find(|a| !a.starts_with('-'))
            .unwrap_or_default();
        let base = Path::new(&target)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&target);
        eprintln!("leaks[{my_pid}]: [fatal] unable to read input graph: The file “{base}” couldn’t be opened because you don’t have permission to view it.");
        std::process::exit(255);
    }
    if text.contains("No such file or directory") {
        let target = std::env::args()
            .skip(1)
            .find(|a| !a.starts_with('-'))
            .unwrap_or_default();
        if !target.contains('/') && !target.ends_with(".memgraph") {
            if target.chars().all(|c| c.is_ascii_digit()) {
                eprintln!("leaks[{my_pid}]: leaks cannot examine process {target} (with name like '{target}') because it no longer appears to be running.");
            } else {
                eprintln!("leaks[{my_pid}]: leaks cannot find any existing process you have access to which has a name like '{target}'; try running with `sudo`.");
            }
            eprintln!("leaks[{my_pid}]: [fatal] mach port for process 0 not valid");
            std::process::exit(255);
        }
    }
    if text.contains("unable to read input graph") && text.contains("No such file or directory") {
        let path = text
            .split("unable to read input graph: ")
            .nth(1)
            .and_then(|r| r.split(": No such file").next())
            .unwrap_or("");
        let base = Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(path);
        eprintln!("leaks[{my_pid}]: [fatal] unable to read input graph: The file “{base}” couldn’t be opened because there is no such file.");
        std::process::exit(255);
    }
    if text.contains("File does not contain a memory graph")
        || text.contains("isn’t in the correct format")
    {
        eprintln!("leaks[{my_pid}]: [fatal] unable to read input graph: The data couldn’t be read because it isn’t in the correct format.");
        std::process::exit(255);
    }
    if text.contains("Is a directory") {
        let target = std::env::args()
            .skip(1)
            .find(|a| !a.starts_with('-'))
            .unwrap_or_default();
        let base = Path::new(&target)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&target);
        eprintln!("leaks[{my_pid}]: [fatal] unable to read input graph: The file “{base}” couldn’t be opened.");
        std::process::exit(255);
    }
    eprintln!("xleaks: {e:#}");
    std::process::exit(1);
}

fn split_opt(arg: &str) -> Option<(&str, Option<&str>)> {
    if !arg.starts_with('-') || arg == "-" || arg == "--" {
        return None;
    }
    let body = if let Some(rest) = arg.strip_prefix("--") {
        rest
    } else {
        &arg[1..]
    };
    if let Some(eq_pos) = body.find('=') {
        Some((&body[..eq_pos], Some(&body[eq_pos + 1..])))
    } else {
        Some((body, None))
    }
}

fn rebuild_pg_adjacency(pg: &mut ProcessObjectGraph) {
    let dead = &pg.dead_nodes;
    pg.edges.retain(|&(_, s, d)| {
        !dead.get(s as usize).copied().unwrap_or(true)
            && !dead.get(d as usize).copied().unwrap_or(true)
    });
    pg.edges.sort_by_key(|e| e.1);
    let n = pg.nodes.len();
    let mut adj_offsets = vec![0usize; n + 1];
    for &(_, src, _) in &pg.edges {
        if (src as usize) < n {
            adj_offsets[src as usize + 1] += 1;
        }
    }
    for i in 0..n {
        adj_offsets[i + 1] += adj_offsets[i];
    }
    pg.adj_offsets = adj_offsets;
}

fn run() -> Result<i32> {
    let mut help = false;
    let mut debug_help = false;
    let mut list = false;
    let mut nostacks = false;
    let mut show_stacks = true;
    let mut full_stacks = false;
    let mut quiet = false;
    let mut suppress_output = false;
    let mut group_by_type = false;
    let mut raw_names = false;
    let mut show_virtual = false;
    let mut vmalso = false;
    let mut vmonly = false;
    let mut check_abandoned = false;
    let mut content_override: Option<u32> = None; // 1=noContent, 2=readonly, 3=full
    let mut autorelease_pools = false;
    let mut reference_tree = false;
    let mut dominator_req: Option<DominatorRequest> = None;
    let mut process_info_only = false;
    let mut debug_modes: Vec<Option<String>> = Vec::new();
    let mut excluded_symbols: HashSet<String> = HashSet::new();
    let mut diff_from: Option<String> = None;
    let mut output_file: Option<String> = None;
    let mut output_graph: Option<String> = None;
    let mut full_stack_history = false;
    let mut symbol_sources: Vec<String> = Vec::new();
    let mut unsupported_flag: Option<String> = None;
    let mut trace_raw: Option<(String, bool)> = None;
    let mut missing_arg: Option<String> = None;
    let mut unknown_opt: Option<String> = None;
    let mut target_path: Option<String> = None;

    let mut args = std::env::args().skip(1).peekable();
    while let Some(arg) = args.next() {
        if arg == "--" {
            for rest in args.by_ref() {
                if target_path.is_none() {
                    target_path = Some(rest);
                }
            }
            break;
        }
        let Some((name, inline_val)) = split_opt(&arg) else {
            if target_path.is_none() {
                target_path = Some(arg);
            }
            continue;
        };

        let mut take_req_val = |flag_display: &str| -> Option<String> {
            if let Some(v) = inline_val {
                Some(v.to_string())
            } else if let Some(v) = args.next() {
                Some(v)
            } else {
                if missing_arg.is_none() {
                    missing_arg = Some(flag_display.to_string());
                }
                None
            }
        };

        match name {
            "h" | "help" => help = true,
            "q" | "quiet" => quiet = true,
            "s" | "suppressOutput" => suppress_output = true,
            "list" => list = true,
            "groupByType" => group_by_type = true,
            "nostacks" => {
                nostacks = true;
                show_stacks = false;
            }
            "fullStacks" => {
                full_stacks = true;
                show_stacks = true;
            }
            "nosources" => {}
            "rawNames" => raw_names = true,
            "virtual" => show_virtual = true,
            "vmalso" => vmalso = true,
            "vmonly" => vmonly = true,
            "novm" => {
                vmalso = false;
                vmonly = false;
            }
            "checkAbandoned" => check_abandoned = true,
            "noContent" | "nocontents" => content_override = Some(1),
            "readonlyContent" => content_override = Some(2),
            "fullContent" => content_override = Some(3),
            "nocontext" | "excludePersonalInformation" | "hex" | "c" | "conservative"
            | "noScanOverlay" | "forkCorpse" | "getCorpseFromParent" | "physFootprint"
            | "noPhysFootprint" | "showTiming" => {}
            "rateLimit" => {
                if inline_val.is_none() {
                    if let Some(peek) = args.peek() {
                        if !peek.starts_with('-') && peek.chars().all(|c| c.is_ascii_digit()) {
                            let _ = args.next();
                        }
                    }
                }
            }
            "autoreleasePools" => autorelease_pools = true,
            "referenceTree" => reference_tree = true,
            "dominatorTree" => {
                if let Some(v) = inline_val {
                    if v.is_empty() {
                        dominator_req = Some(DominatorRequest::Unfiltered);
                    } else {
                        dominator_req = Some(DominatorRequest::Raw(v.to_string()));
                    }
                } else {
                    dominator_req = Some(DominatorRequest::Unfiltered);
                }
            }
            "processInfo" => process_info_only = true,
            "debug" => {
                show_stacks = false;
                if let Some(v) = inline_val {
                    if v == "help" {
                        debug_help = true;
                    } else if v.is_empty() {
                        debug_modes.push(None);
                    } else {
                        if !matches!(v, "layout" | "histogram" | "references" | "contents") {
                            show_stacks = true;
                        }
                        debug_modes.push(Some(v.to_string()));
                    }
                } else {
                    debug_modes.push(None);
                }
            }
            "e" | "exclude" => {
                let disp = if arg.starts_with("--") {
                    "--exclude"
                } else {
                    "-e"
                };
                if let Some(v) = take_req_val(disp) {
                    excluded_symbols.insert(v);
                }
            }
            "diffFrom" => {
                if let Some(v) = take_req_val("--diffFrom") {
                    diff_from = Some(v);
                }
            }
            "outputFile" => {
                if let Some(v) = take_req_val("--outputFile") {
                    output_file = Some(v);
                }
            }
            "outputGraph" => {
                if let Some(v) = take_req_val("--outputGraph") {
                    output_graph = Some(v);
                }
            }
            "fullStackHistory" => full_stack_history = true,
            "trace" => {
                if let Some(v) = take_req_val("--trace") {
                    trace_raw = Some((v, false));
                }
            }
            "traceTree" => {
                if let Some(v) = take_req_val("--traceTree") {
                    trace_raw = Some((v, true));
                }
            }
            "symbols" | "dsym" => {
                let disp = if arg.starts_with("--") {
                    format!("--{name}")
                } else {
                    format!("-{name}")
                };
                if let Some(v) = take_req_val(&disp) {
                    symbol_sources.push(v);
                }
            }
            "symbolicate" => {
                if let Some(v) = inline_val {
                    if !v.is_empty() {
                        symbol_sources.push(v.to_string());
                    } else {
                        unsupported_flag = Some("--symbolicate".to_string());
                    }
                } else {
                    unsupported_flag = Some("--symbolicate".to_string());
                }
            }
            "atExit" | "postprocessGraph" | "allProcesses" => {
                unsupported_flag = Some(format!("--{name}"));
            }
            _ => {
                if unknown_opt.is_none() {
                    unknown_opt = Some(arg.clone());
                }
            }
        }
    }

    if help {
        eprint!("{}", include_str!("help.txt"));
        return Ok(0);
    }
    if debug_help {
        eprint!("{}", include_str!("debug-help.txt"));
        return Ok(0);
    }
    if output_graph.as_deref() == Some("") {
        invalid_usage("no output graph directory or path specified");
    }
    if let Some(flag) = unsupported_flag {
        eprintln!("[unsupported]: xleaks does not support {flag} in offline mode.");
        return Ok(2);
    }
    let Some(path) = target_path else {
        invalid_usage("no process specified");
    };
    if let Some(og) = output_graph.as_deref() {
        if !og.is_empty() {
            eprintln!(
                "[unsupported]: xleaks does not write memory graphs in offline mode (--outputGraph)."
            );
            eprintln!(
                "Use xmsl-collector to capture a process graph; xleaks only analyzes an existing memgraph."
            );
            return Ok(2);
        }
    }
    if full_stack_history && output_graph.is_none() {
        invalid_usage("No '--outputGraph' path specified. Flag '--fullStackHistory' can only be used while capturing a memgraph and saving it to the specified path.");
    }
    if let Some(flag) = missing_arg {
        invalid_usage(&format!("{flag} flag supplied with no argument"));
    }
    if let Some(opt) = unknown_opt {
        invalid_usage(&format!("unrecognized option '{opt}'"));
    }
    if diff_from.as_deref() == Some("") {
        invalid_usage("specified memgraph is invalid or nil");
    }

    // Validate `--trace` / `--traceTree` arguments before opening graph (matches `/usr/bin/leaks`)
    let parsed_trace: Option<TraceRequest> = if let Some((raw, is_tree)) = trace_raw {
        if !is_tree {
            match parse_c_strtoull_hex_prefix(&raw) {
                Some(addr) => Some(TraceRequest::SingleAddr(addr)),
                None => invalid_usage("specified address is invalid"),
            }
        } else if raw.starts_with("0x") {
            let addr = parse_c_strtoull_hex_prefix(&raw).unwrap_or(0) & 0xf0ff_ffff_ffff_ffff;
            Some(TraceRequest::TreeAddr(addr))
        } else if raw.is_empty() {
            Some(TraceRequest::TreeAddr(0))
        } else {
            match ClassPatternMatcher::new(&raw, "-traceTree", false) {
                Ok(_) => Some(TraceRequest::TreeAddr(0)),
                Err(msg) => invalid_usage(&msg),
            }
        }
    } else {
        None
    };

    // Validate `--dominatorTree=<arg>` pattern/address
    let parsed_dom_filter: Option<DominatorFilter> = match dominator_req {
        None => None,
        Some(DominatorRequest::Unfiltered) => Some(DominatorFilter::None),
        Some(DominatorRequest::Raw(raw)) => {
            if let Some(addr) = parse_hex_address(&raw) {
                Some(DominatorFilter::Address(addr))
            } else {
                match ClassPatternMatcher::new(&raw, "-dominatorTree", false) {
                    Ok(m) => Some(DominatorFilter::Matcher(m)),
                    Err(msg) => invalid_usage(&msg),
                }
            }
        }
    };

    // Parse `--debug` options if any
    let mut parsed_debug: Option<DebugOptions> = if !debug_modes.is_empty() {
        let mut opts = DebugOptions {
            histogram: false,
            layout: false,
            references: false,
            contents: false,
            stacks: show_stacks,
            full_stacks,
            desired_address: None,
            matcher: None,
        };
        for item in &debug_modes {
            match item.as_deref() {
                None => {}
                Some("histogram") => {
                    opts.histogram = true;
                }
                Some("layout") => {
                    opts.layout = true;
                }
                Some("references") => {
                    opts.references = true;
                }
                Some("contents") => {
                    opts.contents = true;
                }
                Some("stacks") => {}
                Some(other) => {
                    if other.starts_with("0x") {
                        match parse_hex_address(other) {
                            Some(addr) => {
                                opts.desired_address = Some(addr & 0xf0ff_ffff_ffff_ffff);
                                opts.layout = true;
                            }
                            None => invalid_usage("specified address is invalid"),
                        }
                    } else {
                        match ClassPatternMatcher::new(other, "-debug", false) {
                            Ok(m) => opts.matcher = Some(m),
                            Err(msg) => invalid_usage(&msg),
                        }
                    }
                }
            }
        }
        Some(opts)
    } else {
        None
    };

    // Open input memgraph and construct `ProcessObjectGraph`
    let mut mg = MemGraph::open(Path::new(&path))?;
    mg.set_symbol_sources(&symbol_sources)?;
    let mut pg = ProcessObjectGraph::from_memgraph(&mg)?;
    if raw_names {
        pg.show_raw_class_names = true;
    }
    if let Some(lvl) = content_override {
        pg.object_content_level_for_labels = lvl;
    }

    // Set up output destination (`stdout` or `--outputFile`)
    let mut out_writer: Box<dyn Write> = if let Some(ref ofile) = output_file {
        let f = File::create(ofile)?;
        Box::new(BufWriter::new(f))
    } else {
        Box::new(BufWriter::new(io::stdout().lock()))
    };

    if process_info_only {
        write!(out_writer, "{}", pg.process_description_string)?;
        write!(out_writer, "{}", pg.binary_images_description)?;
        if !pg.binary_images_description.ends_with('\n') {
            writeln!(out_writer)?;
        }
        out_writer.flush()?;
        return Ok(0);
    }

    // Handle `--autoreleasePools`
    if autorelease_pools {
        let code = autorelease::run_autorelease_pools(
            &pg,
            group_by_type,
            show_virtual,
            quiet,
            &mut out_writer,
        )?;
        out_writer.flush()?;
        return Ok(code);
    }

    // Handle `--trace` / `--traceTree`
    if let Some(treq) = parsed_trace {
        let my_pid = std::process::id();
        match treq {
            TraceRequest::SingleAddr(addr) => {
                if !trace::run_trace(&pg, addr, false, &mut out_writer)? {
                    out_writer.flush()?;
                    eprintln!(
                        "leaks[{my_pid}]: [fatal] address provided for reference tracing (0x{addr:x}) not found in target process's heap"
                    );
                    std::process::exit(255);
                }
            }
            TraceRequest::TreeAddr(addr) => {
                if !trace::run_trace(&pg, addr, true, &mut out_writer)? {
                    out_writer.flush()?;
                    eprintln!(
                        "leaks[{my_pid}]: [fatal] address provided for reference tracing (0x{addr:x}) not found in target process's heap"
                    );
                    std::process::exit(255);
                }
            }
        }
        out_writer.flush()?;
        return Ok(0);
    }

    // Handle `--referenceTree`
    if reference_tree {
        reftree::run_reference_tree(&pg, group_by_type, show_virtual, &mut out_writer)?;
        out_writer.flush()?;
        return Ok(0);
    }

    // Handle `--dominatorTree`
    if let Some(filter) = parsed_dom_filter {
        domtree::run_dominator_tree(
            &pg,
            group_by_type,
            show_virtual,
            quiet,
            filter,
            &mut out_writer,
        )?;
        out_writer.flush()?;
        return Ok(0);
    }

    // Handle `--debug`
    if let Some(ref mut dbg_opts) = parsed_debug {
        let opt_reader = if dbg_opts.stacks {
            mg.stack_log_reader().ok()
        } else {
            None
        };
        let opt_table = opt_reader
            .as_ref()
            .map(|r| uniquing::UniquingTable::new(&r.uniquing_table));
        let opt_images = if opt_reader.is_some() {
            Some(images::ImageTable::parse(&pg.binary_images_description))
        } else {
            None
        };
        let opt_sig = if opt_reader.is_some() {
            mg.signature().ok()
        } else {
            None
        };

        let dbg_sctx = match (
            opt_reader.as_ref(),
            opt_table.as_ref(),
            opt_images.as_ref(),
            opt_sig.as_ref(),
        ) {
            (Some(r), Some(t), Some(im), Some(s)) if dbg_opts.stacks => Some(DebugStackCtx {
                reader: r,
                table: t,
                images: im,
                sig: s,
            }),
            _ => None,
        };

        let summary = debug::run_debug_scan(&pg, dbg_opts, dbg_sctx.as_ref(), &mut out_writer)?;
        if dbg_opts.desired_address.is_none() && dbg_opts.matcher.is_none() {
            if !dbg_opts.histogram {
                writeln!(out_writer)?;
                pg.object_content_level_for_labels = 1;
                let leak_opts = LeakDetectorOptions {
                    list,
                    quiet: true,
                    suppress_output,
                    group_by_type,
                    nostacks: true,
                    full_stacks,
                    show_virtual,
                    vmalso,
                    vmonly,
                    check_abandoned,
                    excluded_symbols: excluded_symbols.clone(),
                    diff_from_display: None,
                };
                let _ = detector::run_leak_detector(
                    &pg,
                    &leak_opts,
                    None,
                    false,
                    &mut out_writer,
                )?;
            }
            summary.print(&mut out_writer)?;
        }
        out_writer.flush()?;
        return Ok(0);
    }

    // Handle `--diffFrom=<old_path>`
    if let Some(ref d) = diff_from {
        let my_pid = std::process::id();
        if d == &path {
            eprintln!("leaks[{my_pid}]: [fatal] memgraphs are from the same file [{d}]");
            std::process::exit(255);
        }
        let mut old_mg = MemGraph::open(Path::new(d)).map_err(|e| anyhow::anyhow!("diffFrom_error: {e:#}"))?;
        old_mg.set_symbol_sources(&symbol_sources)?;
        let old_pg = ProcessObjectGraph::from_memgraph(&old_mg)
            .map_err(|e| anyhow::anyhow!("diffFrom_error: {e:#}"))?;
        if old_pg.pid != pg.pid {
            eprintln!(
                "leaks[{my_pid}]: [fatal] Memgraphs are from different process identifiers [{}] and [{}]",
                pg.pid, old_pg.pid
            );
            std::process::exit(255);
        }
        let show_leaked_vm = vmalso || vmonly;
        let old_roots: Vec<bool> = (0..old_pg.nodes.len())
            .map(|u| !old_pg.is_node_dead(u) && old_pg.nodes[u].node_type != 0 && node_is_root(&old_pg.nodes[u]))
            .collect();
        let old_reach = old_pg.mark_reachable_nodes(&old_roots, if show_leaked_vm { 1 } else { 0 });
        let mut old_leaked_addrs: HashSet<u64> = HashSet::new();
        for u in 0..old_pg.nodes.len() {
            if !old_pg.is_node_dead(u) && old_pg.nodes[u].node_type != 0 && !old_reach[u] {
                old_leaked_addrs.insert(old_pg.nodes[u].address);
            }
        }
        if !old_leaked_addrs.is_empty() {
            let mut kept_any = false;
            for u in 0..pg.nodes.len() {
                if pg.is_node_dead(u) || pg.nodes[u].node_type == 0 {
                    continue;
                }
                if old_leaked_addrs.contains(&pg.nodes[u].address) {
                    pg.dead_nodes[u] = true;
                } else {
                    kept_any = true;
                }
            }
            if !kept_any {
                writeln!(
                    out_writer,
                    "No new leaks detected between memgraphs for process [{}].",
                    pg.pid
                )?;
                out_writer.flush()?;
                return Ok(0);
            }
            rebuild_pg_adjacency(&mut pg);
        }
    }

    // Normal leak detection (`VMULeakDetector`)
    let opt_reader = if !nostacks {
        mg.stack_log_reader().ok()
    } else {
        None
    };
    let opt_table = opt_reader
        .as_ref()
        .map(|r| uniquing::UniquingTable::new(&r.uniquing_table));
    let opt_images = if opt_reader.is_some() {
        Some(images::ImageTable::parse(&pg.binary_images_description))
    } else {
        None
    };
    let opt_sig = if opt_reader.is_some() {
        mg.signature().ok()
    } else {
        None
    };

    let leak_sctx = match (
        opt_reader.as_ref(),
        opt_table.as_ref(),
        opt_images.as_ref(),
        opt_sig.as_ref(),
    ) {
        (Some(r), Some(t), Some(im), Some(s)) => Some(LeakStackCtx {
            reader: r,
            table: t,
            images: im,
            sig: s,
        }),
        _ => None,
    };

    let leak_opts = LeakDetectorOptions {
        list,
        quiet,
        suppress_output,
        group_by_type,
        nostacks,
        full_stacks,
        show_virtual,
        vmalso,
        vmonly,
        check_abandoned,
        excluded_symbols,
        diff_from_display: diff_from,
    };

    let exit_code =
        detector::run_leak_detector(&pg, &leak_opts, leak_sctx.as_ref(), true, &mut out_writer)?;
    out_writer.flush()?;
    Ok(exit_code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_graph_edge_metadata() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/memgraph/first.memgraph");
        let graph = memgraph::MemGraph::open(&path).unwrap();
        assert_eq!(graph.reference_edge_count().unwrap(), 833027);
        assert_eq!(graph.compact_edge_shift(), 17);
        let edges = graph.compact_edges().unwrap();
        assert_eq!(edges.len(), 833027);
        let node_count = graph.node_namespace_size() as u32;
        assert!(edges.iter().all(|&(s, d)| s < node_count && d < node_count));
    }

    #[test]
    fn first_graph_leak_summary() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/memgraph/first.memgraph");
        let mg = memgraph::MemGraph::open(&path).unwrap();
        let pg = ProcessObjectGraph::from_memgraph(&mg).unwrap();
        let roots: Vec<bool> = (0..pg.nodes.len())
            .map(|u| !pg.is_node_dead(u) && pg.nodes[u].node_type != 0 && node_is_root(&pg.nodes[u]))
            .collect();
        let reach = pg.mark_reachable_nodes(&roots, 0);
        let mut count = 0u64;
        let mut bytes = 0u64;
        for (i, n) in pg.nodes.iter().enumerate() {
            if !pg.is_node_dead(i) && n.node_type != 0 && !reach[i] {
                count += 1;
                bytes += n.size;
            }
        }
        assert_eq!(count, 50);
        assert_eq!(bytes, 5_410_144);
    }

    #[test]
    fn debug_sym_truncation_matches_symbolication() {
        assert_eq!(format_debug_sym("+[NSObject(NSObject) load]"), "+[NSObject(NSObject) load]");
        assert_eq!(format_debug_sym("-[Foo<Bar> baz]"), "-[Foo<Bar> baz]");
        assert_eq!(format_debug_sym("__26+[NSObject(NSObject) load]_block_invoke"), "__26+[NSObject");
        assert_eq!(format_debug_sym("dyld4::start(dyld4::KernelArgs*, void*, void*)"), "dyld4::start");
        assert_eq!(format_debug_sym("Vec<int>::push(int)"), "Vec");
    }
}
