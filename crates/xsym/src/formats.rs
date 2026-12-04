//! Portable text & archive symbol formats:
//! - `XSYM 1` (`.xsym` / `.xsym.gz`) standardized segment-aware symbol store format
//! - Breakpad `.sym` (`MODULE` / `FUNC` / `PUBLIC`)
//! - TSV Sidecar (`name` by PC, `sym` by UUID+offset, `owner`, `content`)
//! - CoreSymbolication `0xff01ff02` signature & `.memgraph` extraction

use crate::{
    breakpad_id_matches_uuid, format_uuid_hex, maybe_gunzip, parse_uuid_flexible, ImageSymbols,
    SymRecord, SymSegment, TsvOverrides,
};
use anyhow::{anyhow, Context, Result};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use plist::Value;
use std::io::{BufRead, BufReader, Cursor, Read, Write};
use std::path::Path;

/// Serialize an `ImageSymbols` record into gzip-compressed `XSYM 1` bytes.
pub fn encode_xsym_gz(img: &ImageSymbols) -> Result<Vec<u8>> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
    write_xsym(&mut enc, img)?;
    Ok(enc.finish()?)
}

/// Serialize an `ImageSymbols` record into plain `XSYM 1` UTF-8 text.
pub fn write_xsym<W: Write>(out: &mut W, img: &ImageSymbols) -> Result<()> {
    writeln!(out, "XSYM 1")?;
    writeln!(out, "UUID {}", format_uuid_hex(&img.uuid))?;
    writeln!(out, "NAME {}", sanitize_line(&img.name))?;
    if let Some(bundle) = &img.bundle_id {
        if !bundle.is_empty() {
            writeln!(out, "BUNDLE {}", sanitize_line(bundle))?;
        }
    }
    for seg in &img.segments {
        writeln!(
            out,
            "SEG {}\t{:x}\t{:x}",
            sanitize_tab(&seg.name),
            seg.vmaddr,
            seg.vmsize
        )?;
    }
    for sym in &img.symbols {
        writeln!(
            out,
            "SYM {}\t{:x}\t{:x}\t{}",
            sym.seg_index,
            sym.seg_offset,
            sym.size,
            sanitize_line(&sym.name)
        )?;
    }
    Ok(())
}

fn sanitize_line(s: &str) -> &str {
    s.split(['\r', '\n']).next().unwrap_or("")
}

fn sanitize_tab(s: &str) -> String {
    sanitize_line(s).replace('\t', " ")
}

/// Parse plain or gzip-compressed `XSYM 1` bytes.
pub fn parse_xsym(raw: &[u8]) -> Result<ImageSymbols> {
    let cow = maybe_gunzip(raw)?;
    let text = std::str::from_utf8(&cow).context("XSYM file is not valid UTF-8")?;
    let mut lines = text.lines();
    let first = lines
        .next()
        .map(|l| l.trim_end_matches('\r'))
        .unwrap_or_default();
    if first != "XSYM 1" {
        return Err(anyhow!("invalid XSYM header '{first}'"));
    }

    let mut uuid: Option<[u8; 16]> = None;
    let mut name = String::new();
    let mut bundle_id: Option<String> = None;
    let mut segments = Vec::new();
    let mut symbols = Vec::new();

    for (idx, raw_line) in lines.enumerate() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("UUID ") {
            uuid = Some(
                parse_uuid_flexible(rest.trim())
                    .ok_or_else(|| anyhow!("XSYM line {}: invalid UUID '{rest}'", idx + 2))?,
            );
        } else if let Some(rest) = line.strip_prefix("NAME ") {
            name = rest.trim().to_string();
        } else if let Some(rest) = line.strip_prefix("BUNDLE ") {
            let b = rest.trim();
            if !b.is_empty() {
                bundle_id = Some(b.to_string());
            }
        } else if let Some(rest) = line.strip_prefix("SEG ") {
            let mut parts = rest.splitn(3, '\t');
            let sname = parts.next().unwrap_or_default().to_string();
            let vmaddr = u64::from_str_radix(parts.next().unwrap_or("0").trim(), 16)
                .with_context(|| format!("XSYM line {}: bad SEG vmaddr", idx + 2))?;
            let vmsize = u64::from_str_radix(parts.next().unwrap_or("0").trim(), 16)
                .with_context(|| format!("XSYM line {}: bad SEG vmsize", idx + 2))?;
            segments.push(SymSegment {
                name: sname,
                vmaddr,
                vmsize,
            });
        } else if let Some(rest) = line.strip_prefix("SYM ") {
            let mut parts = rest.splitn(4, '\t');
            let seg_index: usize = parts
                .next()
                .unwrap_or("0")
                .trim()
                .parse()
                .with_context(|| format!("XSYM line {}: bad SYM seg_index", idx + 2))?;
            let seg_offset = u64::from_str_radix(parts.next().unwrap_or("0").trim(), 16)
                .with_context(|| format!("XSYM line {}: bad SYM seg_offset", idx + 2))?;
            let size = u64::from_str_radix(parts.next().unwrap_or("0").trim(), 16)
                .with_context(|| format!("XSYM line {}: bad SYM size", idx + 2))?;
            let sym_name = parts.next().unwrap_or_default().to_string();
            if !sym_name.is_empty() {
                symbols.push(SymRecord {
                    seg_index,
                    seg_offset,
                    size,
                    name: sym_name,
                });
            }
        }
    }

    let uuid = uuid.ok_or_else(|| anyhow!("XSYM missing UUID header"))?;
    if segments.is_empty() {
        let max_end = symbols
            .iter()
            .map(|s| s.seg_offset.saturating_add(s.size.max(4)))
            .max()
            .unwrap_or(0x1000);
        segments.push(SymSegment {
            name: "__TEXT".to_string(),
            vmaddr: 0,
            vmsize: max_end,
        });
    }
    let mut img = ImageSymbols {
        uuid,
        name,
        bundle_id,
        segments,
        symbols,
    };
    img.finalize_symbols();
    Ok(img)
}

/// Peek the header of an `XSYM 1` or Breakpad `.sym` file (plain or `.gz`) to extract its UUID/ID.
pub fn peek_text_sym_header(path: &Path) -> Option<TextSymHeader> {
    let f = std::fs::File::open(path).ok()?;
    let mut head_buf = [0u8; 512];
    let mut rdr: Box<dyn Read> = if path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.eq_ignore_ascii_case("gz"))
        .unwrap_or(false)
    {
        Box::new(GzDecoder::new(f))
    } else {
        Box::new(f)
    };
    let n = rdr.read(&mut head_buf).ok()?;
    if n == 0 {
        return None;
    }
    let s = std::str::from_utf8(&head_buf[..n]).ok().or_else(|| {
        // UTF-8 boundary might be split at byte 512; trim up to 3 trailing bytes
        for trim in 1..=3 {
            if n > trim {
                if let Ok(valid) = std::str::from_utf8(&head_buf[..n - trim]) {
                    return Some(valid);
                }
            }
        }
        None
    })?;
    let mut lines = s.lines();
    let first = lines.next()?.trim_end_matches('\r');
    if first == "XSYM 1" {
        for l in lines.take(4) {
            let l = l.trim_end_matches('\r');
            if let Some(u) = l.strip_prefix("UUID ") {
                if let Some(uuid) = parse_uuid_flexible(u.trim()) {
                    return Some(TextSymHeader::Xsym(uuid));
                }
            }
        }
        return None;
    }
    if let Some(rest) = first.strip_prefix("MODULE ") {
        let parts: Vec<&str> = rest.split_whitespace().collect();
        if parts.len() >= 4 {
            return Some(TextSymHeader::Breakpad {
                id: parts[2].to_string(),
                name: parts[3..].join(" "),
            });
        }
    }
    None
}

pub enum TextSymHeader {
    Xsym([u8; 16]),
    Breakpad { id: String, name: String },
}

/// Parse a Breakpad `.sym` file (plain or `.gz`), optionally overriding `uuid` when matched against a Breakpad ID.
pub fn parse_breakpad_sym(raw: &[u8], matched_uuid: Option<[u8; 16]>) -> Result<ImageSymbols> {
    let cow = maybe_gunzip(raw)?;
    let reader = BufReader::new(Cursor::new(cow.as_ref()));
    let mut lines = reader.lines();
    let first = lines
        .next()
        .transpose()?
        .ok_or_else(|| anyhow!("empty Breakpad .sym file"))?;
    let first = first.trim_end_matches('\r');
    let rest = first
        .strip_prefix("MODULE ")
        .ok_or_else(|| anyhow!("invalid Breakpad MODULE header"))?;
    let parts: Vec<&str> = rest.split_whitespace().collect();
    if parts.len() < 4 {
        return Err(anyhow!("malformed Breakpad MODULE header '{first}'"));
    }
    let bp_id = parts[2];
    let mod_name = parts[3..].join(" ");
    let uuid = if let Some(u) = matched_uuid {
        if !breakpad_id_matches_uuid(bp_id, &u) {
            return Err(anyhow!("Breakpad MODULE id {bp_id} does not match target UUID"));
        }
        u
    } else {
        let hex_part = bp_id.get(..32).unwrap_or(bp_id);
        parse_uuid_flexible(hex_part)
            .ok_or_else(|| anyhow!("cannot derive 16-byte UUID from Breakpad id '{bp_id}'"))?
    };

    let mut symbols: Vec<SymRecord> = Vec::new();
    let mut public_syms: Vec<(u64, String)> = Vec::new();
    for line_res in lines {
        let line = line_res?;
        let line = line.trim_end_matches('\r');
        if let Some(mut body) = line.strip_prefix("FUNC ") {
            if let Some(stripped) = body.strip_prefix("m ") {
                body = stripped;
            }
            let mut it = body.splitn(4, ' ');
            let (Some(addr_s), Some(size_s), Some(_param_s), Some(sym_name)) =
                (it.next(), it.next(), it.next(), it.next())
            else {
                continue;
            };
            if let (Ok(rva), Ok(sz)) = (
                u64::from_str_radix(addr_s, 16),
                u64::from_str_radix(size_s, 16),
            ) {
                let name = sym_name.trim();
                if !name.is_empty() {
                    symbols.push(SymRecord {
                        seg_index: 0,
                        seg_offset: rva,
                        size: sz,
                        name: name.to_string(),
                    });
                }
            }
        } else if let Some(mut body) = line.strip_prefix("PUBLIC ") {
            if let Some(stripped) = body.strip_prefix("m ") {
                body = stripped;
            }
            let mut it = body.splitn(3, ' ');
            let (Some(addr_s), Some(_param_s), Some(sym_name)) = (it.next(), it.next(), it.next())
            else {
                continue;
            };
            if let Ok(rva) = u64::from_str_radix(addr_s, 16) {
                let name = sym_name.trim();
                if !name.is_empty() {
                    public_syms.push((rva, name.to_string()));
                }
            }
        }
    }

    // Add PUBLIC symbols that aren't already covered by FUNC records at the same RVA
    if !public_syms.is_empty() {
        let mut func_rvas: std::collections::HashSet<u64> =
            symbols.iter().map(|s| s.seg_offset).collect();
        public_syms.sort_by_key(|(rva, _)| *rva);
        for i in 0..public_syms.len() {
            let (rva, ref name) = public_syms[i];
            if func_rvas.insert(rva) {
                let next_rva = public_syms.get(i + 1).map(|(n, _)| *n).unwrap_or(rva);
                let sz = next_rva.saturating_sub(rva);
                symbols.push(SymRecord {
                    seg_index: 0,
                    seg_offset: rva,
                    size: sz,
                    name: name.clone(),
                });
            }
        }
    }

    let max_end = symbols
        .iter()
        .map(|s| s.seg_offset.saturating_add(s.size.max(4)))
        .max()
        .unwrap_or(0x1000);
    let mut img = ImageSymbols {
        uuid,
        name: mod_name,
        bundle_id: None,
        segments: vec![SymSegment {
            name: "__TEXT".to_string(),
            vmaddr: 0,
            vmsize: max_end,
        }],
        symbols,
    };
    img.finalize_symbols();
    Ok(img)
}

/// Parse a TSV sidecar file containing either legacy PC-based overrides (`name`, `owner`, `content`)
/// or ASLR-independent UUID+offset entries (`sym\t<uuid>\t<offset>\t<size>\t<raw_or_full>\t<display>`).
pub fn parse_tsv_sidecar(
    text: &str,
    out_overrides: &mut TsvOverrides,
    out_images: &mut Vec<ImageSymbols>,
) -> Result<()> {
    let mut by_uuid: std::collections::HashMap<[u8; 16], Vec<SymRecord>> =
        std::collections::HashMap::new();
    for (lineno, raw_line) in text.lines().enumerate() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = line.split('\t').collect();
        match fields.as_slice() {
            ["name", pc, full, display] => {
                let pc = parse_num(pc)
                    .ok_or_else(|| anyhow!("line {}: bad PC '{}'", lineno + 1, pc))?;
                let display = if display.is_empty() { *full } else { *display };
                out_overrides
                    .pc_names
                    .insert(pc, ((*full).to_string(), display.to_string()));
            }
            ["owner", image, owner] => {
                out_overrides
                    .owners
                    .insert((*image).to_string(), (*owner).to_string());
            }
            ["content", pc, content] => {
                let pc = parse_num(pc)
                    .ok_or_else(|| anyhow!("line {}: bad PC '{}'", lineno + 1, pc))?;
                out_overrides
                    .contents
                    .insert((pc, 0), (*content).to_string());
            }
            ["content", pc, size, content] => {
                let pc = parse_num(pc)
                    .ok_or_else(|| anyhow!("line {}: bad PC '{}'", lineno + 1, pc))?;
                let size = parse_num(size)
                    .ok_or_else(|| anyhow!("line {}: bad size '{}'", lineno + 1, size))?;
                out_overrides
                    .contents
                    .insert((pc, size), (*content).to_string());
            }
            ["sym", uuid_s, off_s, size_s, name_s]
            | ["sym", uuid_s, off_s, size_s, name_s, _] => {
                let uuid = parse_uuid_flexible(uuid_s)
                    .ok_or_else(|| anyhow!("line {}: bad UUID '{}'", lineno + 1, uuid_s))?;
                let seg_offset = parse_num(off_s)
                    .ok_or_else(|| anyhow!("line {}: bad offset '{}'", lineno + 1, off_s))?;
                let size = parse_num(size_s)
                    .ok_or_else(|| anyhow!("line {}: bad size '{}'", lineno + 1, size_s))?;
                by_uuid.entry(uuid).or_default().push(SymRecord {
                    seg_index: 0,
                    seg_offset,
                    size,
                    name: (*name_s).to_string(),
                });
            }
            _ => {
                return Err(anyhow!(
                    "line {}: expected name/sym/owner/content TSV record",
                    lineno + 1
                ));
            }
        }
    }

    for (uuid, symbols) in by_uuid {
        let max_end = symbols
            .iter()
            .map(|s| s.seg_offset.saturating_add(s.size.max(4)))
            .max()
            .unwrap_or(0x1000);
        let mut img = ImageSymbols {
            uuid,
            name: format_uuid_hex(&uuid),
            bundle_id: None,
            segments: vec![SymSegment {
                name: "__TEXT".to_string(),
                vmaddr: 0,
                vmsize: max_end,
            }],
            symbols,
        };
        img.finalize_symbols();
        out_images.push(img);
    }
    Ok(())
}

fn parse_num(text: &str) -> Option<u64> {
    let t = text.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        t.parse::<u64>().ok()
    }
}

/// Extract `ImageSymbols` for every non-empty owner in a `.memgraph` or raw `0xff01ff02` CoreSymbolication signature.
pub fn extract_from_memgraph_or_signature(data: &[u8]) -> Result<Vec<ImageSymbols>> {
    if data.len() >= 24 && le_u32(data, 0) == 0xff01_ff02 {
        return parse_cs_signature(data);
    }
    let plist_bytes: &[u8] = if data.len() >= 0x30 && &data[..8] == b"MEMGRAPH" {
        let off = u64::from_le_bytes(data[0x10..0x18].try_into().unwrap()) as usize;
        let len = u64::from_le_bytes(data[0x18..0x20].try_into().unwrap()) as usize;
        data.get(off..off.saturating_add(len))
            .ok_or_else(|| anyhow!("MEMGRAPH payload out of bounds"))?
    } else if data.starts_with(b"bplist00") {
        // Strip trailing DISKLOGS if present
        let end = find_subslice(data, b"DISKLOGS").unwrap_or(data.len());
        &data[..end]
    } else {
        return Err(anyhow!("not a memgraph or CoreSymbolication signature"));
    };

    let pl = Value::from_reader(Cursor::new(plist_bytes))
        .map_err(|e| anyhow!("memgraph plist decode failed: {e}"))?;
    let ss_raw = pl
        .as_dictionary()
        .and_then(|d| d.get("details"))
        .and_then(|v| v.as_dictionary())
        .and_then(|d| d.get("processGraphInfo"))
        .and_then(|v| v.as_dictionary())
        .and_then(|d| d.get("symbolStore"))
        .and_then(|v| v.as_data())
        .ok_or_else(|| anyhow!("memgraph does not contain details.processGraphInfo.symbolStore"))?;

    if ss_raw.len() < 16 || le_u32(ss_raw, 0) != 16 {
        return Err(anyhow!("invalid symbolStore blob header"));
    }
    let comp_len = le_u32(ss_raw, 4) as usize;
    let payload = ss_raw
        .get(16..16usize.saturating_add(comp_len))
        .ok_or_else(|| anyhow!("symbolStore blob truncated"))?;
    let inner = maybe_gunzip(payload)?;
    let ka = Value::from_reader(Cursor::new(inner.as_ref()))
        .map_err(|e| anyhow!("symbolStore NSKeyedArchiver plist: {e}"))?;
    let objects = ka
        .as_dictionary()
        .and_then(|d| d.get("$objects"))
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow!("symbolStore missing $objects"))?;
    let uid = objects
        .get(1)
        .and_then(|v| v.as_dictionary())
        .and_then(|d| d.get("signature"))
        .and_then(|v| v.as_uid())
        .map(|u| u.get() as usize)
        .ok_or_else(|| anyhow!("symbolStore missing signature uid"))?;
    let sig_bytes = objects
        .get(uid)
        .and_then(|v| v.as_dictionary())
        .and_then(|d| d.get("NS.data"))
        .and_then(|v| v.as_data())
        .ok_or_else(|| anyhow!("symbolStore signature missing NS.data"))?;
    parse_cs_signature(sig_bytes)
}

/// Inspect all `SymbolOwner`s in a `.memgraph` (returning `(uuid, path, total_symbols, redacted_symbols)`),
/// even for owners whose symbol archive is empty!
pub fn inspect_memgraph_owners(data: &[u8]) -> Result<Vec<([u8; 16], String, usize, usize)>> {
    let plist_bytes: &[u8] = if data.len() >= 0x30 && &data[..8] == b"MEMGRAPH" {
        let off = u64::from_le_bytes(data[0x10..0x18].try_into().unwrap()) as usize;
        let len = u64::from_le_bytes(data[0x18..0x20].try_into().unwrap()) as usize;
        data.get(off..off.saturating_add(len))
            .ok_or_else(|| anyhow!("MEMGRAPH payload out of bounds"))?
    } else {
        let end = find_subslice(data, b"DISKLOGS").unwrap_or(data.len());
        &data[..end]
    };
    let pl = Value::from_reader(Cursor::new(plist_bytes))?;
    let ss_raw = pl
        .as_dictionary()
        .and_then(|d| d.get("details"))
        .and_then(|v| v.as_dictionary())
        .and_then(|d| d.get("processGraphInfo"))
        .and_then(|v| v.as_dictionary())
        .and_then(|d| d.get("symbolStore"))
        .and_then(|v| v.as_data())
        .ok_or_else(|| anyhow!("memgraph missing symbolStore"))?;
    let comp_len = le_u32(ss_raw, 4) as usize;
    let inner = maybe_gunzip(&ss_raw[16..16 + comp_len])?;
    let ka = Value::from_reader(Cursor::new(inner.as_ref()))?;
    let objects = ka
        .as_dictionary()
        .and_then(|d| d.get("$objects"))
        .and_then(|v| v.as_array())
        .ok_or_else(|| anyhow!("missing $objects"))?;
    let uid = objects
        .get(1)
        .and_then(|v| v.as_dictionary())
        .and_then(|d| d.get("signature"))
        .and_then(|v| v.as_uid())
        .map(|u| u.get() as usize)
        .ok_or_else(|| anyhow!("missing signature uid"))?;
    let sig_bytes = objects
        .get(uid)
        .and_then(|v| v.as_dictionary())
        .and_then(|d| d.get("NS.data"))
        .and_then(|v| v.as_data())
        .ok_or_else(|| anyhow!("missing NS.data"))?;
    inspect_cs_signature_owners(sig_bytes)
}

fn inspect_cs_signature_owners(data: &[u8]) -> Result<Vec<([u8; 16], String, usize, usize)>> {
    if data.len() < 24 || le_u32(data, 0) != 0xff01_ff02 {
        return Err(anyhow!("bad CoreSymbolication signature magic"));
    }
    let owner_count = le_u32(data, 20) as usize;
    let mut off = 24usize;
    let mut owners = Vec::with_capacity(owner_count);
    for _ in 0..owner_count {
        let (uuid, path, _segs, next) = parse_cs_owner(data, off)?;
        owners.push((uuid, path));
        off = next;
    }
    let mut counts: std::collections::HashMap<[u8; 16], (usize, usize)> =
        std::collections::HashMap::new();
    while off + 16 <= data.len() && le_u32(data, off) == 0xa1b2_2b1a {
        let outer_sz = le_u32(data, off + 12) as usize;
        if outer_sz < 16 || off + outer_sz > data.len() {
            break;
        }
        let (uuid, _arch_segs, syms) = parse_cs_archive(&data[off + 16..off + outer_sz])?;
        let redacted = syms.iter().filter(|(_, _, n)| n == "<redacted>").count();
        counts.insert(uuid, (syms.len(), redacted));
        off += outer_sz;
    }
    Ok(owners
        .into_iter()
        .map(|(u, p)| {
            let (tot, red) = counts.get(&u).copied().unwrap_or((0, 0));
            (u, p, tot, red)
        })
        .collect())
}

fn parse_cs_signature(data: &[u8]) -> Result<Vec<ImageSymbols>> {
    if data.len() < 24 || le_u32(data, 0) != 0xff01_ff02 {
        return Err(anyhow!("bad CoreSymbolication signature magic"));
    }
    let owner_count = le_u32(data, 20) as usize;
    let mut off = 24usize;
    let mut owners = std::collections::HashMap::new();
    for _ in 0..owner_count {
        let (uuid, path, segs, next) = parse_cs_owner(data, off)?;
        owners.insert(uuid, (path, segs));
        off = next;
    }
    let mut out = Vec::new();
    while off + 16 <= data.len() && le_u32(data, off) == 0xa1b2_2b1a {
        let outer_sz = le_u32(data, off + 12) as usize;
        if outer_sz < 16 || off + outer_sz > data.len() {
            break;
        }
        let (uuid, arch_segs, raw_syms) = parse_cs_archive(&data[off + 16..off + outer_sz])?;
        off += outer_sz;
        let Some((path, owner_segs)) = owners.get(&uuid) else {
            continue;
        };
        let segs = if !arch_segs.is_empty() {
            arch_segs
        } else {
            owner_segs.clone()
        };
        if segs.is_empty() || raw_syms.is_empty() {
            continue;
        }
        let mut symbols = Vec::with_capacity(raw_syms.len());
        for (rel_addr, sz, sym_name) in raw_syms {
            if sym_name.is_empty() || sym_name == "<redacted>" {
                continue;
            }
            let (seg_idx, seg_off) = segs
                .iter()
                .enumerate()
                .find(|(_, s)| rel_addr >= s.vmaddr && rel_addr < s.vmaddr.saturating_add(s.vmsize))
                .map(|(i, s)| (i, rel_addr - s.vmaddr))
                .unwrap_or_else(|| (0, rel_addr.saturating_sub(segs[0].vmaddr)));
            symbols.push(SymRecord {
                seg_index: seg_idx,
                seg_offset: seg_off,
                size: sz,
                name: sym_name,
            });
        }
        if symbols.is_empty() {
            continue;
        }
        let name = path.rsplit('/').next().unwrap_or(path).to_string();
        let mut img = ImageSymbols {
            uuid,
            name,
            bundle_id: None,
            segments: segs,
            symbols,
        };
        img.finalize_symbols();
        out.push(img);
    }
    Ok(out)
}

type CsOwnerParsed = ([u8; 16], String, Vec<SymSegment>, usize);
type CsArchiveParsed = ([u8; 16], Vec<SymSegment>, Vec<(u64, u64, String)>);

fn parse_cs_owner(data: &[u8], off: usize) -> Result<CsOwnerParsed> {
    if off + 0x38 > data.len() {
        return Err(anyhow!("CS owner header truncated"));
    }
    let mut uuid = [0u8; 16];
    uuid.copy_from_slice(&data[off..off + 16]);
    let seg_count = le_u32(data, off + 0x30) as usize;
    let path_bytes = le_u32(data, off + 0x34) as usize;
    let seg_start = off + 0x38 + path_bytes;
    let end = seg_start + seg_count * 32;
    if end > data.len() {
        return Err(anyhow!("CS owner body truncated"));
    }
    let path_slice = &data[off + 0x38..seg_start];
    let path_end = path_slice
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(path_slice.len());
    let path = String::from_utf8_lossy(&path_slice[..path_end]).into_owned();
    let mut segs = Vec::with_capacity(seg_count);
    for i in 0..seg_count {
        let base = seg_start + i * 32;
        let sraw = &data[base..base + 16];
        let slen = sraw.iter().position(|&b| b == 0).unwrap_or(16);
        let sname = String::from_utf8_lossy(&sraw[..slen]).into_owned();
        let vmaddr = le_u64(data, base + 16);
        let vmsize = le_u64(data, base + 24);
        if sname != "__PAGEZERO" {
            segs.push(SymSegment {
                name: sname,
                vmaddr,
                vmsize,
            });
        }
    }
    Ok((uuid, path, segs, end))
}

fn parse_cs_archive(data: &[u8]) -> Result<CsArchiveParsed> {
    if data.len() < 0x60 || le_u32(data, 0) != 7 {
        return Err(anyhow!("unsupported CS archive"));
    }
    let segments = le_u32(data, 0x08) as usize;
    let sections = le_u32(data, 0x0c) as usize;
    let sym_count = le_u32(data, 0x10) as usize;
    let inlined = le_u32(data, 0x14) as usize;
    let source_infos = le_u32(data, 0x18) as usize;
    let strtab_len = le_u32(data, 0x54) as usize;
    let text_len = le_u32(data, 0x58) as usize;
    let mut uuid = [0u8; 16];
    uuid.copy_from_slice(&data[0x34..0x44]);

    let mut arch_segs = Vec::with_capacity(segments);
    for i in 0..segments {
        let base = 0x60 + i * 32;
        if base + 32 > data.len() {
            break;
        }
        let vmaddr = le_u64(data, base);
        let vmsize = le_u64(data, base + 8);
        let nraw = &data[base + 16..base + 32];
        let nlen = nraw.iter().position(|&b| b == 0).unwrap_or(16);
        let sname = String::from_utf8_lossy(&nraw[..nlen]).into_owned();
        if sname != "__PAGEZERO" {
            arch_segs.push(SymSegment {
                name: sname,
                vmaddr,
                vmsize,
            });
        }
    }

    let sym_off = 0x60 + segments * 32 + sections * 24;
    let strtab_off = sym_off + sym_count * 28 + inlined * 36 + source_infos * 20 + text_len;
    if strtab_off + strtab_len > data.len() {
        return Err(anyhow!("CS archive tables out of bounds"));
    }
    let strtab = &data[strtab_off..strtab_off + strtab_len];
    let mut syms = Vec::with_capacity(sym_count);
    for i in 0..sym_count {
        let e = sym_off + i * 24;
        let addr = le_u32(data, e) as u64;
        let size = le_u32(data, e + 4) as u64;
        let name_off = le_u32(data, e + 16) as usize;
        if name_off < strtab.len() {
            let tail = &strtab[name_off..];
            let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
            let name = String::from_utf8_lossy(&tail[..end]).into_owned();
            syms.push((addr, size, name));
        }
    }
    Ok((uuid, arch_segs, syms))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .rposition(|w| w == needle)
}

#[inline]
fn le_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}

#[inline]
fn le_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}
