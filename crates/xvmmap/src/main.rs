mod calltree_name_overrides;
#[cfg(test)]
mod format;
#[cfg(test)]
mod images;
mod memgraph;
#[cfg(test)]
mod msl;
mod name_overrides;
mod nodes;
mod regions;
mod signature;

use anyhow::Result;
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::Path;

fn main() {
    if let Err(e) = run() {
        let text = format!("{e:#}");
        let raw_args: Vec<String> = std::env::args().skip(1).collect();
        let target = find_target_arg(&raw_args).unwrap_or_default();
        if text.contains("Permission denied") {
            let base = Path::new(&target)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&target);
            eprintln!(
                "vmmap[{}]: [fatal] unable to read input graph: The file “{base}” couldn’t be opened because you don’t have permission to view it.",
                std::process::id()
            );
            std::process::exit(255);
        }
        if text.contains("No such file or directory") {
            if !target.contains('/') && !target.ends_with(".memgraph") {
                if !target.is_empty() && target.chars().all(|c| c.is_ascii_digit()) {
                    eprintln!(
                        "vmmap[{}]: vmmap cannot examine process {target} (with name like '{target}') because it no longer appears to be running.",
                        std::process::id()
                    );
                } else {
                    eprintln!(
                        "vmmap[{}]: vmmap cannot find any existing process you have access to which has a name like '{target}'; try running with `sudo`.",
                        std::process::id()
                    );
                }
                eprintln!(
                    "vmmap[{}]: [fatal] mach port for process 0 not valid",
                    std::process::id()
                );
                std::process::exit(255);
            }
        }
        if text.contains("unable to read input graph") && text.contains("No such file or directory")
        {
            let path = text
                .split("unable to read input graph: ")
                .nth(1)
                .and_then(|r| r.split(": No such file").next())
                .unwrap_or("");
            let base = Path::new(path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(path);
            eprintln!(
                "vmmap[{}]: [fatal] unable to read input graph: The file “{base}” couldn’t be opened because there is no such file.",
                std::process::id()
            );
            std::process::exit(255);
        }
        if text.contains("File does not contain a memory graph")
            || text.contains("isn’t in the correct format")
        {
            eprintln!(
                "vmmap[{}]: [fatal] unable to read input graph: The data couldn’t be read because it isn’t in the correct format.",
                std::process::id()
            );
            std::process::exit(255);
        }
        if text.contains("Is a directory") {
            let base = Path::new(&target)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&target);
            eprintln!(
                "vmmap[{}]: [fatal] unable to read input graph: The file “{base}” couldn’t be opened.",
                std::process::id()
            );
            std::process::exit(255);
        }
        eprintln!("xvmmap: {e:#}");
        std::process::exit(1);
    }
}

fn find_target_arg(args: &[String]) -> Option<String> {
    let mut after_dd = false;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        i += 1;
        if !after_dd && a == "--" {
            after_dd = true;
            continue;
        }
        if !after_dd && matches!(a.as_str(), "--symbols" | "-symbols" | "--dsym" | "-dsym") {
            i += 1;
            continue;
        }
        if after_dd || !a.starts_with('-') || a == "-" {
            return Some(a.clone());
        }
    }
    None
}

#[derive(Default, Clone)]
struct CliOptions {
    sort_by_size: bool,
    wide: bool,
    verbose: bool,
    attributes: bool,
    pages: bool,
    interleaved: bool,
    submaps: bool,
    all_split_libs: bool,
    no_coalesce: bool,
    no_malloc: bool,
    summary: bool,
    show_stacks: bool,
    full_stacks: bool,
    exclude_personal_info: bool,
    shortened_output: bool,
    show_object_id: bool,
    symbol_sources: Vec<String>,
}

#[derive(Clone, Copy)]
struct OptDef {
    long: &'static str,
    short: Option<char>,
}

const OPT_DEFS: &[OptDef] = &[
    OptDef { long: "sortBySize", short: Some('s') },
    OptDef { long: "wide", short: Some('w') },
    OptDef { long: "verbose", short: Some('v') },
    OptDef { long: "attributes", short: Some('a') },
    OptDef { long: "resident", short: None },
    OptDef { long: "dirty", short: None },
    OptDef { long: "swapped", short: None },
    OptDef { long: "purge", short: None },
    OptDef { long: "pages", short: None },
    OptDef { long: "interleaved", short: None },
    OptDef { long: "submaps", short: None },
    OptDef { long: "allSplitLibs", short: None },
    OptDef { long: "noCoalesce", short: None },
    OptDef { long: "noMalloc", short: None },
    OptDef { long: "summary", short: None },
    OptDef { long: "stacks", short: None },
    OptDef { long: "fullStacks", short: None },
    OptDef { long: "forkCorpse", short: None },
    OptDef { long: "forkCorpseRetryTime", short: None },
    OptDef { long: "getCorpseFromParent", short: None },
    OptDef { long: "physFootprint", short: None },
    OptDef { long: "noPhysFootprint", short: None },
    OptDef { long: "excludePersonalInfo", short: None },
    OptDef { long: "showTiming", short: None },
    OptDef { long: "help", short: Some('h') },
    OptDef { long: "allProcesses", short: None },
    OptDef { long: "shortenedOutput", short: None },
    OptDef { long: "excResource", short: None },
    OptDef { long: "testRegionsAroundAddress", short: None },
    OptDef { long: "object_id", short: None },
];

fn usage_error(code: i32, msg: &str) -> ! {
    eprintln!("[invalid usage]: {msg}");
    eprintln!();
    eprint!("{}", include_str!("help.txt"));
    std::process::exit(if code < 0 { 255 } else { code });
}

fn match_long_opt(name: &str) -> Result<&'static str, ()> {
    for def in OPT_DEFS {
        if def.long == name {
            return Ok(def.long);
        }
    }
    let mut matched: Option<&'static str> = None;
    for def in OPT_DEFS {
        if def.long.starts_with(name) {
            if matched.is_some() {
                return Err(());
            }
            matched = Some(def.long);
        }
    }
    matched.ok_or(())
}

fn match_short_opt(ch: char) -> Option<&'static str> {
    OPT_DEFS.iter().find(|d| d.short == Some(ch)).map(|d| d.long)
}

fn apply_option(name: &str, opts: &mut CliOptions) {
    match name {
        "help" => {
            eprint!("{}", include_str!("help.txt"));
            std::process::exit(0);
        }
        "sortBySize" => opts.sort_by_size = true,
        "wide" => opts.wide = true,
        "verbose" => {
            opts.verbose = true;
            opts.wide = true;
            opts.submaps = true;
            opts.no_coalesce = true;
        }
        "attributes" => opts.attributes = true,
        "pages" => opts.pages = true,
        "interleaved" => opts.interleaved = true,
        "submaps" => opts.submaps = true,
        "allSplitLibs" => opts.all_split_libs = true,
        "noCoalesce" => opts.no_coalesce = true,
        "noMalloc" => opts.no_malloc = true,
        "summary" => opts.summary = true,
        "stacks" => {
            if !opts.show_stacks {
                eprint!("-stacks also implies -interleaved -noCoalesce\n\n");
            }
            opts.show_stacks = true;
            opts.interleaved = true;
            opts.no_coalesce = true;
        }
        "fullStacks" => {
            if !opts.show_stacks {
                eprint!("-stacks also implies -interleaved -noCoalesce\n\n");
            }
            opts.show_stacks = true;
            opts.full_stacks = true;
            opts.interleaved = true;
            opts.no_coalesce = true;
        }
        "excludePersonalInfo" => opts.exclude_personal_info = true,
        "shortenedOutput" => {
            opts.shortened_output = true;
        }
        "excResource" => {
            opts.shortened_output = true;
        }
        "object_id" => opts.show_object_id = true,
        _ => {}
    }
}

/// Emulates `VMUOptionParser` (`getopt_long_only` with `singleHyphenLongNames = YES`).
fn parse_cli(args: &[String]) -> (CliOptions, String, Option<u64>) {
    let mut opts = CliOptions::default();
    let mut first_opt_err: Option<String> = None;
    let mut positionals: Vec<String> = Vec::new();
    let mut after_dd = false;
    let mut i = 0usize;

    while i < args.len() {
        let arg = &args[i];
        i += 1;
        if after_dd {
            positionals.push(arg.clone());
            continue;
        }
        if arg == "--" {
            after_dd = true;
            continue;
        }
        if !arg.starts_with('-') || arg == "-" {
            positionals.push(arg.clone());
            continue;
        }
        // Intercept `--symbols` / `--dsym` before `OPT_DEFS` prefix matching so `-s` / `-sub` / `-sum` / `-sort` are unaffected.
        if matches!(arg.as_str(), "--symbols" | "-symbols" | "--dsym" | "-dsym") {
            match args.get(i) {
                Some(v) if !v.is_empty() => {
                    opts.symbol_sources.push(v.clone());
                    i += 1;
                }
                _ => {
                    if first_opt_err.is_none() {
                        first_opt_err = Some(format!("{arg} flag supplied with no argument"));
                    }
                }
            }
            continue;
        }
        if let Some(val) = arg
            .strip_prefix("--symbols=")
            .or_else(|| arg.strip_prefix("-symbols="))
            .or_else(|| arg.strip_prefix("--dsym="))
            .or_else(|| arg.strip_prefix("-dsym="))
        {
            if val.is_empty() {
                if first_opt_err.is_none() {
                    first_opt_err = Some(format!("unrecognized option '{arg}'"));
                }
            } else {
                opts.symbol_sources.push(val.to_string());
            }
            continue;
        }
        if let Some(rest) = arg.strip_prefix("--") {
            let (name, has_eq) = match rest.split_once('=') {
                Some((n, _)) => (n, true),
                None => (rest, false),
            };
            if name.is_empty() || has_eq {
                if first_opt_err.is_none() {
                    first_opt_err = Some(format!("unrecognized option '{arg}'"));
                }
                continue;
            }
            match match_long_opt(name) {
                Ok(canon) => apply_option(canon, &mut opts),
                Err(()) => {
                    if first_opt_err.is_none() {
                        first_opt_err = Some(format!("unrecognized option '{arg}'"));
                    }
                }
            }
        } else {
            let rest = &arg[1..];
            let (name, has_eq) = match rest.split_once('=') {
                Some((n, _)) => (n, true),
                None => (rest, false),
            };
            if !has_eq && rest.chars().count() == 1 {
                let ch = rest.chars().next().unwrap();
                if let Some(canon) = match_short_opt(ch) {
                    apply_option(canon, &mut opts);
                    continue;
                }
            }
            if !has_eq {
                // `getopt_long_only`: try long option first; if ambiguous (multiple prefix matches),
                // error immediately unless exact; if zero long matches, fall back to short-option cluster.
                let exact = OPT_DEFS.iter().find(|d| d.long == name).map(|d| d.long);
                if let Some(canon) = exact {
                    apply_option(canon, &mut opts);
                    continue;
                }
                let prefix_matches: Vec<&'static str> = OPT_DEFS
                    .iter()
                    .filter(|d| d.long.starts_with(name))
                    .map(|d| d.long)
                    .collect();
                if prefix_matches.len() == 1 {
                    apply_option(prefix_matches[0], &mut opts);
                    continue;
                }
                if prefix_matches.len() > 1 {
                    if first_opt_err.is_none() {
                        first_opt_err = Some(format!("unrecognized option '{arg}'"));
                    }
                    continue;
                }
                // 0 long matches: try short cluster (`-wv` etc.)
                let mut cluster_ok = true;
                for ch in rest.chars() {
                    if let Some(canon) = match_short_opt(ch) {
                        apply_option(canon, &mut opts);
                    } else {
                        cluster_ok = false;
                        break;
                    }
                }
                if !cluster_ok && first_opt_err.is_none() {
                    first_opt_err = Some(format!("unrecognized option '{arg}'"));
                }
            } else if first_opt_err.is_none() {
                first_opt_err = Some(format!("unrecognized option '{arg}'"));
            }
        }
    }

    if positionals.is_empty() {
        usage_error(-1, "no process specified");
    }
    if let Some(err) = first_opt_err {
        usage_error(-1, &err);
    }

    let mut target: Option<String> = None;
    let mut has_addr_arg = false;
    let mut target_addr: u64 = 0;

    for pos in positionals {
        if target.is_none() {
            target = Some(pos);
        } else {
            if !pos.starts_with("0x") {
                usage_error(-1, &format!("unknown argument: {pos}"));
            }
            let hex_part = &pos[2..];
            let hex_len = hex_part
                .bytes()
                .take_while(|b| b.is_ascii_hexdigit())
                .count();
            let val = if hex_len == 0 {
                // `strtoull("0x...", NULL, 16)` parses leading '0' and stops at 'x' with errno = 0.
                0u64
            } else {
                match u64::from_str_radix(&hex_part[..hex_len], 16) {
                    Ok(v) => v,
                    Err(_) => usage_error(1, &format!("bad address '{pos}' specified")),
                }
            };
            target_addr = val & 0xf0ff_ffff_ffff_ffff;
            has_addr_arg = true;
        }
    }

    let Some(target) = target else {
        usage_error(-1, "no process specified");
    };
    if has_addr_arg && opts.sort_by_size {
        usage_error(-1, "-s/--sortBySize cannot be used when specifying an address");
    }

    let addr_mode = if has_addr_arg && target_addr != 0 {
        Some(target_addr)
    } else {
        None
    };
    (opts, target, addr_mode)
}

fn page_tok(bytes: u64, page: u64) -> (String, isize) {
    let v = bytes as f64 / page as f64;
    if bytes % page == 0 {
        (format!("{}", bytes / page), 0)
    } else {
        (format!("{:.2}", v), 3)
    }
}

fn page_row(name: &str, vals: [u64; 7], count: u64, suffix: &str, page: u64) -> String {
    let edges = [38isize, 49, 60, 71, 82, 93, 104, 116];
    let mut out = name.to_string();
    for (i, &bytes) in vals.iter().enumerate() {
        let (tok, delta) = page_tok(bytes, page);
        let target = edges[i] + delta;
        let pad = target - out.chars().count() as isize - tok.chars().count() as isize;
        if pad > 0 {
            out.push_str(&" ".repeat(pad as usize));
        }
        out.push_str(&tok);
    }
    let tok = count.to_string();
    let pad = edges[7] - out.chars().count() as isize - tok.chars().count() as isize;
    if pad > 0 {
        out.push_str(&" ".repeat(pad as usize));
    }
    out.push_str(&tok);
    if !suffix.is_empty() {
        out.push(' ');
        out.push_str(suffix);
    } else {
        out.push(' ');
    }
    out
}

fn z_summary(bytes: u64) -> String {
    if bytes == 0 {
        "0K".to_string()
    } else if bytes < 4096 {
        bytes.to_string()
    } else if bytes < 10000 * 1024 {
        format!("{}K", (bytes as f64 / 1024.0).round() as u64)
    } else if bytes < 1000 * 1024 * 1024 {
        format!("{:.1}M", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1}G", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

/// `_memorySizeString` / `_VMUMemorySizeString` (`printf`-style round-ties-to-even).
fn z_region(bytes: u64) -> String {
    if bytes == 0 {
        "0K".to_string()
    } else if bytes < 4096 {
        bytes.to_string()
    } else if bytes < 10000 * 1024 {
        format!("{}K", (bytes as f64 / 1024.0).round_ties_even() as u64)
    } else if bytes < 1000 * 1024 * 1024 {
        format!("{:.1}M", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.1}G", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

#[derive(Clone)]
struct ResolvedRegion {
    start: u64,
    size: u64,
    zone_index: u32,
    user_tag: u32,
    type_name: Option<String>,
    path: Option<String>,
    purge_mode: u32,
    object_id: u64,
    raw_prot: u32,
    max_prot: u32,
    external_pager: u8,
    share_mode: u8,
    flags: u8,
    resident_size: u64,
    shared_now_private_size: u64,
    swapped_out_size: u64,
    dirty_size: u64,
    purgable_vol_size: u64,
    purgable_non_vol_size: u64,
    purgable_empty_size: u64,
}

impl ResolvedRegion {
    #[inline]
    fn end(&self) -> u64 {
        self.start.saturating_add(self.size)
    }

    #[inline]
    fn type_str(&self) -> &str {
        self.type_name.as_deref().unwrap_or("")
    }

    #[inline]
    fn path_str(&self) -> &str {
        self.path.as_deref().unwrap_or("")
    }

    #[inline]
    fn is_submap(&self) -> bool {
        self.flags & 0x01 != 0
    }

    #[inline]
    fn is_macho_region(&self) -> bool {
        self.flags & 0x02 != 0
    }

    #[inline]
    fn is_tpro(&self) -> bool {
        self.flags & 0x20 != 0
    }

    #[inline]
    fn is_jit(&self) -> bool {
        self.flags & 0x40 != 0
    }

    #[inline]
    fn is_owned_unmapped_memory(&self) -> bool {
        !self.is_submap() && self.user_tag == u32::MAX
    }

    #[inline]
    fn is_kernel_page_table_memory(&self) -> bool {
        !self.is_submap() && self.user_tag == u32::MAX - 1
    }
}

fn same_opt_str(a: &Option<String>, b: &Option<String>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

/// `_shouldProbablyCoalesceRegions` in Symbolication (`0x1cf87e51c`).
fn should_probably_coalesce(r1: &ResolvedRegion, r2: &ResolvedRegion) -> bool {
    if r1.end() != r2.start {
        return false;
    }
    if !same_opt_str(&r1.type_name, &r2.type_name) {
        return false;
    }
    if r1.type_name.is_none() && r2.type_name.is_none() {
        return true;
    }
    same_opt_str(&r1.path, &r2.path) || r2.path.is_none()
}

/// `-[VMUVMRegion hasSameInfoAsRegion:]` in Symbolication (`0x1cf8af54c`).
fn has_same_info(r1: &ResolvedRegion, r2: &ResolvedRegion) -> bool {
    if r1.raw_prot != r2.raw_prot
        || r1.max_prot != r2.max_prot
        || r1.share_mode != r2.share_mode
        || r1.user_tag != r2.user_tag
        || r1.purge_mode != r2.purge_mode
    {
        return false;
    }
    if r1.object_id == r2.object_id {
        return true;
    }
    r1.is_macho_region()
        && r2.is_macho_region()
        && r1.type_name.is_some()
        && r1.type_name == r2.type_name
        && same_opt_str(&r1.path, &r2.path)
}

fn add_info_from_region(dst: &mut ResolvedRegion, src: &ResolvedRegion) {
    dst.size = dst.size.saturating_add(src.size);
    dst.resident_size = dst.resident_size.saturating_add(src.resident_size);
    dst.shared_now_private_size = dst
        .shared_now_private_size
        .saturating_add(src.shared_now_private_size);
    dst.swapped_out_size = dst.swapped_out_size.saturating_add(src.swapped_out_size);
    dst.dirty_size = dst.dirty_size.saturating_add(src.dirty_size);
    dst.purgable_vol_size = dst.purgable_vol_size.saturating_add(src.purgable_vol_size);
    dst.purgable_non_vol_size = dst
        .purgable_non_vol_size
        .saturating_add(src.purgable_non_vol_size);
    dst.purgable_empty_size = dst
        .purgable_empty_size
        .saturating_add(src.purgable_empty_size);
}

fn build_resolved_regions(
    raw_regions: &[regions::VmRegion],
    pool: &[u8],
    zone_names: &[String],
    node_addrs: &[u64],
    no_malloc: bool,
) -> Vec<ResolvedRegion> {
    let cstr_opt = |id: u32| -> Option<String> {
        if id == u32::MAX || id as usize >= pool.len() {
            return None;
        }
        let st = id as usize;
        let en = pool[st..]
            .iter()
            .position(|&b| b == 0)
            .map(|n| st + n)
            .unwrap_or(pool.len());
        Some(String::from_utf8_lossy(&pool[st..en]).into_owned())
    };

    let mut out = Vec::with_capacity(raw_regions.len());
    for r in raw_regions {
        let mut type_name = cstr_opt(r.type_string_id);
        let mut path = cstr_opt(r.path_string_id);

        if !no_malloc {
            if let Some(mut name) = type_name.take() {
                if name == "MALLOC metadata" && r.malloc_type_flag == 7 {
                    name = "MALLOC".to_string();
                }
                if name == "MALLOC_LARGE"
                    && (r.malloc_type_flag == 4 || r.size == 256 * 1024)
                {
                    name = "MALLOC_LARGE metadata".to_string();
                }
                if name == "MALLOC_SMALL" {
                    if r.malloc_type_flag == 6 {
                        name.push_str(" (empty)");
                    }
                } else if name == "MALLOC_TINY" {
                    let end = r.end();
                    let idx = node_addrs.partition_point(|&a| a < r.start);
                    if idx >= node_addrs.len() || node_addrs[idx] >= end {
                        name.push_str(" (empty)");
                    }
                }

                if name.starts_with("MALLOC_NANO") {
                    if let Some(z) = zone_names.iter().find(|z| z.contains("DefaultMallocZone")) {
                        path = Some(z.clone());
                    }
                } else if name.starts_with("MALLOC")
                    && (r.malloc_type_flag != 0 || r.malloc_block_count != 0)
                {
                    if let Some(z) = zone_names.get(r.zone_index as usize) {
                        path = Some(z.clone());
                    }
                } else if path.as_deref().unwrap_or("").is_empty() && name.starts_with("MALLOC") {
                    if let Some(z) = zone_names.get(r.zone_index as usize) {
                        path = Some(z.clone());
                    }
                }
                type_name = Some(name);
            }
        } else if let Some(name) = type_name.as_deref() {
            if name.starts_with("MALLOC") && name != "MALLOC guard page" {
                type_name = Some("MALLOC".to_string());
                path = None;
            }
        }

        out.push(ResolvedRegion {
            start: r.start,
            size: r.size,
            zone_index: r.zone_index,
            user_tag: r.user_tag,
            type_name,
            path,
            purge_mode: r.purge_mode,
            object_id: r.object_id,
            raw_prot: r.raw_prot,
            max_prot: r.max_prot,
            external_pager: r.external_pager,
            share_mode: r.share_mode,
            flags: r.flags,
            resident_size: r.resident_size,
            shared_now_private_size: r.shared_now_private_size,
            swapped_out_size: r.swapped_out_size,
            dirty_size: r.dirty_size,
            purgable_vol_size: r.purgable_vol_size,
            purgable_non_vol_size: r.purgable_non_vol_size,
            purgable_empty_size: r.purgable_empty_size,
        });
    }
    out
}

fn coalesce_identical_regions(regions: &mut Vec<ResolvedRegion>) {
    if regions.len() < 2 {
        return;
    }
    let mut out: Vec<ResolvedRegion> = Vec::with_capacity(regions.len());
    for r in regions.drain(..) {
        if let Some(prev) = out.last_mut() {
            if should_probably_coalesce(prev, &r) && has_same_info(prev, &r) {
                add_info_from_region(prev, &r);
                continue;
            }
        }
        out.push(r);
    }
    *regions = out;
}

fn prot_str(v: u32) -> String {
    let mut s = String::with_capacity(3);
    s.push(if v & 1 != 0 { 'r' } else { '-' });
    s.push(if v & 2 != 0 { 'w' } else { '-' });
    s.push(if v & 4 != 0 { 'x' } else { '-' });
    s
}

fn share_mode_str(v: u8) -> &'static str {
    match v {
        0 => "NUL",
        1 => "COW",
        2 => "PRV",
        3 => "NUL",
        4 => "ALI",
        5 => "SHM",
        6 => "ZER",
        7 => "S/A",
        _ => "NUL",
    }
}

fn column_headers(opts: &CliOptions) -> String {
    let stats = if opts.pages {
        "[   VSIZE    RSDNT    DIRTY     SWAP]"
    } else {
        "[ VSIZE  RSDNT  DIRTY   SWAP]"
    };
    let mut mid = String::from("PRT/MAX SHRMOD");
    if opts.show_object_id {
        mid.push_str(" OBJECTID");
    }
    if opts.attributes {
        mid.push_str("  ATTRIBUTES   ");
    }
    format!(
        "REGION TYPE                    START - END         {stats} {mid} PURGE    REGION DETAIL"
    )
}

fn format_region_line(r: &ResolvedRegion, opts: &CliOptions, page: u64, addr_mode: bool) -> String {
    let name = r.type_str();
    let mut detail = r.path_str().to_string();
    if opts.shortened_output && !detail.is_empty() {
        if let Some(last) = detail.rsplit('/').next() {
            detail = last.to_string();
        }
    }
    if opts.exclude_personal_info {
        for (pfx, repl) in [
            ("/Users/", "/Users/.../"),
            ("/private/var/mobile/", "/private/var/mobile/.../"),
        ] {
            if let Some(rest) = detail.strip_prefix(pfx) {
                if let Some((_, after_user)) = rest.split_once('/') {
                    detail = format!("{repl}{after_user}");
                }
            }
        }
    }
    let mut limit: usize = if opts.attributes { 80 } else { 95 };
    if opts.show_object_id {
        limit = limit.saturating_sub(9);
    }
    if addr_mode {
        limit = limit.saturating_sub(6);
    }
    let limit = limit.max(16);
    if !opts.verbose && !opts.wide && name == "IOSurface" && detail.chars().count() > limit {
        let count = detail.chars().count();
        let tail: String = detail.chars().skip(count - (limit - 3)).collect();
        detail = format!("...{tail}");
    }

    let purge = match r.purge_mode {
        0 => "PURGE=N",
        1 => "PURGE=V",
        2 => "PURGE=E",
        _ => "",
    };

    let base = if opts.pages {
        let mut vals = String::new();
        let mut shift = 0usize;
        for (bytes, edge) in [
            (r.size, 5usize),
            (r.resident_size, 14),
            (r.dirty_size, 23),
            (r.swapped_out_size, 32),
        ] {
            let (tok, delta) = page_tok(bytes, page);
            let target = (edge as isize + delta) as usize + shift;
            let pad = target.saturating_sub(vals.len() + tok.len());
            vals.push_str(&" ".repeat(pad));
            vals.push_str(&tok);
            if vals.len() > target {
                shift += vals.len() - target;
            }
        }
        while vals.len() < 35 + shift {
            vals.push(' ');
        }
        if name == "page table in kernel" {
            format!(
                "{:<31}{:<20}[{}] {}/{:<3} SM={:<3}",
                name,
                "kernel-kernel",
                vals,
                prot_str(r.raw_prot),
                prot_str(r.max_prot),
                share_mode_str(r.share_mode)
            )
        } else {
            format!(
                "{:<28}{:x}-{:<9x}    [{}] {}/{:<3} SM={:<3}",
                name,
                r.start,
                r.end(),
                vals,
                prot_str(r.raw_prot),
                prot_str(r.max_prot),
                share_mode_str(r.share_mode)
            )
        }
    } else if name == "page table in kernel" {
        format!(
            "{:<31}{:<20}[{:>6}{:>7}{:>7}{:>7}] {}/{:<3} SM={:<3}",
            name,
            "kernel-kernel",
            z_region(r.size),
            z_region(r.resident_size),
            z_region(r.dirty_size),
            z_region(r.swapped_out_size),
            prot_str(r.raw_prot),
            prot_str(r.max_prot),
            share_mode_str(r.share_mode)
        )
    } else {
        format!(
            "{:<28}{:x}-{:<9x}    [{:>6}{:>7}{:>7}{:>7}] {}/{:<3} SM={:<3}",
            name,
            r.start,
            r.end(),
            z_region(r.size),
            z_region(r.resident_size),
            z_region(r.dirty_size),
            z_region(r.swapped_out_size),
            prot_str(r.raw_prot),
            prot_str(r.max_prot),
            share_mode_str(r.share_mode)
        )
    };

    let base = if opts.show_object_id {
        format!("{base} {:>8x}", r.object_id)
    } else {
        base
    };

    let attr_str = if opts.attributes {
        let mut attrs = Vec::new();
        if r.is_tpro() {
            attrs.push("TPRO");
        }
        if r.is_jit() {
            attrs.push("JIT");
        }
        if attrs.is_empty() {
            String::new()
        } else {
            format!(" {}", attrs.join(" "))
        }
    } else {
        String::new()
    };

    if detail.is_empty() {
        if opts.attributes {
            if purge.is_empty() {
                if attr_str.is_empty() {
                    format!("{base}   ")
                } else {
                    format!("{base}{:<15}  ", attr_str)
                }
            } else {
                format!("{base}{:<15} {purge}  ", attr_str)
            }
        } else if purge.is_empty() {
            format!("{base}  ")
        } else {
            format!("{base} {purge}  ")
        }
    } else {
        let base = if opts.attributes {
            format!("{base}{:<15}", attr_str)
        } else {
            base
        };
        format!("{base} {:<8} {}", purge, detail)
    }
}

/// `-[VMUVMRegionIdentifier descriptionOfRegionsAroundAddress:options:maximumLength:memorySizeDivisor:]`
fn run_address_query(
    addr: u64,
    regions: &[ResolvedRegion],
    opts: &CliOptions,
    page: u64,
) -> Result<()> {
    let mut prev_region: Option<&ResolvedRegion> = None;
    let mut containing_region: Option<&ResolvedRegion> = None;
    let mut next_region: Option<&ResolvedRegion> = None;

    for r in regions {
        if r.is_owned_unmapped_memory() || r.is_kernel_page_table_memory() {
            break;
        }
        if r.size > 0 && addr > r.end() - 1 {
            prev_region = Some(r);
        } else if addr.wrapping_sub(r.start) >= r.size {
            next_region = Some(r);
            break;
        } else {
            containing_region = Some(r);
        }
    }

    let mut out = String::new();
    if let Some(c) = containing_region {
        out.push_str(&format!(
            "{:#x} is in {:#x}-{:#x};  bytes after start: {}  bytes before end: {}\n\n",
            addr,
            c.start,
            c.end(),
            addr - c.start,
            c.end() - 1 - addr
        ));
    } else {
        out.push_str(&format!("{:#x} is not in any region.  ", addr));
        if let Some(p) = prev_region {
            out.push_str(&format!(
                "Bytes after previous region: {}  ",
                addr - p.end() + 1
            ));
        }
        if let Some(n) = next_region {
            out.push_str(&format!("Bytes before following region: {}", n.start - addr));
        }
        out.push_str("\n\n");
    }

    out.push_str(&format!("      {}\n", column_headers(opts)));

    let emit_gap = |buf: &mut String, prefix: &str, a: Option<&ResolvedRegion>, b: Option<&ResolvedRegion>| {
        if let (Some(ra), Some(rb)) = (a, b) {
            if rb.start > ra.end() {
                buf.push_str(&format!("{prefix}GAP OF {:#x} BYTES\n", rb.start - ra.end()));
            }
        }
    };

    if let Some(p) = prev_region {
        out.push_str(&format!("      {}\n", format_region_line(p, opts, page, true)));
    } else {
        out.push_str("      UNUSED SPACE AT START\n");
    }

    emit_gap(&mut out, "      ", prev_region, containing_region);

    if let Some(c) = containing_region {
        out.push_str(&format!("--->  {}\n", format_region_line(c, opts, page, true)));
        emit_gap(&mut out, "      ", containing_region, next_region);
    } else if prev_region.is_some() && next_region.is_some() {
        emit_gap(&mut out, "--->  ", prev_region, next_region);
    } else {
        out.push_str("--->  \n");
    }

    if let Some(n) = next_region {
        out.push_str(&format!("      {}\n", format_region_line(n, opts, page, true)));
    } else {
        out.push_str("      UNUSED SPACE AT END\n");
    }

    print!("{out}");
    Ok(())
}

/// `-[VMUStackLogReaderBase identifierForBinaryImagePath:]`:
/// Resolves CFBundleIdentifier via on-disk bundle Info.plist if `path` is the bundle executable,
/// else returns `lastPathComponent` (`"???"` if `None`).
fn identifier_for_binary_image_path(path: Option<&str>) -> String {
    let Some(path) = path.filter(|s| !s.is_empty()) else {
        return "???".to_string();
    };
    let base = path.rsplit('/').next().unwrap_or(path);
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() >= 2 {
        for i in (1..parts.len() - 1).rev() {
            let comp = parts[i];
            let mut matched_stem: Option<&str> = None;
            for ext in [
                ".framework",
                ".app",
                ".bundle",
                ".xpc",
                ".appex",
                ".kext",
            ] {
                if let Some(stem) = comp.strip_suffix(ext) {
                    matched_stem = Some(stem);
                    break;
                }
            }
            if let Some(stem) = matched_stem {
                let bundle_dir = parts[..=i].join("/");
                for rel in [
                    "Resources/Info.plist",
                    "Info.plist",
                    "Contents/Info.plist",
                    "Versions/Current/Resources/Info.plist",
                ] {
                    let plist_path = format!("{bundle_dir}/{rel}");
                    if let Ok(val) = plist::Value::from_file(&plist_path) {
                        if let Some(dict) = val.as_dictionary() {
                            let exec_name = dict
                                .get("CFBundleExecutable")
                                .and_then(|v| v.as_string())
                                .unwrap_or(stem);
                            if exec_name == base {
                                if let Some(bid) =
                                    dict.get("CFBundleIdentifier").and_then(|v| v.as_string())
                                {
                                    if !bid.is_empty() {
                                        return bid.to_string();
                                    }
                                }
                            }
                        }
                    }
                }
                return base.to_string();
            }
        }
    }
    base.to_string()
}

fn normalize_outlined_malloc_symbol(raw: &str) -> String {
    if raw.starts_with("_malloc_type_") && raw.ends_with("_outlined") {
        let mut s = raw["_malloc_type".len()..].to_string();
        if s.starts_with("_zone_") {
            s = s.replacen("_zone_", "_malloc_zone_", 1);
        }
        s.truncate(s.len() - "_outlined".len());
        return s;
    }
    raw.to_string()
}

struct StackSymbolicator<'a> {
    reader: &'a memgraph::StackLogReader,
    non_submap_regions: Vec<(u64, u64, Option<String>)>,
    region_starts: Vec<u64>,
    signature: Option<signature::Signature>,
    has_external_symbols: bool,
    id_cache: HashMap<String, String>,
    pc_cache: HashMap<u64, String>,
}

impl<'a> StackSymbolicator<'a> {
    fn new(
        reader: &'a memgraph::StackLogReader,
        raw_regions: &[regions::VmRegion],
        pool: &[u8],
        signature: Option<signature::Signature>,
        has_external_symbols: bool,
    ) -> Self {
        let cstr_opt = |id: u32| -> Option<String> {
            if id == u32::MAX || id as usize >= pool.len() {
                return None;
            }
            let st = id as usize;
            let en = pool[st..]
                .iter()
                .position(|&b| b == 0)
                .map(|n| st + n)
                .unwrap_or(pool.len());
            Some(String::from_utf8_lossy(&pool[st..en]).into_owned())
        };
        let mut non_submap_regions: Vec<(u64, u64, Option<String>)> = raw_regions
            .iter()
            .filter(|r| !r.is_submap())
            .map(|r| (r.start, r.size, cstr_opt(r.path_string_id)))
            .collect();
        non_submap_regions.sort_by_key(|r| r.0);
        let region_starts = non_submap_regions.iter().map(|r| r.0).collect();
        Self {
            reader,
            non_submap_regions,
            region_starts,
            signature,
            has_external_symbols,
            id_cache: HashMap::new(),
            pc_cache: HashMap::new(),
        }
    }

    fn vmu_region_for_address(&self, pc: u64) -> Option<&(u64, u64, Option<String>)> {
        let idx = self.region_starts.partition_point(|&s| s <= pc);
        if idx == 0 {
            return None;
        }
        let r = &self.non_submap_regions[idx - 1];
        (pc - r.0 < r.1).then_some(r)
    }

    fn binary_id(&mut self, path: Option<&str>) -> String {
        let Some(p) = path.filter(|s| !s.is_empty()) else {
            return "???".to_string();
        };
        if let Some(cached) = self.id_cache.get(p) {
            return cached.clone();
        }
        let resolved = identifier_for_binary_image_path(Some(p));
        self.id_cache.insert(p.to_string(), resolved.clone());
        resolved
    }

    fn function_for_pc(&self, pc: u64) -> Option<(u64, String)> {
        if let Some(fn_map) = &self.reader.function_name_ranges {
            if let Some((start, _, name)) = fn_map.lookup(pc) {
                return Some((start, name.to_string()));
            }
            if !self.has_external_symbols {
                return None;
            }
        }
        if let Some(sig) = &self.signature {
            if let Some(sym) = sig.resolve(pc) {
                return Some((sym.address, sym.full_name));
            }
        }
        None
    }

    /// `-[VMUStackLogReaderBase symbolicatedBacktraceForStackID:options:]`
    fn symbolicate_stack(&mut self, stack_id: u32, full_stacks: bool) -> Option<String> {
        let mut frames = self.reader.get_frames_for_stack_id(stack_id);
        if frames.is_empty() {
            return None;
        }

        let mut out = String::new();
        if full_stacks {
            out.push('\n');
        }

        let mut need_sep = false;
        if !self.reader.coldest_frame_is_not_thread_id {
            let tid = frames.pop().unwrap_or(1).wrapping_sub(1);
            out.push_str(&format!("[thread {:#x}]:", tid));
            if full_stacks {
                out.push('\n');
            } else {
                need_sep = true;
            }
        }

        let frame_count = frames.len();
        let mut emitted = 0usize;
        for step in 0..frame_count {
            let pc = if full_stacks {
                frames[step]
            } else {
                frames[frame_count - 1 - step]
            };
            if pc < 0x1000 {
                continue;
            }
            emitted += 1;

            let frame_str = if let Some(cached) = self.pc_cache.get(&pc) {
                cached.clone()
            } else {
                let reg_info = self
                    .vmu_region_for_address(pc)
                    .map(|(st, sz, p)| (*st, *sz, p.clone()));
                let bid = self.binary_id(reg_info.as_ref().and_then(|r| r.2.as_deref()));

                let mut entry = if let Some((fn_start, raw_name)) = self.function_for_pc(pc) {
                    let fname = normalize_outlined_malloc_symbol(&raw_name);
                    if full_stacks {
                        let w = bid.len().max(30);
                        format!("{:<width$} {:>#18x} {} + {}", bid, pc, fname, pc - fn_start, width = w)
                    } else {
                        format!("{:#x} ({}) {}", pc, bid, fname)
                    }
                } else if full_stacks {
                    let sym_part = if let Some((r_start, _, _)) = reg_info {
                        format!("{:#x} + {}", r_start, pc - r_start)
                    } else {
                        format!("??? + {}", pc)
                    };
                    let w = bid.len().max(30);
                    format!("{:<width$} {:>#18x} {}", bid, pc, sym_part, width = w)
                } else {
                    format!("{:#x} ({}) ???", pc, bid)
                };

                if let Some(src_map) = &self.reader.source_info_ranges {
                    if let Some(src) = src_map.source_file_and_line(pc) {
                        entry.push_str(&format!(" ({src})"));
                    }
                }
                self.pc_cache.insert(pc, entry.clone());
                entry
            };

            let idx_prefix = if full_stacks {
                format!("{:<3} ", step)
            } else {
                String::new()
            };
            let sep = if full_stacks { "\n" } else { " | " };
            if need_sep {
                out.push_str(sep);
            }
            out.push_str(&idx_prefix);
            out.push_str(&frame_str);
            need_sep = true;
        }

        if emitted == 0 && self.reader.coldest_frame_is_not_thread_id {
            return None;
        }

        out.push(' ');
        Some(out)
    }
}

fn run() -> Result<()> {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let (opts, path, addr_mode) = parse_cli(&raw_args);

    let mut graph = memgraph::MemGraph::open(Path::new(&path))?;
    graph.set_symbol_sources(&opts.symbol_sources)?;
    let raw_regions = graph.regions()?;
    let pool = graph.region_type_strings()?;
    let page = graph.vm_page_size();
    let nodes = graph.node_table()?;
    let mut node_addrs: Vec<u64> = nodes
        .iter()
        .filter(|n| n.node_type == 1 && n.size > 0)
        .map(|n| n.address)
        .collect();
    node_addrs.sort_unstable();
    let zone_names = graph.zone_names();

    let mut regions = build_resolved_regions(
        &raw_regions,
        &pool,
        &zone_names,
        &node_addrs,
        opts.no_malloc,
    );

    // Compute per-zone region statistics before region coalescing (`initWithGraph:options:`).
    #[derive(Default, Clone)]
    struct ZoneAgg {
        virt: u64,
        res: u64,
        dirty: u64,
        swapped: u64,
        regions: u64,
        count: u64,
        alloc: u64,
    }
    let mut zs: HashMap<u32, ZoneAgg> = HashMap::new();
    let mut prev_zone_reg: Option<&ResolvedRegion> = None;
    for r in &regions {
        if (r.zone_index as usize) < zone_names.len() && r.zone_index != u32::MAX {
            let e = zs.entry(r.zone_index).or_default();
            if r.share_mode != 3 {
                e.virt += r.size;
                e.res += r.resident_size;
                e.dirty += r.dirty_size;
                e.swapped += r.swapped_out_size;
            }
            let coalesced_with_prev = !opts.no_coalesce
                && prev_zone_reg
                    .map(|p| should_probably_coalesce(p, r) && has_same_info(p, r))
                    .unwrap_or(false);
            if !coalesced_with_prev {
                e.regions += 1;
            }
        }
        prev_zone_reg = Some(r);
    }

    if !opts.no_coalesce {
        coalesce_identical_regions(&mut regions);
    }

    if let Some(addr) = addr_mode {
        let mut sorted_for_addr = regions;
        sorted_for_addr.sort_by_key(|r| r.start);
        return run_address_query(addr, &sorted_for_addr, &opts, page);
    }

    let stdout = std::io::stdout();
    let mut out = std::io::BufWriter::with_capacity(256 * 1024, stdout.lock());

    if !opts.shortened_output {
        write!(out, "{}", graph.process_description_string()?)?;
    }

    let stack_reader = if opts.show_stacks {
        graph.stack_log_reader().ok()
    } else {
        None
    };
    let has_ext_syms = graph.has_external_symbols();
    let fallback_sig = if stack_reader
        .as_ref()
        .is_some_and(|r| r.function_name_ranges.is_none() || has_ext_syms)
    {
        graph.signature().ok()
    } else {
        None
    };
    let mut symbolicator = stack_reader
        .as_ref()
        .map(|sr| StackSymbolicator::new(sr, &raw_regions, &pool, fallback_sig, has_ext_syms));
    let (dsc_base, dsc_len) = graph.dyld_shared_cache_range();

    if !opts.summary {
        let pid = graph.process_pid();
        let pname = graph.process_name();
        writeln!(out, "Virtual Memory Map of process {} ({})", pid, pname)?;
        writeln!(out, "Output report format:  2.4  -- 64-bit process")?;
        writeln!(out, "VM page size:  {} bytes", page)?;
        writeln!(
            out,
            "Collected with PhysFootprint mode {}",
            if graph.shows_phys_footprint() {
                "enabled"
            } else {
                "disabled"
            }
        )?;
        writeln!(out)?;

        let mut sorted: Vec<&ResolvedRegion> = regions
            .iter()
            .filter(|r| {
                if opts.verbose {
                    return true;
                }
                let n = r.type_str();
                if opts.all_split_libs {
                    return !r.is_submap() && n != "Submap";
                }
                if opts.shortened_output && dsc_len > 0 && r.start >= dsc_base && r.end() <= dsc_base.saturating_add(dsc_len) && r.dirty_size == 0 && r.swapped_out_size == 0 {
                    return false;
                }
                (opts.submaps || (!r.is_submap() && n != "Submap"))
                    && !(n.starts_with("unused ") && r.dirty_size == 0 && r.swapped_out_size == 0)
            })
            .collect();
        sorted.sort_by_key(|r| r.start);

        let sections: Vec<Option<bool>> = if opts.interleaved {
            vec![None]
        } else {
            vec![Some(false), Some(true)]
        };

        for writable in sections {
            if let Some(w) = writable {
                writeln!(
                    out,
                    "==== {} regions for process {}",
                    if w { "Writable" } else { "Non-writable" },
                    pid
                )?;
            } else {
                writeln!(
                    out,
                    "==== regions for process {}  (non-writable and writable regions are interleaved)",
                    pid
                )?;
            }
            writeln!(out, "{}", column_headers(&opts))?;

            let mut shown: Vec<&ResolvedRegion> = sorted
                .iter()
                .copied()
                .filter(|r| writable.map_or(true, |w| ((r.raw_prot & 2) != 0) == w))
                .collect();
            if opts.sort_by_size {
                shown.sort_by(|a, b| {
                    (b.dirty_size + b.swapped_out_size)
                        .cmp(&(a.dirty_size + a.swapped_out_size))
                        .then(a.start.cmp(&b.start))
                });
            }

            let mut prev_printed_blank_line = false;
            for r in shown {
                let line = format_region_line(r, &opts, page, false);
                let in_dsc = dsc_len > 0
                    && r.start >= dsc_base
                    && r.end() <= dsc_base.saturating_add(dsc_len);
                let rtype = r.type_str();
                let stack_eligible = opts.show_stacks
                    && stack_reader
                        .as_ref()
                        .is_some_and(|sr| sr.vm_region_tracker.is_some())
                    && !in_dsc
                    && !rtype.starts_with("__")
                    && rtype != "Stack"
                    && rtype != "STACK GUARD";

                if stack_eligible {
                    if !prev_printed_blank_line {
                        writeln!(out)?;
                    }
                    writeln!(out, "{line}    object_id {:x}", r.object_id)?;
                    let tracker = stack_reader
                        .as_ref()
                        .and_then(|sr| sr.vm_region_tracker.as_ref())
                        .unwrap();
                    if let Some(info) = tracker.range_info_for_range(r.start, r.size) {
                        if r.user_tag == info.user_tag {
                            if r.end() >= info.end() {
                                if r.start != info.address {
                                    writeln!(
                                        out,
                                        "    ORIGINAL VM ALLOCATION: {:#x}-{:#x}[{}]",
                                        info.address,
                                        info.end(),
                                        z_region(info.size)
                                    )?;
                                }
                                if r.end() > info.end() {
                                    writeln!(
                                        out,
                                        "    REGION EXTENDS PAST ORIGINAL VM ALLOCATION: {:#x}-{:#x}[{}]",
                                        info.address,
                                        info.end(),
                                        z_region(info.size)
                                    )?;
                                }
                                if let Some(bt) = symbolicator
                                    .as_mut()
                                    .and_then(|sym| sym.symbolicate_stack(info.stack_id, opts.full_stacks))
                                {
                                    writeln!(out, "    Call stack: {bt}")?;
                                    writeln!(out)?;
                                    prev_printed_blank_line = true;
                                } else {
                                    prev_printed_blank_line = false;
                                }
                            } else {
                                prev_printed_blank_line = true;
                            }
                        } else {
                            writeln!(out)?;
                            prev_printed_blank_line = true;
                        }
                    } else {
                        writeln!(out)?;
                        prev_printed_blank_line = true;
                    }
                } else {
                    writeln!(out, "{line}")?;
                    prev_printed_blank_line = false;
                }
            }
            writeln!(out)?;
        }

        writeln!(out, "==== Legend")?;
        writeln!(out, "SM=sharing mode:  ")?;
        writeln!(out, "\tCOW=copy_on_write PRV=private NUL=empty ALI=aliased ")?;
        writeln!(out, "\tSHM=shared ZER=zero_filled S/A=shared_alias")?;
        writeln!(out, "PURGE=purgeable mode:  ")?;
        writeln!(
            out,
            "\tV=volatile N=nonvolatile E=empty   otherwise is unpurgeable"
        )?;
        writeln!(out)?;
        writeln!(out, "==== Summary for process {}", graph.process_pid())?;
    }

    #[derive(Default)]
    struct Agg {
        virt: u64,
        res: u64,
        dirty: u64,
        swapped: u64,
        vol: u64,
        nonvol: u64,
        empty: u64,
        count: u64,
        order: u64,
    }
    let mut map: BTreeMap<String, Agg> = BTreeMap::new();
    let mut next_order = 0u64;
    let mut has_reserved = false;
    let mut ordered: Vec<&ResolvedRegion> = regions.iter().collect();
    ordered.sort_by_key(|r| r.start);
    for r in ordered {
        let raw_name = r.type_str();
        if raw_name == "VM_ALLOCATE (reserved)" {
            has_reserved = true;
        }
        let name = if raw_name.starts_with("unused ")
            && (r.dirty_size > 0 || r.swapped_out_size > 0)
        {
            "unused but dirty shlib __DATA".to_string()
        } else {
            raw_name.to_string()
        };
        let a = map.entry(name).or_insert_with(|| {
            let o = next_order;
            next_order += 1;
            Agg {
                order: o,
                ..Default::default()
            }
        });
        a.virt += r.size;
        a.res += r.resident_size;
        a.dirty += r.dirty_size;
        a.swapped += r.swapped_out_size;
        a.vol += r.purgable_vol_size;
        a.nonvol += r.purgable_non_vol_size;
        a.empty += r.purgable_empty_size;
        a.count += 1;
    }

    let mut ro_total = 0u64;
    let mut ro_res = 0u64;
    for r in &regions {
        let n = r.type_str();
        if n == "__TEXT" || n == "__LINKEDIT" {
            ro_total += r.size;
            ro_res += r.resident_size;
        }
    }
    let ro_pct = if ro_total > 0 {
        (ro_res as f64 * 100.0 / ro_total as f64).round() as u64
    } else {
        0
    };
    let ro_swap = ro_total.saturating_sub(ro_res);
    let ro_swap_pct = 100u64.saturating_sub(ro_pct);
    writeln!(
        out,
        "ReadOnly portion of Libraries: Total={} resident={}({}%) swapped_out_or_unallocated={}({}%)",
        z_summary(ro_total),
        z_summary(ro_res),
        ro_pct,
        z_summary(ro_swap),
        ro_swap_pct
    )?;

    let (mut w_total, mut w_written, mut w_res, mut w_swap, mut w_unalloc) =
        (0u64, 0u64, 0u64, 0u64, 0u64);
    for r in &regions {
        if (r.raw_prot >> 1) & 1 == 0 || r.external_pager != 0 {
            continue;
        }
        w_total += r.size;
        w_res += r.resident_size;
        w_swap += r.swapped_out_size;
        w_unalloc += r
            .size
            .saturating_sub(r.resident_size)
            .saturating_sub(r.swapped_out_size);
        if r.share_mode == 2 {
            w_written += r.resident_size + r.swapped_out_size;
        } else {
            w_written += r.shared_now_private_size;
        }
    }
    let pct = |v: u64| {
        if w_total > 0 {
            (v as f64 * 100.0 / w_total as f64).round() as u64
        } else {
            0
        }
    };
    writeln!(
        out,
        "Writable regions: Total={} written={}({}%) resident={}({}%) swapped_out={}({}%) unallocated={}({}%)",
        z_summary(w_total),
        z_summary(w_written),
        pct(w_written),
        z_summary(w_res),
        pct(w_res),
        z_summary(w_swap),
        pct(w_swap),
        z_summary(w_unalloc),
        pct(w_unalloc)
    )?;
    writeln!(out)?;

    if opts.pages {
        writeln!(
            out,
            "                                  VIRTUAL   RESIDENT      DIRTY    SWAPPED   VOLATILE     NONVOL      EMPTY   REGION "
        )?;
        writeln!(
            out,
            "REGION TYPE                         PAGES      PAGES      PAGES      PAGES      PAGES      PAGES      PAGES    COUNT (non-coalesced) "
        )?;
        writeln!(
            out,
            "===========                       =======   ========      =====    =======   ========     ======      =====  ======= "
        )?;
    } else {
        writeln!(
            out,
            "                                VIRTUAL RESIDENT    DIRTY  SWAPPED VOLATILE   NONVOL    EMPTY   REGION "
        )?;
        writeln!(
            out,
            "REGION TYPE                        SIZE     SIZE     SIZE     SIZE     SIZE     SIZE     SIZE    COUNT (non-coalesced) "
        )?;
        writeln!(
            out,
            "===========                     ======= ========    =====  ======= ========   ======    =====  ======= "
        )?;
    }

    let mut tv = 0;
    let mut tr = 0;
    let mut td = 0;
    let mut ts = 0;
    let mut tc = 0;
    let mut tvol = 0;
    let mut tnon = 0;
    let mut tempty = 0;
    let mut visible: Vec<(&String, &Agg)> = map
        .iter()
        .filter(|(name, _)| {
            !(name.as_str() == "Submap"
                || (!opts.all_split_libs
                    && name.starts_with("unused ")
                    && name.as_str() != "unused but dirty shlib __DATA"))
        })
        .collect();
    if opts.sort_by_size {
        visible.sort_by(|a, b| {
            (b.1.dirty + b.1.swapped)
                .cmp(&(a.1.dirty + a.1.swapped))
                .then(a.1.order.cmp(&b.1.order))
        });
    }
    for (name, a) in visible {
        if name != "Performance tool data" {
            tv += a.virt;
            tr += a.res;
            td += a.dirty;
            ts += a.swapped;
            tvol += a.vol;
            tnon += a.nonvol;
            tempty += a.empty;
            tc += a.count;
        }
        let suffix = if name == "MALLOC_LARGE metadata" {
            "        see MALLOC ZONE table below"
        } else if name.starts_with("MALLOC_")
            && !name.contains("guard")
            && !name.contains("metadata")
        {
            "        see MALLOC ZONE table below"
        } else if name == "Performance tool data" {
            "        not counted in TOTAL below"
        } else if name == "VM_ALLOCATE (reserved)" || name == "Stack (reserved)" {
            "        reserved VM address space (unallocated)"
        } else {
            ""
        };
        if opts.pages {
            writeln!(
                out,
                "{}",
                page_row(
                    name,
                    [a.virt, a.res, a.dirty, a.swapped, a.vol, a.nonvol, a.empty],
                    a.count,
                    suffix,
                    page
                )
            )?;
        } else {
            writeln!(
                out,
                "{:<30} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {}",
                name,
                z_summary(a.virt),
                z_summary(a.res),
                z_summary(a.dirty),
                z_summary(a.swapped),
                z_summary(a.vol),
                z_summary(a.nonvol),
                z_summary(a.empty),
                a.count,
                suffix
            )?;
        }
    }
    if opts.pages {
        writeln!(
            out,
            "===========                       =======   ========      =====    =======   ========     ======      =====  ======= "
        )?;
        writeln!(
            out,
            "{}",
            page_row("TOTAL", [tv, tr, td, ts, tvol, tnon, tempty], tc, "", page)
        )?;
        if has_reserved {
            let (rv, rr, rd, rs, rvol, rnon, rempty) = map
                .get("VM_ALLOCATE (reserved)")
                .map(|r| (r.virt, r.res, r.dirty, r.swapped, r.vol, r.nonvol, r.empty))
                .unwrap_or((0, 0, 0, 0, 0, 0, 0));
            writeln!(
                out,
                "{}",
                page_row(
                    "TOTAL, minus reserved VM space",
                    [
                        tv.saturating_sub(rv),
                        tr.saturating_sub(rr),
                        td.saturating_sub(rd),
                        ts.saturating_sub(rs),
                        tvol.saturating_sub(rvol),
                        tnon.saturating_sub(rnon),
                        tempty.saturating_sub(rempty)
                    ],
                    tc,
                    "",
                    page
                )
            )?;
        }
    } else {
        writeln!(
            out,
            "===========                     ======= ========    =====  ======= ========   ======    =====  ======= "
        )?;
        writeln!(
            out,
            "{:<30} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} ",
            "TOTAL",
            z_summary(tv),
            z_summary(tr),
            z_summary(td),
            z_summary(ts),
            z_summary(tvol),
            z_summary(tnon),
            z_summary(tempty),
            tc
        )?;
        if has_reserved {
            writeln!(
                out,
                "{:<30} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} ",
                "TOTAL, minus reserved VM space",
                z_summary(tv),
                z_summary(tr),
                z_summary(td),
                z_summary(ts),
                z_summary(tvol),
                z_summary(tnon),
                z_summary(tempty),
                tc
            )?;
        }
    }

    if !opts.no_malloc && !zone_names.is_empty() {
        let mut reg_by_start: Vec<(u64, u64, u32)> = raw_regions
            .iter()
            .filter(|r| !r.is_submap())
            .map(|r| (r.start, r.end(), r.zone_index))
            .collect();
        reg_by_start.sort_by_key(|r| r.0);
        let reg_starts: Vec<u64> = reg_by_start.iter().map(|r| r.0).collect();

        for n in &nodes {
            if n.node_type != 1 || n.size == 0 {
                continue;
            }
            let idx = reg_starts.partition_point(|&s| s <= n.address);
            let zid = if idx > 0 && n.address < reg_by_start[idx - 1].1 {
                reg_by_start[idx - 1].2
            } else {
                u32::MAX
            };
            let e = zs.entry(zid).or_default();
            e.count += 1;
            e.alloc += n.size;
        }

        writeln!(out)?;
        let zmax = zone_names.iter().map(|n| n.len()).max().unwrap_or(0);
        let zw = zmax + 3;
        let rw = zw;
        let ih = zmax + 4;
        let hsuffix = if opts.pages {
            "    PAGES      PAGES      PAGES      PAGES      COUNT  ALLOCATED  FRAG SIZE  % FRAG   COUNT"
        } else {
            "    SIZE       SIZE       SIZE       SIZE      COUNT  ALLOCATED  FRAG SIZE  % FRAG   COUNT"
        };
        let ssuffix =
            " =======  =========  =========  =========  =========  =========  =========  ======  ======";
        writeln!(
            out,
            "{}VIRTUAL   RESIDENT      DIRTY    SWAPPED ALLOCATION      BYTES DIRTY+SWAP          REGION",
            " ".repeat(ih)
        )?;
        writeln!(
            out,
            "{:<width$}{}",
            "MALLOC ZONE",
            hsuffix,
            width = if opts.pages { zw.saturating_sub(1) } else { zw }
        )?;
        writeln!(out, "{:<width$}{}", "===========", ssuffix, width = zw)?;
        let mut zv = 0;
        let mut zr = 0;
        let mut zd = 0;
        let mut zsw = 0;
        let mut zcount = 0;
        let mut zalloc = 0;
        let mut zreg = 0;
        for i in 0..zone_names.len() as u32 {
            zs.entry(i).or_default();
        }
        let mut rows: Vec<(u32, ZoneAgg)> = zs
            .into_iter()
            .filter(|(z, _)| (*z as usize) < zone_names.len())
            .collect();
        if opts.sort_by_size {
            rows.sort_by(|a, b| {
                (b.1.dirty + b.1.swapped)
                    .cmp(&(a.1.dirty + a.1.swapped))
                    .then(b.1.virt.cmp(&a.1.virt))
            });
        } else {
            rows.sort_by(|a, b| b.1.virt.cmp(&a.1.virt));
        }
        for (zid, e) in &rows {
            let name = zone_names
                .get(*zid as usize)
                .map(String::as_str)
                .unwrap_or("<unknown>");
            let frag = e.dirty.saturating_add(e.swapped).saturating_sub(e.alloc);
            let total_frag = e.alloc.saturating_add(frag);
            let pct = if total_frag > 0 {
                (frag.saturating_mul(100).saturating_add(total_frag - 1)) / total_frag
            } else {
                0
            };
            if opts.pages {
                let pv = page_tok(e.virt, page).0;
                let pr = page_tok(e.res, page).0;
                let pd = page_tok(e.dirty, page).0;
                let ps = page_tok(e.swapped, page).0;
                writeln!(
                    out,
                    "{:<width$}{:>8}{:>11}{:>11}{:>11}{:>14}{:>11}{:>11}{:>7}%{:>8}",
                    name,
                    pv,
                    pr,
                    pd,
                    ps,
                    e.count,
                    z_summary(e.alloc),
                    z_summary(frag),
                    pct,
                    e.regions,
                    width = rw.saturating_sub(3)
                )?;
            } else {
                writeln!(
                    out,
                    "{:<width$}{:>8}{:>11}{:>11}{:>11}{:>11}{:>11}{:>11}{:>7}%{:>8}",
                    name,
                    z_summary(e.virt),
                    z_summary(e.res),
                    z_summary(e.dirty),
                    z_summary(e.swapped),
                    e.count,
                    z_summary(e.alloc),
                    z_summary(frag),
                    pct,
                    e.regions,
                    width = rw
                )?;
            }
            zv += e.virt;
            zr += e.res;
            zd += e.dirty;
            zsw += e.swapped;
            zcount += e.count;
            zalloc += e.alloc;
            zreg += e.regions;
        }
        let frag = zd.saturating_add(zsw).saturating_sub(zalloc);
        let tf = zalloc.saturating_add(frag);
        let pct = if tf > 0 {
            (frag.saturating_mul(100).saturating_add(tf - 1)) / tf
        } else {
            0
        };
        if rows.len() > 1 {
            writeln!(out, "{:<width$}{}", "===========", ssuffix, width = zw)?;
            if opts.pages {
                writeln!(
                    out,
                    "{:<width$}{:>8}{:>11}{:>11}{:>11}{:>14}{:>11}{:>11}{:>7}%{:>8}",
                    "TOTAL",
                    page_tok(zv, page).0,
                    page_tok(zr, page).0,
                    page_tok(zd, page).0,
                    page_tok(zsw, page).0,
                    zcount,
                    z_summary(zalloc),
                    z_summary(frag),
                    pct,
                    zreg,
                    width = rw.saturating_sub(3)
                )?;
            } else {
                writeln!(
                    out,
                    "{:<width$}{:>8}{:>11}{:>11}{:>11}{:>11}{:>11}{:>11}{:>7}%{:>8}",
                    "TOTAL",
                    z_summary(zv),
                    z_summary(zr),
                    z_summary(zd),
                    z_summary(zsw),
                    zcount,
                    z_summary(zalloc),
                    z_summary(frag),
                    pct,
                    zreg,
                    width = rw
                )?;
            }
        }
    }
    writeln!(out)?;
    out.flush()?;
    Ok(())
}
