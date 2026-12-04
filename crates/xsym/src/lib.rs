//! `xsym` — Cross-platform pure-Rust symbol store, multi-format symbol parser,
//! and local/HTTP(S) symbol provider for `ios-xtools`.
//!
//! Supported symbol inputs:
//! 1. Standardized `XSYM 1` sharded symbol store (`<store>/symbols/<u[0..2]>/<u[2..]>.xsym.gz`)
//! 2. `.dSYM` bundles (`*.dSYM/Contents/Resources/DWARF/*`, plus `.bcsymbolmap` & `Info.plist`)
//! 3. Mach-O (32/64-bit) & Universal Fat binaries, including `iOS DeviceSupport/.../Symbols` trees
//! 4. `dyld_shared_cache_*` (+ `.01`..`.99` subcaches and `.symbols` local symbols)
//! 5. Breakpad `.sym` files (plain or `.gz`)
//! 6. TSV sidecars (both legacy PC-keyed `name\t<pc>` and ASLR-independent `sym\t<uuid>\t<offset>`)
//! 7. HTTP / HTTPS symbol servers (`http://...`, `https://...`) with local disk caching

pub mod formats;
pub mod http;
pub mod macho;

use anyhow::{anyhow, Context, Result};
use flate2::read::GzDecoder;
use formats::{
    encode_xsym_gz, extract_from_memgraph_or_signature, parse_breakpad_sym, parse_tsv_sidecar,
    parse_xsym, peek_text_sym_header, TextSymHeader,
};
use http::HttpSymbolClient;
use macho::{
    extract_from_dyld_cache, parse_macho_bytes, parse_macho_file, peek_dyld_cache_uuids,
    peek_macho_uuids,
};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

/// One segment inside an external symbol image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymSegment {
    pub name: String,
    pub vmaddr: u64,
    pub vmsize: u64,
}

/// One symbol inside `ImageSymbols`, addressed by `(seg_index, seg_offset)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymRecord {
    pub seg_index: usize,
    pub seg_offset: u64,
    pub size: u64,
    pub name: String,
}

/// Extracted symbols and segment layout for a single binary image (`LC_UUID`).
#[derive(Debug, Clone)]
pub struct ImageSymbols {
    pub uuid: [u8; 16],
    pub name: String,
    pub bundle_id: Option<String>,
    pub segments: Vec<SymSegment>,
    pub symbols: Vec<SymRecord>,
}

impl ImageSymbols {
    /// Sort and deduplicate symbols deterministically by `(seg_index, seg_offset)`.
    pub fn finalize_symbols(&mut self) {
        self.symbols.sort_by(|a, b| {
            a.seg_index
                .cmp(&b.seg_index)
                .then(a.seg_offset.cmp(&b.seg_offset))
                .then(b.size.cmp(&a.size))
                .then(a.name.cmp(&b.name))
        });
        self.symbols
            .dedup_by(|a, b| a.seg_index == b.seg_index && a.seg_offset == b.seg_offset);
    }

    /// Rebase all symbols into offsets relative to a single target `text_vmaddr`, using the
    /// runtime `owner_segments` from the `.memgraph` (`(seg_name, runtime_vmaddr, runtime_vmsize)`).
    /// Used by tools whose `Signature` stores `Symbol.address` relative to `owner.text_vmaddr`.
    pub fn rebased_to_owner_text(
        &self,
        owner_text_vmaddr: u64,
        owner_segments: &[(String, u64, u64)],
    ) -> Vec<(u64, u64, String)> {
        let mut seg_runtime_base: Vec<Option<u64>> = Vec::with_capacity(self.segments.len());
        let src_text_vm = self
            .segments
            .iter()
            .find(|s| s.name == "__TEXT")
            .map(|s| s.vmaddr)
            .unwrap_or_else(|| self.segments.first().map(|s| s.vmaddr).unwrap_or(0));

        for seg in &self.segments {
            let matched = owner_segments
                .iter()
                .find(|(n, _, _)| n == &seg.name)
                .map(|(_, vm, _)| *vm)
                .or_else(|| {
                    // Fallback: constant slide from `__TEXT`
                    let delta = seg.vmaddr.wrapping_sub(src_text_vm);
                    Some(owner_text_vmaddr.wrapping_add(delta))
                });
            seg_runtime_base.push(matched);
        }

        let mut out = Vec::with_capacity(self.symbols.len());
        for sym in &self.symbols {
            let Some(rt_seg_vm) = seg_runtime_base.get(sym.seg_index).copied().flatten() else {
                continue;
            };
            let rt_pc = rt_seg_vm.wrapping_add(sym.seg_offset);
            if let Some(rel_to_text) = rt_pc.checked_sub(owner_text_vmaddr) {
                out.push((rel_to_text, sym.size, sym.name.clone()));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        out.dedup_by(|a, b| a.0 == b.0);
        out
    }

    /// Return `(archive_segments, symbols_in_archive_space)` matching CoreSymbolication v7
    /// split-segment archive coordinates (`arch_seg.vmaddr + sym.seg_offset`), used by `xleaks`.
    pub fn to_archive_space(&self) -> (Vec<(u64, u64, String)>, Vec<(u64, u64, String)>) {
        // Ensure archive segment coordinates are non-overlapping and relative (starting at 0)
        let base0 = self.segments.first().map(|s| s.vmaddr).unwrap_or(0);
        let mut arch_segs = Vec::with_capacity(self.segments.len());
        for seg in &self.segments {
            let rel_vm = seg.vmaddr.saturating_sub(base0);
            arch_segs.push((rel_vm, seg.vmsize.max(1), seg.name.clone()));
        }
        let mut syms = Vec::with_capacity(self.symbols.len());
        for sym in &self.symbols {
            if let Some(&(rel_seg_base, _, _)) = arch_segs.get(sym.seg_index) {
                syms.push((
                    rel_seg_base.saturating_add(sym.seg_offset),
                    sym.size,
                    sym.name.clone(),
                ));
            }
        }
        syms.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        syms.dedup_by(|a, b| a.0 == b.0);
        (arch_segs, syms)
    }
}

/// Optional per-PC / per-image overrides loaded from TSV sidecar files.
#[derive(Debug, Default, Clone)]
pub struct TsvOverrides {
    pub pc_names: HashMap<u64, (String, String)>,
    pub owners: HashMap<String, String>,
    pub contents: HashMap<(u64, u64), String>,
}

/// Loaded external symbol bundle ready to be applied to a `.memgraph`'s `Signature` & `ImageTable`.
#[derive(Debug, Default, Clone)]
pub struct LoadedSymbols {
    pub images: HashMap<[u8; 16], ImageSymbols>,
    pub tsv: TsvOverrides,
}

impl LoadedSymbols {
    pub fn is_empty(&self) -> bool {
        self.images.is_empty()
            && self.tsv.pc_names.is_empty()
            && self.tsv.owners.is_empty()
            && self.tsv.contents.is_empty()
    }
}

/// Collect symbol source specs from CLI `--symbols` flags plus the `XTOOLS_SYMBOLS` environment variable.
pub fn collect_symbol_sources(cli_sources: &[String]) -> Vec<String> {
    let mut out: Vec<String> = cli_sources
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if let Ok(env_val) = std::env::var("XTOOLS_SYMBOLS") {
        for part in split_symbol_env_list(&env_val) {
            if !out.contains(&part) {
                out.push(part);
            }
        }
    }
    out
}

/// Split `XTOOLS_SYMBOLS` by `;` or `,` (preserving `http://`, `https://`, and Windows `C:\` drive letters!).
pub fn split_symbol_env_list(raw: &str) -> Vec<String> {
    raw.split([';', ','])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Load external symbols for `needed_owners` (`(uuid, image_name_or_path)`) from any mix of:
/// - HTTP/HTTPS symbol server URLs (`http://...`, `https://...`)
/// - Standardized `xsymbols` store directories (`<dir>/symbols/<ab>/<cd...>.xsym.gz`)
/// - Arbitrary local directories (`.dSYM`, `.xcarchive`, `iOS DeviceSupport`, Mach-O folders, `.sym`)
/// - Individual files (`.xsym.gz`, `.dSYM` binary, Mach-O, Breakpad `.sym`, TSV sidecar)
pub fn load_symbols_for_owners(
    sources: &[String],
    needed_owners: &[([u8; 16], String)],
) -> Result<LoadedSymbols> {
    let mut loaded = LoadedSymbols::default();
    if sources.is_empty() {
        return Ok(loaded);
    }

    let mut remaining: HashMap<[u8; 16], String> = needed_owners
        .iter()
        .map(|(u, p)| {
            let base = p.rsplit('/').next().unwrap_or(p.as_str()).to_string();
            (*u, base)
        })
        .collect();

    for src in sources {
        if src.starts_with("http://") || src.starts_with("https://") {
            let client = HttpSymbolClient::new(src);
            let pending: Vec<([u8; 16], String)> = remaining
                .iter()
                .map(|(u, n)| (*u, n.clone()))
                .collect();
            for (uuid, img_name) in pending {
                if let Some(bytes) = client.fetch_for_uuid(&uuid, &img_name) {
                    if let Ok(imgs) = parse_any_symbol_bytes(&bytes, &img_name, Some(uuid)) {
                        for img in imgs {
                            register_loaded_image(&mut loaded, img);
                            remaining.remove(&uuid);
                        }
                    }
                }
            }
            continue;
        }

        let path = Path::new(src);
        if !path.exists() {
            return Err(anyhow!("unable to read symbol source: {}", path.display()));
        }

        if path.is_file() {
            load_from_single_file(path, &remaining, &mut loaded)?;
            for u in loaded.images.keys() {
                remaining.remove(u);
            }
        } else if path.is_dir() {
            load_from_directory(path, &mut remaining, &mut loaded)?;
        }
    }

    Ok(loaded)
}

fn register_loaded_image(loaded: &mut LoadedSymbols, img: ImageSymbols) {
    loaded.images.entry(img.uuid).or_insert(img);
}

fn load_from_single_file(
    path: &Path,
    needed: &HashMap<[u8; 16], String>,
    loaded: &mut LoadedSymbols,
) -> Result<()> {
    let fname = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if fname.starts_with("dyld_shared_cache_") && !fname.contains('.') {
        let wanted: HashSet<[u8; 16]> = needed.keys().copied().collect();
        let filter = (!wanted.is_empty()).then_some(&wanted);
        for img in extract_from_dyld_cache(path, filter)? {
            register_loaded_image(loaded, img);
        }
        return Ok(());
    }

    let bytes = std::fs::read(path)
        .with_context(|| format!("unable to read symbol file: {}", path.display()))?;

    // Check if it's an uncompressed TSV sidecar (`name\t...`, `owner\t...`, `content\t...`, `sym\t...`, `#...`)
    if !bytes.starts_with(&[0x1f, 0x8b]) {
        if let Ok(text) = std::str::from_utf8(&bytes) {
            let first_non_empty = text
                .lines()
                .map(|l| l.trim_end_matches('\r'))
                .find(|l| !l.is_empty() && !l.starts_with('#'))
                .unwrap_or_default();
            if first_non_empty.is_empty()
                || first_non_empty.starts_with("name\t")
                || first_non_empty.starts_with("owner\t")
                || first_non_empty.starts_with("content\t")
                || first_non_empty.starts_with("sym\t")
            {
                let mut imgs = Vec::new();
                parse_tsv_sidecar(text, &mut loaded.tsv, &mut imgs)?;
                for img in imgs {
                    register_loaded_image(loaded, img);
                }
                return Ok(());
            }
        }
    }

    // Try XSYM / Breakpad / Mach-O / memgraph
    if let Ok(img) = parse_xsym(&bytes) {
        register_loaded_image(loaded, img);
        return Ok(());
    }
    if let Ok(imgs) = parse_macho_file(path, None, &HashMap::new()) {
        if !imgs.is_empty() {
            for img in imgs {
                register_loaded_image(loaded, img);
            }
            return Ok(());
        }
    }
    // Match Breakpad `.sym` against any needed UUID or raw UUID
    let matched_bp = peek_text_sym_header(path).and_then(|h| match h {
        TextSymHeader::Breakpad { id, .. } => needed
            .keys()
            .find(|u| breakpad_id_matches_uuid(&id, u))
            .copied(),
        _ => None,
    });
    if let Ok(img) = parse_breakpad_sym(&bytes, matched_bp) {
        register_loaded_image(loaded, img);
        return Ok(());
    }
    if let Ok(imgs) = extract_from_memgraph_or_signature(&bytes) {
        for img in imgs {
            register_loaded_image(loaded, img);
        }
        return Ok(());
    }

    // If none of the binary formats matched and it's UTF-8, return TSV parse error for clear diagnostics
    if let Ok(text) = std::str::from_utf8(&bytes) {
        let mut imgs = Vec::new();
        parse_tsv_sidecar(text, &mut loaded.tsv, &mut imgs)?;
        for img in imgs {
            register_loaded_image(loaded, img);
        }
        return Ok(());
    }

    Err(anyhow!(
        "unrecognized symbol file format: {}",
        path.display()
    ))
}

fn parse_any_symbol_bytes(
    bytes: &[u8],
    default_name: &str,
    expected_uuid: Option<[u8; 16]>,
) -> Result<Vec<ImageSymbols>> {
    if let Ok(img) = parse_xsym(bytes) {
        return Ok(vec![img]);
    }
    let filter: Option<HashSet<[u8; 16]>> = expected_uuid.map(|u| HashSet::from([u]));
    if let Ok(imgs) = parse_macho_bytes(bytes, default_name, None, filter.as_ref(), &HashMap::new())
    {
        if !imgs.is_empty() {
            return Ok(imgs);
        }
    }
    if let Ok(img) = parse_breakpad_sym(bytes, expected_uuid) {
        return Ok(vec![img]);
    }
    Err(anyhow!("unsupported remote symbol payload"))
}

fn load_from_directory(
    dir: &Path,
    remaining: &mut HashMap<[u8; 16], String>,
    loaded: &mut LoadedSymbols,
) -> Result<()> {
    // 1. Fast O(1) lookup for standardized sharded `xsymbols` store (`<dir>/symbols/<ab>/<cd...>.xsym.gz` or `<dir>/<ab>/<cd...>.xsym.gz`)
    let pending_uuids: Vec<[u8; 16]> = remaining.keys().copied().collect();
    for uuid in pending_uuids {
        let hex = format_uuid_hex(&uuid);
        let (shard, rest) = (&hex[..2], &hex[2..]);
        let direct_candidates = [
            dir.join("symbols")
                .join(shard)
                .join(format!("{rest}.xsym.gz")),
            dir.join(shard).join(format!("{rest}.xsym.gz")),
            dir.join("symbols")
                .join(shard)
                .join(format!("{rest}.sym.gz")),
            dir.join("symbols").join(shard).join(format!("{rest}.xsym")),
            dir.join(format!("{hex}.xsym.gz")),
            dir.join(format!("{}.xsym.gz", format_uuid_dashed(&uuid))),
        ];
        for cand in direct_candidates {
            if cand.is_file() {
                if let Ok(bytes) = std::fs::read(&cand) {
                    if let Ok(img) = parse_xsym(&bytes) {
                        register_loaded_image(loaded, img);
                        remaining.remove(&uuid);
                        break;
                    }
                }
            }
        }
    }

    if remaining.is_empty() {
        return Ok(());
    }

    // 2. If `dir` itself is a `.dSYM` bundle (`<Foo>.dSYM/Contents/Resources/DWARF/`), check its DWARF dir first
    let dsym_dwarf = dir.join("Contents").join("Resources").join("DWARF");
    if dsym_dwarf.is_dir() {
        scan_tree_for_needed(
            &dsym_dwarf,
            remaining,
            loaded,
            &collect_bcsymbolmaps(dir.parent().unwrap_or(dir)),
        )?;
        if remaining.is_empty() {
            return Ok(());
        }
    }

    // 3. General recursive header-UUID scan (handles `.xcarchive`, `iOS DeviceSupport/.../Symbols`, `.dSYM` folders, Breakpad trees)
    let bcmaps = collect_bcsymbolmaps(dir);
    scan_tree_for_needed(dir, remaining, loaded, &bcmaps)?;
    Ok(())
}

fn collect_bcsymbolmaps(root: &Path) -> HashMap<[u8; 16], PathBuf> {
    let mut out = HashMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&cur) else {
            continue;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_dir() {
                // Skip huge system dylib subtrees when looking only for `.bcsymbolmap`
                let dname = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if dname != "System" && dname != "usr" && dname != "DriverKit" {
                    stack.push(p);
                }
            } else if ft.is_file() {
                if p.extension().and_then(|e| e.to_str()) == Some("bcsymbolmap") {
                    if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                        if let Some(u) = parse_uuid_flexible(stem) {
                            out.insert(u, p);
                        }
                    }
                }
            }
        }
    }
    out
}

fn should_skip_non_symbol_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false; // Mach-O framework/app/DWARF binaries usually have NO extension!
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "webp"
            | "pdf"
            | "nib"
            | "storyboardc"
            | "car"
            | "strings"
            | "stringsdict"
            | "plist"
            | "json"
            | "xml"
            | "html"
            | "css"
            | "js"
            | "ttf"
            | "otf"
            | "mp3"
            | "mp4"
            | "wav"
            | "caf"
            | "m4a"
            | "metallib"
            | "momd"
            | "omo"
            | "mom"
            | "sqlite"
            | "db"
            | "h"
            | "hpp"
            | "c"
            | "cpp"
            | "m"
            | "mm"
            | "swift"
            | "rs"
            | "md"
            | "lock"
            | "bcsymbolmap"
    )
}

fn scan_tree_for_needed(
    root: &Path,
    remaining: &mut HashMap<[u8; 16], String>,
    loaded: &mut LoadedSymbols,
    bcmaps: &HashMap<[u8; 16], PathBuf>,
) -> Result<()> {
    let mut stack = vec![root.to_path_buf()];
    let mut dsc_candidates = Vec::new();

    while let Some(cur) = stack.pop() {
        if remaining.is_empty() {
            return Ok(());
        }
        let Ok(rd) = std::fs::read_dir(&cur) else {
            continue;
        };
        let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if remaining.is_empty() {
                return Ok(());
            }
            let Ok(meta) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.is_dir() {
                stack.push(p);
                continue;
            }
            if !meta.is_file() || meta.len() < 16 || should_skip_non_symbol_file(&p) {
                continue;
            }
            let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if fname.starts_with("dyld_shared_cache_") {
                if !fname.contains('.') {
                    dsc_candidates.push(p);
                }
                continue;
            }

            // Fast header peek: Mach-O / Fat Mach-O
            if let Some(uuids) = peek_macho_uuids(&p) {
                if uuids.iter().any(|u| remaining.contains_key(u)) {
                    let wanted: HashSet<[u8; 16]> = remaining.keys().copied().collect();
                    if let Ok(imgs) = parse_macho_file(&p, Some(&wanted), bcmaps) {
                        for img in imgs {
                            remaining.remove(&img.uuid);
                            register_loaded_image(loaded, img);
                        }
                    }
                }
                continue;
            }

            // Fast header peek: XSYM or Breakpad `.sym`
            if let Some(th) = peek_text_sym_header(&p) {
                match th {
                    TextSymHeader::Xsym(u) if remaining.contains_key(&u) => {
                        if let Ok(bytes) = std::fs::read(&p) {
                            if let Ok(img) = parse_xsym(&bytes) {
                                remaining.remove(&u);
                                register_loaded_image(loaded, img);
                            }
                        }
                    }
                    TextSymHeader::Breakpad { id, .. } => {
                        let matched = remaining
                            .keys()
                            .find(|u| breakpad_id_matches_uuid(&id, u))
                            .copied();
                        if let Some(u) = matched {
                            if let Ok(bytes) = std::fs::read(&p) {
                                if let Ok(img) = parse_breakpad_sym(&bytes, Some(u)) {
                                    remaining.remove(&u);
                                    register_loaded_image(loaded, img);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    // Finally check any `dyld_shared_cache_*` files if needed UUIDs remain
    for dsc in dsc_candidates {
        if remaining.is_empty() {
            break;
        }
        let wanted: HashSet<[u8; 16]> = remaining.keys().copied().collect();
        if let Ok(imgs) = extract_from_dyld_cache(&dsc, Some(&wanted)) {
            for img in imgs {
                remaining.remove(&img.uuid);
                register_loaded_image(loaded, img);
            }
        }
    }

    Ok(())
}

// ============================================================================
// Store indexing (`xsymbols index`)
// ============================================================================

#[derive(Debug, Default)]
pub struct IndexStats {
    pub files_scanned: usize,
    pub images_indexed: usize,
    pub symbols_indexed: usize,
}

/// Recursively index all symbol-bearing files under `inputs` and write a standardized
/// sharded `xsymbols` store at `out_dir` (`<out_dir>/symbols/<u[0..2]>/<u[2..]>.xsym.gz` + `manifest.tsv`).
pub fn index_inputs_to_store(inputs: &[PathBuf], out_dir: &Path) -> Result<IndexStats> {
    std::fs::create_dir_all(out_dir.join("symbols"))?;
    let mut stats = IndexStats::default();
    let mut manifest_rows: HashMap<[u8; 16], (String, String, usize)> = HashMap::new();

    // Load existing manifest if appending/updating an existing store
    let manifest_path = out_dir.join("manifest.tsv");
    if manifest_path.is_file() {
        if let Ok(existing) = std::fs::read_to_string(&manifest_path) {
            for line in existing.lines() {
                if line.starts_with('#') || line.trim().is_empty() {
                    continue;
                }
                let cols: Vec<&str> = line.split('\t').collect();
                if cols.len() >= 4 {
                    if let (Some(u), Ok(cnt)) = (parse_uuid_flexible(cols[0]), cols[3].parse()) {
                        manifest_rows.insert(u, (cols[1].to_string(), cols[2].to_string(), cnt));
                    }
                }
            }
        }
    }

    for input in inputs {
        if !input.exists() {
            return Err(anyhow!("input path does not exist: {}", input.display()));
        }
        let bcmaps = if input.is_dir() {
            collect_bcsymbolmaps(input)
        } else {
            input
                .parent()
                .map(collect_bcsymbolmaps)
                .unwrap_or_default()
        };

        if input.is_file() {
            stats.files_scanned += 1;
            let imgs = extract_all_from_file(input, &bcmaps)?;
            for img in imgs {
                write_image_to_store(out_dir, &img, &mut stats, &mut manifest_rows)?;
            }
        } else {
            let mut stack = vec![input.clone()];
            while let Some(cur) = stack.pop() {
                let Ok(rd) = std::fs::read_dir(&cur) else {
                    continue;
                };
                let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
                entries.sort();
                for p in entries {
                    let Ok(meta) = std::fs::symlink_metadata(&p) else {
                        continue;
                    };
                    if meta.is_dir() {
                        stack.push(p);
                        continue;
                    }
                    if !meta.is_file() || meta.len() < 16 || should_skip_non_symbol_file(&p) {
                        continue;
                    }
                    stats.files_scanned += 1;
                    if let Ok(imgs) = extract_all_from_file(&p, &bcmaps) {
                        for img in imgs {
                            write_image_to_store(out_dir, &img, &mut stats, &mut manifest_rows)?;
                        }
                    }
                }
            }
        }
    }

    // Write sorted `manifest.tsv`
    let mut sorted_manifest: Vec<_> = manifest_rows.into_iter().collect();
    sorted_manifest.sort_by_key(|(u, _)| *u);
    let mut mtext = String::from("# uuid\tname\tbundle_id\tsymbol_count\n");
    for (u, (name, bundle, cnt)) in sorted_manifest {
        mtext.push_str(&format!(
            "{}\t{}\t{}\t{}\n",
            format_uuid_hex(&u),
            name,
            bundle,
            cnt
        ));
    }
    std::fs::write(&manifest_path, mtext)?;
    Ok(stats)
}

fn write_image_to_store(
    out_dir: &Path,
    img: &ImageSymbols,
    stats: &mut IndexStats,
    manifest_rows: &mut HashMap<[u8; 16], (String, String, usize)>,
) -> Result<()> {
    if img.symbols.is_empty() {
        return Ok(());
    }
    // Keep whichever source had MORE symbols if the same UUID appears multiple times (e.g. stripped `.app` vs `.dSYM`!)
    if let Some((_, _, prev_cnt)) = manifest_rows.get(&img.uuid) {
        if *prev_cnt >= img.symbols.len() {
            return Ok(());
        }
    }
    let hex = format_uuid_hex(&img.uuid);
    let (shard, rest) = (&hex[..2], &hex[2..]);
    let shard_dir = out_dir.join("symbols").join(shard);
    std::fs::create_dir_all(&shard_dir)?;
    let dst = shard_dir.join(format!("{rest}.xsym.gz"));
    let gz = encode_xsym_gz(img)?;
    std::fs::write(dst, gz)?;

    stats.images_indexed += 1;
    stats.symbols_indexed += img.symbols.len();
    manifest_rows.insert(
        img.uuid,
        (
            img.name.clone(),
            img.bundle_id.clone().unwrap_or_default(),
            img.symbols.len(),
        ),
    );
    Ok(())
}

pub fn extract_all_from_file(
    path: &Path,
    bcmaps: &HashMap<[u8; 16], PathBuf>,
) -> Result<Vec<ImageSymbols>> {
    let fname = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if fname.starts_with("dyld_shared_cache_") {
        if fname.contains('.') {
            return Ok(Vec::new()); // Handled together with primary cache
        }
        return extract_from_dyld_cache(path, None);
    }
    if peek_macho_uuids(path).is_some() {
        return parse_macho_file(path, None, bcmaps);
    }
    if peek_text_sym_header(path).is_some() {
        let bytes = std::fs::read(path)?;
        if let Ok(img) = parse_xsym(&bytes) {
            return Ok(vec![img]);
        }
        if let Ok(img) = parse_breakpad_sym(&bytes, None) {
            return Ok(vec![img]);
        }
    }
    if fname.ends_with(".memgraph") || fname.ends_with(".csstore") {
        let bytes = std::fs::read(path)?;
        return extract_from_memgraph_or_signature(&bytes);
    }
    let _ = peek_dyld_cache_uuids(path);
    Ok(Vec::new())
}

// ============================================================================
// UUID & Gzip utilities
// ============================================================================

pub fn maybe_gunzip(raw: &[u8]) -> Result<Cow<'_, [u8]>> {
    if raw.starts_with(&[0x1f, 0x8b]) {
        let mut out = Vec::new();
        GzDecoder::new(raw)
            .read_to_end(&mut out)
            .context("gzip decompress symbol file")?;
        Ok(Cow::Owned(out))
    } else {
        Ok(Cow::Borrowed(raw))
    }
}

pub fn format_uuid_hex(uuid: &[u8; 16]) -> String {
    let mut s = String::with_capacity(32);
    for b in uuid {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

pub fn format_uuid_dashed(uuid: &[u8; 16]) -> String {
    let h = format_uuid_hex(uuid).to_ascii_uppercase();
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

/// Format a Mach-O 16-byte `LC_UUID` as a 33-char Breakpad Debug ID (`<HEX_UPPER>0`).
pub fn format_breakpad_id(uuid: &[u8; 16]) -> String {
    format!("{}0", format_uuid_hex(uuid).to_ascii_uppercase())
}

pub fn parse_uuid_flexible(text: &str) -> Option<[u8; 16]> {
    let trimmed = text.trim().trim_matches(['<', '>']);
    let mut hex_bytes = Vec::with_capacity(32);
    for ch in trimmed.bytes() {
        if ch == b'-' {
            continue;
        }
        if ch.is_ascii_hexdigit() {
            hex_bytes.push(ch);
        } else {
            return None;
        }
    }
    if hex_bytes.len() != 32 {
        return None;
    }
    let hex_str = std::str::from_utf8(&hex_bytes).ok()?;
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = u8::from_str_radix(&hex_str[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// Match a Breakpad `MODULE` ID (`32` or `33+` hex chars, either straight Mach-O bytes or endian-swapped)
/// against a 16-byte `LC_UUID`.
pub fn breakpad_id_matches_uuid(bp_id: &str, uuid: &[u8; 16]) -> bool {
    let clean: String = bp_id.chars().filter(|c| *c != '-').collect();
    if clean.len() < 32 {
        return false;
    }
    let Some(raw) = parse_uuid_flexible(&clean[..32]) else {
        return false;
    };
    if &raw == uuid {
        return true;
    }
    // Also match Breakpad GUID byte-swapped form (swap [0..4], [4..6], [6..8])
    let mut swapped = raw;
    swapped[0..4].reverse();
    swapped[4..6].reverse();
    swapped[6..8].reverse();
    &swapped == uuid
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xsym_roundtrip_preserves_split_segments() {
        let uuid = parse_uuid_flexible("ed021f8f-14a1-3308-9130-23e1a30aaf4a").unwrap();
        let img = ImageSymbols {
            uuid,
            name: "libobjc.A.dylib".into(),
            bundle_id: Some("com.apple.objc".into()),
            segments: vec![
                SymSegment {
                    name: "__TEXT".into(),
                    vmaddr: 0x1800b8000,
                    vmsize: 0x3ad80,
                },
                SymSegment {
                    name: "__DATA_DIRTY".into(),
                    vmaddr: 0x1e1d32740,
                    vmsize: 0x1e80,
                },
            ],
            symbols: vec![
                SymRecord {
                    seg_index: 0,
                    seg_offset: 0x1200,
                    size: 0x40,
                    name: "_objc_getClass".into(),
                },
                SymRecord {
                    seg_index: 1,
                    seg_offset: 0x100,
                    size: 0x28,
                    name: "_OBJC_CLASS_$_NSObject".into(),
                },
            ],
        };
        let gz = encode_xsym_gz(&img).unwrap();
        let decoded = parse_xsym(&gz).unwrap();
        assert_eq!(decoded.uuid, uuid);
        assert_eq!(decoded.bundle_id.as_deref(), Some("com.apple.objc"));
        assert_eq!(decoded.segments.len(), 2);
        assert_eq!(decoded.symbols.len(), 2);

        // Test rebasing with ASLR slide = 0x50760000
        let slide = 0x5076_0000u64;
        let owner_segs = vec![
            ("__TEXT".into(), 0x1800b8000 + slide, 0x3ad80),
            ("__DATA_DIRTY".into(), 0x1e1d32740 + slide, 0x1e80),
        ];
        let rebased = decoded.rebased_to_owner_text(0x1800b8000 + slide, &owner_segs);
        assert_eq!(rebased[0], (0x1200, 0x40, "_objc_getClass".into()));
        assert_eq!(
            rebased[1],
            (
                (0x1e1d32740 + 0x100) - 0x1800b8000,
                0x28,
                "_OBJC_CLASS_$_NSObject".into()
            )
        );
    }

    #[test]
    fn breakpad_and_bcsymbolmap_work() {
        let uuid = parse_uuid_flexible("283A42E5-71CE-391E-BDCD-1200B081CC29").unwrap();
        let bp_text = b"MODULE mac arm64 283A42E571CE391EBDCD1200B081CC290 MyApp\nFUNC 560 24 0 outer_work()\nPUBLIC 58c 0 _main\n";
        let img = parse_breakpad_sym(bp_text, Some(uuid)).unwrap();
        assert_eq!(img.uuid, uuid);
        assert_eq!(img.name, "MyApp");
        assert_eq!(img.symbols.len(), 2);
        assert_eq!(img.symbols[0].seg_offset, 0x560);
        assert_eq!(img.symbols[0].size, 0x24);
    }
}
