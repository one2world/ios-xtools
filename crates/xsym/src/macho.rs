//! Pure-Rust Mach-O (32/64-bit & Universal Fat), `.dSYM` DWARF, `.bcsymbolmap`,
//! and `dyld_shared_cache` (+ subcaches & `.symbols`) symbol extractor.

use crate::{ImageSymbols, SymRecord, SymSegment};
use anyhow::{anyhow, Result};
use plist::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

const MH_MAGIC: u32 = 0xfeed_face;
const MH_MAGIC_64: u32 = 0xfeed_facf;
const FAT_MAGIC: u32 = 0xcafe_babe;
const FAT_MAGIC_64: u32 = 0xcafe_babf;

const LC_SEGMENT: u32 = 0x1;
const LC_SYMTAB: u32 = 0x2;
const LC_SEGMENT_64: u32 = 0x19;
const LC_UUID: u32 = 0x1b;
const LC_FUNCTION_STARTS: u32 = 0x26;

/// Quickly inspect the Mach-O or Fat Mach-O header of `path` and return all `LC_UUID`s inside it
/// without reading symbol/string tables or DWARF payloads.
pub fn peek_macho_uuids(path: &Path) -> Option<Vec<[u8; 16]>> {
    let mut f = File::open(path).ok()?;
    let mut magic_buf = [0u8; 8];
    f.read_exact(&mut magic_buf).ok()?;
    let magic_le = u32::from_le_bytes(magic_buf[..4].try_into().ok()?);
    let magic_be = u32::from_be_bytes(magic_buf[..4].try_into().ok()?);

    if magic_le == MH_MAGIC_64 || magic_le == MH_MAGIC {
        let u = peek_thin_uuid(&mut f, 0, magic_le == MH_MAGIC_64)?;
        return Some(vec![u]);
    }
    if magic_be == FAT_MAGIC || magic_be == FAT_MAGIC_64 {
        let is_fat64 = magic_be == FAT_MAGIC_64;
        let nfat = u32::from_be_bytes(magic_buf[4..8].try_into().ok()?) as usize;
        if nfat == 0 || nfat > 32 {
            return None;
        }
        let entry_sz = if is_fat64 { 32 } else { 20 };
        let mut table = vec![0u8; nfat * entry_sz];
        f.read_exact(&mut table).ok()?;
        let mut uuids = Vec::with_capacity(nfat);
        for i in 0..nfat {
            let base = i * entry_sz;
            let slice_off = if is_fat64 {
                u64::from_be_bytes(table[base + 8..base + 16].try_into().ok()?)
            } else {
                u32::from_be_bytes(table[base + 8..base + 12].try_into().ok()?) as u64
            };
            f.seek(SeekFrom::Start(slice_off)).ok()?;
            let mut sm = [0u8; 4];
            if f.read_exact(&mut sm).is_err() {
                continue;
            }
            let sm_le = u32::from_le_bytes(sm);
            if sm_le == MH_MAGIC_64 || sm_le == MH_MAGIC {
                if let Some(u) = peek_thin_uuid(&mut f, slice_off, sm_le == MH_MAGIC_64) {
                    if !uuids.contains(&u) {
                        uuids.push(u);
                    }
                }
            }
        }
        if !uuids.is_empty() {
            return Some(uuids);
        }
    }
    None
}

fn peek_thin_uuid(f: &mut File, base_off: u64, is_64: bool) -> Option<[u8; 16]> {
    let hdr_sz = if is_64 { 32usize } else { 28usize };
    f.seek(SeekFrom::Start(base_off)).ok()?;
    let mut hdr = [0u8; 32];
    f.read_exact(&mut hdr[..hdr_sz]).ok()?;
    let ncmds = le_u32(&hdr, 16) as usize;
    let sizeofcmds = le_u32(&hdr, 20) as usize;
    if ncmds > 8192 || sizeofcmds > 4 * 1024 * 1024 {
        return None;
    }
    let mut cmds = vec![0u8; sizeofcmds];
    f.read_exact(&mut cmds).ok()?;
    let mut off = 0usize;
    for _ in 0..ncmds {
        if off + 8 > cmds.len() {
            break;
        }
        let cmd = le_u32(&cmds, off);
        let cmdsize = le_u32(&cmds, off + 4) as usize;
        if cmdsize < 8 || off + cmdsize > cmds.len() {
            break;
        }
        if cmd == LC_UUID && cmdsize >= 24 {
            let mut u = [0u8; 16];
            u.copy_from_slice(&cmds[off + 8..off + 24]);
            return Some(u);
        }
        off += cmdsize;
    }
    None
}

/// Extract symbol tables from a Mach-O or Universal Fat Mach-O file on disk.
pub fn parse_macho_file(
    path: &Path,
    filter_uuids: Option<&HashSet<[u8; 16]>>,
    bcsymbolmaps: &HashMap<[u8; 16], PathBuf>,
) -> Result<Vec<ImageSymbols>> {
    let data = std::fs::read(path)?;
    let default_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown")
        .to_string();
    let bundle_id = discover_bundle_id(path);
    parse_macho_bytes(&data, &default_name, bundle_id, filter_uuids, bcsymbolmaps)
}

/// Discover `CFBundleIdentifier` from enclosing `.dSYM/Contents/Info.plist`, `.app/Info.plist`, or `.framework/Info.plist`.
pub fn discover_bundle_id(binary_path: &Path) -> Option<String> {
    // Case 1: <Foo>.dSYM/Contents/Resources/DWARF/<Foo>
    if let Some(contents_dir) = binary_path
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
    {
        let info = contents_dir.join("Info.plist");
        if info.is_file() {
            if let Some(id) = read_cfbundle_id(&info) {
                let cleaned = id.strip_prefix("com.apple.dsym.").unwrap_or(&id);
                if !cleaned.is_empty() {
                    return Some(cleaned.to_string());
                }
            }
        }
    }
    // Case 2: <Foo>.app/<Foo> or <Foo>.framework/<Foo>
    if let Some(parent) = binary_path.parent() {
        for cand in [parent.join("Info.plist"), parent.join("Resources/Info.plist")] {
            if cand.is_file() {
                if let Some(id) = read_cfbundle_id(&cand) {
                    if !id.is_empty() {
                        return Some(id);
                    }
                }
            }
        }
    }
    None
}

fn read_cfbundle_id(plist_path: &Path) -> Option<String> {
    let val = Value::from_file(plist_path).ok()?;
    val.as_dictionary()?
        .get("CFBundleIdentifier")?
        .as_string()
        .map(str::to_owned)
}

/// Parse a `.bcsymbolmap` file (`BCSymbolMap Version: 1.0` or `2.0`), returning the 1-indexed list of symbol names.
pub fn load_bcsymbolmap(path: &Path) -> Option<Vec<String>> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut lines = text.lines();
    let first = lines.next()?.trim_end_matches('\r');
    if !first.starts_with("BCSymbolMap Version:") {
        return None;
    }
    Some(lines.map(|l| l.trim_end_matches('\r').to_string()).collect())
}

fn deobfuscate_hidden(name: &str, bcmap: Option<&[String]>) -> String {
    let Some(map) = bcmap else {
        return name.to_string();
    };
    if !name.contains("__hidden#") {
        return name.to_string();
    }
    let mut out = String::with_capacity(name.len());
    let mut rest = name;
    while let Some(pos) = rest.find("__hidden#") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + "__hidden#".len()..];
        if let Some(end_u) = after.find('_') {
            if let Ok(idx) = after[..end_u].parse::<usize>() {
                if let Some(real) = map.get(idx) {
                    out.push_str(real);
                    rest = &after[end_u + 1..];
                    continue;
                }
            }
        }
        out.push_str("__hidden#");
        rest = after;
    }
    out.push_str(rest);
    out
}

pub fn parse_macho_bytes(
    data: &[u8],
    default_name: &str,
    bundle_id: Option<String>,
    filter_uuids: Option<&HashSet<[u8; 16]>>,
    bcsymbolmaps: &HashMap<[u8; 16], PathBuf>,
) -> Result<Vec<ImageSymbols>> {
    if data.len() < 28 {
        return Err(anyhow!("Mach-O buffer too small"));
    }
    let magic_le = le_u32(data, 0);
    let magic_be = u32::from_be_bytes(data[0..4].try_into().unwrap());

    if magic_le == MH_MAGIC_64 || magic_le == MH_MAGIC {
        let mut out = Vec::new();
        if let Some(img) = parse_thin_macho(
            data,
            default_name,
            bundle_id,
            filter_uuids,
            bcsymbolmaps,
        )? {
            out.push(img);
        }
        return Ok(out);
    }

    if magic_be == FAT_MAGIC || magic_be == FAT_MAGIC_64 {
        let is_fat64 = magic_be == FAT_MAGIC_64;
        let nfat = u32::from_be_bytes(data[4..8].try_into().unwrap()) as usize;
        let entry_sz = if is_fat64 { 32 } else { 20 };
        if 8 + nfat * entry_sz > data.len() {
            return Err(anyhow!("Fat Mach-O arch table truncated"));
        }
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for i in 0..nfat {
            let base = 8 + i * entry_sz;
            let (off, sz) = if is_fat64 {
                (
                    u64::from_be_bytes(data[base + 8..base + 16].try_into().unwrap()) as usize,
                    u64::from_be_bytes(data[base + 16..base + 24].try_into().unwrap()) as usize,
                )
            } else {
                (
                    u32::from_be_bytes(data[base + 8..base + 12].try_into().unwrap()) as usize,
                    u32::from_be_bytes(data[base + 12..base + 16].try_into().unwrap()) as usize,
                )
            };
            let Some(slice) = data.get(off..off.saturating_add(sz)) else {
                continue;
            };
            if let Ok(Some(img)) = parse_thin_macho(
                slice,
                default_name,
                bundle_id.clone(),
                filter_uuids,
                bcsymbolmaps,
            ) {
                if seen.insert(img.uuid) {
                    out.push(img);
                }
            }
        }
        return Ok(out);
    }

    Err(anyhow!("unrecognized Mach-O magic {magic_le:#x}"))
}

#[derive(Clone)]
struct SectBound {
    seg_index: usize,
    addr: u64,
    end: u64,
}

#[derive(Default)]
struct DwarfSections<'a> {
    debug_info: Option<&'a [u8]>,
    debug_abbrev: Option<&'a [u8]>,
    debug_str: Option<&'a [u8]>,
    debug_line_str: Option<&'a [u8]>,
}

fn parse_thin_macho(
    data: &[u8],
    default_name: &str,
    bundle_id: Option<String>,
    filter_uuids: Option<&HashSet<[u8; 16]>>,
    bcsymbolmaps: &HashMap<[u8; 16], PathBuf>,
) -> Result<Option<ImageSymbols>> {
    let magic = le_u32(data, 0);
    let is_64 = match magic {
        MH_MAGIC_64 => true,
        MH_MAGIC => false,
        _ => return Ok(None),
    };
    let hdr_sz = if is_64 { 32usize } else { 28usize };
    if data.len() < hdr_sz {
        return Ok(None);
    }
    let ncmds = le_u32(data, 16) as usize;
    let sizeofcmds = le_u32(data, 20) as usize;
    if hdr_sz + sizeofcmds > data.len() {
        return Err(anyhow!("Mach-O load commands truncated"));
    }

    let mut uuid: Option<[u8; 16]> = None;
    let mut segments: Vec<SymSegment> = Vec::new();
    let mut sections: Vec<SectBound> = Vec::new(); // 0-indexed (`n_sect - 1`)
    let mut symtab_cmd: Option<(usize, usize, usize, usize)> = None;
    let mut func_starts_cmd: Option<(usize, usize)> = None;
    let mut dwarf = DwarfSections::default();

    let mut off = hdr_sz;
    for _ in 0..ncmds {
        if off + 8 > hdr_sz + sizeofcmds {
            break;
        }
        let cmd = le_u32(data, off);
        let cmdsize = le_u32(data, off + 4) as usize;
        if cmdsize < 8 || off + cmdsize > hdr_sz + sizeofcmds {
            break;
        }
        match cmd {
            LC_UUID if cmdsize >= 24 => {
                let mut u = [0u8; 16];
                u.copy_from_slice(&data[off + 8..off + 24]);
                uuid = Some(u);
            }
            LC_SEGMENT_64 if is_64 && cmdsize >= 72 => {
                let segname = parse_fixed_cstr(&data[off + 8..off + 24]);
                let vmaddr = le_u64(data, off + 24);
                let vmsize = le_u64(data, off + 32);
                let nsects = le_u32(data, off + 64) as usize;
                let seg_idx = if segname != "__PAGEZERO" && segname != "__DWARF" {
                    let idx = segments.len();
                    segments.push(SymSegment {
                        name: segname.clone(),
                        vmaddr,
                        vmsize,
                    });
                    Some(idx)
                } else {
                    None
                };
                for s in 0..nsects {
                    let sb = off + 72 + s * 80;
                    if sb + 80 > off + cmdsize {
                        break;
                    }
                    let sectname = parse_fixed_cstr(&data[sb..sb + 16]);
                    let s_seg = parse_fixed_cstr(&data[sb + 16..sb + 32]);
                    let s_addr = le_u64(data, sb + 32);
                    let s_size = le_u64(data, sb + 40);
                    let s_foff = le_u32(data, sb + 48) as usize;
                    if s_seg == "__DWARF" {
                        if let Some(slice) = data.get(s_foff..s_foff.saturating_add(s_size as usize))
                        {
                            match sectname.as_str() {
                                "__debug_info" => dwarf.debug_info = Some(slice),
                                "__debug_abbrev" => dwarf.debug_abbrev = Some(slice),
                                "__debug_str" => dwarf.debug_str = Some(slice),
                                "__debug_line_str" => dwarf.debug_line_str = Some(slice),
                                _ => {}
                            }
                        }
                    }
                    sections.push(SectBound {
                        seg_index: seg_idx.unwrap_or(0),
                        addr: s_addr,
                        end: s_addr.saturating_add(s_size),
                    });
                }
            }
            LC_SEGMENT if !is_64 && cmdsize >= 56 => {
                let segname = parse_fixed_cstr(&data[off + 8..off + 24]);
                let vmaddr = le_u32(data, off + 24) as u64;
                let vmsize = le_u32(data, off + 28) as u64;
                let nsects = le_u32(data, off + 48) as usize;
                let seg_idx = if segname != "__PAGEZERO" && segname != "__DWARF" {
                    let idx = segments.len();
                    segments.push(SymSegment {
                        name: segname.clone(),
                        vmaddr,
                        vmsize,
                    });
                    Some(idx)
                } else {
                    None
                };
                for s in 0..nsects {
                    let sb = off + 56 + s * 68;
                    if sb + 68 > off + cmdsize {
                        break;
                    }
                    let sectname = parse_fixed_cstr(&data[sb..sb + 16]);
                    let s_seg = parse_fixed_cstr(&data[sb + 16..sb + 32]);
                    let s_addr = le_u32(data, sb + 32) as u64;
                    let s_size = le_u32(data, sb + 36) as u64;
                    let s_foff = le_u32(data, sb + 40) as usize;
                    if s_seg == "__DWARF" {
                        if let Some(slice) = data.get(s_foff..s_foff.saturating_add(s_size as usize))
                        {
                            match sectname.as_str() {
                                "__debug_info" => dwarf.debug_info = Some(slice),
                                "__debug_abbrev" => dwarf.debug_abbrev = Some(slice),
                                "__debug_str" => dwarf.debug_str = Some(slice),
                                "__debug_line_str" => dwarf.debug_line_str = Some(slice),
                                _ => {}
                            }
                        }
                    }
                    sections.push(SectBound {
                        seg_index: seg_idx.unwrap_or(0),
                        addr: s_addr,
                        end: s_addr.saturating_add(s_size),
                    });
                }
            }
            LC_SYMTAB if cmdsize >= 24 => {
                symtab_cmd = Some((
                    le_u32(data, off + 8) as usize,
                    le_u32(data, off + 12) as usize,
                    le_u32(data, off + 16) as usize,
                    le_u32(data, off + 20) as usize,
                ));
            }
            LC_FUNCTION_STARTS if cmdsize >= 16 => {
                func_starts_cmd = Some((
                    le_u32(data, off + 8) as usize,
                    le_u32(data, off + 12) as usize,
                ));
            }
            _ => {}
        }
        off += cmdsize;
    }

    let Some(uuid) = uuid else {
        return Ok(None);
    };
    if let Some(wanted) = filter_uuids {
        if !wanted.contains(&uuid) {
            return Ok(None);
        }
    }
    if segments.is_empty() {
        return Ok(None);
    }

    let bcmap = bcsymbolmaps
        .get(&uuid)
        .and_then(|p| load_bcsymbolmap(p));

    let text_seg_idx = segments
        .iter()
        .position(|s| s.name == "__TEXT")
        .unwrap_or(0);
    let text_vmaddr = segments[text_seg_idx].vmaddr;

    // Collect segment address boundaries (section starts/ends + LC_FUNCTION_STARTS)
    let mut boundaries_per_seg: Vec<BTreeSet<u64>> = vec![BTreeSet::new(); segments.len()];
    for (si, seg) in segments.iter().enumerate() {
        boundaries_per_seg[si].insert(seg.vmaddr.saturating_add(seg.vmsize));
    }
    for sect in &sections {
        if sect.seg_index < boundaries_per_seg.len() {
            boundaries_per_seg[sect.seg_index].insert(sect.addr);
            boundaries_per_seg[sect.seg_index].insert(sect.end);
        }
    }
    if let Some((f_off, f_sz)) = func_starts_cmd {
        if let Some(fbytes) = data.get(f_off..f_off.saturating_add(f_sz)) {
            let mut cur_addr = text_vmaddr;
            let mut idx = 0usize;
            while idx < fbytes.len() {
                let (delta, next_i) = read_uleb128(fbytes, idx);
                idx = next_i;
                if delta == 0 {
                    continue;
                }
                cur_addr = cur_addr.wrapping_add(delta);
                let clean_addr = if is_64 { cur_addr } else { cur_addr & !1 };
                boundaries_per_seg[text_seg_idx].insert(clean_addr);
            }
        }
    }

    // Raw collected entries: `(seg_index, abs_static_addr, explicit_size_or_0, is_external, name)`
    let mut raw_entries: Vec<(usize, u64, u64, bool, String)> = Vec::new();

    if let Some((symoff, nsyms, stroff, strsize)) = symtab_cmd {
        let entry_sz = if is_64 { 16usize } else { 12usize };
        if let (Some(sym_bytes), Some(str_bytes)) = (
            data.get(symoff..symoff.saturating_add(nsyms * entry_sz)),
            data.get(stroff..stroff.saturating_add(strsize)),
        ) {
            for i in 0..nsyms {
                let eb = i * entry_sz;
                let n_strx = le_u32(sym_bytes, eb) as usize;
                let n_type = sym_bytes[eb + 4];
                let n_sect = sym_bytes[eb + 5] as usize;
                let n_desc = u16::from_le_bytes(sym_bytes[eb + 6..eb + 8].try_into().unwrap());
                let mut n_value = if is_64 {
                    le_u64(sym_bytes, eb + 8)
                } else {
                    le_u32(sym_bytes, eb + 8) as u64
                };

                // Skip debug STABs (`N_STAB`) and non-section symbols (`N_TYPE != N_SECT`)
                if (n_type & 0xe0) != 0 || (n_type & 0x0e) != 0x0e {
                    continue;
                }
                if !is_64 && (n_desc & 0x0008) != 0 {
                    n_value &= !1;
                }
                let Some(raw_name) = read_strtab(str_bytes, n_strx) else {
                    continue;
                };
                if should_skip_macho_symbol(raw_name) {
                    continue;
                }

                let seg_idx = n_sect
                    .checked_sub(1)
                    .and_then(|si| sections.get(si))
                    .map(|s| s.seg_index)
                    .or_else(|| {
                        segments.iter().position(|seg| {
                            n_value >= seg.vmaddr && n_value < seg.vmaddr.saturating_add(seg.vmsize)
                        })
                    });
                let Some(seg_idx) = seg_idx else {
                    continue;
                };
                if n_value < segments[seg_idx].vmaddr {
                    continue;
                }
                boundaries_per_seg[seg_idx].insert(n_value);
                let final_name = deobfuscate_hidden(raw_name, bcmap.as_deref());
                let is_ext = (n_type & 0x01) != 0;
                raw_entries.push((seg_idx, n_value, 0, is_ext, final_name));
            }
        }
    }

    // Enrich with DWARF `DW_TAG_subprogram` entries if `__debug_info` is present
    if let (Some(info), Some(abbrev)) = (dwarf.debug_info, dwarf.debug_abbrev) {
        let dwarf_subs = extract_dwarf_subprograms(
            info,
            abbrev,
            dwarf.debug_str.unwrap_or(&[]),
            dwarf.debug_line_str.unwrap_or(&[]),
        );
        let known_addrs: HashSet<u64> = raw_entries.iter().map(|e| e.1).collect();
        let mut dwarf_sizes: HashMap<u64, u64> = HashMap::new();
        for (low_pc, sz, name) in dwarf_subs {
            if low_pc < segments[text_seg_idx].vmaddr {
                continue;
            }
            if sz > 0 {
                dwarf_sizes
                    .entry(low_pc)
                    .and_modify(|cur| *cur = (*cur).max(sz))
                    .or_insert(sz);
                boundaries_per_seg[text_seg_idx].insert(low_pc.saturating_add(sz));
            }
            boundaries_per_seg[text_seg_idx].insert(low_pc);
            if !known_addrs.contains(&low_pc) && !should_skip_macho_symbol(&name) {
                let final_name = deobfuscate_hidden(&name, bcmap.as_deref());
                raw_entries.push((text_seg_idx, low_pc, sz, false, final_name));
            }
        }
        if !dwarf_sizes.is_empty() {
            for entry in &mut raw_entries {
                if entry.2 == 0 {
                    if let Some(&dsz) = dwarf_sizes.get(&entry.1) {
                        entry.2 = dsz;
                    }
                }
            }
        }
    }

    if raw_entries.is_empty() {
        return Ok(None);
    }

    // Sort `(seg_index, abs_addr)` and prefer external public aliases when deduplicating identical addresses
    raw_entries.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(a.1.cmp(&b.1))
            .then(b.3.cmp(&a.3))
            .then(a.4.cmp(&b.4))
    });

    let sorted_bounds: Vec<Vec<u64>> = boundaries_per_seg
        .into_iter()
        .map(|s| s.into_iter().collect())
        .collect();

    let mut symbols = Vec::with_capacity(raw_entries.len());
    let mut last_key: Option<(usize, u64)> = None;
    for (seg_idx, abs_addr, explicit_sz, _is_ext, name) in raw_entries {
        if last_key == Some((seg_idx, abs_addr)) {
            continue;
        }
        last_key = Some((seg_idx, abs_addr));
        let seg_vm = segments[seg_idx].vmaddr;
        let seg_end = seg_vm.saturating_add(segments[seg_idx].vmsize);
        let sz = if explicit_sz > 0 {
            explicit_sz
        } else {
            let bvec = &sorted_bounds[seg_idx];
            let pos = bvec.partition_point(|&b| b <= abs_addr);
            let next_b = bvec.get(pos).copied().unwrap_or(seg_end).min(seg_end);
            next_b.saturating_sub(abs_addr)
        };
        symbols.push(SymRecord {
            seg_index: seg_idx,
            seg_offset: abs_addr - seg_vm,
            size: sz,
            name,
        });
    }

    let mut img = ImageSymbols {
        uuid,
        name: default_name.to_string(),
        bundle_id,
        segments,
        symbols,
    };
    img.finalize_symbols();
    Ok(Some(img))
}

fn should_skip_macho_symbol(name: &str) -> bool {
    name.is_empty()
        || name == "<redacted>"
        || name == "__mh_execute_header"
        || name == "__mh_dylib_header"
        || name == "__mh_bundle_header"
        || name == "__mh_dylinker_header"
        || name == "__mh_object_header"
        || name.starts_with("ltmp")
        || name.starts_with("Ltmp")
        || name.starts_with("GCC_except_table")
        || name.starts_with("___unnamed_")
}

fn parse_fixed_cstr(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn read_strtab(strtab: &[u8], off: usize) -> Option<&str> {
    if off >= strtab.len() {
        return None;
    }
    let tail = &strtab[off..];
    let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
    std::str::from_utf8(&tail[..end]).ok()
}

fn read_uleb128(buf: &[u8], mut pos: usize) -> (u64, usize) {
    let mut result = 0u64;
    let mut shift = 0u32;
    while pos < buf.len() {
        let byte = buf[pos];
        pos += 1;
        if shift < 64 {
            result |= ((byte & 0x7f) as u64) << shift;
        }
        if (byte & 0x80) == 0 {
            break;
        }
        shift += 7;
    }
    (result, pos)
}

fn read_sleb128(buf: &[u8], mut pos: usize) -> (i64, usize) {
    let mut result = 0i64;
    let mut shift = 0u32;
    let mut byte = 0u8;
    while pos < buf.len() {
        byte = buf[pos];
        pos += 1;
        if shift < 64 {
            result |= ((byte & 0x7f) as i64) << shift;
        }
        shift += 7;
        if (byte & 0x80) == 0 {
            break;
        }
    }
    if shift < 64 && (byte & 0x40) != 0 {
        result |= !0i64 << shift;
    }
    (result, pos)
}

/// Lightweight pure-Rust DWARF v2–v5 `DW_TAG_subprogram` reader (`low_pc`, `high_pc`, linkage/name).
fn extract_dwarf_subprograms(
    debug_info: &[u8],
    debug_abbrev: &[u8],
    debug_str: &[u8],
    debug_line_str: &[u8],
) -> Vec<(u64, u64, String)> {
    let mut out = Vec::new();
    let mut cu_off = 0usize;

    while cu_off + 11 <= debug_info.len() {
        let initial_len = le_u32(debug_info, cu_off);
        if initial_len == 0 || initial_len >= 0xffff_fff0 {
            break; // Skip 64-bit DWARF or padding
        }
        let cu_end = cu_off + 4 + initial_len as usize;
        if cu_end > debug_info.len() {
            break;
        }
        let version = u16::from_le_bytes(debug_info[cu_off + 4..cu_off + 6].try_into().unwrap());
        let (abbrev_off, addr_size, hdr_end) = if version >= 5 {
            if cu_off + 12 > cu_end {
                break;
            }
            let unit_type = debug_info[cu_off + 6];
            let asz = debug_info[cu_off + 7] as usize;
            let aoff = le_u32(debug_info, cu_off + 8) as usize;
            let extra = match unit_type {
                0x04 | 0x05 => 8usize, // skeleton / split_compile DWO id
                0x02 | 0x06 => 12usize,
                _ => 0usize,
            };
            (aoff, asz, cu_off + 12 + extra)
        } else if (2..=4).contains(&version) {
            let aoff = le_u32(debug_info, cu_off + 6) as usize;
            let asz = debug_info[cu_off + 10] as usize;
            (aoff, asz, cu_off + 11)
        } else {
            cu_off = cu_end;
            continue;
        };

        if addr_size != 4 && addr_size != 8 {
            cu_off = cu_end;
            continue;
        }

        let abbrevs = parse_abbrev_table(debug_abbrev, abbrev_off);
        let mut pos = hdr_end;
        while pos < cu_end {
            let (code, next_p) = read_uleb128(debug_info, pos);
            pos = next_p;
            if code == 0 {
                continue;
            }
            let Some(decl) = abbrevs.get(&code) else {
                break;
            };
            let mut low_pc: Option<u64> = None;
            let mut high_pc_val: Option<(u64, bool)> = None; // (val, is_offset)
            let mut linkage_name: Option<String> = None;
            let mut short_name: Option<String> = None;

            let mut ok = true;
            for &(attr, form, implicit_const) in &decl.attrs {
                let Some((val, new_pos)) = read_dwarf_form(
                    debug_info,
                    pos,
                    cu_end,
                    form,
                    addr_size,
                    version,
                    implicit_const,
                    debug_str,
                    debug_line_str,
                ) else {
                    ok = false;
                    break;
                };
                pos = new_pos;
                if decl.tag == 0x2e {
                    // DW_TAG_subprogram
                    match attr {
                        0x11 => {
                            if let DwarfVal::U64(a) = val {
                                low_pc = Some(a);
                            }
                        }
                        0x12 => match val {
                            DwarfVal::Addr(a) => high_pc_val = Some((a, false)),
                            DwarfVal::U64(d) => high_pc_val = Some((d, true)),
                            _ => {}
                        },
                        0x6e | 0x2007 => {
                            if let DwarfVal::Str(s) = val {
                                if !s.is_empty() {
                                    linkage_name = Some(s);
                                }
                            }
                        }
                        0x03 => {
                            if let DwarfVal::Str(s) = val {
                                if !s.is_empty() {
                                    short_name = Some(s);
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            if !ok {
                break;
            }
            if decl.tag == 0x2e {
                if let Some(lpc) = low_pc {
                    if lpc != 0 {
                        let sz = match high_pc_val {
                            Some((hpc, false)) => hpc.saturating_sub(lpc),
                            Some((delta, true)) => delta,
                            None => 0,
                        };
                        if let Some(nm) = linkage_name.or(short_name) {
                            out.push((lpc, sz, nm));
                        }
                    }
                }
            }
        }
        cu_off = cu_end;
    }
    out
}

struct AbbrevDecl {
    tag: u64,
    attrs: Vec<(u64, u64, i64)>,
}

fn parse_abbrev_table(buf: &[u8], start: usize) -> HashMap<u64, AbbrevDecl> {
    let mut map = HashMap::new();
    let mut pos = start;
    while pos < buf.len() {
        let (code, p1) = read_uleb128(buf, pos);
        pos = p1;
        if code == 0 {
            break;
        }
        let (tag, p2) = read_uleb128(buf, pos);
        pos = p2;
        if pos >= buf.len() {
            break;
        }
        pos += 1; // has_children
        let mut attrs = Vec::new();
        while pos < buf.len() {
            let (at, pa) = read_uleb128(buf, pos);
            let (fm, pf) = read_uleb128(buf, pa);
            pos = pf;
            if at == 0 && fm == 0 {
                break;
            }
            let imp = if fm == 0x21 {
                let (c, pc) = read_sleb128(buf, pos);
                pos = pc;
                c
            } else {
                0
            };
            attrs.push((at, fm, imp));
        }
        map.insert(code, AbbrevDecl { tag, attrs });
    }
    map
}

enum DwarfVal {
    Addr(u64),
    U64(u64),
    Str(String),
    Other,
}

#[allow(clippy::too_many_arguments)]
fn read_dwarf_form(
    buf: &[u8],
    mut pos: usize,
    end: usize,
    mut form: u64,
    addr_size: usize,
    version: u16,
    implicit_const: i64,
    debug_str: &[u8],
    debug_line_str: &[u8],
) -> Option<(DwarfVal, usize)> {
    if form == 0x16 {
        // DW_FORM_indirect
        let (actual, p) = read_uleb128(buf, pos);
        form = actual;
        pos = p;
    }
    match form {
        0x01 => {
            // DW_FORM_addr
            if pos + addr_size > end {
                return None;
            }
            let v = if addr_size == 8 {
                le_u64(buf, pos)
            } else {
                le_u32(buf, pos) as u64
            };
            Some((DwarfVal::Addr(v), pos + addr_size))
        }
        0x03 => {
            // DW_FORM_block2
            if pos + 2 > end {
                return None;
            }
            let len = u16::from_le_bytes(buf[pos..pos + 2].try_into().ok()?) as usize;
            (pos + 2 + len <= end).then_some((DwarfVal::Other, pos + 2 + len))
        }
        0x04 => {
            // DW_FORM_block4
            if pos + 4 > end {
                return None;
            }
            let len = le_u32(buf, pos) as usize;
            (pos + 4 + len <= end).then_some((DwarfVal::Other, pos + 4 + len))
        }
        0x05 => {
            // DW_FORM_data2
            if pos + 2 > end {
                return None;
            }
            let v = u16::from_le_bytes(buf[pos..pos + 2].try_into().ok()?) as u64;
            Some((DwarfVal::U64(v), pos + 2))
        }
        0x06 => {
            // DW_FORM_data4
            if pos + 4 > end {
                return None;
            }
            Some((DwarfVal::U64(le_u32(buf, pos) as u64), pos + 4))
        }
        0x07 => {
            // DW_FORM_data8
            if pos + 8 > end {
                return None;
            }
            Some((DwarfVal::U64(le_u64(buf, pos)), pos + 8))
        }
        0x08 => {
            // DW_FORM_string
            let tail = &buf[pos..end];
            let nul = tail.iter().position(|&b| b == 0)?;
            let s = String::from_utf8_lossy(&tail[..nul]).into_owned();
            Some((DwarfVal::Str(s), pos + nul + 1))
        }
        0x09 | 0x18 => {
            // DW_FORM_block / DW_FORM_exprloc
            let (len, p) = read_uleb128(buf, pos);
            let np = p.checked_add(len as usize)?;
            (np <= end).then_some((DwarfVal::Other, np))
        }
        0x0a => {
            // DW_FORM_block1
            if pos + 1 > end {
                return None;
            }
            let len = buf[pos] as usize;
            (pos + 1 + len <= end).then_some((DwarfVal::Other, pos + 1 + len))
        }
        0x0b | 0x0c | 0x11 => {
            // data1 / flag / ref1
            if pos + 1 > end {
                return None;
            }
            Some((DwarfVal::U64(buf[pos] as u64), pos + 1))
        }
        0x0d => {
            // sdata
            let (v, p) = read_sleb128(buf, pos);
            Some((DwarfVal::U64(v as u64), p))
        }
        0x0e => {
            // DW_FORM_strp
            if pos + 4 > end {
                return None;
            }
            let soff = le_u32(buf, pos) as usize;
            let s = read_strtab(debug_str, soff).unwrap_or("").to_string();
            Some((DwarfVal::Str(s), pos + 4))
        }
        0x0f | 0x15 | 0x1b | 0x22 | 0x23 | 0x24 | 0x25 | 0x26 | 0x27 | 0x2c => {
            // udata / ref_udata / addrx / loclistx / rnglistx / strx
            let (v, p) = read_uleb128(buf, pos);
            Some((DwarfVal::U64(v), p))
        }
        0x10 => {
            // DW_FORM_ref_addr
            let sz = if version == 2 { addr_size } else { 4 };
            (pos + sz <= end).then_some((DwarfVal::Other, pos + sz))
        }
        0x12 | 0x2a => {
            // ref2 / strx2
            (pos + 2 <= end).then_some((DwarfVal::Other, pos + 2))
        }
        0x13 | 0x17 | 0x2c_00 => {
            // ref4 / sec_offset
            (pos + 4 <= end).then_some((DwarfVal::Other, pos + 4))
        }
        0x14 | 0x20 => {
            // ref8 / ref_sig8
            (pos + 8 <= end).then_some((DwarfVal::Other, pos + 8))
        }
        0x19 => Some((DwarfVal::U64(1), pos)), // DW_FORM_flag_present
        0x1f => {
            // DW_FORM_line_strp
            if pos + 4 > end {
                return None;
            }
            let soff = le_u32(buf, pos) as usize;
            let s = read_strtab(debug_line_str, soff).unwrap_or("").to_string();
            Some((DwarfVal::Str(s), pos + 4))
        }
        0x21 => Some((DwarfVal::U64(implicit_const as u64), pos)), // implicit_const
        0x28 | 0x29 => (pos + 1 <= end).then_some((DwarfVal::Other, pos + 1)), // strx1 / addrx1
        0x2b => (pos + 3 <= end).then_some((DwarfVal::Other, pos + 3)), // strx3 / addrx3
        0x1e => (pos + 16 <= end).then_some((DwarfVal::Other, pos + 16)), // data16
        _ => None,
    }
}

// ============================================================================
// dyld_shared_cache (`dyld_v1 ...` + subcaches + `.symbols`) support
// ============================================================================

/// Quickly check if `path` is a primary `dyld_shared_cache_*` file (excluding `.01` subcaches and `.symbols`)
/// and return all image UUIDs listed in its `imagesText` table.
pub fn peek_dyld_cache_uuids(path: &Path) -> Option<Vec<[u8; 16]>> {
    let fname = path.file_name()?.to_str()?;
    if !fname.starts_with("dyld_shared_cache_") || fname.contains('.') {
        return None;
    }
    let mut f = File::open(path).ok()?;
    let mut hdr = [0u8; 0x200];
    let n = f.read(&mut hdr).ok()?;
    if n < 0x128 || &hdr[..8] != b"dyld_v1 " {
        return None;
    }
    let mapping_off = le_u32(&hdr, 0x10) as usize;
    if mapping_off < 0x128 {
        return None;
    }
    let images_text_off = le_u64(&hdr, 0x118);
    let images_text_cnt = le_u64(&hdr, 0x120) as usize;
    if images_text_off == 0 || images_text_cnt == 0 || images_text_cnt > 16384 {
        return None;
    }
    f.seek(SeekFrom::Start(images_text_off)).ok()?;
    let mut buf = vec![0u8; images_text_cnt * 32];
    f.read_exact(&mut buf).ok()?;
    let mut out = Vec::with_capacity(images_text_cnt);
    for i in 0..images_text_cnt {
        let mut u = [0u8; 16];
        u.copy_from_slice(&buf[i * 32..i * 32 + 16]);
        out.push(u);
    }
    Some(out)
}

/// Extract matching images from a `dyld_shared_cache_*` set (including `.01`..`.99` subcaches and `.symbols`).
pub fn extract_from_dyld_cache(
    main_path: &Path,
    filter_uuids: Option<&HashSet<[u8; 16]>>,
) -> Result<Vec<ImageSymbols>> {
    let mut main_file = File::open(main_path)?;
    let mut hdr = [0u8; 0x200];
    let n = main_file.read(&mut hdr)?;
    if n < 0x128 || &hdr[..8] != b"dyld_v1 " {
        return Err(anyhow!("not a supported dyld_shared_cache header"));
    }
    let mapping_off = le_u32(&hdr, 0x10) as usize;
    if mapping_off < 0x128 {
        return Err(anyhow!("dyld_shared_cache header older than imagesText layout"));
    }
    let images_text_off = le_u64(&hdr, 0x118);
    let images_text_cnt = le_u64(&hdr, 0x120) as usize;
    main_file.seek(SeekFrom::Start(images_text_off))?;
    let mut text_tbl = vec![0u8; images_text_cnt * 32];
    main_file.read_exact(&mut text_tbl)?;

    // Gather target `(uuid, load_addr, path)` entries first
    let mut targets: Vec<([u8; 16], u64, String)> = Vec::new();
    for i in 0..images_text_cnt {
        let base = i * 32;
        let mut u = [0u8; 16];
        u.copy_from_slice(&text_tbl[base..base + 16]);
        if let Some(wanted) = filter_uuids {
            if !wanted.contains(&u) {
                continue;
            }
        }
        let load_addr = le_u64(&text_tbl, base + 16);
        let path_off = le_u32(&text_tbl, base + 28) as u64;
        let path_str = read_file_cstr(&mut main_file, path_off).unwrap_or_default();
        targets.push((u, load_addr, path_str));
    }
    if targets.is_empty() {
        return Ok(Vec::new());
    }

    // Open main cache + sibling subcaches (`<main>.01`, `<main>.1`, ...) and record their VM mappings
    let mut cache_files: Vec<(File, Vec<(u64, u64, u64)>)> = Vec::new();
    cache_files.push(open_cache_mappings(main_path)?);
    for idx in 1..=64 {
        for suffix in [format!("{idx:02}"), format!("{idx}")] {
            let sub_path = PathBuf::from(format!("{}.{suffix}", main_path.display()));
            if sub_path.is_file() {
                if let Ok(cm) = open_cache_mappings(&sub_path) {
                    cache_files.push(cm);
                }
                break;
            }
        }
    }

    // Optional `.symbols` sidecar cache (`<main>.symbols`)
    let sym_cache_path = PathBuf::from(format!("{}.symbols", main_path.display()));
    let mut sym_file_opt = sym_cache_path
        .is_file()
        .then(|| open_local_symbols_cache(&sym_cache_path).ok())
        .flatten();

    let mut results = Vec::new();
    for (uuid, load_addr, full_path) in targets {
        if let Some(img) = extract_one_dsc_image(
            uuid,
            load_addr,
            &full_path,
            &mut cache_files,
            sym_file_opt.as_mut(),
        ) {
            results.push(img);
        }
    }
    Ok(results)
}

struct LocalSymbolsCache {
    file: File,
    nlist_abs_off: u64,
    nlist_count: usize,
    str_abs_off: u64,
    str_size: usize,
    /// Map from `dylibOffset` (file offset or VM offset) to `(nlistStartIndex, nlistCount)`
    entries_by_dylib_off: HashMap<u64, (u32, u32)>,
}

fn open_local_symbols_cache(path: &Path) -> Result<LocalSymbolsCache> {
    let mut f = File::open(path)?;
    let mut hdr = [0u8; 0x100];
    f.read_exact(&mut hdr)?;
    if &hdr[..8] != b"dyld_v1 " {
        return Err(anyhow!("bad .symbols magic"));
    }
    let local_off = le_u64(&hdr, 0x88);
    let mapping_off = le_u32(&hdr, 0x10);
    // Modern `.symbols` stores `localSymbolsOffset` at `+0x88` (or `+0x84` on older headers)
    let info_off = if local_off != 0 {
        local_off
    } else {
        le_u64(&hdr, 0x7c)
    };
    if info_off == 0 {
        return Err(anyhow!("no localSymbolsOffset in .symbols"));
    }
    f.seek(SeekFrom::Start(info_off))?;
    let mut info = [0u8; 24];
    f.read_exact(&mut info)?;
    let nlist_off = le_u32(&info, 0) as u64;
    let nlist_cnt = le_u32(&info, 4) as usize;
    let str_off = le_u32(&info, 8) as u64;
    let str_sz = le_u32(&info, 12) as usize;
    let entries_off = le_u32(&info, 16) as u64;
    let entries_cnt = le_u32(&info, 20) as usize;

    // Determine 64-bit (16-byte) vs 32-bit (12-byte) local symbol entries (`mapping_off >= 0x128` uses 16-byte)
    let entry_sz = if mapping_off >= 0x128 { 16usize } else { 12usize };
    f.seek(SeekFrom::Start(info_off + entries_off))?;
    let mut ebuf = vec![0u8; entries_cnt * entry_sz];
    f.read_exact(&mut ebuf)?;
    let mut entries_by_dylib_off = HashMap::with_capacity(entries_cnt);
    for i in 0..entries_cnt {
        let b = i * entry_sz;
        let (dylib_off, start_idx, cnt) = if entry_sz == 16 {
            (
                le_u64(&ebuf, b),
                le_u32(&ebuf, b + 8),
                le_u32(&ebuf, b + 12),
            )
        } else {
            (
                le_u32(&ebuf, b) as u64,
                le_u32(&ebuf, b + 4),
                le_u32(&ebuf, b + 8),
            )
        };
        entries_by_dylib_off.insert(dylib_off, (start_idx, cnt));
    }

    Ok(LocalSymbolsCache {
        file: f,
        nlist_abs_off: info_off + nlist_off,
        nlist_count: nlist_cnt,
        str_abs_off: info_off + str_off,
        str_size: str_sz,
        entries_by_dylib_off,
    })
}

fn open_cache_mappings(path: &Path) -> Result<(File, Vec<(u64, u64, u64)>)> {
    let mut f = File::open(path)?;
    let mut hdr = [0u8; 0x80];
    f.read_exact(&mut hdr)?;
    if &hdr[..8] != b"dyld_v1 " {
        return Err(anyhow!("not dyld_v1"));
    }
    let map_off = le_u32(&hdr, 0x10) as u64;
    let map_cnt = le_u32(&hdr, 0x14) as usize;
    f.seek(SeekFrom::Start(map_off))?;
    let mut mbuf = vec![0u8; map_cnt * 32];
    f.read_exact(&mut mbuf)?;
    let mut maps = Vec::with_capacity(map_cnt);
    for i in 0..map_cnt {
        let b = i * 32;
        let addr = le_u64(&mbuf, b);
        let size = le_u64(&mbuf, b + 8);
        let foff = le_u64(&mbuf, b + 16);
        maps.push((addr, size, foff));
    }
    Ok((f, maps))
}

fn read_dsc_vm(
    caches: &mut [(File, Vec<(u64, u64, u64)>)],
    vmaddr: u64,
    len: usize,
) -> Option<(Vec<u8>, u64)> {
    for (file, maps) in caches.iter_mut() {
        for &(m_addr, m_sz, m_foff) in maps.iter() {
            if vmaddr >= m_addr && vmaddr.saturating_add(len as u64) <= m_addr.saturating_add(m_sz)
            {
                let foff = m_foff + (vmaddr - m_addr);
                file.seek(SeekFrom::Start(foff)).ok()?;
                let mut out = vec![0u8; len];
                file.read_exact(&mut out).ok()?;
                return Some((out, foff));
            }
        }
    }
    None
}

fn extract_one_dsc_image(
    uuid: [u8; 16],
    load_addr: u64,
    full_path: &str,
    caches: &mut [(File, Vec<(u64, u64, u64)>)],
    local_syms: Option<&mut LocalSymbolsCache>,
) -> Option<ImageSymbols> {
    let base_vm = caches
        .first()
        .and_then(|(_, m)| m.first().map(|x| x.0))
        .unwrap_or(0x18000_0000);
    let (hdr_head, dylib_foff) = read_dsc_vm(caches, load_addr, 32)?;
    if le_u32(&hdr_head, 0) != MH_MAGIC_64 {
        return None;
    }
    let ncmds = le_u32(&hdr_head, 16) as usize;
    let sizeofcmds = le_u32(&hdr_head, 20) as usize;
    let (mh_full, _) = read_dsc_vm(caches, load_addr, 32 + sizeofcmds)?;

    let mut segments = Vec::new();
    let mut sections = Vec::new();
    let mut symtab_cmd: Option<(u64, usize, u64, usize)> = None;
    let mut func_starts_cmd: Option<(u64, usize)> = None;
    let mut linkedit_delta: Option<(u64, u64)> = None; // (linkedit_vmaddr, linkedit_fileoff)

    let mut off = 32usize;
    for _ in 0..ncmds {
        if off + 8 > mh_full.len() {
            break;
        }
        let cmd = le_u32(&mh_full, off);
        let cmdsize = le_u32(&mh_full, off + 4) as usize;
        if cmdsize < 8 || off + cmdsize > mh_full.len() {
            break;
        }
        match cmd {
            LC_SEGMENT_64 if cmdsize >= 72 => {
                let segname = parse_fixed_cstr(&mh_full[off + 8..off + 24]);
                let vmaddr = le_u64(&mh_full, off + 24);
                let vmsize = le_u64(&mh_full, off + 32);
                let fileoff = le_u64(&mh_full, off + 40);
                let nsects = le_u32(&mh_full, off + 64) as usize;
                if segname == "__LINKEDIT" {
                    linkedit_delta = Some((vmaddr, fileoff));
                }
                let seg_idx = if segname != "__PAGEZERO" {
                    let idx = segments.len();
                    segments.push(SymSegment {
                        name: segname,
                        vmaddr,
                        vmsize,
                    });
                    Some(idx)
                } else {
                    None
                };
                for s in 0..nsects {
                    let sb = off + 72 + s * 80;
                    if sb + 80 > off + cmdsize {
                        break;
                    }
                    let s_addr = le_u64(&mh_full, sb + 32);
                    let s_size = le_u64(&mh_full, sb + 40);
                    sections.push(SectBound {
                        seg_index: seg_idx.unwrap_or(0),
                        addr: s_addr,
                        end: s_addr.saturating_add(s_size),
                    });
                }
            }
            LC_SYMTAB if cmdsize >= 24 => {
                symtab_cmd = Some((
                    le_u32(&mh_full, off + 8) as u64,
                    le_u32(&mh_full, off + 12) as usize,
                    le_u32(&mh_full, off + 16) as u64,
                    le_u32(&mh_full, off + 20) as usize,
                ));
            }
            LC_FUNCTION_STARTS if cmdsize >= 16 => {
                func_starts_cmd = Some((
                    le_u32(&mh_full, off + 8) as u64,
                    le_u32(&mh_full, off + 12) as usize,
                ));
            }
            _ => {}
        }
        off += cmdsize;
    }

    if segments.is_empty() {
        return None;
    }
    let (le_vm, le_foff) = linkedit_delta?;
    let text_idx = segments
        .iter()
        .position(|s| s.name == "__TEXT")
        .unwrap_or(0);
    let text_vm = segments[text_idx].vmaddr;

    let mut bounds: Vec<BTreeSet<u64>> = vec![BTreeSet::new(); segments.len()];
    for (si, seg) in segments.iter().enumerate() {
        bounds[si].insert(seg.vmaddr.saturating_add(seg.vmsize));
    }
    for sc in &sections {
        if sc.seg_index < bounds.len() {
            bounds[sc.seg_index].insert(sc.addr);
            bounds[sc.seg_index].insert(sc.end);
        }
    }
    if let Some((foff, fsz)) = func_starts_cmd {
        let vm = le_vm.wrapping_add(foff.wrapping_sub(le_foff));
        if let Some((fbytes, _)) = read_dsc_vm(caches, vm, fsz) {
            let mut cur = text_vm;
            let mut idx = 0usize;
            while idx < fbytes.len() {
                let (d, ni) = read_uleb128(&fbytes, idx);
                idx = ni;
                if d != 0 {
                    cur = cur.wrapping_add(d);
                    bounds[text_idx].insert(cur);
                }
            }
        }
    }

    let mut raw_entries: Vec<(usize, u64, bool, String)> = Vec::new();
    let mut collect_nlist64 = |sym_bytes: &[u8], str_bytes: &[u8]| {
        let cnt = sym_bytes.len() / 16;
        for i in 0..cnt {
            let eb = i * 16;
            let n_strx = le_u32(sym_bytes, eb) as usize;
            let n_type = sym_bytes[eb + 4];
            let n_sect = sym_bytes[eb + 5] as usize;
            let n_val = le_u64(sym_bytes, eb + 8);
            if (n_type & 0xe0) != 0 || (n_type & 0x0e) != 0x0e {
                continue;
            }
            let Some(nm) = read_strtab(str_bytes, n_strx) else {
                continue;
            };
            if should_skip_macho_symbol(nm) {
                continue;
            }
            let seg_idx = n_sect
                .checked_sub(1)
                .and_then(|si| sections.get(si))
                .map(|s| s.seg_index)
                .or_else(|| {
                    segments
                        .iter()
                        .position(|seg| n_val >= seg.vmaddr && n_val < seg.vmaddr + seg.vmsize)
                });
            if let Some(si) = seg_idx {
                if n_val >= segments[si].vmaddr {
                    bounds[si].insert(n_val);
                    raw_entries.push((si, n_val, (n_type & 1) != 0, nm.to_string()));
                }
            }
        }
    };

    if let Some((symoff, nsyms, stroff, strsz)) = symtab_cmd {
        let sym_vm = le_vm.wrapping_add(symoff.wrapping_sub(le_foff));
        let str_vm = le_vm.wrapping_add(stroff.wrapping_sub(le_foff));
        if let (Some((sb, _)), Some((stb, _))) = (
            read_dsc_vm(caches, sym_vm, nsyms * 16),
            read_dsc_vm(caches, str_vm, strsz),
        ) {
            collect_nlist64(&sb, &stb);
        }
    }

    if let Some(ls) = local_syms {
        let vm_off = load_addr.wrapping_sub(base_vm);
        if let Some(&(start_idx, cnt)) = ls
            .entries_by_dylib_off
            .get(&vm_off)
            .or_else(|| ls.entries_by_dylib_off.get(&dylib_foff))
        {
            let s_idx = start_idx as usize;
            let count = cnt as usize;
            if s_idx.saturating_add(count) <= ls.nlist_count && count > 0 {
                let mut sb = vec![0u8; count * 16];
                if ls
                    .file
                    .seek(SeekFrom::Start(ls.nlist_abs_off + (s_idx as u64) * 16))
                    .is_ok()
                    && ls.file.read_exact(&mut sb).is_ok()
                {
                    let mut stb = vec![0u8; ls.str_size];
                    if ls.file.seek(SeekFrom::Start(ls.str_abs_off)).is_ok()
                        && ls.file.read_exact(&mut stb).is_ok()
                    {
                        collect_nlist64(&sb, &stb);
                    }
                }
            }
        }
    }

    if raw_entries.is_empty() {
        return None;
    }

    raw_entries.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(a.1.cmp(&b.1))
            .then(b.2.cmp(&a.2))
            .then(a.3.cmp(&b.3))
    });
    let sorted_bounds: Vec<Vec<u64>> = bounds.into_iter().map(|b| b.into_iter().collect()).collect();
    let mut symbols = Vec::with_capacity(raw_entries.len());
    let mut last_key = None;
    for (si, addr, _ext, nm) in raw_entries {
        if last_key == Some((si, addr)) {
            continue;
        }
        last_key = Some((si, addr));
        let seg_vm = segments[si].vmaddr;
        let seg_end = seg_vm.saturating_add(segments[si].vmsize);
        let bvec = &sorted_bounds[si];
        let pos = bvec.partition_point(|&b| b <= addr);
        let next_b = bvec.get(pos).copied().unwrap_or(seg_end).min(seg_end);
        symbols.push(SymRecord {
            seg_index: si,
            seg_offset: addr - seg_vm,
            size: next_b.saturating_sub(addr),
            name: nm,
        });
    }

    let name = full_path.rsplit('/').next().unwrap_or(full_path).to_string();
    let mut img = ImageSymbols {
        uuid,
        name,
        bundle_id: None,
        segments,
        symbols,
    };
    img.finalize_symbols();
    Some(img)
}

fn read_file_cstr(f: &mut File, off: u64) -> Option<String> {
    f.seek(SeekFrom::Start(off)).ok()?;
    let mut buf = [0u8; 512];
    let n = f.read(&mut buf).ok()?;
    let end = buf[..n].iter().position(|&b| b == 0).unwrap_or(n);
    Some(String::from_utf8_lossy(&buf[..end]).into_owned())
}

#[inline]
fn le_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().unwrap())
}

#[inline]
fn le_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
}
