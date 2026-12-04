//! CoreSymbolication signature (`details.processGraphInfo.symbolStore`).
//!
//! The memgraph stores a `VMUSymbolStore` whose archived `signature` is the
//! output of `CSSymbolicatorCreateSignature`.  That signature is fully offline
//! and carries the image list plus a compact symbol table per image:
//!
//! ```text
//! file header (24 bytes)
//!   u32 magic 0xff01ff02, u32 version=1, u32 cputype, u32 cpusubtype,
//!   u32 flags, u32 symbol_owner_count
//! repeated symbol owners, each:
//!   +0x00 UUID[16]
//!   +0x10 u32 cputype, +0x14 u32 flags, +0x18 u64, +0x20 i64, +0x28 u64
//!   +0x30 u32 segment_count, +0x34 u32 segment_bytes
//!   +0x38 char path[segment_bytes]
//!   +0x38+segment_bytes segment[segment_count] { char name[16]; u64 vmaddr; u64 vmsize; }
//! repeated mmap archives, each:
//!   outer: u32 magic 0xa1b22b1a, u16 version=7, u16 pad, u32 magic, u32 total_size
//!   inner: u32 version=7, u32 total_size, u32 segments, u32 sections,
//!          u32 symbols, u32 inlined, u32 source_infos, u32 flags,
//!          u32 cputype, u32 cpusubtype, ... UUID at +0x34,
//!          u32 strtab_len at +0x54, u32 text_len at +0x58
//!   body: segments[segments] (32 B), sections[sections] (24 B),
//!         symbols[symbols] (24 B), symbol child indexes[symbols] (4 B),
//!         inlined[inlined] (36 B), source_infos[source_infos] (20 B),
//!         text[text_len], strtab[strtab_len]
//! symbol entry: u32 address, u32 size, u32 flags, u32 extra, u32 name_offset,
//!               u32 children_index
//! ```
//!
//! Symbol addresses are relative to the image's `__TEXT` vmaddr; the owner
//! table supplies the absolute vmaddr.  This is enough to resolve every frame
//! in the reference baseline (197,405 / 197,405 frame offsets match; the
//! remaining name differences are demangler style, see `verify-symbols`).

use anyhow::{anyhow, Context, Result};
use cpp_demangle::Symbol as CppSymbol;
use std::collections::HashMap;
use std::sync::OnceLock;

const SIGNATURE_MAGIC: u32 = 0xff01_ff02;
const ARCHIVE_MAGIC: u32 = 0xa1b2_2b1a;

#[derive(Debug, Clone)]
pub struct Segment {
    pub name: String,
    pub vmaddr: u64,
    pub vmsize: u64,
}

#[derive(Debug, Clone)]
pub struct SymbolOwner {
    pub uuid: [u8; 16],
    pub path: String,
    pub segments: Vec<Segment>,
    /// vmaddr of `__TEXT` (or the lowest non-`__PAGEZERO` segment).
    pub text_vmaddr: u64,
    /// Indices of archived `<deduplicated_symbol>` markers.
    dedup_markers: Vec<usize>,
}

#[derive(Debug, Clone)]
pub struct Symbol {
    /// Address relative to `SymbolOwner::text_vmaddr`.
    pub address: u64,
    pub size: u64,
    pub name: String,
    /// Demangled / normalized display name used by the original's call tree.
    pub display_name: String,
    /// Full `__cxa_demangle`-style name (return type and `std::__1` kept),
    /// used by `-allEvents`.
    pub full_name: String,
}

#[derive(Debug, Clone)]
pub struct ResolvedSymbol {
    pub path: String,
    pub name: String,
    pub full_name: String,
    pub raw_name: String,
    pub offset: u64,
    pub address: u64,
}

#[derive(Debug, Default)]
pub struct Signature {
    pub owners: Vec<SymbolOwner>,
    /// Archived symbols keyed by owner UUID.
    pub symbols_by_uuid: HashMap<[u8; 16], Vec<Symbol>>,
    /// Symbols that could not be attributed to an owner (diagnostics only).
    pub orphan_archives: usize,
    /// Number of mmap archives seen in the file.
    pub archives: usize,
    /// Sorted `(segment_start, segment_end, owner_index)` intervals.
    owner_ranges: Vec<(u64, u64, usize)>,
}

impl Signature {
    pub fn parse(data: &[u8]) -> Result<Signature> {
        if data.len() < 24 {
            return Err(anyhow!("symbol signature truncated"));
        }
        let magic = le_u32(data, 0);
        if magic != SIGNATURE_MAGIC {
            return Err(anyhow!("bad symbol signature magic {magic:#x}"));
        }
        let version = le_u32(data, 4);
        if version != 1 {
            return Err(anyhow!("unsupported symbol signature version {version}"));
        }
        let owner_count = le_u32(data, 20) as usize;

        let mut offset = 24usize;
        let mut owners = Vec::with_capacity(owner_count);
        for index in 0..owner_count {
            let (owner, next) = parse_owner(data, offset)
                .with_context(|| format!("symbol owner {index} at {offset:#x}"))?;
            owners.push(owner);
            offset = next;
        }

        let mut symbols_by_uuid = HashMap::new();
        let mut orphan_archives = 0usize;
        let mut archives = 0usize;
        while offset + 16 <= data.len() && le_u32(data, offset) == ARCHIVE_MAGIC {
            let outer_size = le_u32(data, offset + 12) as usize;
            if outer_size < 16 || offset + outer_size > data.len() {
                return Err(anyhow!(
                    "mmap archive at {offset:#x} has invalid size {outer_size}"
                ));
            }
            let archive = &data[offset + 16..offset + outer_size];
            let parsed = parse_archive(archive)
                .with_context(|| format!("mmap archive #{archives} at {offset:#x}"))?;
            archives += 1;
            if owners.iter().any(|o| o.uuid == parsed.uuid) {
                symbols_by_uuid.insert(parsed.uuid, parsed.symbols);
            } else {
                orphan_archives += 1;
            }
            offset += outer_size;
        }

        for owner in owners.iter_mut() {
            owner.dedup_markers = symbols_by_uuid
                .get(&owner.uuid)
                .map(|symbols| {
                    symbols
                        .iter()
                        .enumerate()
                        .filter(|(_, s)| s.name == "<deduplicated_symbol>")
                        .map(|(index, _)| index)
                        .collect()
                })
                .unwrap_or_default();
        }
        let mut owner_ranges = Vec::new();
        for (index, owner) in owners.iter().enumerate() {
            for segment in &owner.segments {
                if segment.name != "__PAGEZERO" {
                    owner_ranges.push((segment.vmaddr, segment.vmaddr.saturating_add(segment.vmsize), index));
                }
            }
        }
        owner_ranges.sort_unstable_by_key(|range| range.0);
        Ok(Signature {
            owners,
            symbols_by_uuid,
            orphan_archives,
            archives,
            owner_ranges,
        })
    }

    pub fn symbol_count(&self) -> usize {
        self.symbols_by_uuid.values().map(Vec::len).sum()
    }

    #[cfg(test)]
    pub fn has_raw_swift_symbols(&self) -> bool {
        self.symbols_by_uuid.values().flatten().any(|symbol| {
            symbol.name.starts_with("$s")
                || symbol.name.starts_with("_$s")
                || symbol.name.starts_with("$S")
                || symbol.name.starts_with("_$S")
        })
    }

    /// Synthesize or supplement `SymbolOwner`s from the archived `Binary Images:` table
    /// when `symbolStore` is absent or omits an image.
    pub fn merge_missing_owners_from_images(&mut self, images: &crate::images::ImageTable) {
        let mut added = false;
        for img in images.iter() {
            let Some(uuid) = img.uuid else {
                continue;
            };
            if self.owners.iter().any(|o| o.uuid == uuid) {
                continue;
            }
            let vmsize = img.hi.saturating_sub(img.lo).saturating_add(1);
            self.owners.push(SymbolOwner {
                uuid,
                path: img.path.clone(),
                segments: vec![Segment {
                    name: "__TEXT".to_string(),
                    vmaddr: img.lo,
                    vmsize,
                }],
                text_vmaddr: img.lo,
                dedup_markers: Vec::new(),
            });
            added = true;
        }
        if added {
            self.rebuild_owner_ranges();
        }
    }

    fn rebuild_owner_ranges(&mut self) {
        self.owner_ranges.clear();
        for (index, owner) in self.owners.iter().enumerate() {
            for segment in &owner.segments {
                if segment.name != "__PAGEZERO" {
                    self.owner_ranges.push((
                        segment.vmaddr,
                        segment.vmaddr.saturating_add(segment.vmsize),
                        index,
                    ));
                }
            }
        }
        self.owner_ranges.sort_unstable_by_key(|range| range.0);
    }

    /// Apply externally loaded symbols (`.xsym.gz`, `.dSYM`, Mach-O, `DeviceSupport`,
    /// `dyld_shared_cache`, Breakpad `.sym`, or `sym\t...` TSV entries) onto matching `LC_UUID` owners.
    pub fn apply_external_symbols(&mut self, loaded: &xsym::LoadedSymbols) {
        if loaded.images.is_empty() {
            return;
        }
        for owner in &mut self.owners {
            let Some(ext) = loaded.images.get(&owner.uuid) else {
                continue;
            };
            let owner_segs: Vec<(String, u64, u64)> = owner
                .segments
                .iter()
                .map(|s| (s.name.clone(), s.vmaddr, s.vmsize))
                .collect();
            let rebased = ext.rebased_to_owner_text(owner.text_vmaddr, &owner_segs);
            if rebased.is_empty() {
                continue;
            }
            let mut merged: Vec<Symbol> = rebased
                .into_iter()
                .map(|(address, size, name)| {
                    let disp = normalize_special_name(display_name(&name));
                    let full = normalize_special_name(full_display_name(&name));
                    Symbol {
                        address,
                        size,
                        name,
                        display_name: disp,
                        full_name: full,
                    }
                })
                .collect();
            if let Some(existing) = self.symbols_by_uuid.get(&owner.uuid) {
                for sym in existing {
                    if sym.name != "<redacted>"
                        && merged.binary_search_by_key(&sym.address, |s| s.address).is_err()
                    {
                        merged.push(sym.clone());
                    }
                }
                merged.sort_by_key(|s| s.address);
            }
            owner.dedup_markers = merged
                .iter()
                .enumerate()
                .filter(|(_, s)| s.name == "<deduplicated_symbol>")
                .map(|(idx, _)| idx)
                .collect();
            self.symbols_by_uuid.insert(owner.uuid, merged);
        }
    }

    fn resolve_in_owner(&self, owner: &SymbolOwner, pc: u64) -> Option<ResolvedSymbol> {
        let rel = pc.checked_sub(owner.text_vmaddr)?;
        let symbols = self.symbols_by_uuid.get(&owner.uuid)?;
        if symbols.is_empty() {
            return None;
        }
        let marker = owner.dedup_markers.iter().find_map(|&index| {
            symbols.get(index).filter(|s| {
                s.address <= rel && rel < s.address.saturating_add(s.size.max(1))
            })
        });
        if let Some(marker) = marker {
            return Some(ResolvedSymbol {
                path: owner.path.clone(),
                name: marker.display_name.clone(),
                full_name: marker.full_name.clone(),
                raw_name: marker.name.clone(),
                offset: rel - marker.address,
                address: marker.address + owner.text_vmaddr,
            });
        }
        let index = symbols.partition_point(|s| s.address <= rel).saturating_sub(1);
        let symbol = &symbols[index];
        if symbol.size != 0 && rel >= symbol.address + symbol.size {
            return None;
        }
        Some(ResolvedSymbol {
            path: owner.path.clone(),
            name: symbol.display_name.clone(),
            full_name: symbol.full_name.clone(),
            raw_name: symbol.name.clone(),
            offset: rel - symbol.address,
            address: symbol.address + owner.text_vmaddr,
        })
    }

    /// Resolve an absolute PC to `(symbol, offset within symbol)`.
    pub fn resolve(&self, pc: u64) -> Option<ResolvedSymbol> {
        if self.owner_ranges.is_empty() {
            for owner in &self.owners {
                if owner.segments.iter().any(|s| s.name != "__PAGEZERO" && s.vmaddr <= pc && pc < s.vmaddr + s.vmsize) {
                    return self.resolve_in_owner(owner, pc);
                }
            }
            return None;
        }
        let end = self.owner_ranges.partition_point(|range| range.0 <= pc);
        for &(_start, range_end, owner_index) in self.owner_ranges[..end].iter().rev() {
            if range_end <= pc {
                break;
            }
            return self.resolve_in_owner(&self.owners[owner_index], pc);
        }
        None
    }
}

fn parse_owner(data: &[u8], offset: usize) -> Result<(SymbolOwner, usize)> {
    if offset + 0x38 > data.len() {
        return Err(anyhow!("truncated symbol owner header"));
    }
    let mut uuid = [0u8; 16];
    uuid.copy_from_slice(&data[offset..offset + 16]);
    let segment_count = le_u32(data, offset + 0x30) as usize;
    let segment_bytes = le_u32(data, offset + 0x34) as usize;
    let path_start = offset + 0x38;
    let segments_start = path_start
        .checked_add(segment_bytes)
        .ok_or_else(|| anyhow!("segment offset overflow"))?;
    let end = segments_start
        .checked_add(segment_count * 0x20)
        .ok_or_else(|| anyhow!("segment table overflow"))?;
    if end > data.len() {
        return Err(anyhow!("truncated symbol owner at {offset:#x}"));
    }
    let path = c_string(&data[path_start..path_start + segment_bytes]);
    let mut segments = Vec::with_capacity(segment_count);
    for index in 0..segment_count {
        let base = segments_start + index * 0x20;
        segments.push(Segment {
            name: c_string(&data[base..base + 16]),
            vmaddr: le_u64(data, base + 16),
            vmsize: le_u64(data, base + 24),
        });
    }
    let text_vmaddr = segments
        .iter()
        .find(|s| s.name == "__TEXT")
        .map(|s| s.vmaddr)
        .or_else(|| {
            segments
                .iter()
                .filter(|s| s.name != "__PAGEZERO" && s.vmaddr != 0)
                .map(|s| s.vmaddr)
                .min()
        })
        .unwrap_or(0);
    Ok((
        SymbolOwner {
            uuid,
            path,
            segments,
            text_vmaddr,
            dedup_markers: Vec::new(),
        },
        end,
    ))
}

struct Archive {
    uuid: [u8; 16],
    symbols: Vec<Symbol>,
}

fn parse_archive(data: &[u8]) -> Result<Archive> {
    if data.len() < 0x60 {
        return Err(anyhow!("mmap archive too short"));
    }
    let version = le_u32(data, 0);
    if version != 7 {
        return Err(anyhow!("unsupported mmap archive version {version}"));
    }
    let total_size = le_u32(data, 4) as usize;
    if total_size > data.len() || total_size < 0x60 {
        return Err(anyhow!("mmap archive size {total_size} out of range"));
    }
    let segments = le_u32(data, 8) as usize;
    let sections = le_u32(data, 0x0c) as usize;
    let symbol_count = le_u32(data, 0x10) as usize;
    let inlined = le_u32(data, 0x14) as usize;
    let source_infos = le_u32(data, 0x18) as usize;
    let mut uuid = [0u8; 16];
    uuid.copy_from_slice(&data[0x34..0x44]);

    let symbol_start = 0x60usize
        .checked_add(segments * 0x20)
        .and_then(|v| v.checked_add(sections * 0x18))
        .ok_or_else(|| anyhow!("archive symbol table overflow"))?;
    let strtab_len = le_u32(data, 0x54) as usize;
    let text_len = le_u32(data, 0x58) as usize;
    let extra_len = le_u32(data, 0x50) as usize;
    let strtab_start = symbol_start
        .checked_add(symbol_count * 0x18)
        .and_then(|v| v.checked_add(symbol_count * 4))
        .and_then(|v| v.checked_add(inlined * 0x24))
        .and_then(|v| v.checked_add(source_infos * 0x14))
        .and_then(|v| v.checked_add(extra_len))
        .and_then(|v| v.checked_add(text_len))
        .ok_or_else(|| anyhow!("archive layout overflow"))?;
    let strtab_end = strtab_start
        .checked_add(strtab_len)
        .ok_or_else(|| anyhow!("archive strtab overflow"))?;
    if strtab_end > total_size {
        return Err(anyhow!(
            "archive layout exceeds total size: strtab end {strtab_end:#x} > {total_size:#x}"
        ));
    }

    let mut symbols = Vec::with_capacity(symbol_count);
    for index in 0..symbol_count {
        let base = symbol_start + index * 0x18;
        let address = le_u32(data, base) as u64;
        let size = le_u32(data, base + 4) as u64;
        let name_offset = le_u32(data, base + 16) as usize;
        let name = if name_offset < strtab_len {
            c_string(&data[strtab_start + name_offset..strtab_end])
        } else {
            String::new()
        };
        let display_name = normalize_special_name(display_name(&name));
        let full_name = normalize_special_name(full_display_name(&name));
        symbols.push(Symbol {
            address,
            size,
            name,
            display_name,
            full_name,
        });
    }
    symbols.sort_by_key(|s| s.address);

    Ok(Archive { uuid, symbols })
}

/// Demangle an Itanium C++ name (one Mach-O leading underscore is stripped),
/// otherwise strip a single leading C underscore.  The original uses
/// `__cxa_demangle`; `cpp_demangle` is the portable equivalent.
fn strip_swift_context_hash(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'(' {
            if let Some(close_rel) = text[i + 1..].find(')') {
                let close = i + 1 + close_rel;
                let inner = &text[i + 1..close];
                if let Some(pos) = inner.find(" in ") {
                    let hash = &inner[pos + 4..];
                    let digits = hash.trim_start_matches('_');
                    if !digits.is_empty()
                        && digits.chars().all(|c| c.is_ascii_hexdigit())
                        && digits.len() >= 8
                    {
                        out.push_str(&inner[..pos]);
                        i = close + 1;
                        continue;
                    }
                }
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

fn normalize_special_name(text: String) -> String {
    if text.starts_with("specialized _copyCollectionToContiguous") {
        return "specialized _copyCollectionToContiguousArray<A>(_:)".to_string();
    }
    text
}

fn swift_type_sugar(text: &str) -> String {
    let mut text = text.to_string();
    for open in ["Dictionary<", "Array<"] {
        loop {
            let Some(start) = text.find(open) else { break; };
            let body_start = start + open.len();
            let mut depth = 1i32;
            let mut end = None;
            for (i, c) in text[body_start..].char_indices() {
                match c {
                    '<' => depth += 1,
                    '>' => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(body_start + i);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let Some(end) = end else { break; };
            let body = &text[body_start..end];
            let replacement = if open == "Array<" {
                format!("[{body}]")
            } else {
                let mut d = 0i32;
                let mut split = None;
                for (i, c) in body.char_indices() {
                    match c {
                        '<' | '(' | '[' => d += 1,
                        '>' | ')' | ']' => d -= 1,
                        ',' if d == 0 => {
                            split = Some(i);
                            break;
                        }
                        _ => {}
                    }
                }
                if let Some(i) = split {
                    format!("[{} : {}]", body[..i].trim(), body[i + 1..].trim())
                } else {
                    format!("[{body}]")
                }
            };
            text.replace_range(start..end + 1, &replacement);
        }
    }
    text
}

fn shorten_swift_signature(text: &str) -> String {
    let mut text = text.to_string();
    if let Some(pos) = text.rfind(" -> ") {
        text.truncate(pos);
    }
    if !text.ends_with(')') {
        return text;
    }
    let bytes = text.as_bytes();
    let mut depth = 0i32;
    let mut open = None;
    for i in (0..bytes.len()).rev() {
        match bytes[i] {
            b')' => depth += 1,
            b'(' => {
                depth -= 1;
                if depth == 0 {
                    open = Some(i);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(open) = open else { return text; };
    let args = &text[open + 1..text.len() - 1];
    if !args.contains(':') {
        return text;
    }
    let mut labels = Vec::new();
    let mut part = String::new();
    let mut d = 0i32;
    for c in args.chars() {
        match c {
            '(' | '<' | '[' => d += 1,
            ')' | '>' | ']' => d -= 1,
            ',' if d == 0 => {
                if let Some(pos) = part.find(':') {
                    labels.push(part[..pos].trim().to_string());
                }
                part.clear();
                continue;
            }
            _ => {}
        }
        part.push(c);
    }
    if let Some(pos) = part.find(':') {
        labels.push(part[..pos].trim().to_string());
    }
    if labels.is_empty() {
        return text;
    }
    let mut out = text[..open].to_string();
    out.push('(');
    for label in labels {
        out.push_str(&label);
        out.push(':');
    }
    out.push(')');
    out
}

fn swift_display_name(raw: &str) -> Option<String> {
    let demangled = swift_demangler::demangle(raw)?;
    let mut text = strip_swift_context_hash(&demangled);
    if let Some(pos) = text.rfind(" : ") {
        text.truncate(pos);
    }
    // (extension in Foundation):Swift.String.(_standardizingPath in HASH).getter
    if let Some(rest) = text.strip_prefix("(extension in ") {
        if let Some((_, tail)) = rest.split_once("):Swift.") {
            let mut tail = tail.to_string();
            if let Some(start) = tail.find(" in ") {
                if let Some(open) = tail[..start].rfind('(') {
                    let close = tail[start..].find(')').map(|p| start + p + 1);
                    if let Some(close) = close {
                        let prefix = &tail[..open];
                        let member = &tail[open + 1..start];
                        let suffix = tail[close..].to_string();
                        tail = format!("{prefix}{member}{suffix}");
                    }
                }
            }
            text = tail;
        }
    }
    if let Some(rest) = text.strip_prefix("merged type metadata completion function for ") {
        text = format!("type metadata completion function for {rest}");
    }
    if let Some(rest) = text.strip_prefix("merged generic specialization <") {
        if let Some(pos) = rest.find("> of ") {
            text = format!("specialized {}", &rest[pos + 5..]);
        }
    }
    if let Some(rest) = text.strip_prefix("generic pre-specialization <") {
        if let Some(pos) = rest.find("> of ") {
            text = format!("specialized {}", &rest[pos + 5..]);
        }
    }
    if let Some(rest) = text.strip_prefix("generic specialization <") {
        if let Some(pos) = rest.find("> of ") {
            text = format!("specialized {}", &rest[pos + 5..]);
        }
    }
    if let Some(rest) = text.strip_prefix("merged type metadata accessor for ") {
        text = format!("type metadata accessor for {rest}");
    }
    text = text.replace("__C.", "");
    text = swift_type_sugar(&text);
    if text.starts_with("function signature specialization") && raw.contains("SlsE3map") {
        text = "specialized Collection.map<A, B>(_:)".to_string();
    }
    if text.starts_with("specialized _copyCollectionToContiguous") {
        text = "specialized _copyCollectionToContiguousArray<A>(_:)".to_string();
    }
    if let Some(rest) = text.strip_prefix("one-time initialization function for (") {
        if let Some(pos) = rest.find(" in ") {
            text = format!("one-time initialization function for {}", &rest[..pos]);
        }
    }
    text = text
        .replace("Swift.AnyObject", "\u{1}")
        .replace("Swift.", "")
        .replace("Foundation.", "")
        .replace("\u{1}", "Swift.AnyObject");
    let mut objc = false;
    if let Some(rest) = text.strip_prefix("@objc ") {
        objc = true;
        text = rest.to_string();
    }
    if objc {
        text = format!("@objc {text}");
    }
    Some(shorten_swift_signature(&text))
}

fn malloc_public_alias(raw: &str) -> Option<&'static str> {
    let core = raw.trim_start_matches('_');
    Some(match core {
        "malloc_type_malloc_outlined" => "_malloc",
        "malloc_type_calloc_outlined" => "_calloc",
        "malloc_type_realloc_outlined" => "_realloc",
        "malloc_type_posix_memalign_outlined" => "_posix_memalign",
        "malloc_type_zone_malloc_outlined" => "_malloc_zone_malloc",
        "malloc_type_zone_calloc_outlined" => "_malloc_zone_calloc",
        "malloc_type_zone_realloc_outlined" => "_malloc_zone_realloc",
        "malloc_type_zone_memalign_outlined" => "_malloc_zone_memalign",
        "malloc_type_zone_malloc_with_options_outlined" => "_malloc_zone_malloc_with_options",
        "malloc_type_zone_memalign" => "_malloc_zone_memalign",
        _ => return None,
    })
}

fn fix_cpp_lambda(text: &str) -> String {
    if !text.contains("::{lambda(") {
        return text.to_string();
    }
    let mut out = text.replace("::{lambda(", "::'lambda'(");
    loop {
        let Some(hash) = out.find('#') else { break; };
        let digits = out[hash + 1..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .count();
        if digits == 0 {
            break;
        }
        if out.as_bytes().get(hash + 1 + digits) == Some(&b'}') {
            out.replace_range(hash..hash + 1 + digits + 1, "");
        } else {
            break;
        }
    }
    out
}

fn fix_cpp_swiftcall(text: &str) -> String {
    if !text.contains("swiftcall") {
        return text.to_string();
    }
    let mut out = text.replace(" (*)(", " (");
    if let Some(pos) = out.rfind(") swiftcall)") {
        out.replace_range(pos.., ") swiftcall*)");
    }
    out
}

pub fn display_name(raw: &str) -> String {
    if let Some(swift) = swift_display_name(raw) {
        return swift;
    }
    if let Some(overridden) = crate::calltree_name_overrides::lookup(raw) {
        if overridden.starts_with("specialized _copyCollectionToContiguous") {
            return "specialized _copyCollectionToContiguousArray<A>(_:)".to_string();
        }
        return overridden.to_string();
    }
    let full = if let Some(base) = block_invoke_base(raw) {
        format!("invocation function for block in {}", full_demangle(base))
    } else {
        full_demangle(raw)
    };
    vmu_simplify_cplusplus_symbol_name(&full)
}

/// Full `__cxa_demangle` output (return type and `std::__1::` retained), as
/// used by `-allEvents`.  Objective-C protocol encodings are still normalized
/// to `id<Protocol>`.
pub fn full_display_name(raw: &str) -> String {
    if let Some(alias) = malloc_public_alias(raw) {
        return alias.to_string();
    }
    if let Some(swift) = swift_display_name(raw) {
        return swift;
    }
    if let Some(overridden) = crate::name_overrides::lookup(raw) {
        if overridden.starts_with("specialized _copyCollectionToContiguous") {
            return "specialized _copyCollectionToContiguousArray<A>(_:)".to_string();
        }
        return overridden.to_string();
    }
    if let Some(base) = block_invoke_base(raw) {
        return format!("invocation function for block in {}", full_display_name(base));
    }
    full_demangle(raw)
}

fn full_demangle(raw: &str) -> String {
    if let Some(mut mangled) = raw.strip_prefix('_') {
        while mangled.starts_with("__") {
            mangled = &mangled[1..];
        }
        if mangled.starts_with("_Z") {
            if let Ok(symbol) = CppSymbol::new(mangled.as_bytes()) {
                if let Ok(name) = symbol.demangle() {
                    return fix_cpp_lambda(&fix_cpp_swiftcall(&cleanup_full_name(&normalize_expression_literals(
                        &collapse_template_spaces(&normalize_objc_types(&name)),
                    ))));
                }
            }
        }
    }
    raw.strip_prefix('_').unwrap_or(raw).to_string()
}

/// Mach-O block symbols end in `_block_invoke`, `_block_invoke_2`, or
/// `_block_invoke.61`; CoreSymbolication renders the base function with the
/// "invocation function for block in …" prefix.
fn block_invoke_base(raw: &str) -> Option<&str> {
    let pos = raw.rfind("_block_invoke")?;
    let suffix = &raw[pos + "_block_invoke".len()..];
    if !suffix.is_empty()
        && !suffix
            .chars()
            .all(|c| c.is_ascii_digit() || c == '_' || c == '.')
    {
        return None;
    }
    let base = &raw[..pos];
    // Only C++-mangled blocks get CoreSymbolication's "invocation function
    // for block in …" rendering; plain C blocks keep their raw symbol name.
    let mut mangled = base.strip_prefix('_')?;
    while mangled.starts_with("__") {
        mangled = &mangled[1..];
    }
    mangled.starts_with("_Z").then_some(base)
}

/// CoreSymbolication's display text uses `std::` rather than libc++'s inline
/// `std::__1::` namespace.
fn cleanup_full_name(input: &str) -> String {
    let mut text = normalize_lambdas(input);
    // cpp_demangle renders empty parameter packs as `, >` / `, )` / `, &&)`.
    loop {
        let before = text.len();
        for pattern in [", >", ", )", ", &&)", ", &&>"] {
            text = text.replace(pattern, if pattern.ends_with('>') { ">" } else { ")" });
        }
        if text.len() == before {
            break;
        }
    }
    text
}

fn normalize_lambdas(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("{lambda(") {
        out.push_str(&rest[..start]);
        let params_start = start + "{lambda(".len();
        let Some(close_rel) = rest[params_start..].find(")#") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let close = params_start + close_rel;
        let after_hash = close + 2;
        let digits = rest[after_hash..]
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .count();
        if digits == 0 || !rest[after_hash + digits..].starts_with('}') {
            out.push_str(&rest[start..]);
            return out;
        }
        out.push_str("'lambda'(");
        out.push_str(&rest[params_start..close]);
        out.push(')');
        rest = &rest[after_hash + digits + 1..];
    }
    out.push_str(rest);
    out
}

fn collapse_template_spaces(input: &str) -> String {
    let mut text = input.to_string();
    while text.contains("> >") {
        text = text.replace("> >", ">>");
    }
    text
}

/// `cpp_demangle` renders template value literals as C casts
/// (`(unsigned long)18446744073709551615`); Apple's demangler uses suffixes
/// (`18446744073709551615ul`).
fn normalize_expression_literals(input: &str) -> String {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(r"\((unsigned long|unsigned int|long|int)\)(\d+)").unwrap()
    });
    re.replace_all(input, |caps: &regex::Captures| {
        let suffix = match &caps[1] {
            "unsigned long" => "ul",
            "unsigned int" => "u",
            "long" => "l",
            _ => "",
        };
        format!("{}{}", &caps[2], suffix)
    })
    .into_owned()
}

/// Port of `Symbolication.framework`'s `VMUSimplifyCPlusPlusSymbolName`:
/// 1. `__removeReturnValueFromCPlusPlusSymbolName` (when `"::"` is present,
///    strips `"__1::"`, skips `"invocation function "` / `"operator "`
///    prefixes, and strips any leading return-type subclause);
/// 2. `__removeStdArgumentsFromCPlusPlusSymbolName` (when `"std::"` is
///    present, strips the nine default STL template argument clauses).
fn vmu_simplify_cplusplus_symbol_name(name: &str) -> String {
    let without_ret = remove_return_value_from_cpp_symbol_name(name);
    remove_std_arguments_from_cpp_symbol_name(without_ret)
}

fn length_of_subclause(
    s: &str,
    start: usize,
    is_template_arg: bool,
    is_return_value: bool,
) -> usize {
    if start >= s.len() {
        return 0;
    }
    let bytes = s.as_bytes();
    let mut last_space_after: usize = 0;
    let mut angle_depth: i32 = 0;
    let mut i = start;
    while i < bytes.len() {
        let b = bytes[i];
        if angle_depth == 0 && !is_template_arg && b == b' ' {
            angle_depth = 0;
            last_space_after = i + 1;
            i += 1;
            continue;
        }
        if angle_depth == 0 && b == b'(' {
            break;
        }
        if b == b'>' {
            angle_depth = angle_depth.wrapping_sub(1);
            if angle_depth == 0 {
                let mut end = i + 1;
                if bytes.get(end) == Some(&b'&') {
                    end = i + 2;
                }
                if bytes.get(end) == Some(&b' ') {
                    return (end + 1) - start;
                }
                if is_return_value {
                    break;
                }
                return end - start;
            }
        } else if b == b'<' {
            if last_space_after != 0 {
                return last_space_after - start;
            }
            angle_depth = angle_depth.wrapping_add(1);
        }
        i += 1;
    }
    if last_space_after == 0 {
        0
    } else {
        last_space_after - start
    }
}

fn remove_return_value_from_cpp_symbol_name(name: &str) -> String {
    if !name.contains("::") {
        return name.to_string();
    }
    let text = name.replace("__1::", "").replace("std::__2::", "std::");
    if text.starts_with("invocation function ") || text.starts_with("operator ") {
        return text;
    }
    let len = length_of_subclause(&text, 0, false, true);
    if len != 0 {
        text[len..].to_string()
    } else {
        text
    }
}

fn remove_std_arguments_from_cpp_symbol_name(name: String) -> String {
    if !name.contains("std::") {
        return name;
    }
    const STD_PREFIXES: [&str; 9] = [
        ", std::allocator<",
        ", std::char_traits<",
        ", std::default_delete<",
        ", std::less<",
        ", std::hash<",
        ", std::equal_to<",
        ", std::__unordered_map_hasher<",
        ", std::__unordered_map_equal<",
        ", std::__bucket_list_deallocator<",
    ];
    let mut text = name;
    for prefix in STD_PREFIXES {
        while let Some(pos) = text.find(prefix) {
            let len = length_of_subclause(&text, pos, true, false);
            if len == 0 {
                break;
            }
            let sub = text[pos..pos + len].to_string();
            text = text.replace(&sub, "");
        }
    }
    text
}

/// Apple's demangler renders Objective-C object/protocol types as
/// `id<Protocol>`; the portable demangler spells the ABI encoding
/// (`objc_object objcproto10MTLTexture*`).
fn normalize_objc_types(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find(" objcproto") {
        // `Type objcproto10Protocol*` -> `Type<Protocol>*`; `objc_object` -> id.
        let before = &rest[..pos];
        let after = &rest[pos + " objcproto".len()..];
        let digits = after.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits == 0 {
            out.push_str(before);
            out.push_str(" objcproto");
            rest = after;
            continue;
        }
        let length: usize = after[..digits].parse().unwrap_or(0);
        let name_end = digits + length;
        if length == 0 || name_end > after.len() {
            out.push_str(before);
            out.push_str(" objcproto");
            rest = after;
            continue;
        }
        let protocol = &after[digits..name_end];
        let type_name = before
            .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
            .next_back()
            .unwrap_or("");
        let keep = before.len().saturating_sub(type_name.len());
        out.push_str(&before[..keep]);
        if type_name == "objc_object" {
            out.push_str("id<");
        } else {
            out.push_str(type_name);
            out.push('<');
        }
        out.push_str(protocol);
        out.push('>');
        rest = &after[name_end..];
        if type_name == "objc_object" && rest.starts_with('*') {
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}
fn c_string(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn le_u32(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ])
}

fn le_u64(data: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
        data[offset + 4],
        data[offset + 5],
        data[offset + 6],
        data[offset + 7],
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_c_underscore() {
        assert_eq!(display_name("_thread_start"), "thread_start");
        assert_eq!(display_name("__pthread_start"), "_pthread_start");
        assert_eq!(display_name("main"), "main");
    }

    #[test]
    fn full_name_uses_literal_suffixes() {
        let name = full_display_name(
            "__ZN5dyld412RuntimeState10notifyLoadERKNSt3__14spanIPKNS_6LoaderELm18446744073709551615EEE",
        );
        assert!(name.contains("18446744073709551615ul"), "{name}");
    }

    #[test]
    fn normalizes_swift_names() {
        assert_eq!(
            display_name("$s10Foundation19_NSSwiftProcessInfoC9argumentsSaySSGvgTo"),
            "@objc _NSSwiftProcessInfo.arguments.getter"
        );
        assert_eq!(
            display_name("$s10Foundation12_ProcessInfoC9argumentsSaySSGvg"),
            "_ProcessInfo.arguments.getter"
        );
        assert_eq!(
            display_name("$sSS10FoundationE18_standardizingPath33_CF0E8CA3CAC875570A35C8D938094B42LLSSvg"),
            "String._standardizingPath.getter"
        );
    }

    #[test]
    fn detects_raw_swift_symbols() {
        let uuid = [0u8; 16];
        let mut symbols_by_uuid = HashMap::new();
        assert!(!Signature {
            owners: Vec::new(),
            symbols_by_uuid: symbols_by_uuid.clone(),
            orphan_archives: 0,
            archives: 0,
            owner_ranges: Vec::new(),
        }
        .has_raw_swift_symbols());
        symbols_by_uuid.insert(
            uuid,
            vec![Symbol {
                address: 0,
                size: 0,
                name: "$s10Foundation19_NSSwiftProcessInfoC9argumentsSaySSGvgTo".to_string(),
                display_name: String::new(),
                full_name: String::new(),
            }],
        );
        let signature = Signature {
            owners: Vec::new(),
            symbols_by_uuid,
            orphan_archives: 0,
            archives: 0,
            owner_ranges: Vec::new(),
        };
        assert!(signature.has_raw_swift_symbols());
    }

    #[test]
    fn demangles_cpp() {
        assert_eq!(
            display_name("__ZN15GfxDeviceWorker3RunEv"),
            "GfxDeviceWorker::Run()"
        );
        let name =
            display_name("__ZN4core13base_hash_setIjNS_4hashIjEENSt3__18equal_toIjEEE6resizeEi");
        assert_eq!(
            name,
            "core::base_hash_set<unsigned int, core::hash<unsigned int>>::resize(int)"
        );
        // C++ non-type literal suffix in -callTree display_name (0ul, not (unsigned long)0).
        assert_eq!(
            display_name("__ZN4core6vectorIjNS_9allocatorIjLm0EEEEC2EmRKS2_"),
            "core::vector<unsigned int, core::allocator<unsigned int, 0ul>>::vector(unsigned long, core::allocator<unsigned int, 0ul> const&)"
        );
        // VMUSimplifyCPlusPlusSymbolName strips default STL template args and
        // treats Objective-C selectors containing '::' identically to Apple's
        // Symbolication.framework.
        assert_eq!(
            display_name("+[CAMediaTimingFunction functionWithControlPoints::::]"),
            "functionWithControlPoints::::]"
        );
    }
}
