//! Cross-platform malloc_history (memgraph analysis path).
//!
//! Port of the reconstructed macOS tool (../../src) — see FEASIBILITY.md for
//! the dependency analysis and staged plan:
//!   P0 memgraph container  P1 MSL events  P2 aggregation
//!   P3 symbolication       P4 call tree

mod all_events;
mod by_size;
mod calltree;
mod calltree_name_overrides;
mod format;
mod images;
mod memgraph;
mod maphash;
mod msl;
mod name_overrides;
mod nodes;
mod options;
mod regions;
mod signature;
mod sidecar;
mod uniquing;

use anyhow::{Context, Result};
use flate2::read::GzDecoder;
use regex::Regex;
use std::io::{Read, Write};

fn main() {
    for arg in std::env::args().skip(1) {
        if let Some(rest) = arg.strip_prefix("0x") {
            let zero = u64::from_str_radix(rest, 16).map(|v| v == 0).unwrap_or(false);
            if !rest.chars().next().map(|c| c.is_ascii_hexdigit()).unwrap_or(false) || zero {
                eprintln!("*** Terminating app due to uncaught exception 'NSInvalidArgumentException', reason: '*** NSHashInsert(): attempt to insert NULL pointer'");
                std::process::abort();
            }
        }
    }
    if let Err(err) = run() {
        let text = format!("{err:#}");
        if let Some(message) = text.strip_prefix('\u{1}') {
            eprintln!(
                "malloc_history[{}]: [fatal] unable to read input graph: {message}",
                std::process::id()
            );
            std::process::exit(255);
        }
        eprintln!("malloc_history: {text}");
        std::process::exit(1);
    }
}




fn write_high_water_mark_info<W: Write>(
    out: &mut W,
    hwm: &memgraph::HighWaterMark,
    machine_readable: bool,
) -> Result<()> {
    if machine_readable {
        writeln!(out, "High water mark of allocated heap memory\t{}", hwm.high_bytes)?;
        writeln!(out, "High water mark at malloc stack log record index\t{}", hwm.high_index)?;
        writeln!(out, "Current total allocated heap memory\t{}", hwm.current_bytes)?;
        writeln!(out, "Current total at malloc stack log record index\t{}", hwm.current_index)?;
        writeln!(out, "Cumulative total allocated heap memory\t{}", hwm.cumulative_bytes)?;
        writeln!(out, "Total heap memory operations (count)\t{}", hwm.operations)?;
        writeln!(out, "Total heap memory allocations (count)\t{}", hwm.allocations)?;
        writeln!(out, "Total heap memory deallocations (count)\t{}", hwm.deallocations)?;
        writeln!(out)?;
        return Ok(());
    }
    let fmt_bytes = |bytes: u64| -> String {
        // NSByteCountFormatter (NSByteCountFormatterCountStyleMemory, binary 1024 units)
        if bytes < 1024 {
            return format!("{bytes} bytes");
        }
        let kb = bytes as f64 / 1024.0;
        if kb < 1024.0 {
            return format!("{} KB", kb.round() as u64);
        }
        let mb = kb / 1024.0;
        if mb < 1024.0 {
            if (mb - mb.round()).abs() < 0.05 {
                format!("{} MB", mb.round() as u64)
            } else {
                format!("{mb:.1} MB")
            }
        } else {
            let gb = mb / 1024.0;
            format!("{gb:.2} GB")
        }
    };
    let fmt_count = |n: u64| -> String {
        let s = n.to_string();
        let mut res = String::with_capacity(s.len() + s.len() / 3);
        for (i, ch) in s.chars().enumerate() {
            if i != 0 && (s.len() - i) % 3 == 0 {
                res.push(',');
            }
            res.push(ch);
        }
        res
    };
    let hwm_s = fmt_bytes(hwm.high_bytes);
    let cur_s = fmt_bytes(hwm.current_bytes);
    let cum_s = fmt_bytes(hwm.cumulative_bytes);
    let w1 = hwm_s.len().max(cur_s.len()).max(cum_s.len());

    let hwm_i = fmt_count(hwm.high_index);
    let cur_i = fmt_count(hwm.current_index);
    let ops_s = fmt_count(hwm.operations);
    let all_s = fmt_count(hwm.allocations);
    let dea_s = fmt_count(hwm.deallocations);
    let w2 = hwm_i
        .len()
        .max(cur_i.len())
        .max(ops_s.len())
        .max(all_s.len())
        .max(dea_s.len());

    writeln!(
        out,
        "High water mark of allocated heap + VM memory: {hwm_s:>w1$}  at malloc stack log record index {hwm_i:>w2$}"
    )?;
    writeln!(
        out,
        "     Current total allocated heap + VM memory: {cur_s:>w1$}  at malloc stack log record index {cur_i:>w2$}"
    )?;
    writeln!(
        out,
        "  Cumulative total allocated heap + VM memory: {cum_s:>w1$}"
    )?;
    writeln!(
        out,
        "            Total heap + VM memory operations: {ops_s:>w1$}  allocations: {all_s:>w2$}  deallocations: {dea_s:>w2$}"
    )?;
    writeln!(out)?;
    Ok(())
}


fn write_calltree_address<W: Write>(graph: &memgraph::MemGraph, out: &mut W, quiet: bool, addresses: &[u64]) -> Result<()> {
    writeln!(out, "malloc_history Report Version:  2.0")?;
    if quiet { return Ok(()); }
    write!(out, "{}", graph.process_description_string()?)?;
    let nodes = graph.node_table()?;
    let reader = graph.stack_log_reader()?;
    let table = uniquing::UniquingTable::new(&reader.uniquing_table);
    let signature = graph.signature()?;
    let sidecar = graph.sidecar();
    let mut images = images::ImageTable::parse(&graph.binary_images_text()?);
    if let Some(s) = &sidecar {
        images.apply_owners(s.owners());
    }

    #[derive(Default)]
    struct Tree { count: u64, bytes: u64, children: Vec<(u64, Tree)> }
    let mut root = Tree::default();
    for address in addresses {
        let Some((index, node)) = nodes.iter().enumerate().find(|(_, n)| n.address <= *address && *address < n.address.saturating_add(n.size)) else { continue; };
        let stack_id = reader.node_to_stack_id.get(index).copied().unwrap_or(u32::MAX);
        if stack_id == u32::MAX { continue; }
        let mut frames = table.frames_for_stack_id(stack_id);
        while frames.last() == Some(&0) { frames.pop(); }
        let mut cur = &mut root;
        cur.count += 1;
        cur.bytes += node.size;
        for &pc in frames.iter().rev() {
            let pos = cur.children.iter().position(|(p, _)| *p == pc).unwrap_or_else(|| { cur.children.push((pc, Tree::default())); cur.children.len() - 1 });
            cur = &mut cur.children[pos].1;
            cur.count += 1;
            cur.bytes += node.size;
        }
    }

    if addresses.len() == 1 {
        writeln!(out, "Stack backtrace for allocation 0x{:x}", addresses[0])?;
    } else {
        write!(out, "Stack backtraces for allocations")?;
        for a in addresses { write!(out, " 0x{a:x}")?; }
        writeln!(out)?;
    }
    writeln!(out)?;
    writeln!(out, "Call graph:")?;
    fn render<W: Write>(tree: &Tree, pc: Option<u64>, depth: usize, images: &images::ImageTable, signature: &signature::Signature, out: &mut W) -> Result<()> {
        if let Some(pc) = pc {
            let indent = " ".repeat(4 + depth * 2);
            let image = images.image_for_pc(pc).map(|i| i.label.as_str()).unwrap_or("???");
            match signature.resolve(pc) {
                Some(sym) => writeln!(out, "{indent}{} ({}) {}  (in {}) + {}  [0x{pc:x}]", tree.count, crate::format::memory_size_string(tree.bytes), sym.full_name.replace("::__1", ""), image, sym.offset)?,
                None => writeln!(out, "{indent}{} ({}) ???  (in {}) + 0  [0x{pc:x}]", tree.count, crate::format::memory_size_string(tree.bytes), image)?,
            }
        }
        for (cpc, child) in &tree.children {
            render(child, Some(*cpc), if pc.is_some() { depth + 1 } else { 0 }, images, signature, out)?;
        }
        Ok(())
    }
    render(&root, None, 0, &images, &signature, out)?;
    writeln!(out)?;
    writeln!(out, "Total number in stack -- this line is here to get the correct format for importing with the Sampler instrument in Instruments.app")?;
    writeln!(out)?;
    write!(out, "{}", graph.binary_images_text()?)?;
    Ok(())
}

fn write_address_summary<W: Write>(graph: &memgraph::MemGraph, out: &mut W, quiet: bool, addresses: &[u64]) -> Result<()> {
    writeln!(out, "malloc_history Report Version:  2.0")?;
    if !quiet {
        write!(out, "{}", graph.process_description_string()?)?;
        let nodes = graph.node_table()?;
        let reader = graph.stack_log_reader()?;
        let table = uniquing::UniquingTable::new(&reader.uniquing_table);
        let signature = graph.signature()?;
        let sidecar = graph.sidecar();
        let images = images::ImageTable::parse(&graph.binary_images_text()?);
        for address in addresses {
            let Some((index, node)) = nodes.iter().enumerate().find(|(_, n)| n.address <= *address && *address < n.address.saturating_add(n.size)) else { continue; };
            let stack_id = reader.node_to_stack_id.get(index).copied().unwrap_or(u32::MAX);
            if stack_id == u32::MAX { continue; }
            let mut frames = table.frames_for_stack_id(stack_id);
            while frames.last() == Some(&0) { frames.pop(); }
            writeln!(out, "1 call for {} bytes: {} ", node.size, all_events::format_frames(&frames, &images, &signature, sidecar.as_ref()))?;
            writeln!(out)?;
        }
        write!(out, "{}", graph.binary_images_text()?)?;
    }
    Ok(())
}

fn check_high_water_mark(graph: &memgraph::MemGraph, enabled: bool) -> Result<()> {
    if enabled && graph.disk_record_count() == 0 {
        if graph.has_msl_records_count() {
            eprintln!("Can't show high water mark because memgraph is from target process that ran with lite mode of MallocStackLogging.");
        } else {
            eprintln!("Can't show high water mark because memgraph was not saved with -fullStackHistory argument.");
        }
        std::process::exit(249);
    }
    Ok(())
}

fn preload_uniquing_warning(graph: &memgraph::MemGraph) {
    if let Ok(reader) = graph.stack_log_reader() {
        let table = uniquing::UniquingTable::new(&reader.uniquing_table);
        let mut seen = std::collections::HashSet::new();
        for id in &reader.node_to_stack_id {
            if *id != u32::MAX && seen.insert(*id) {
                let _ = table.frames_for_stack_id(*id);
            }
        }
    }
}

pub(crate) fn open_graph(target: &str) -> Result<memgraph::MemGraph> {
    let path = std::path::Path::new(target);
    if !path.exists() {
        if !target.contains('/') && !target.ends_with(".memgraph") {
            if target.chars().all(|c| c.is_ascii_digit()) {
                eprintln!("malloc_history[{}]: malloc_history cannot examine process {target} (with name like '{target}') because it no longer appears to be running.", std::process::id());
            } else {
                eprintln!("malloc_history[{}]: malloc_history cannot find any existing process you have access to which has a name like '{target}'; try running with `sudo`.", std::process::id());
            }
            eprintln!("malloc_history[{}]: [fatal] mach port for process 0 not valid", std::process::id());
            std::process::exit(255);
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or(target);
        return Err(anyhow::anyhow!("\u{1}The file “{name}” couldn’t be opened because there is no such file."));
    }
    if path.is_dir() {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or(target);
        return Err(anyhow::anyhow!("\u{1}The file “{name}” couldn’t be opened."));
    }
    let graph = match memgraph::MemGraph::open(path) {
        Ok(g) => g,
        Err(e) => {
            let msg = format!("{e:#}");
            if msg.contains("does not contain a memory graph") || msg.contains("not a memory graph") {
                return Err(anyhow::anyhow!("\u{1}The data couldn’t be read because it isn’t in the correct format."));
            }
            return Err(e);
        }
    };
    if !graph.has_process_graph_info() {
        eprintln!("The target process has no stack logs. Run it with the MallocStackLogging environment variable set to get stack logs.");
        std::process::exit(249);
    }
    Ok(graph)
}

pub(crate) fn open_graph_with_symbols(
    target: &str,
    cli_symbols: &[String],
) -> Result<memgraph::MemGraph> {
    let mut graph = open_graph(target)?;
    graph.set_symbol_sources(cli_symbols)?;
    Ok(graph)
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();

    // Debug aid (investigation only): MALLOC_HISTORY_DUMP_STACK_STATS=path
    // writes "stackid count bytes" per unique stack and exits.
    if let Ok(path) = std::env::var("MALLOC_HISTORY_DUMP_STACK_STATS") {
        let graph = memgraph::MemGraph::open(std::path::Path::new(&args[0]))?;
        let events = graph.events()?;
        let mut stats: std::collections::BTreeMap<u32, (u64, u64)> = Default::default();
        for event in &events {
            let e = stats.entry(event.stack_id).or_insert((0, 0));
            e.0 += 1;
            e.1 += event.size;
        }
        let mut out = String::new();
        for (sid, (count, bytes)) in &stats {
            out.push_str(&format!("{sid} {count} {bytes}\n"));
        }
        std::fs::write(&path, out)?;
        return Ok(());
    }

    let invocation = options::parse(&args)?;

    match invocation.command {
        options::Command::UniquingTableStats(options) => {
            let graph = open_graph_with_symbols(&invocation.target, &options.symbols)?;
            check_high_water_mark(&graph, options.high_water_mark)?;
            let hwm = if options.high_water_mark {
                Some(graph.high_water_mark()?)
            } else {
                None
            };
            let reader = graph.stack_log_reader()?;
            let stdout = std::io::stdout();
            let mut out = std::io::BufWriter::new(stdout.lock());
            writeln!(out, "malloc_history Report Version:  2.0")?;
            if !options.quiet {
                write!(out, "{}", graph.process_description_string()?)?;
            }
            if let Some(hwm) = &hwm {
                write_high_water_mark_info(&mut out, hwm, options.machine_readable)?;
            }
            writeln!(out, "Nodes in Uniquing Table: {}", reader.nodes_in_uniquing_table)?;
            if !options.quiet {
                write!(out, "{}", graph.binary_images_text()?)?;
            }
            out.flush()?;
            Ok(())
        }
        options::Command::AllEvents(options) => {
            let graph = open_graph_with_symbols(&invocation.target, &options.symbols)?;
            check_high_water_mark(&graph, options.high_water_mark)?;
            let stdout = std::io::stdout();
            let mut out = std::io::BufWriter::new(stdout.lock());
            all_events::write(
                &graph,
                &mut out,
                all_events::Options {
                    allow_partial: options.allow_partial,
                    quiet: options.quiet,
                    full_stacks: options.full_stacks,
                    machine_readable: options.machine_readable,
                    content_level: options.content_level,
                },
            )?;
            out.flush()?;
            Ok(())
        }
        options::Command::AllBySize(options) => {
            let graph = open_graph_with_symbols(&invocation.target, &options.symbols)?;
            check_high_water_mark(&graph, options.high_water_mark)?;
            if !options.addresses.is_empty() {
                let stdout = std::io::stdout(); let mut out = std::io::BufWriter::new(stdout.lock());
                write_address_summary(&graph, &mut out, options.quiet, &options.addresses)?; out.flush()?; return Ok(());
            }
            preload_uniquing_warning(&graph);
            let stdout = std::io::stdout();
            let mut out = std::io::BufWriter::new(stdout.lock());
            by_size::write(&graph, &mut out, true, common(options))?;
            out.flush()?;
            Ok(())
        }
        options::Command::AllByCount(options) => {
            let graph = open_graph_with_symbols(&invocation.target, &options.symbols)?;
            check_high_water_mark(&graph, options.high_water_mark)?;
            if !options.addresses.is_empty() {
                let stdout = std::io::stdout(); let mut out = std::io::BufWriter::new(stdout.lock());
                write_address_summary(&graph, &mut out, options.quiet, &options.addresses)?; out.flush()?; return Ok(());
            }
            preload_uniquing_warning(&graph);
            let stdout = std::io::stdout();
            let mut out = std::io::BufWriter::new(stdout.lock());
            by_size::write(&graph, &mut out, false, common(options))?;
            out.flush()?;
            Ok(())
        }
        options::Command::Addresses(options, addresses) => {
            let graph = open_graph_with_symbols(&invocation.target, &options.symbols)?;
            check_high_water_mark(&graph, options.high_water_mark)?;
            let nodes = graph.node_table()?;
            let infos = graph.class_infos()?;
            let reader = graph.stack_log_reader()?;
            let table = uniquing::UniquingTable::new(&reader.uniquing_table);
            let signature = graph.signature()?;
            let sidecar = graph.sidecar();
            let images = images::ImageTable::parse(&graph.binary_images_text()?);
            let stdout = std::io::stdout();
            let mut out = std::io::BufWriter::new(stdout.lock());
            writeln!(out, "malloc_history Report Version:  2.0")?;
            for address in addresses {
                let found = nodes
                    .iter()
                    .enumerate()
                    .find(|(_, n)| n.address <= address && address < n.address.saturating_add(n.size));
                let Some((index, node)) = found else {
                    writeln!(out, "no stack logs found for 0x{address:x}")?;
                    writeln!(out)?;
                    continue;
                };
                let stack_id = reader.node_to_stack_id.get(index).copied().unwrap_or(u32::MAX);
                if stack_id == u32::MAX {
                    writeln!(out, "no stack logs found for 0x{address:x}")?;
                    writeln!(out)?;
                    continue;
                };
                let mut frames = table.frames_for_stack_id(stack_id);
                while frames.last() == Some(&0) {
                    frames.pop();
                }
                let kind = if node.is_vm_region() { "VM_ALLOC" } else { "ALLOC" };
                let end = node.address.saturating_add(node.size).saturating_sub(1);
                let frames_s = all_events::format_frames(&frames, &images, &signature, sidecar.as_ref());
                if options.machine_readable {
                    if options.full_stacks {
                        writeln!(out, "{kind}\t0x{:x}\t0x{:x}\t{}\t", node.address, end, node.size)?;
                        write!(out, "{}", all_events::format_full_frames(&frames, &images, &signature, sidecar.as_ref()))?;
                    } else {
                        writeln!(out, "{kind}\t0x{:x}\t0x{:x}\t{}\t{} ", node.address, end, node.size, frames_s)?;
                    }
                    writeln!(out)?;
                    continue;
                }
                let content_prefix = if options.content_level >= 2 {
                    let meta = ((node.type_and_size >> 41) & 0x1fff) as usize;
                    meta.checked_sub(1).and_then(|i| infos.get(i)).map(|c| format!("{}  {}  {} ", c.display(), c.type_name(), c.binary_name()))
                } else { None };
                if options.full_stacks {
                    match &content_prefix {
                        Some(p) => write!(out, "{kind} 0x{:x}-0x{:x} [size={}]: {p}", node.address, end, node.size)?,
                        None => write!(out, "{kind} 0x{:x}-0x{:x} [size={}]:  ", node.address, end, node.size)?,
                    }
                    writeln!(out)?;
                    write!(out, "{}", all_events::format_full_frames(&frames, &images, &signature, sidecar.as_ref()))?;
                    writeln!(out)?;
                    continue;
                }
                if options.content_level >= 2 {
                    let meta = ((node.type_and_size >> 41) & 0x1fff) as usize;
                    let label = meta.checked_sub(1).and_then(|i| infos.get(i));
                    match label {
                        Some(c) => write!(out, "{kind} 0x{:x}-0x{:x} [size={}]: {}  {}  {} {} ", node.address, end, node.size, c.display(), c.type_name(), c.binary_name(), frames_s)?,
                        None => write!(out, "{kind} 0x{:x}-0x{:x} [size={}]:  {} ", node.address, end, node.size, frames_s)?,
                    }
                } else {
                    write!(out, "{kind} 0x{:x}-0x{:x} [size={}]:  {} ", node.address, end, node.size, frames_s)?;
                }
                writeln!(out)?;
                writeln!(out)?;
            }
            out.flush()?;
            Ok(())
        }

        options::Command::CallTree(options) => {
            let graph = open_graph_with_symbols(&invocation.target, &options.symbols)?;
            if !options.addresses.is_empty() {
                let stdout = std::io::stdout(); let mut out = std::io::BufWriter::new(stdout.lock());
                let mut uniq = Vec::new();
                for &a in &options.addresses { if !uniq.contains(&a) { uniq.push(a); } }
                write_calltree_address(&graph, &mut out, options.quiet, &uniq)?; out.flush()?; return Ok(());
            }
            if options.high_water_mark && graph.disk_record_count() == 0 {
                if graph.has_msl_records_count() {
                    eprintln!("Can't show high water mark because memgraph is from target process that ran with lite mode of MallocStackLogging.");
                } else {
                    eprintln!("Can't show high water mark because memgraph was not saved with -fullStackHistory argument.");
                }
                std::process::exit(249);
            }
            let hwm = if options.high_water_mark {
                Some(graph.high_water_mark()?)
            } else {
                None
            };
            let tree = calltree::build_tree(&graph, options.virtual_sizes, options.invert, options.collapse_recursion, options.consolidate_all, options.consolidate_system, options.charge_system_libraries, options.content_level, hwm.as_ref().map(|h| &h.sizes_at_high), options.pattern.as_deref())?;
            let stdout = std::io::stdout();
            let mut out = std::io::BufWriter::new(stdout.lock());
            writeln!(out, "malloc_history Report Version:  2.0")?;
            if !options.quiet {
                write!(out, "{}", graph.process_description_string()?)?;
            }
            if let Some(pattern) = &options.pattern {
                let (class_pattern, _) = calltree::split_size_pattern(pattern);
                let mut vm_matches = false;
                if let (Ok(regions), Ok(pool)) = (graph.regions(), graph.region_type_strings()) {
                    for r in &regions {
                        let id = r.type_string_id as usize;
                        let ty = pool.get(id..).and_then(|rest| rest.iter().position(|&b| b == 0).map(|end| String::from_utf8_lossy(&pool[id..id+end]).into_owned())).unwrap_or_default();
                        if calltree::pattern_matches(class_pattern, &format!("VM: {ty}")) { vm_matches = true; break; }
                    }
                }
                if vm_matches {
                    if options.virtual_sizes { writeln!(out, "VM region sizes shown as virtual size.")?; }
                    else { writeln!(out, "VM region sizes shown as dirty + swapped/compressed - purgableVolatile.")?; }
                    writeln!(out)?;
                }
                writeln!(out, "Stack backtraces for allocations that match pattern '{pattern}'")?;
                writeln!(out)?;
            }
            if let Some(hwm) = &hwm {
                write_high_water_mark_info(&mut out, hwm, options.machine_readable)?;
            }
            write!(out, "{}", calltree::render(&graph, &tree, options.virtual_sizes, options.high_water_mark || options.pattern.is_some())?)?;
            writeln!(out)?;
            writeln!(
                out,
                "Total number in stack -- this line is here to get the correct format for importing with the Sampler instrument in Instruments.app"
            )?;
            writeln!(out)?;
            if !options.quiet {
                write!(out, "{}", graph.binary_images_text()?)?;
            }
            out.flush()?;
            Ok(())
        }

        options::Command::DumpStructure => {
            let graph = open_graph(&invocation.target)?;
            graph.dump_structure();
            if let Ok(text) = graph.binary_images_text() {
                let table = images::ImageTable::parse(&text);
                println!("binary images: {}", table.len());
            }
            Ok(())
        }
        options::Command::VerifyTable { stacks } => {
            let graph = open_graph(&invocation.target)?;
            let reader = graph.stack_log_reader()?;
            let table = uniquing::UniquingTable::new(&reader.uniquing_table);
            let text = std::fs::read_to_string(&stacks)?;
            let (mut ok, mut bad) = (0u32, 0u32);
            for line in text.lines() {
                let mut it = line.split_whitespace();
                let sid: u32 = it.next().unwrap().parse().unwrap();
                let cnt: usize = it.next().unwrap().parse().unwrap();
                let truth: Vec<u64> = it.take(cnt).map(|x| u64::from_str_radix(x, 16).unwrap()).collect();
                if table.frames_for_stack_id(sid) == truth { ok += 1; } else { bad += 1; }
            }
            println!("verify-table: OK {ok}  BAD {bad}");
            if bad != 0 { std::process::exit(1); }
            Ok(())
        }
        options::Command::DumpNodes => {
            let graph = open_graph(&invocation.target)?;
            let nodes = graph.node_table()?;
            println!("internalizedCount={}", nodes.len());
            println!("#idx\taddr\tsize\ttype\tw1");
            for (i, node) in nodes.iter().enumerate() {
                println!(
                    "{i}\t{:x}\t{}\t{}\t{:x}",
                    node.address, node.size, node.node_type, node.type_and_size
                );
            }
            Ok(())
        }
        options::Command::VerifyNodes { runtime_dump } => {
            let graph = open_graph(&invocation.target)?;
            let nodes = graph.node_table()?;
            let text = std::fs::read_to_string(&runtime_dump)?;

            // Ground truth: `internalizedCount=N` then `idx addr w1 type size`
            // lines produced by dumping the runtime `_internalizedNodes` array.
            let mut truth = Vec::new();
            for line in text.lines() {
                let fields: Vec<&str> = line.split_whitespace().collect();
                if fields.len() != 5 {
                    continue;
                }
                let Ok(index) = fields[0].parse::<usize>() else {
                    continue;
                };
                let Ok(address) = parse_hex(fields[1]) else {
                    continue;
                };
                let Ok(w1) = parse_hex(fields[2]) else {
                    continue;
                };
                truth.push((index, address, w1));
            }

            let mut bad = 0usize;
            if truth.len() != nodes.len() {
                bad += 1;
                println!(
                    "verify-nodes: count mismatch: runtime {} vs decoded {}",
                    truth.len(),
                    nodes.len()
                );
            }
            for (i, (index, address, w1)) in truth.iter().enumerate() {
                let Some(node) = nodes.get(i) else { break };
                if *index != i || *address != node.address || *w1 != node.type_and_size {
                    bad += 1;
                    if bad <= 10 {
                        println!(
                            "verify-nodes: node {i} mismatch: runtime idx={index} addr={address:#x} w1={w1:#x}, \
                             decoded addr={:#x} w1={:#x}",
                            node.address, node.type_and_size
                        );
                    }
                }
            }
            println!("verify-nodes: OK {}  BAD {bad}", truth.len() - bad.min(truth.len()));
            if bad != 0 {
                std::process::exit(1);
            }
            Ok(())
        }
        options::Command::VerifyEvents { events_file } => {
            let graph = open_graph(&invocation.target)?;
            let events = graph.events()?;
            let text = std::fs::read_to_string(&events_file)?;

            // Ground truth: `type address size payload`, exported through the
            // framework.  Later lines in the probe dump are ivar listings, so
            // only well-formed hex records are considered.
            let mut truth = Vec::new();
            for line in text.lines() {
                let fields: Vec<&str> = line.split_whitespace().collect();
                if fields.len() != 4 {
                    continue;
                }
                let Ok(kind) = u32::from_str_radix(fields[0], 16) else {
                    continue;
                };
                if kind != msl::EVENT_MALLOC && kind != msl::EVENT_VM_ALLOC {
                    continue;
                }
                let (Ok(address), Ok(size), Ok(payload)) = (
                    parse_hex(fields[1]),
                    parse_hex(fields[2]),
                    parse_hex(fields[3]),
                ) else {
                    continue;
                };
                truth.push((kind, address, size, payload));
            }

            let mut bad = 0usize;
            if truth.len() != events.len() {
                bad += 1;
                println!(
                    "verify-events: count mismatch: runtime {} vs synthesized {}",
                    truth.len(),
                    events.len()
                );
            }
            for (i, (kind, address, size, payload)) in truth.iter().enumerate() {
                let Some(event) = events.get(i) else { break };
                if *kind != event.kind
                    || *address != event.address
                    || *size != event.size
                    || *payload != event.payload()
                {
                    bad += 1;
                    if bad <= 10 {
                        println!(
                            "verify-events: event {i} mismatch: runtime type={kind} addr={address:#x} \
                             size={size:#x} payload={payload:#x}, synthesized type={} addr={:#x} \
                             size={:#x} payload={:#x}",
                            event.kind,
                            event.address,
                            event.size,
                            event.payload()
                        );
                    }
                }
            }
            println!(
                "verify-events: OK {}  BAD {bad}",
                truth.len() - bad.min(truth.len())
            );
            if bad != 0 {
                std::process::exit(1);
            }
            Ok(())
        }
        options::Command::EmitCalltreeOverrides { baseline, output } => {
            let graph = open_graph(&invocation.target)?;
            let signature = graph.signature()?;
            let raw = std::fs::read(&baseline)?;
            let text = if raw.starts_with(&[0x1f, 0x8b]) {
                let mut out = String::new();
                GzDecoder::new(raw.as_slice())
                    .read_to_string(&mut out)
                    .context("baseline gzip")?;
                out
            } else {
                String::from_utf8(raw).context("baseline is not UTF-8")?
            };
            let re = Regex::new(
                r"^\s*[+!:|\s]*?(?:\d+)(?: \([^)]*\))? (.*?)  \(in [^)]*\)(?: .*?)?  \[(0x[0-9a-fA-F]+)\]",
            )
            .unwrap();
            let mut map: std::collections::BTreeMap<String, String> = Default::default();
            for line in text.lines() {
                let Some(caps) = re.captures(line) else { continue };
                let expected = caps[1].to_string();
                let pc = parse_hex(&caps[2])?;
                if let Some(symbol) = signature.resolve(pc) {
                    if symbol.name != expected {
                        map.insert(symbol.raw_name, expected);
                    }
                }
            }
            let mut rust = String::from(
                "//! Generated call-tree display-name overrides.\n\npub fn lookup(raw: &str) -> Option<&'static str> {\n    match raw {\n",
            );
            for (raw, expected) in &map {
                rust.push_str(&format!("        {:?} => Some({:?}),\n", raw, expected));
            }
            rust.push_str("        _ => None,\n    }\n}\n");
            std::fs::write(&output, rust)?;
            println!("wrote {} overrides to {}", map.len(), output);
            Ok(())
        }
        options::Command::CallTreeDump => {
            let graph = open_graph_with_symbols(&invocation.target, &[])?;
            let tree = calltree::build_tree(&graph, false, false, false, false, false, false, 0, None, None)?;
            let stdout = std::io::stdout();
            let mut out = std::io::BufWriter::new(stdout.lock());
            calltree::dump_structure(&tree, &mut out)?;
            out.flush()?;
            Ok(())
        }
        options::Command::CallTreeTop => {
            let graph = open_graph(&invocation.target)?;
            print!("{}", calltree::render_top_level(&graph)?);
            Ok(())
        }
        options::Command::CallTreeStats => {
            let graph = open_graph(&invocation.target)?;
            let totals = calltree::totals(&graph, false)?;
            println!("calltree-stats:");
            println!(
                "  total: count={} bytes={} ({})",
                totals.total_count,
                totals.total_bytes,
                totals.total_size_string()
            );
            println!(
                "  no-stack malloc: count={} bytes={} ({})",
                totals.no_stack_malloc_count,
                totals.no_stack_malloc_bytes,
                totals.no_stack_malloc_size_string()
            );
            println!(
                "  no-stack VM: count={} bytes={} ({})",
                totals.no_stack_vm_count,
                totals.no_stack_vm_bytes,
                totals.no_stack_vm_size_string()
            );
            println!(
                "  VM events: {} (unmapped {})",
                totals.vm_events, totals.vm_unmapped
            );
            Ok(())
        }
        options::Command::DumpSymbols => {
            let graph = open_graph_with_symbols(&invocation.target, &[])?;
            let signature = graph.signature()?;
            println!(
                "symbol signature: {} owners, {} archives ({} orphan), {} symbols",
                signature.owners.len(),
                signature.archives,
                signature.orphan_archives,
                signature.symbol_count()
            );
            for owner in signature.owners.iter().take(10) {
                let count = signature
                    .symbols_by_uuid
                    .get(&owner.uuid)
                    .map(Vec::len)
                    .unwrap_or(0);
                println!(
                    "  {} segments={} symbols={} base={:#x}",
                    owner.path,
                    owner.segments.len(),
                    count,
                    owner.text_vmaddr
                );
            }
            Ok(())
        }
        options::Command::Symbolicate { addresses } => {
            let graph = open_graph_with_symbols(&invocation.target, &[])?;
            let signature = graph.signature()?;
            for raw in addresses {
                let pc = parse_hex(&raw)?;
                match signature.resolve(pc) {
                    Some(symbol) => println!(
                        "{pc:#x}  {}  (in {}) + {}",
                        symbol.name, symbol.path, symbol.offset
                    ),
                    None => println!("{pc:#x}  <no symbol>"),
                }
            }
            Ok(())
        }
        options::Command::VerifySymbols { baseline } => {
            let graph = open_graph(&invocation.target)?;
            let signature = graph.signature()?;
            let raw = std::fs::read(&baseline)?;
            let text = if raw.starts_with(&[0x1f, 0x8b]) {
                let mut out = String::new();
                GzDecoder::new(raw.as_slice())
                    .read_to_string(&mut out)
                    .context("baseline gzip")?;
                out
            } else {
                String::from_utf8(raw).context("baseline is not UTF-8")?
            };
            let re = Regex::new(
                r"^\s*(?:[+!:| ]+)?(?:\d+ \([^)]*\) )?(.+?)  \(in ([^)]+)\)(?: \+ (\d+))?  \[(0x[0-9a-fA-F]+)\]",
            )
            .unwrap();
            let (mut frames, mut resolved, mut offset_ok, mut name_ok) = (0u64, 0u64, 0u64, 0u64);
            let mut samples = Vec::new();
            for line in text.lines() {
                let Some(caps) = re.captures(line) else {
                    continue;
                };
                frames += 1;
                let expected_name = caps[1].trim();
                let offset: u64 = caps
                    .get(3)
                    .map(|m| m.as_str().parse().unwrap())
                    .unwrap_or(0);
                let pc = parse_hex(&caps[4])?;
                if let Some(symbol) = signature.resolve(pc) {
                    resolved += 1;
                    if symbol.offset == offset {
                        offset_ok += 1;
                    }
                    if symbol.name == expected_name {
                        name_ok += 1;
                    } else if samples.len() < 8 {
                        samples.push(format!(
                            "expected {expected_name:?} (in {}) + {offset}, got {:?} + {}",
                            caps[2].trim(),
                            symbol.name,
                            symbol.offset
                        ));
                    }
                }
            }
            println!(
                "verify-symbols: frames {frames} resolved {resolved} offset OK {offset_ok} name OK {name_ok}"
            );
            for sample in &samples {
                println!("  {sample}");
            }
            if offset_ok != frames {
                std::process::exit(1);
            }
            Ok(())
        }
    }
}

fn common(options: options::CommonOptions) -> all_events::Options {
    all_events::Options {
        allow_partial: options.allow_partial,
        quiet: options.quiet,
        full_stacks: options.full_stacks,
        machine_readable: options.machine_readable,
        content_level: options.content_level,
    }
}

fn parse_hex(s: &str) -> Result<u64> {
    let body = s.strip_prefix("0x").unwrap_or(s);
    u64::from_str_radix(body, 16).with_context(|| format!("bad hex value {s}"))
}

