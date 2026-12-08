mod format;
mod memgraph;
mod nodes;
mod regions;

use anyhow::Result;
use memgraph::{ClassInfo, FieldInfo, MemGraph};
use nodes::Node;
use regions::VmRegion;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

/// Exact macOS arm64 xzone `malloc_good_size` table (pure Rust, zero FFI).
/// Verified 100% identical to `libSystem`'s `malloc_good_size` across `0..=50_000_000`.
fn portable_malloc_good_size(size: usize) -> usize {
    if size <= 16 {
        16
    } else if size <= 128 {
        (size + 15) & !15
    } else if size <= 32768 {
        let k = 63 - ((size - 1) as u64).leading_zeros();
        let step = 1usize << (k - 2);
        (size + step - 1) & !(step - 1)
    } else {
        size.saturating_add(16383) & !16383
    }
}

/// `[NSString compare:]`: lexicographic comparison by UTF-16 code units.
fn utf16_cmp(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        a.as_bytes().cmp(b.as_bytes())
    } else {
        a.encode_utf16().cmp(b.encode_utf16())
    }
}

/// `CFStringHashNSString` (`-[VMUClassInfo hash]` hashes `_remoteClassName`).
fn cf_string_hash(s: &str) -> u64 {
    let ascii_only = s.is_ascii();
    let units: Vec<u16> = if ascii_only {
        s.bytes().map(u16::from).collect()
    } else {
        s.encode_utf16().collect()
    };
    let n = units.len();
    let mut res = n as u64;
    let fold4 = |acc: u64, u: &[u16]| -> u64 {
        acc.wrapping_mul(67_503_105)
            .wrapping_add((u[0] as u64).wrapping_mul(16_974_593))
            .wrapping_add((u[1] as u64).wrapping_mul(66_049))
            .wrapping_add((u[2] as u64).wrapping_mul(257))
            .wrapping_add(u[3] as u64)
    };
    if n <= 96 {
        let end4 = n & !3;
        let mut i = 0;
        while i < end4 {
            res = fold4(res, &units[i..i + 4]);
            i += 4;
        }
        while i < n {
            res = res.wrapping_mul(257).wrapping_add(units[i] as u64);
            i += 1;
        }
    } else {
        for start in [0usize, (n >> 1) - 16, n - 32] {
            let mut i = start;
            while i < start + 32 {
                res = fold4(res, &units[i..i + 4]);
                i += 4;
            }
        }
    }
    res.wrapping_add(res.wrapping_shl((n & 31) as u32))
}

/// Foundation `NSConcreteMapTable` 64-bit Bob Jenkins 3-word probe mixer.
fn nsmap_mix(h: u64) -> u64 {
    let mut x8 = h.wrapping_add(0xdb03_0049_2813_010a);
    let mut x9 = 0x8d62_71d7_234e_6d5au64.wrapping_sub(h) ^ (x8 << 9);
    let mut x10 = 0x24fc_ffb6_d7ec_fef7u64.wrapping_sub(h.wrapping_add(x9)) ^ (x9 >> 8);
    x8 = x8.wrapping_sub(x9.wrapping_add(x10)) ^ (x10 >> 38);
    x9 = x9.wrapping_sub(x10.wrapping_add(x8)) ^ (x8 << 23);
    x10 = x10.wrapping_sub(x8.wrapping_add(x9)) ^ (x9 >> 5);
    x8 = x8.wrapping_sub(x9.wrapping_add(x10)) ^ (x10 >> 35);
    x9 = x9.wrapping_sub(x10.wrapping_add(x8)) ^ (x8 << 49);
    x10 = x10.wrapping_sub(x8.wrapping_add(x9)) ^ (x9 >> 11);
    x8 = x8.wrapping_sub(x9.wrapping_add(x10)) ^ (x10 >> 12);
    x9 = x9.wrapping_sub(x10.wrapping_add(x8)) ^ (x8 << 18);
    x10.wrapping_sub(x8.wrapping_add(x9)) ^ (x9 >> 22)
}

#[derive(Clone)]
struct ClassCountEntry {
    class_idx: usize,
    count: u64,
    bytes: u64,
    sizes: BTreeMap<u64, u64>,
}

/// Exact `NSConcreteMapTable` (`NSPointerFunctionsObjectPersonality`) used by
/// `VMUMallocZoneAggregate` (`_classInfoToClassCountDataMap`).
struct NsClassCountMap {
    slots: Vec<Option<ClassCountEntry>>,
    count: usize,
}

impl NsClassCountMap {
    fn new() -> Self {
        Self {
            slots: vec![None; 16],
            count: 0,
        }
    }

    fn add(&mut self, class_idx: usize, size: u64, infos: &[ClassInfo]) {
        let cap = self.slots.len();
        let mask = cap - 1;
        let hash = nsmap_mix(cf_string_hash(&infos[class_idx].class_name));
        let mut idx = (hash as usize) & mask;
        loop {
            match &mut self.slots[idx] {
                Some(existing) => {
                    if infos[existing.class_idx].vmu_equals(&infos[class_idx]) {
                        existing.count += 1;
                        existing.bytes += size;
                        *existing.sizes.entry(size).or_insert(0) += 1;
                        return;
                    }
                    idx = (idx + 1) & mask;
                }
                None => {
                    let mut sizes = BTreeMap::new();
                    sizes.insert(size, 1);
                    self.slots[idx] = Some(ClassCountEntry {
                        class_idx,
                        count: 1,
                        bytes: size,
                        sizes,
                    });
                    self.count += 1;
                    if cap < self.count * 2 {
                        self.grow(infos);
                    }
                    return;
                }
            }
        }
    }

    fn grow(&mut self, infos: &[ClassInfo]) {
        let new_cap = self.slots.len() * 2;
        let mask = new_cap - 1;
        let old = std::mem::replace(&mut self.slots, vec![None; new_cap]);
        for item in old.into_iter().flatten() {
            let hash = nsmap_mix(cf_string_hash(&infos[item.class_idx].class_name));
            let mut idx = (hash as usize) & mask;
            while self.slots[idx].is_some() {
                idx = (idx + 1) & mask;
            }
            self.slots[idx] = Some(item);
        }
    }

    fn into_entries(self) -> Vec<ClassCountEntry> {
        self.slots.into_iter().flatten().collect()
    }
}

struct Row {
    count: u64,
    bytes: u64,
    name: String,
    ty: &'static str,
    binary: String,
}

#[derive(Default)]
struct CliOptions {
    help: bool,
    quiet: bool,
    human: bool,
    sort_size: bool,
    zones_flag: bool,
    show_sizes: bool,
    guess_non_objects: bool,
    sum_object_fields: bool,
    fork_corpse: bool,
    raw_names: bool,
    show_paths: bool,
    shortened_output: bool,
    show_binary_summary: bool,
    show_internal_fragmentation: bool,
    print_zones: bool,
    enumerate_zones: bool,
    object_content_level: u8,
    content_flag_count: u32,
    addresses: Option<String>,
    only_show_addresses: bool,
    layouts: Option<String>,
    kind_of_class: Option<String>,
    diff_from: Option<String>,
    symbols: Vec<String>,
    target: Option<String>,
    parse_error: Option<String>,
}

fn print_usage_and_exit(err: Option<&str>) -> ! {
    if let Some(msg) = err {
        eprintln!("[invalid usage]: {msg}");
        eprintln!();
    }
    eprint!("{}", include_str!("help.txt"));
    if err.is_some() {
        std::process::exit(255);
    } else {
        std::process::exit(0);
    }
}

fn parse_cli(args: &[String]) -> CliOptions {
    let mut opt = CliOptions {
        object_content_level: 3,
        ..CliOptions::default()
    };
    let mut i = 0usize;
    let mut positional_only = false;

    while i < args.len() {
        let arg = &args[i];
        i += 1;

        if positional_only || !arg.starts_with('-') || arg == "-" {
            if opt.target.is_none() {
                opt.target = Some(arg.clone());
            } else if opt.parse_error.is_none() {
                opt.parse_error = Some(format!("unknown argument: {arg}"));
            }
            continue;
        }

        if arg == "--" {
            positional_only = true;
            continue;
        }

        let stripped = arg
            .strip_prefix("--")
            .or_else(|| arg.strip_prefix('-'))
            .unwrap_or("");

        // Split `name=value` if present.
        if let Some((name, val)) = stripped.split_once('=') {
            match name {
                "addresses" => {
                    if opt.addresses.is_some() {
                        if opt.parse_error.is_none() {
                            opt.parse_error =
                                Some("--addresses option can only be specified once".into());
                        }
                    } else {
                        opt.addresses = Some(val.to_string());
                    }
                }
                "layouts" => {
                    if opt.layouts.is_some() {
                        if opt.parse_error.is_none() {
                            opt.parse_error =
                                Some("--layouts option can only be specified once".into());
                        }
                    } else {
                        opt.layouts = Some(val.to_string());
                    }
                }
                "diffFrom" => {
                    if opt.diff_from.is_some() {
                        if opt.parse_error.is_none() {
                            opt.parse_error =
                                Some("--diffFrom option can only be specified once".into());
                        }
                    } else {
                        opt.diff_from = Some(val.to_string());
                    }
                }
                "kindOfClass" => {
                    if opt.kind_of_class.is_some() {
                        if opt.parse_error.is_none() {
                            opt.parse_error =
                                Some("--kindOfClass option can only be specified once".into());
                        }
                    } else {
                        opt.kind_of_class = Some(val.to_string());
                    }
                }
                "forkCorpseRetryTime" | "allProcesses" => {}
                "symbols" | "dsym" => {
                    if val.is_empty() {
                        if opt.parse_error.is_none() {
                            opt.parse_error = Some(format!("unrecognized option '{arg}'"));
                        }
                    } else {
                        opt.symbols.push(val.to_string());
                    }
                }
                _ => {
                    if opt.parse_error.is_none() {
                        opt.parse_error = Some(format!("unrecognized option '{arg}'"));
                    }
                }
            }
            continue;
        }

        // Exact long-option matches (works for both `-longName` and `--longName`).
        let mut handled_long = true;
        match stripped {
            "help" => opt.help = true,
            "sortBySize" => opt.sort_size = true,
            "humanReadable" => opt.human = true,
            "zones" => opt.zones_flag = true,
            "quiet" => opt.quiet = true,
            "forkCorpse" => opt.fork_corpse = true,
            "guessNonObjects" => opt.guess_non_objects = true,
            "showSizes" => opt.show_sizes = true,
            "sumObjectFields" => {
                opt.sum_object_fields = true;
                opt.guess_non_objects = true;
            }
            "noContent" => {
                opt.object_content_level = 1;
                opt.content_flag_count += 1;
            }
            "readonlyContent" => {
                opt.object_content_level = 2;
                opt.content_flag_count += 1;
            }
            "rawNames" => opt.raw_names = true,
            "paths" => opt.show_paths = true,
            "shortenedOutput" => opt.shortened_output = true,
            "showBinarySummary" => opt.show_binary_summary = true,
            "showInternalFragmentation" => opt.show_internal_fragmentation = true,
            "printZones" => opt.print_zones = true,
            "enumerateZones" => opt.enumerate_zones = true,
            "getCorpseFromParent" | "noScanOverlay" | "showTiming" | "metadata" => {}
            "excResource" => {
                opt.shortened_output = true;
            }
            "forkCorpseRetryTime" | "allProcesses" => {
                // Optional argument: only `=val` consumes a value in getopt_long_only.
            }
            "addresses" => match args.get(i) {
                Some(v) => {
                    i += 1;
                    if opt.addresses.is_some() {
                        if opt.parse_error.is_none() {
                            opt.parse_error =
                                Some("--addresses option can only be specified once".into());
                        }
                    } else {
                        opt.addresses = Some(v.clone());
                    }
                }
                None => {
                    if opt.parse_error.is_none() {
                        opt.parse_error = Some(format!("{arg} flag supplied with no argument"));
                    }
                }
            },
            "layouts" => match args.get(i) {
                Some(v) => {
                    i += 1;
                    if opt.layouts.is_some() {
                        if opt.parse_error.is_none() {
                            opt.parse_error =
                                Some("--layouts option can only be specified once".into());
                        }
                    } else {
                        opt.layouts = Some(v.clone());
                    }
                }
                None => {
                    if opt.parse_error.is_none() {
                        opt.parse_error = Some(format!("{arg} flag supplied with no argument"));
                    }
                }
            },
            "diffFrom" => match args.get(i) {
                Some(v) => {
                    i += 1;
                    if opt.diff_from.is_some() {
                        if opt.parse_error.is_none() {
                            opt.parse_error =
                                Some("--diffFrom option can only be specified once".into());
                        }
                    } else {
                        opt.diff_from = Some(v.clone());
                    }
                }
                None => {
                    if opt.parse_error.is_none() {
                        opt.parse_error = Some(format!("{arg} flag supplied with no argument"));
                    }
                }
            },
            "kindOfClass" => match args.get(i) {
                Some(v) => {
                    i += 1;
                    if opt.kind_of_class.is_some() {
                        if opt.parse_error.is_none() {
                            opt.parse_error =
                                Some("--kindOfClass option can only be specified once".into());
                        }
                    } else {
                        opt.kind_of_class = Some(v.clone());
                    }
                }
                None => {
                    if opt.parse_error.is_none() {
                        opt.parse_error = Some(format!("{arg} flag supplied with no argument"));
                    }
                }
            },
            "symbols" | "dsym" => match args.get(i) {
                Some(v) => {
                    i += 1;
                    opt.symbols.push(v.clone());
                }
                None => {
                    if opt.parse_error.is_none() {
                        opt.parse_error = Some(format!("{arg} flag supplied with no argument"));
                    }
                }
            },
            _ => handled_long = false,
        }
        if handled_long {
            continue;
        }

        // Single-hyphen short-option cluster (`-sz`, `-zsH`, `-q`, `-p`, `-h`, ...).
        if !arg.starts_with("--") && !stripped.is_empty() {
            let mut bad_short = false;
            for ch in stripped.chars() {
                match ch {
                    'h' => opt.help = true,
                    's' => opt.sort_size = true,
                    'H' => opt.human = true,
                    'z' => opt.zones_flag = true,
                    'q' => opt.quiet = true,
                    'p' => opt.print_zones = true,
                    _ => {
                        bad_short = true;
                        break;
                    }
                }
            }
            if !bad_short {
                continue;
            }
        }

        if opt.parse_error.is_none() {
            opt.parse_error = Some(format!("unrecognized option '{arg}'"));
        }
    }

    if opt.addresses.as_deref() == Some("only") {
        opt.only_show_addresses = true;
        opt.zones_flag = true;
    }

    opt
}

fn emit_open_error(err: &anyhow::Error, arg_path: &str, is_diff_from: bool) -> ! {
    let text = format!("{err:#}");
    let pid = std::process::id();
    let base = Path::new(arg_path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(arg_path);

    if is_diff_from
        && (text.contains("File does not contain a memory graph")
            || text.contains("isn’t in the correct format")
            || text.contains("version information"))
    {
        eprintln!("heap[{pid}]: [fatal] Invalid memgraph format passed in to --diffFrom: The data couldn’t be read because it isn’t in the correct format.");
        std::process::exit(255);
    }
    if text.contains("Permission denied") {
        eprintln!("heap[{pid}]: [fatal] unable to read input graph: The file “{base}” couldn’t be opened because you don’t have permission to view it.");
        std::process::exit(255);
    }
    if text.contains("Is a directory") {
        eprintln!("heap[{pid}]: [fatal] unable to read input graph: The file “{base}” couldn’t be opened.");
        std::process::exit(255);
    }
    if text.contains("No such file or directory") {
        if !is_diff_from && !arg_path.contains('/') && !arg_path.ends_with(".memgraph") {
            if arg_path.chars().all(|c| c.is_ascii_digit()) {
                eprintln!("heap[{pid}]: heap cannot examine process {arg_path} (with name like '{arg_path}') because it no longer appears to be running.");
            } else {
                eprintln!("heap[{pid}]: heap cannot find any existing process you have access to which has a name like '{arg_path}'; try running with `sudo`.");
            }
            eprintln!("heap[{pid}]: [fatal] mach port for process 0 not valid");
            std::process::exit(255);
        }
        eprintln!("heap[{pid}]: [fatal] unable to read input graph: The file “{base}” couldn’t be opened because there is no such file.");
        std::process::exit(255);
    }
    if text.contains("File does not contain a memory graph")
        || text.contains("isn’t in the correct format")
        || text.contains("version information")
    {
        eprintln!("heap[{pid}]: [fatal] unable to read input graph: The data couldn’t be read because it isn’t in the correct format.");
        std::process::exit(255);
    }
    if let Some(pos) = text.find('\u{1}') {
        let msg = &text[pos + 1..];
        eprintln!("heap[{pid}]: [fatal] unable to read input graph: {msg}");
        std::process::exit(255);
    }
    eprintln!("xheap: {text}");
    std::process::exit(1);
}

fn main() {
    if let Err(e) = run() {
        eprintln!("xheap: {e:#}");
        std::process::exit(1);
    }
}

fn heap_bytes(bytes: u64) -> String {
    let b = bytes as f64;
    if bytes < 4096 {
        format!("{bytes}")
    } else if bytes < 10 * 1024 * 1024 {
        format!("{:.0}K", b / 1024.0)
    } else if bytes < 10 * 1024 * 1024 * 1024 {
        format!("{:.1}M", b / (1024.0 * 1024.0))
    } else {
        format!("{:.1}G", b / (1024.0 * 1024.0 * 1024.0))
    }
}

fn heap_avg(avg: f64) -> String {
    if avg < 4096.0 {
        format!("{avg:.1}")
    } else if avg < 10.0 * 1024.0 * 1024.0 {
        format!("{:.1}K", avg / 1024.0)
    } else if avg < 10.0 * 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1}M", avg / (1024.0 * 1024.0))
    } else {
        format!("{:.1}G", avg / (1024.0 * 1024.0 * 1024.0))
    }
}

fn heap_size(bytes: u64) -> String {
    if bytes < 1024 {
        return bytes.to_string();
    }
    let kb_f32 = (bytes as f32) / 1024.0;
    let mut s = format!("{:.2}", kb_f32 as f64);
    while s.contains('.') && s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    format!("{s}KB")
}

fn zone_of(address: u64, regions: &[VmRegion]) -> u32 {
    let index = regions
        .partition_point(|r| r.start <= address)
        .saturating_sub(1);
    regions
        .get(index)
        .filter(|r| r.contains(address))
        .map(|r| r.zone_index)
        .unwrap_or(u32::MAX)
}

fn class_display<'a>(c: &'a ClassInfo, raw_names: bool) -> &'a str {
    if raw_names {
        &c.class_name
    } else {
        c.display()
    }
}

fn xheap_size_meta(v: &str) -> Option<(u64, bool)> {
    if v.is_empty() {
        return None;
    }
    let end = v.find(|c: char| !c.is_ascii_digit()).unwrap_or(v.len());
    if end == 0 {
        return None;
    }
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

fn xheap_split_size(pattern: &str) -> Result<(String, Option<(u64, u64)>), String> {
    if !pattern.ends_with(']') {
        return Ok((pattern.to_string(), None));
    }
    let Some(open) = pattern.rfind('[') else {
        return Ok((pattern.to_string(), None));
    };
    let spec = &pattern[open..];
    let body = &pattern[open + 1..pattern.len() - 1];
    let invalid = || {
        Err(format!(
            "malloc size pattern '{spec}' was not of expected format '[size]' or '[lowerSizeBound-upperSizeBound]'"
        ))
    };
    let range = if let Some((lo, hi)) = body.split_once('-') {
        let lo_v = if lo.is_empty() {
            None
        } else {
            match xheap_size_meta(lo) {
                Some((v, _)) if v < 16 => {
                    return Err(format!(
                        "error in malloc size pattern '{spec}':  size must be 16 or more"
                    ))
                }
                Some((_, true)) => return invalid(),
                Some((v, false)) => Some(v),
                None => return invalid(),
            }
        };
        let hi_v = if hi.is_empty() {
            None
        } else {
            match xheap_size_meta(hi) {
                Some((_, true)) => return invalid(),
                Some((v, false)) => Some(v),
                None => return invalid(),
            }
        };
        if lo_v.is_none() && hi_v.is_none() {
            return invalid();
        }
        if let Some(h) = hi_v {
            if h < 16 {
                return Err(format!(
                    "error in malloc size pattern '{spec}':  if upper bound of size is given, it must be 16 or more"
                ));
            }
        }
        if let (Some(l), Some(h)) = (lo_v, hi_v) {
            if l > h {
                return Err(format!(
                    "error in malloc size pattern '{spec}': lower bound of size ({l}) should be <= upper bound of size ({h})"
                ));
            }
        }
        Some((lo_v.unwrap_or(0), hi_v.unwrap_or(u64::MAX)))
    } else if let Some(lo) = body.strip_suffix('+') {
        match xheap_size_meta(lo) {
            Some((v, _)) if v < 16 => {
                return Err(format!(
                    "error in malloc size pattern '{spec}':  size must be 16 or more"
                ))
            }
            Some((_, true)) => return invalid(),
            Some((v, false)) => Some((v, u64::MAX)),
            None => return invalid(),
        }
    } else {
        match xheap_size_meta(body) {
            Some((v, _)) if v < 16 => {
                return Err(format!(
                    "error in malloc size pattern '{spec}':  size must be 16 or more"
                ))
            }
            Some((v, _)) if v % 16 != 0 => {
                return Err(format!(
                    "error in malloc size pattern '{spec}':  size must be a multiple of 16, or a range like '[lowerSizeBound-upperSizeBound]'"
                ))
            }
            Some((_, true)) => return invalid(),
            Some((v, false)) => Some((v, v)),
            None => return invalid(),
        }
    };
    let prefix = if open == 0 {
        ".*".to_string()
    } else {
        pattern[..open].to_string()
    };
    Ok((prefix, range))
}

struct ClassPatternMatcher {
    display_pattern: String,
    match_all_non_objects: bool,
    regex: Option<regex::Regex>,
    size_range: Option<(u64, u64)>,
    matching_kind_of_class: bool,
}

impl ClassPatternMatcher {
    fn compile(raw_pat: &str, for_arg: &str, is_addresses: bool, kind_of_class: bool) -> Result<Self, String> {
        let pat = if raw_pat == "all" || (is_addresses && raw_pat == "only") {
            ".*"
        } else {
            raw_pat
        };
        if pat.is_empty() {
            return Err(format!(
                "error in {for_arg} <classes> pattern '{pat}' - cannot match the start of a class name"
            ));
        }
        if pat.ends_with('\\') {
            return Err(format!(
                "error in {for_arg} <classes> pattern '{pat}': trailing backslash (\\)"
            ));
        }
        let first_ch = pat.chars().next().unwrap();
        if !(first_ch.is_alphabetic() || matches!(first_ch, '_' | '.' | '(' | '[' | '@')) {
            return Err(format!(
                "error in {for_arg} <classes> pattern '{pat}' - cannot match the start of a class name"
            ));
        }
        if pat.matches('[').count() != pat.matches(']').count() {
            return Err(format!(
                "error in {for_arg} <classes> pattern '{pat}': brackets ([ ]) not balanced"
            ));
        }
        let (class_pat, size_range) = xheap_split_size(pat)?;
        let match_all = class_pat == ".*" || class_pat == "non-object";
        let regex = if class_pat == ".*" {
            None
        } else {
            let mut regex_pat = String::new();
            let mut depth = 0usize;
            for ch in class_pat.chars() {
                match ch {
                    '(' => {
                        depth += 1;
                        regex_pat.push(ch);
                    }
                    ')' if depth == 0 => regex_pat.push_str("\\)"),
                    ')' => {
                        depth -= 1;
                        regex_pat.push(ch);
                    }
                    _ => regex_pat.push(ch),
                }
            }
            if depth != 0 {
                return Err(format!(
                    "error in {for_arg} <classes> pattern '{pat}': parentheses not balanced"
                ));
            }
            Some(
                regex::Regex::new(&format!("^(?:{regex_pat})$"))
                    .map_err(|_| format!("error in {for_arg} <classes> pattern '{pat}'"))?,
            )
        };
        Ok(Self {
            display_pattern: pat.to_string(),
            match_all_non_objects: match_all,
            regex,
            size_range,
            matching_kind_of_class: kind_of_class,
        })
    }

    fn matches_class(&self, class_idx: usize, infos: &[ClassInfo]) -> bool {
        let Some(ref re) = self.regex else {
            return true;
        };
        let mut cur = Some(class_idx);
        let mut guard = 0usize;
        while let Some(idx) = cur {
            let Some(c) = infos.get(idx) else { break };
            if re.is_match(&c.class_name) {
                return true;
            }
            let disp = c.display();
            if disp != c.class_name && re.is_match(disp) {
                return true;
            }
            if !self.matching_kind_of_class || c.superclass_index == 0 {
                break;
            }
            guard += 1;
            if guard > 64 {
                break;
            }
            cur = Some(c.superclass_index as usize - 1);
        }
        false
    }

    fn matches_node(&self, class_idx: Option<usize>, size: u64, infos: &[ClassInfo]) -> bool {
        let class_ok = match class_idx {
            Some(idx) => self.matches_class(idx, infos),
            None => {
                if self.match_all_non_objects {
                    true
                } else if let Some(ref re) = self.regex {
                    re.is_match("non-object")
                } else {
                    true
                }
            }
        };
        if !class_ok {
            return false;
        }
        if let Some((lo, hi)) = self.size_range {
            if size < lo || size > hi {
                return false;
            }
        }
        true
    }
}

/// Exact `VMUScanTypeKeywordDescription(scan_type)`.
fn scan_type_keyword(scan_type: u32) -> &'static str {
    match scan_type {
        2 | 5 => "__strong",
        3 => "__unowned",
        4 => "__weak",
        8 => "__unsafe_unretained",
        _ => "",
    }
}

/// Exact `+descriptionForTypeEncoding:ivarName:` (`__parse_type` + block).
fn description_for_type_encoding(enc: &str, ivar_name: &str) -> String {
    let b = enc.as_bytes();
    let mut out = String::new();
    let mut arr = String::new();
    let mut stars = 0usize;
    let mut i = 0usize;
    let n = b.len();

    while i < n {
        match b[i] {
            b'#' => out.push_str("Class"),
            b'%' => out.push_str("atomic "),
            b'(' | b'{' => {
                let is_union = b[i] == b'(';
                let start = i + 1;
                let mut depth = 1i32;
                let mut j = start;
                while j < n {
                    match b[j] {
                        b'(' | b'{' => depth += 1,
                        b')' | b'}' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    j += 1;
                }
                if j >= n {
                    return String::new();
                }
                let eq = b[start..j]
                    .iter()
                    .position(|&ch| ch == b'=')
                    .map(|p| start + p)
                    .unwrap_or(j);
                let kind = if is_union { "union" } else { "struct" };
                if start < n && b[start] == b'?' {
                    out.push_str(&format!("<unnamed {kind}>"));
                } else {
                    let tag = String::from_utf8_lossy(&b[start..eq]);
                    out.push_str(&format!("{kind} {tag}"));
                }
                i = j;
            }
            b'*' => out.push_str("char*"),
            b':' => out.push_str("SEL"),
            b'?' => out.push('?'),
            b'@' => {
                if i + 1 < n && b[i + 1] == b'"' {
                    let qstart = i + 2;
                    let mut qend = qstart;
                    while qend < n && b[qend] != b'"' {
                        qend += 1;
                    }
                    let inner = String::from_utf8_lossy(&b[qstart..qend]);
                    if inner.starts_with('<') {
                        out.push_str(&format!("id {inner}"));
                    } else {
                        out.push_str(&format!("{inner}*"));
                    }
                    i = qend;
                } else if i + 1 < n && b[i + 1] == b'?' {
                    out.push_str("id?");
                    i += 1;
                } else {
                    out.push_str("id");
                }
            }
            b'A' => out.push_str("_Atomic "),
            b'B' => out.push_str("bool"),
            b'C' => out.push_str("unsigned char"),
            b'I' => out.push_str("uint32_t"),
            b'L' => out.push_str("ulong"),
            b'Q' => out.push_str("uint64_t"),
            b'S' => out.push_str("ushort"),
            b'[' => {
                let dstart = i + 1;
                let mut dend = dstart;
                while dend < n && b[dend].is_ascii_digit() {
                    dend += 1;
                }
                let digits = std::str::from_utf8(&b[dstart..dend]).unwrap_or("");
                arr.push_str(&format!("[{digits}]"));
                i = dend.saturating_sub(1);
            }
            b']' => {}
            b'^' => stars += 1,
            b'b' => out.push_str("bitfield:"),
            b'c' => out.push_str("char"),
            b'd' => out.push_str("double"),
            b'f' => out.push_str("float"),
            b'i' => out.push_str("int32_t"),
            b'l' => out.push_str("long"),
            b'q' => out.push_str("int64_t"),
            b'r' => out.push_str("const "),
            b's' => out.push_str("short"),
            b'v' => out.push_str("void"),
            other => out.push(other as char),
        }
        i += 1;
    }

    for _ in 0..stars {
        out.push('*');
    }
    format!("{out} {ivar_name}{arr}")
}

/// Exact `_formatIvar(field, width)` from `Symbolication`.
fn format_ivar(field: &FieldInfo, width: usize, infos: &[ClassInfo]) -> String {
    let kw = scan_type_keyword(field.scan_type);
    let kw_sep = if kw.is_empty() { "" } else { " " };
    if (field.flags & 1) != 0 {
        let byref = if (field.flags & 2) != 0 { "__block " } else { "" };
        let signed_off = format!("+{}", field.offset);
        let pad = width.saturating_sub(signed_off.len());
        format!("{:pad$}{signed_off}: {byref}{kw}{kw_sep}[capture];", "")
    } else {
        let typed = description_for_type_encoding(&field.type_encoding, &field.name);
        let dest = if field.destination > 0 {
            infos
                .get(field.destination as usize - 1)
                .map(|d| format!("  [->{}]", d.class_name))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let off_str = field.offset.to_string();
        let pad = width.saturating_sub(off_str.len());
        format!("{:pad$}{off_str}: {kw}{kw_sep}{typed};{dest}", "")
    }
}

/// Exact `-[VMUClassInfo fullIvarDescription]` / `_logDescriptionWithSuperclasses:indentation:toLogger:`.
fn format_layout_class(idx: usize, indent_level: usize, infos: &[ClassInfo], out: &mut String) {
    let c = &infos[idx];
    let indent_spaces = indent_level * 2;
    let prefix = if indent_level == 0 { "Class: " } else { "" };
    let as_part = match &c.display_name {
        Some(dn) => format!(" as '{dn}'"),
        None => String::new(),
    };
    let size_part = if indent_level == 0 {
        format!(
            "instance size {}, allocation size {}",
            c.instance_size,
            portable_malloc_good_size(c.instance_size as usize)
        )
    } else {
        format!("{}", c.instance_size)
    };
    let arc_mrc = if c.is_arr() { "ARC" } else { "MRC" };
    let specific = if c.has_specific_layout(infos) {
        ", Specific"
    } else {
        ""
    };
    out.push_str(&format!(
        "{:indent_spaces$}{prefix}'{}'{as_part} [{size_part}] - {}, {arc_mrc}{specific} {{\n",
        "",
        c.class_name,
        c.type_name()
    ));

    if c.superclass_index != 0 {
        let parent = c.superclass_index as usize - 1;
        if parent < infos.len() {
            format_layout_class(parent, indent_level + 1, infos, out);
        }
    }

    let mut prev_end = if c.superclass_index != 0 {
        infos
            .get(c.superclass_index as usize - 1)
            .map_or(0, |p| p.instance_size)
    } else {
        0
    };
    let align_indent = indent_spaces + 3;
    let field_width = indent_spaces + 5;
    for f in &c.fields {
        let clamped_prev = f.offset.min(prev_end);
        let gap = f.offset - clamped_prev;
        if gap > 0 {
            out.push_str(&format!(
                "{:align_indent$}<< {gap} alignment bytes >>\n",
                ""
            ));
        }
        out.push_str(&format_ivar(f, field_width, infos));
        out.push('\n');
        prev_end = f.offset.saturating_add(f.size);
    }
    out.push_str(&format!("{:indent_spaces$}}}\n", ""));
}

fn enumerate_type_fields<'a>(fields: &'a [FieldInfo], out: &mut Vec<&'a FieldInfo>) {
    for f in fields {
        if f.sub_fields.is_empty() {
            out.push(f);
        } else {
            enumerate_type_fields(&f.sub_fields, out);
        }
    }
}

/// Exact `-[VMUClassInfo ivarGapForClassHierarchy]` (`--showInternalFragmentation`).
fn ivar_gap_for_class_hierarchy(idx: usize, infos: &[ClassInfo]) -> u32 {
    let mut chain = Vec::new();
    let mut cur = Some(idx);
    while let Some(i) = cur {
        if chain.len() > 64 || i >= infos.len() {
            break;
        }
        chain.push(i);
        let sup = infos[i].superclass_index;
        cur = if sup > 0 { Some(sup as usize - 1) } else { None };
    }

    let mut total_gap = 0u32;
    let mut prev_trailing_gap = 0u32;
    for &ci in chain.iter().rev() {
        let c = &infos[ci];
        let is_os_obj = c.type_code == 0x80 || c.class_name.starts_with("OS_");
        let mut flat_fields = Vec::new();
        enumerate_type_fields(&c.fields, &mut flat_fields);

        let (inner_gap, trailing_gap) = if c.fields.len() < 2 || is_os_obj {
            (0u32, 0u32)
        } else {
            let mut prev_end = if c.superclass_index > 0 {
                infos
                    .get(c.superclass_index as usize - 1)
                    .map_or(0, |s| s.instance_size)
            } else {
                0
            };
            let mut g = 0u32;
            for f in &flat_fields {
                if f.offset > prev_end {
                    g += f.offset - prev_end;
                }
                prev_end = f.offset.saturating_add(f.size);
            }
            let trail = c.instance_size.saturating_sub(prev_end);
            (g, trail)
        };

        // Reclaim superclass trailing alignment gap if subclass places fields into it.
        let reclaimed = if prev_trailing_gap > 0 {
            if let Some(first_f) = flat_fields.first() {
                let sup_inst = if c.superclass_index > 0 {
                    infos
                        .get(c.superclass_index as usize - 1)
                        .map_or(0, |s| s.instance_size)
                } else {
                    0
                };
                if first_f.offset < sup_inst {
                    sup_inst - first_f.offset
                } else {
                    0
                }
            } else {
                0
            }
        } else {
            0
        };

        let add_trail = if ci == idx { 0 } else { trailing_gap };
        total_gap = total_gap
            .saturating_add(inner_gap)
            .saturating_add(add_trail)
            .saturating_sub(reclaimed);
        prev_trailing_gap = trailing_gap;
    }

    let inst = infos[idx].instance_size as usize;
    let alloc = portable_malloc_good_size(inst);
    let reduced = portable_malloc_good_size(inst.saturating_sub(total_gap as usize));
    alloc.saturating_sub(reduced) as u32
}

/// Exact `createMapForMinusGraph:` (`_compareWithGraph:andMarkOnMatch:NO`) +
/// `subgraphWithMarkedNodes:` + `renormalizedGraph`.
/// Returns `None` when 0 new objects are detected (`No new objects detected between memgraphs.`).
fn subtract_memgraph(
    self_nodes: &[Node],
    self_dead: &[bool],
    self_infos: &[ClassInfo],
    self_labels: &[Option<String>],
    other_nodes: &[Node],
    other_dead: &[bool],
    other_infos: &[ClassInfo],
) -> Option<(Vec<Node>, Vec<Option<String>>)> {
    let mut s_order: Vec<usize> = (0..self_nodes.len())
        .filter(|&i| !self_dead.get(i).copied().unwrap_or(false))
        .filter(|&i| self_nodes[i].node_type != 0)
        .collect();
    let mut o_order: Vec<usize> = (0..other_nodes.len())
        .filter(|&i| !other_dead.get(i).copied().unwrap_or(false))
        .filter(|&i| other_nodes[i].node_type != 0)
        .collect();

    // `_sortNodesInMap` uses `mergesort_b` (stable sort) by ascending node address.
    s_order.sort_by_key(|&i| self_nodes[i].address);
    o_order.sort_by_key(|&i| other_nodes[i].address);

    let type_size_bits = |n: &Node| -> u64 {
        let raw = n.type_and_size;
        ((raw >> 5) | (raw << 60)) & 0x7000_000f_ffff_ffff
    };
    fn class_of<'a>(n: &Node, infos: &'a [ClassInfo]) -> Option<&'a ClassInfo> {
        if (n.type_and_size & 7) != 1 {
            return None;
        }
        let meta = (n.type_and_size >> 41) as usize;
        meta.checked_sub(1).and_then(|idx| infos.get(idx))
    }

    let mut marked = vec![false; self_nodes.len()];
    let mut j = 0usize;
    let o_len = o_order.len();

    for &si in &s_order {
        let sn = &self_nodes[si];
        if o_len == 0 {
            marked[si] = true;
            continue;
        }
        while sn.address > other_nodes[o_order[j]].address && j + 1 < o_len {
            j += 1;
        }
        let on = &other_nodes[o_order[j]];
        if sn.address != on.address {
            marked[si] = true;
            continue;
        }
        let sc = class_of(sn, self_infos);
        let oc = class_of(on, other_infos);
        let matched = match (sc, oc) {
            (Some(a), Some(b)) => a.vmu_equals(b),
            (Some(_), None) => false,
            (None, _) => sn.address == on.address && type_size_bits(sn) == type_size_bits(on),
        };
        if !matched {
            marked[si] = true;
        }
        if j + 1 < o_len {
            j += 1;
        }
    }

    if !marked.iter().any(|&m| m) {
        return None;
    }

    let mut new_nodes = Vec::new();
    let mut new_labels = Vec::new();
    for (idx, keep) in marked.into_iter().enumerate() {
        if keep {
            new_nodes.push(self_nodes[idx]);
            new_labels.push(self_labels.get(idx).cloned().flatten());
        }
    }
    Some((new_nodes, new_labels))
}

/// Mark classes present in `realizedClasses` (`VMUClassInfoMap` on full vs subtracted graph).
///
/// - Full graph (`!is_diff`): `-[VMUClassInfoMap enumerateInfosWithBlock:]` visits every entry in
///   `_orderedClassInfos` (`1..=count`), first via `_classInfoMap1` and then every remaining
///   index not yet visited.
/// - Subtracted graph (`is_diff`): `subgraphWithMarkedNodes:` rebuilds `realizedClasses` via
///   `addClassInfo:forAddress:`, whose `std::unordered_map<VMUClassInfo*, uint32_t>` keys by
///   `VMUClassInfo*` pointer identity (`idx` in `infos`), recursively adding `superclassInfo`
///   and field `destinationLayout`s.
fn mark_realized_classes(nodes: &[Node], infos: &[ClassInfo], is_diff: bool) -> Vec<bool> {
    if !is_diff {
        return vec![true; infos.len()];
    }

    let mut visited = vec![false; infos.len()];
    fn add_class_recursive(idx: usize, infos: &[ClassInfo], visited: &mut [bool]) {
        if idx >= infos.len() || visited[idx] {
            return;
        }
        visited[idx] = true;
        let c = &infos[idx];
        if c.superclass_index > 0 {
            add_class_recursive(c.superclass_index as usize - 1, infos, visited);
        }
        let mut fields = Vec::new();
        enumerate_type_fields(&c.fields, &mut fields);
        for f in fields {
            if f.destination > 0 {
                add_class_recursive(f.destination as usize - 1, infos, visited);
            }
        }
    }

    for n in nodes {
        if n.node_type == 1 {
            let meta = (n.type_and_size >> 41) as usize;
            if meta > 0 && meta - 1 < infos.len() {
                add_class_recursive(meta - 1, infos, &mut visited);
            }
        }
    }
    visited
}

fn histogram(
    nodes: &[Node],
    zone: Option<u32>,
    regions: &[VmRegion],
    infos: &[ClassInfo],
    filter: Option<&ClassPatternMatcher>,
) -> (u64, u64, BTreeMap<u64, u64>) {
    let mut sizes = BTreeMap::new();
    let mut count = 0;
    let mut total = 0;
    for node in nodes {
        if node.node_type != 1 || node.size == 0 {
            continue;
        }
        if let Some(z) = zone {
            if zone_of(node.address, regions) != z {
                continue;
            }
        }
        if let Some(f) = filter {
            let meta = (node.type_and_size >> 41) as usize;
            let ci = meta.checked_sub(1).filter(|&i| i < infos.len());
            if !f.matches_node(ci, node.size, infos) {
                continue;
            }
        }
        count += 1;
        total += node.size;
        *sizes.entry(node.size).or_insert(0) += 1;
    }
    (count, total, sizes)
}

fn print_hist(label: &str, count: u64, sizes: &BTreeMap<u64, u64>, all: bool) {
    if count == 0 && !all {
        println!("{label}: 0 nodes");
        return;
    }
    if all {
        print!("{label}: {count} nodes malloced - Sizes: ");
    } else {
        print!("{label}: {count} nodes - Sizes: ");
    }
    for (size, n) in sizes.iter().rev() {
        print!("{}[{}] ", heap_size(*size), n);
    }
    println!();
}

fn aggregate_zone(
    nodes: &[Node],
    infos: &[ClassInfo],
    non_object_idx: usize,
    zone: Option<u32>,
    regions: &[VmRegion],
    filter: Option<&ClassPatternMatcher>,
) -> Vec<ClassCountEntry> {
    let mut map = NsClassCountMap::new();
    for node in nodes {
        if node.node_type != 1 || node.size == 0 {
            continue;
        }
        if let Some(z) = zone {
            if zone_of(node.address, regions) != z {
                continue;
            }
        }
        let meta = (node.type_and_size >> 41) as usize;
        let ci_opt = meta.checked_sub(1).filter(|&i| i < infos.len());
        if let Some(f) = filter {
            if !f.matches_node(ci_opt, node.size, infos) {
                continue;
            }
        }
        let ci = ci_opt.unwrap_or(non_object_idx);
        map.add(ci, node.size, infos);
    }
    map.into_entries()
}

fn build_sorted_rows(
    entries: &[ClassCountEntry],
    infos: &[ClassInfo],
    sort_size: bool,
    show_sizes: bool,
    raw_names: bool,
    show_paths: bool,
) -> Vec<Row> {
    let mut sorted = entries.to_vec();
    if sort_size {
        sorted.sort_by(|a, b| {
            b.bytes
                .cmp(&a.bytes)
                .then(b.count.cmp(&a.count))
                .then_with(|| {
                    utf16_cmp(
                        class_display(&infos[a.class_idx], raw_names),
                        class_display(&infos[b.class_idx], raw_names),
                    )
                })
        });
    } else {
        sorted.sort_by(|a, b| {
            b.count
                .cmp(&a.count)
                .then(b.bytes.cmp(&a.bytes))
                .then_with(|| {
                    utf16_cmp(
                        class_display(&infos[a.class_idx], raw_names),
                        class_display(&infos[b.class_idx], raw_names),
                    )
                })
        });
    }

    let mut rows = Vec::new();
    for e in sorted {
        let c = &infos[e.class_idx];
        let name = class_display(c, raw_names).to_string();
        let ty = c.type_name();
        let binary = if show_paths {
            c.binary_path_or_unknown().to_string()
        } else {
            c.binary_name().to_string()
        };
        if show_sizes {
            for (&sz, &cnt) in &e.sizes {
                rows.push(Row {
                    count: cnt,
                    bytes: sz * cnt,
                    name: name.clone(),
                    ty,
                    binary: binary.clone(),
                });
            }
        } else {
            rows.push(Row {
                count: e.count,
                bytes: e.bytes,
                name,
                ty,
                binary,
            });
        }
    }
    rows
}

fn print_table(rows: &[Row], human: bool, shortened: bool) {
    println!("   COUNT      BYTES       AVG   CLASS_NAME                                        TYPE    BINARY");
    println!("   =====      =====       ===   ==========                                        ====    ======");
    for r in rows {
        let avg_f32 = (r.bytes as f32) / (r.count as f32);
        let a = avg_f32 as f64;
        let (bytes_s, avg_s, avg_wide) = if human {
            let wide = a >= 4096.0;
            let w = if wide { 10 } else { 9 };
            (
                format!("{:>10}", heap_bytes(r.bytes)),
                format!("{:>w$}", heap_avg(a), w = w),
                wide,
            )
        } else {
            let wide = a >= 1_000_000.0;
            (
                format!("{:>10}", r.bytes),
                if wide {
                    format!(" {:.1}", a)
                } else {
                    format!("{:>9.1}", a)
                },
                wide,
            )
        };
        let sep = if human && avg_wide { "  " } else { "   " };
        if shortened {
            print!("{:>8} {} {}{}{}", r.count, bytes_s, avg_s, sep, r.name);
            let char_len = r.name.encode_utf16().count() as i32;
            if char_len <= 47 {
                let rem = 55 - char_len;
                if rem >= 8 {
                    let tabs = if rem < 0 { (62 - char_len) >> 3 } else { rem >> 3 };
                    for _ in 0..tabs {
                        print!("\t");
                    }
                }
            }
            println!("  {:<6}  {}", r.ty, r.binary);
        } else {
            println!(
                "{:>8} {} {}{}{:<48}  {:<6}  {}",
                r.count, bytes_s, avg_s, sep, r.name, r.ty, r.binary
            );
        }
    }
}

fn print_binary_summary(entries: &[ClassCountEntry], infos: &[ClassInfo], sort_size: bool, human: bool) {
    println!("   COUNT      BYTES       BINARY");
    println!("   =====      =====       ======");
    let mut map: HashMap<String, (u64, u64)> = HashMap::new();
    for e in entries {
        let bin = infos[e.class_idx].binary_name().to_string();
        let slot = map.entry(bin).or_insert((0, 0));
        slot.0 += e.count;
        slot.1 += e.bytes;
    }
    let mut bins: Vec<(String, u64, u64)> = map
        .into_iter()
        .map(|(b, (cnt, bytes))| (b, cnt, bytes))
        .collect();
    if sort_size {
        bins.sort_by(|a, b| {
            b.2.cmp(&a.2)
                .then(b.1.cmp(&a.1))
                .then_with(|| utf16_cmp(&a.0, &b.0))
        });
    } else {
        bins.sort_by(|a, b| {
            b.1.cmp(&a.1)
                .then(b.2.cmp(&a.2))
                .then_with(|| utf16_cmp(&a.0, &b.0))
        });
    }
    for (bin, cnt, bytes) in bins {
        if human {
            println!("{:>8}  {:>9}       {}", cnt, format::vmu_memory_size_string(bytes), bin);
        } else {
            println!("{:>8}  {:>9}       {}", cnt, bytes, bin);
        }
    }
    println!();
}

fn format_wasted_bytes(bytes: u64) -> String {
    if (bytes >> 30) != 0 {
        format!("{:2.1} GB", (bytes as f64) / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:2.1} MB", (bytes as f64) / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:2.1} KB", (bytes as f64) / 1024.0)
    } else {
        format!("{bytes:4} bytes")
    }
}

fn run() -> Result<()> {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let mut cli = parse_cli(&raw_args);

    if cli.help {
        print_usage_and_exit(None);
    }

    // Check pattern syntax errors during option parsing (matching VMUOptionParser handler blocks).
    let kind_matcher = if let Some(ref pat) = cli.kind_of_class {
        match ClassPatternMatcher::compile(pat, "--kindOfClass", false, true) {
            Ok(m) => Some(m),
            Err(msg) => {
                if cli.parse_error.is_none() {
                    cli.parse_error = Some(msg);
                }
                None
            }
        }
    } else {
        None
    };

    let addr_matcher = if let Some(ref pat) = cli.addresses {
        match ClassPatternMatcher::compile(pat, "--addresses", true, false) {
            Ok(m) => Some(m),
            Err(msg) => {
                if cli.parse_error.is_none() {
                    cli.parse_error = Some(msg);
                }
                None
            }
        }
    } else {
        None
    };

    if cli.diff_from.as_deref() == Some("") && cli.parse_error.is_none() {
        cli.parse_error = Some("specified memgraph is invalid or nil".into());
    }

    let layout_matcher = if let Some(ref pat) = cli.layouts {
        match ClassPatternMatcher::compile(pat, "--layouts", false, false) {
            Ok(m) => Some(m),
            Err(msg) => {
                if cli.parse_error.is_none() {
                    cli.parse_error = Some(msg);
                }
                None
            }
        }
    } else {
        None
    };

    let Some(target) = cli.target.clone() else {
        print_usage_and_exit(Some("no process id or name specified"));
    };

    if cli.content_flag_count >= 2 {
        print_usage_and_exit(Some(
            "only one of --noContent or --readonlyContent can be specified",
        ));
    }

    // Distinguish memgraph path vs non-memgraph target for option checks.
    let looks_like_memgraph = target.contains('/')
        || target.ends_with(".memgraph")
        || Path::new(&target)
            .metadata()
            .map(|m| m.is_file() && m.len() > 0)
            .unwrap_or(false);

    if !looks_like_memgraph {
        if let Some(ref err) = cli.parse_error {
            print_usage_and_exit(Some(err));
        }
    }

    // If `--diffFrom` was supplied with a readable path, note `/usr/bin/heap` reads `diffFrom`
    // inside the `--diffFrom` option handler (`readMemgraphOrNil`) BEFORE checking parse errors!
    let preloaded_diff = if let Some(ref diff_path) = cli.diff_from {
        if !diff_path.is_empty() && cli.parse_error.is_none() {
            match std::fs::read(diff_path) {
                Ok(bytes) => Some(bytes),
                Err(e) => {
                    let err = anyhow::Error::new(e)
                        .context(format!("unable to read input graph: {diff_path}"));
                    emit_open_error(&err, diff_path, true);
                }
            }
        } else {
            None
        }
    } else {
        None
    };

    // Read target input if it looks like a memgraph (just as `readMemgraphOrNil` does in positional handler).
    let target_bytes = match std::fs::read(&target) {
        Ok(b) => b,
        Err(e) => {
            if !looks_like_memgraph {
                if let Some(ref err) = cli.parse_error {
                    print_usage_and_exit(Some(err));
                }
            }
            let err =
                anyhow::Error::new(e).context(format!("unable to read input graph: {target}"));
            emit_open_error(&err, &target, false);
        }
    };

    if cli.print_zones {
        print_usage_and_exit(Some("-printZones not supported for memgraphs"));
    }
    if cli.enumerate_zones {
        print_usage_and_exit(Some("-enumerateZones not supported for memgraphs"));
    }
    if let Some(ref err) = cli.parse_error {
        print_usage_and_exit(Some(err));
    }

    let graph = match MemGraph::from_bytes(&target_bytes) {
        Ok(g) => g,
        Err(e) => emit_open_error(&e, &target, false),
    };
    let sym_sources = xsym::collect_symbol_sources(&cli.symbols);
    if !sym_sources.is_empty() {
        xsym::load_symbols_for_owners(&sym_sources, &[])?;
    }

    let mut nodes = graph.node_table()?;
    let dead = graph.dead_nodes();
    let mut infos = graph.class_infos()?;
    let mut labels = graph.node_content_labels().unwrap_or_default();

    let is_diff = if let Some(ref diff_path) = cli.diff_from {
        let diff_bytes = match preloaded_diff {
            Some(b) => b,
            None => match std::fs::read(diff_path) {
                Ok(b) => b,
                Err(e) => {
                    let err = anyhow::Error::new(e)
                        .context(format!("unable to read input graph: {diff_path}"));
                    emit_open_error(&err, diff_path, true);
                }
            },
        };
        let other = match MemGraph::from_bytes(&diff_bytes) {
            Ok(g) => g,
            Err(e) => emit_open_error(&e, diff_path, true),
        };
        if other.process_pid() != graph.process_pid() {
            eprintln!(
                "heap[{}]: [fatal] Memgraphs are from different process identifiers [{}] and [{}]",
                std::process::id(),
                graph.process_pid(),
                other.process_pid()
            );
            std::process::exit(255);
        }
        let other_nodes = other.node_table()?;
        let other_dead = other.dead_nodes();
        let other_infos = other.class_infos()?;
        match subtract_memgraph(
            &nodes,
            &dead,
            &infos,
            &labels,
            &other_nodes,
            &other_dead,
            &other_infos,
        ) {
            Some((sub_nodes, sub_labels)) => {
                nodes = sub_nodes;
                labels = sub_labels;
                true
            }
            None => {
                println!("No new objects detected between memgraphs.");
                return Ok(());
            }
        }
    } else {
        if dead.iter().any(|&d| d) {
            let mut live_nodes = Vec::with_capacity(nodes.len());
            let mut live_labels = Vec::with_capacity(nodes.len());
            for (idx, n) in nodes.into_iter().enumerate() {
                if !dead.get(idx).copied().unwrap_or(false) {
                    live_nodes.push(n);
                    live_labels.push(labels.get(idx).cloned().flatten());
                }
            }
            nodes = live_nodes;
            labels = live_labels;
        }
        false
    };

    if !cli.quiet && !cli.only_show_addresses {
        print!("{}", graph.process_description_string()?);
        if let Some(ref diff) = cli.diff_from {
            println!("Only showing allocations in (null) that are not in {diff}.\n");
        }
    }

    let zone_names = graph.zone_names();
    let regions = graph.regions()?;

    // Compute `Found:` and `Derived` BEFORE appending synthetic `_nonObjectInfo`.
    let realized_mask = mark_realized_classes(&nodes, &infos, is_diff);
    let mut objc_cnt = 0usize;
    let mut swift_cnt = 0usize;
    let mut cpp_cnt = 0usize;
    let mut cf_cnt = 0usize;
    let mut derived_cnt = 0usize;
    for (idx, c) in infos.iter().enumerate() {
        if !realized_mask[idx] {
            continue;
        }
        if c.is_derived_from_stack_backtrace {
            derived_cnt += 1;
        }
        if c.record_id != 0 {
            match c.type_code {
                1 => objc_cnt += 1,
                8 => swift_cnt += 1,
                2 => cpp_cnt += 1,
                4 => cf_cnt += 1,
                _ => {}
            }
        }
    }

    // Append synthetic `_nonObjectInfo` (`className = "non-object"`, `binaryPath = ""`, `type = 0`)
    // used by `VMUHeapAndVMAggregator` when a malloc node has `meta == 0`.
    let non_object_idx = infos.len();
    infos.push(ClassInfo {
        record_id: 0,
        instance_size: 0,
        ro_flags: 0,
        type_code: 0,
        class_name: "non-object".to_string(),
        display_name: None,
        binary_path: Some(String::new()),
        superclass_index: 0,
        is_derived_from_stack_backtrace: false,
        fields: Vec::new(),
    });

    let filter = kind_matcher.as_ref();
    let show_zone_summaries = !cli.layouts.is_some()
        && !cli.addresses.is_some()
        && !cli.show_internal_fragmentation;
    let show_zone_histograms = true;

    let (all_count, all_total, all_sizes) = histogram(&nodes, None, &regions, &infos, filter);

    if show_zone_histograms {
        let zw = if zone_names.len() == 1 { "zone" } else { "zones" };
        println!("Process {}: {} {zw}", graph.process_pid(), zone_names.len());
        if cli.zones_flag {
            let mut zone_overall = BTreeMap::new();
            for r in &regions {
                *zone_overall.entry(r.zone_index).or_insert(0u64) += r.size;
            }
            for (zi, name) in zone_names.iter().enumerate() {
                let zi = zi as u32;
                let (count, total, _) = histogram(&nodes, Some(zi), &regions, &infos, filter);
                let overall = zone_overall.get(&zi).copied().unwrap_or(0);
                let overall_kb = (overall + 1023) >> 10;
                if count > 0 {
                    let alloc_kb = (total + 1023) >> 10;
                    let pct = if overall_kb > 0 {
                        (alloc_kb * 100) / overall_kb
                    } else {
                        0
                    };
                    println!(
                        "Zone {name}: Overall size: {overall_kb}KB; {count} nodes malloced for {alloc_kb}KB ({pct}% of capacity)"
                    );
                } else {
                    println!("Zone {name}: Overall size: {overall_kb}KB");
                }
            }
            if zone_names.len() > 1 {
                let total_kb = (all_total + 1023) >> 10;
                println!("All zones: {all_count} nodes malloced - {total_kb}KB");
            }
        }
        println!();

        if cli.zones_flag {
            for (zi, name) in zone_names.iter().enumerate() {
                let (count, _, sizes) =
                    histogram(&nodes, Some(zi as u32), &regions, &infos, filter);
                print_hist(&format!("Zone {name}"), count, &sizes, false);
                println!();
            }
        }
        print_hist("All zones", all_count, &all_sizes, true);
        println!();

        if objc_cnt + swift_cnt + cpp_cnt + cf_cnt > 0 {
            print!("Found:");
            if objc_cnt > 0 {
                print!("  {objc_cnt} ObjC classes");
            }
            if swift_cnt > 0 {
                print!("  {swift_cnt} Swift classes");
            }
            if cpp_cnt > 0 {
                print!("  {cpp_cnt} C++ classes");
            }
            if cf_cnt > 0 {
                print!("  {cf_cnt} CFTypes");
            }
            println!();
        }
        if derived_cnt > 0 {
            println!("Derived {derived_cnt} type names for non-objects from allocation backtraces\n");
        } else {
            println!("Type names for non-objects could be derived from allocation backtraces if the process used MallocStackLogging\n");
        }
    }

    // Zone / All-zones printing (`printZone:zoneIndex:`): prints class tables (when `show_zone_summaries`)
    // and/or `--addresses` blocks (when `addr_matcher` is active).
    if show_zone_summaries || addr_matcher.is_some() {
        let zlist: Vec<Option<u32>> = if cli.zones_flag {
            (0..zone_names.len()).map(|i| Some(i as u32)).collect()
        } else {
            vec![None]
        };

        for zone in zlist {
            let zname = zone.and_then(|z| zone_names.get(z as usize).map(String::as_str));
            if show_zone_summaries {
                let entries =
                    aggregate_zone(&nodes, &infos, non_object_idx, zone, &regions, filter);
                let count: u64 = entries.iter().map(|e| e.count).sum();
                let total: u64 = entries.iter().map(|e| e.bytes).sum();
                println!("-----------------------------------------------------------------------");
                let total_s = if cli.human {
                    format::vmu_memory_size_string(total)
                } else {
                    format!("{total} bytes")
                };
                if let Some(zn) = zname {
                    println!("Zone {zn}: {count} nodes ({total_s})\n");
                } else {
                    println!("All zones: {count} nodes ({total_s})\n");
                }
                if count > 0 {
                    if cli.guess_non_objects && !cli.sum_object_fields {
                        println!(
                            "Entries <class>[<offset>], like __NSCFArray[12], indicate non-objects "
                        );
                        println!("pointed to by instances of <class> at given offset.");
                        println!();
                    }
                    let rows = build_sorted_rows(
                        &entries,
                        &infos[..],
                        cli.sort_size,
                        cli.show_sizes,
                        cli.raw_names,
                        cli.show_paths,
                    );
                    print_table(&rows, cli.human, cli.shortened_output);
                    println!();
                    if cli.show_binary_summary {
                        print_binary_summary(&entries, &infos[..], cli.sort_size, cli.human);
                    }
                }
            }

            if let Some(ref matcher) = addr_matcher {
                if !cli.quiet && !cli.only_show_addresses {
                    if let Some(zn) = zname {
                        println!(
                            "Active blocks in Zone {} that match pattern '{}':",
                            zn, matcher.display_pattern
                        );
                    } else {
                        println!(
                            "Active blocks in all zones that match pattern '{}':",
                            matcher.display_pattern
                        );
                    }
                }
                let show_content = (cli.object_content_level & !1) == 2;
                let mut matched_nodes: Vec<(u64, usize, usize, u64)> = nodes
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| n.node_type == 1 && n.size != 0)
                    .filter(|(_, n)| zone.map_or(true, |z| zone_of(n.address, &regions) == z))
                    .filter_map(|(idx, n)| {
                        let meta = (n.type_and_size >> 41) as usize;
                        let ci_opt = meta.checked_sub(1).filter(|&i| i < non_object_idx);
                        if let Some(f) = filter {
                            if !f.matches_node(ci_opt, n.size, &infos[..non_object_idx]) {
                                return None;
                            }
                        }
                        if !matcher.matches_node(ci_opt, n.size, &infos[..non_object_idx]) {
                            return None;
                        }
                        Some((n.address, idx, ci_opt.unwrap_or(non_object_idx), n.size))
                    })
                    .collect();

                if cli.sort_size {
                    matched_nodes.sort_by(|a, b| {
                        b.3.cmp(&a.3)
                            .then_with(|| {
                                let na = if a.2 == non_object_idx {
                                    "non-object"
                                } else {
                                    class_display(&infos[a.2], cli.raw_names)
                                };
                                let nb = if b.2 == non_object_idx {
                                    "non-object"
                                } else {
                                    class_display(&infos[b.2], cli.raw_names)
                                };
                                utf16_cmp(na, nb)
                            })
                            .then_with(|| {
                                let la = labels.get(a.1).and_then(|x| x.as_deref()).unwrap_or("");
                                let lb = labels.get(b.1).and_then(|x| x.as_deref()).unwrap_or("");
                                utf16_cmp(la, lb)
                            })
                            .then_with(|| a.0.cmp(&b.0))
                    });
                } else {
                    matched_nodes.sort_by_key(|e| e.0);
                }

                for (addr, idx, ci, size) in matched_nodes {
                    let cname = if ci == non_object_idx {
                        "non-object"
                    } else {
                        class_display(&infos[ci], cli.raw_names)
                    };
                    if cli.only_show_addresses {
                        let bin = if ci == non_object_idx {
                            ""
                        } else {
                            infos[ci].binary_name()
                        };
                        let zn_str = zname.unwrap_or("");
                        print!("{addr:#x}\t{cname}\t{size}\t{bin}\t{zn_str}");
                    } else {
                        print!("{addr:#x}: {cname} ({size} bytes)");
                    }
                    if show_content {
                        if let Some(label) = labels.get(idx).and_then(|x| x.as_deref()) {
                            if !label.is_empty() {
                                print!("\t{label}");
                            }
                        }
                    }
                    println!();
                }

                if !cli.quiet && !cli.only_show_addresses {
                    println!();
                }
            }
        }
    }

    if cli.show_internal_fragmentation {
        let mut entries = aggregate_zone(&nodes, &infos, non_object_idx, None, &regions, filter);
        entries.sort_by(|a, b| {
            let wa = (ivar_gap_for_class_hierarchy(a.class_idx, &infos) as u64) * a.count;
            let wb = (ivar_gap_for_class_hierarchy(b.class_idx, &infos) as u64) * b.count;
            wb.cmp(&wa).then_with(|| {
                utf16_cmp(
                    class_display(&infos[a.class_idx], cli.raw_names),
                    class_display(&infos[b.class_idx], cli.raw_names),
                )
            })
        });
        for e in entries {
            let gap = ivar_gap_for_class_hierarchy(e.class_idx, &infos) as u64;
            if gap == 0 {
                continue;
            }
            let wasted = gap * e.count;
            let wasted_s = format_wasted_bytes(wasted);
            let cname = class_display(&infos[e.class_idx], cli.raw_names);
            let plural = if e.count == 1 { "" } else { "s" };
            let mut desc = String::new();
            format_layout_class(e.class_idx, 0, &infos, &mut desc);
            println!(
                "{cname} -- {wasted_s} wasted due to alignment ({gap} bytes * {} instance{plural})\n{desc}",
                e.count
            );
        }
    }

    if let Some(ref matcher) = layout_matcher {
        let mut entries = aggregate_zone(&nodes, &infos, non_object_idx, None, &regions, filter);
        // `enumerateHeapAndVMSortedBy:2`: `NSAllMapTableKeys` followed by stable sort on `_classDisplayName:`.
        entries.sort_by(|a, b| {
            utf16_cmp(
                class_display(&infos[a.class_idx], cli.raw_names),
                class_display(&infos[b.class_idx], cli.raw_names),
            )
        });
        for e in entries {
            let inst_size = infos[e.class_idx].instance_size as u64;
            let ci_opt = if e.class_idx == non_object_idx {
                None
            } else {
                Some(e.class_idx)
            };
            if matcher.matches_node(ci_opt, inst_size, &infos[..non_object_idx]) {
                let mut desc = String::new();
                format_layout_class(e.class_idx, 0, &infos, &mut desc);
                println!("{desc}");
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_path(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/memgraph")
            .join(name)
    }

    #[test]
    fn malloc_good_size_matches_darwin_quantum_boundaries() {
        assert_eq!(portable_malloc_good_size(0), 16);
        assert_eq!(portable_malloc_good_size(1), 16);
        assert_eq!(portable_malloc_good_size(16), 16);
        assert_eq!(portable_malloc_good_size(17), 32);
        assert_eq!(portable_malloc_good_size(128), 128);
        assert_eq!(portable_malloc_good_size(129), 160);
        assert_eq!(portable_malloc_good_size(160), 160);
        assert_eq!(portable_malloc_good_size(161), 192);
        assert_eq!(portable_malloc_good_size(257), 320);
        assert_eq!(portable_malloc_good_size(513), 640);
        assert_eq!(portable_malloc_good_size(1024), 1024);
        assert_eq!(portable_malloc_good_size(1025), 1280);
        assert_eq!(portable_malloc_good_size(1580), 1792);
        assert_eq!(portable_malloc_good_size(32768), 32768);
        assert_eq!(portable_malloc_good_size(32769), 49152);
        assert_eq!(portable_malloc_good_size(2_000_000), 2_015_232);
    }

    #[test]
    fn cli_supports_single_and_double_hyphen_options() {
        let args: Vec<String> = [
            "-sortBySize",
            "-humanReadable",
            "-zones",
            "-quiet",
            "-showSizes",
            "-noContent",
            "-guessNonObjects",
            "-layouts=CFData",
            "target.memgraph",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let cli = parse_cli(&args);
        assert!(cli.parse_error.is_none());
        assert!(cli.sort_size);
        assert!(cli.human);
        assert!(cli.zones_flag);
        assert!(cli.quiet);
        assert!(cli.show_sizes);
        assert!(cli.guess_non_objects);
        assert_eq!(cli.object_content_level, 1);
        assert_eq!(cli.layouts.as_deref(), Some("CFData"));
        assert_eq!(cli.target.as_deref(), Some("target.memgraph"));
    }

    #[test]
    fn diff_from_subtracts_overlapping_nodes() {
        let infos = vec![ClassInfo {
            record_id: 1,
            instance_size: 48,
            ro_flags: 0x80,
            type_code: 1,
            class_name: "__NSCFData".into(),
            display_name: Some("CFData".into()),
            binary_path: Some("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation".into()),
            superclass_index: 0,
            is_derived_from_stack_backtrace: false,
            fields: Vec::new(),
        }];
        let nodes: Vec<Node> = (0..16u64)
            .map(|i| Node {
                address: 0x1_0000_0000 + i * 64,
                size: 48,
                node_type: 1,
                type_and_size: (1u64 << 41) | 48,
            })
            .collect();
        let dead = vec![false; nodes.len()];
        let labels = vec![None; nodes.len()];

        // Identical graph yields None (0 new objects).
        assert!(
            subtract_memgraph(&nodes, &dead, &infos, &labels, &nodes, &dead, &infos).is_none()
        );

        // Marking 5 malloc nodes dead in `other` leaves exactly those 5 nodes in `self - other`.
        let mut other_dead = dead.clone();
        for flag in other_dead.iter_mut().take(5) {
            *flag = true;
        }
        let (sub_nodes, _) = subtract_memgraph(
            &nodes,
            &dead,
            &infos,
            &labels,
            &nodes,
            &other_dead,
            &infos,
        )
        .expect("5 new objects expected");
        assert_eq!(sub_nodes.len(), 5);
    }

    #[test]
    fn layout_formatting_renders_class_and_ivar_targets() {
        let _ = fixture_path;
        let infos = vec![
            ClassInfo {
                record_id: 1,
                instance_size: 48,
                ro_flags: 0x80,
                type_code: 1,
                class_name: "__NSCFData".into(),
                display_name: Some("CFData".into()),
                binary_path: Some("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation".into()),
                superclass_index: 0,
                is_derived_from_stack_backtrace: false,
                fields: vec![FieldInfo {
                    offset: 24,
                    size: 8,
                    scan_type: 1,
                    flags: 0,
                    destination: 2,
                    name: "_bytes".into(),
                    type_encoding: "^c".into(),
                    sub_fields: Vec::new(),
                }],
            },
            ClassInfo {
                record_id: 2,
                instance_size: 0,
                ro_flags: 0,
                type_code: 0x10,
                class_name: "__NSCFData (Bytes Storage)".into(),
                display_name: None,
                binary_path: None,
                superclass_index: 0,
                is_derived_from_stack_backtrace: false,
                fields: Vec::new(),
            },
        ];
        let mut out = String::new();
        format_layout_class(0, 0, &infos, &mut out);
        assert!(out.contains("Class: '__NSCFData' as 'CFData' [instance size 48, allocation size 48]"));
        assert!(out.contains("[->__NSCFData (Bytes Storage)]"));
    }
}
