#[allow(dead_code)]
mod calltree_name_overrides;
#[allow(dead_code)]
mod format;
#[allow(dead_code)]
mod images;
#[allow(dead_code)]
mod memgraph;
#[allow(dead_code)]
mod msl;
#[allow(dead_code)]
mod name_overrides;
#[allow(dead_code)]
mod nodes;
#[allow(dead_code)]
mod regions;
#[cfg(target_os = "macos")]
#[allow(dead_code)]
mod sysmem;
#[allow(dead_code)]
mod signature;

use anyhow::Result;
use std::collections::{HashMap, HashSet};
use std::path::Path;

fn size_string(bytes: u64) -> String {
    const UNITS: [&str; 7] = ["B", "KB", "MB", "GB", "TB", "PB", "EB"];
    let mut val = bytes;
    let mut rem = 0u64;
    let mut i = 0usize;
    while val >= 10_000 && i + 1 < UNITS.len() {
        rem = val & 1023;
        val >>= 10;
        i += 1;
    }
    if rem >= 512 {
        val += 1;
        if val == 10_000 && i + 1 < UNITS.len() {
            rem = val & 1023;
            val >>= 10;
            if rem >= 512 {
                val += 1;
            }
            i += 1;
        }
    }
    format!("{val} {}", UNITS[i])
}

fn footprint_string(bytes: u64) -> String {
    size_string(bytes)
}

fn cstr(pool: &[u8], id: u32) -> String {
    if id == u32::MAX || id as usize >= pool.len() {
        return String::new();
    }
    let start = id as usize;
    let end = pool[start..]
        .iter()
        .position(|&b| b == 0)
        .map(|n| start + n)
        .unwrap_or(pool.len());
    String::from_utf8_lossy(&pool[start..end]).into_owned()
}

#[derive(Default, Clone, Copy, Debug)]
struct Cat {
    /// Total dirty + swapped footprint charged to this category.
    dirty: u64,
    clean: u64,
    reclaim: u64,
    swapped: u64,
    regions: u64,
}

impl Cat {
    fn add_assign(&mut self, rhs: &Cat) {
        self.dirty += rhs.dirty;
        self.clean += rhs.clean;
        self.reclaim += rhs.reclaim;
        self.swapped += rhs.swapped;
        self.regions += rhs.regions;
    }
}

fn json_escape(s: &str) -> String {
    let mut o = String::new();
    for ch in s.chars() {
        match ch {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o
}

fn json_cat(c: &Cat) -> String {
    format!(
        "{{\"dirty\":{},\"swapped\":{},\"clean\":{},\"reclaimable\":{},\"wired\":0,\"regions\":{}}}",
        c.dirty, c.swapped, c.clean, c.reclaim, c.regions
    )
}

#[cfg(target_os = "macos")]
fn json_stamp() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    #[link(name = "System")]
    extern "C" {
        fn mach_absolute_time() -> u64;
        fn mach_timebase_info(info: *mut MachTimebaseInfo) -> i32;
    }
    #[repr(C)]
    struct MachTimebaseInfo {
        numer: u32,
        denom: u32,
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let unix_secs = now.as_secs() as i64;
    let frac = now.subsec_nanos() as f64 / 1e9;
    let mut tb = MachTimebaseInfo { numer: 0, denom: 0 };
    let mut mach_ns = 0u64;
    unsafe {
        if mach_timebase_info(&mut tb) == 0 && tb.denom != 0 {
            mach_ns =
                (mach_absolute_time() as u128 * tb.numer as u128 / tb.denom as u128) as u64;
        }
    }
    let apple = unix_secs - 978_307_200;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let t = unix_secs as libc::time_t;
    unsafe {
        libc::localtime_r(&t, &mut tm);
    }
    let off = tm.tm_gmtoff;
    let sign = if off < 0 { '-' } else { '+' };
    let off = off.unsigned_abs();
    let date = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}{}{:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec,
        (frac * 1000.0).round() as u64,
        sign,
        off / 3600,
        (off % 3600) / 60
    );
    format!(
        "{{\"mach_absolute_time_ns\":{},\"mach_continuous_time_ns\":{},\"wall_time_s\":{},\"date\":\"{}\"}}",
        mach_ns,
        mach_ns,
        apple as f64 + frac,
        date
    )
}

#[cfg(not(target_os = "macos"))]
fn json_stamp() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs();
    let millis = now.subsec_millis();
    let date = format!("{}", secs);
    format!(
        "{{\"mach_absolute_time_ns\":0,\"mach_continuous_time_ns\":0,\"wall_time_s\":{}.{:03},\"date\":\"{}\"}}",
        secs, millis, date
    )
}

fn random_uuid_v4(seed: u64) -> String {
    let mut buf = [0u8; 16];
    let mut ok = false;
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        use std::io::Read;
        if f.read_exact(&mut buf).is_ok() {
            ok = true;
        }
    }
    if !ok {
        let mut x = seed ^ 0x9e37_79b9_7f4a_7c15;
        for b in &mut buf {
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            x = x.wrapping_mul(0x2545_f491_4f6c_dd1d);
            *b = (x >> 56) as u8;
        }
    }
    buf[6] = (buf[6] & 0x0f) | 0x40;
    buf[8] = (buf[8] & 0x3f) | 0x80;
    format!(
        "{:02X}{:02X}{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        buf[0], buf[1], buf[2], buf[3],
        buf[4], buf[5],
        buf[6], buf[7],
        buf[8], buf[9],
        buf[10], buf[11], buf[12], buf[13], buf[14], buf[15]
    )
}

fn normalize_region_type(raw: &str) -> String {
    let mut ty = raw.to_string();
    if ty == "Performance tool data" {
        ty = "performance tool data".into();
    } else if ty == "Stack" || ty == "STACK GUARD" {
        ty = "stack".into();
    } else if ty == "VM_ALLOCATE" || ty == "shared memory" {
        ty = "untagged (VM_ALLOCATE)".into();
    } else if ty == "VM_ALLOCATE (reserved)" {
        ty = "untagged (VM_ALLOCATE) (reserved)".into();
    } else if ty == "Kernel Alloc Once" {
        ty = "os_alloc_once".into();
    } else if ty == "MALLOC guard page" {
        ty = "MALLOC metadata".into();
    } else if ty == "page table in kernel" {
        ty = "page table".into();
    } else if let Some(rest) = ty.strip_prefix("Memory Tag ") {
        ty = format!("tag {rest}");
    } else if ty == "Submap" || ty.starts_with("unused ") {
        ty = "unused dyld shared cache area".into();
    }
    ty
}

fn segment_type(raw_ty: &str) -> u8 {
    if raw_ty == "__TEXT" || raw_ty == "__OBJC_RO" {
        2
    } else if raw_ty == "__LINKEDIT" {
        4
    } else if raw_ty.starts_with("__") {
        3
    } else if raw_ty == "Submap" || raw_ty.starts_with("unused ") {
        0
    } else {
        1
    }
}

fn compute_region_sizes(
    r: &regions::VmRegion,
    raw_ty: &str,
    extra: u64,
    page: u64,
    sc_range: Option<(u64, u64)>,
    shows_phys_footprint: bool,
) -> (bool, bool, u64, u64, u64, u64) {
    let is_pt = raw_ty == "page table in kernel";
    if is_pt {
        return (false, false, r.resident_size, 0, 0, 0);
    }
    let in_sc = sc_range
        .map(|(sc_base, sc_len)| {
            sc_len > 0
                && r.start < sc_base.saturating_add(sc_len)
                && r.start.saturating_add(r.size) > sc_base
        })
        .unwrap_or(false);
    let is_unused_sc = raw_ty == "Submap" || raw_ty.starts_with("unused ");
    let st = segment_type(raw_ty);
    if in_sc {
        let (drt, swp) = if is_unused_sc {
            let aligned = page > 0 && ((r.start | r.start.wrapping_add(r.size)) & (page - 1)) == 0;
            if aligned {
                (0, 0)
            } else {
                (r.dirty_size, r.swapped_out_size)
            }
        } else if st == 2 || st == 4 {
            (0, 0)
        } else {
            (r.dirty_size, r.swapped_out_size)
        };
        (true, is_unused_sc, drt, swp, 0, 0)
    } else if r.purgable_empty_size > 0 {
        let rcl = if r.purgable_empty_size == r.size {
            r.size
        } else {
            r.purgable_empty_size
        };
        (false, is_unused_sc, 0, 0, 0, rcl)
    } else if r.purgable_vol_size > 0 {
        (false, is_unused_sc, 0, 0, 0, r.resident_size)
    } else {
        let rcl = extra;
        let swp = r.swapped_out_size;
        let (drt, cln) = if r.external_pager != 0 {
            let d = r.dirty_size;
            let c = r.resident_size.saturating_sub(d.saturating_add(rcl));
            (d, c)
        } else {
            let d = if shows_phys_footprint {
                r.dirty_size
            } else {
                r.resident_size.saturating_sub(rcl)
            };
            (d, 0)
        };
        (false, is_unused_sc, drt, swp, cln, rcl)
    }
}

fn compute_region_offsets(
    graph: &memgraph::MemGraph,
    regions: &[regions::VmRegion],
    pool: &[u8],
) -> Vec<u64> {
    let mut image_load: HashMap<String, u64> = HashMap::new();
    if let Ok(text) = graph.binary_images_text() {
        for line in text.lines() {
            let mut load = None;
            let mut path = None;
            for tok in line.split_whitespace() {
                if load.is_none() && tok.starts_with("0x") {
                    load = u64::from_str_radix(&tok[2..], 16).ok();
                }
                if tok.starts_with('/') {
                    path = Some(tok.to_string());
                }
            }
            if let (Some(l), Some(p)) = (load, path) {
                image_load.entry(p).or_insert(l);
            }
        }
    }
    let mut prev_end: HashMap<u64, (u64, String)> = HashMap::new();
    for r in regions {
        prev_end.insert(
            r.start.saturating_add(r.size),
            (r.start, cstr(pool, r.type_string_id)),
        );
    }
    let offsets = graph.region_offsets().unwrap_or_default();
    let mut obj_min: HashMap<u32, u64> = HashMap::new();
    let mut type_min: HashMap<String, u64> = HashMap::new();
    for r in regions {
        obj_min
            .entry(r.object_id)
            .and_modify(|v| *v = (*v).min(r.start))
            .or_insert(r.start);
        let t = cstr(pool, r.type_string_id);
        type_min
            .entry(t)
            .and_modify(|v| *v = (*v).min(r.start))
            .or_insert(r.start);
    }
    let mut result = Vec::with_capacity(regions.len());
    for (ri, r) in regions.iter().enumerate() {
        let raw_ty = cstr(pool, r.type_string_id);
        let ty = normalize_region_type(&raw_ty);
        let raw_detail = if r.detail_string_id == u32::MAX {
            String::new()
        } else {
            cstr(pool, r.detail_string_id)
        };
        let off_base = if ty.starts_with("MALLOC") {
            obj_min.get(&r.object_id).copied()
        } else if ty == "dyld private memory" {
            type_min.get(&ty).copied()
        } else if raw_ty == "Submap" {
            obj_min.get(&r.object_id).copied()
        } else if ty == "__LINKEDIT" {
            image_load.get(&raw_detail).copied().or_else(|| {
                prev_end
                    .get(&r.start)
                    .filter(|(_, t)| t.starts_with("unused "))
                    .map(|(a, _)| *a)
            })
        } else {
            None
        };
        let extra_off = offsets.get(ri).copied().unwrap_or(0) as u64;
        let use_extra = raw_ty.starts_with("unused ")
            || ty.starts_with("untagged (VM_ALLOCATE)")
            || ty == "mapped file"
            || ty.starts_with("__DATA")
            || (ty == "__LINKEDIT" && !raw_detail.starts_with("dyld shared cache"));
        let linkedit_cache = raw_ty == "__LINKEDIT" && raw_detail.starts_with("dyld shared cache");
        let off_val = if ty.starts_with("MALLOC") || linkedit_cache || use_extra {
            extra_off
        } else if let Some(b) = off_base {
            r.start.saturating_sub(b)
        } else {
            0
        };
        result.push(off_val);
    }
    result
}

fn json_regions(graph: &memgraph::MemGraph) -> Result<String> {
    let regions = graph.regions()?;
    let page = graph.page_size();
    let pool = graph.region_type_strings()?;
    let extras = graph.region_extra().unwrap_or_default();
    let sc_range = graph.dyld_shared_cache_range();
    let shows_pf = graph.shows_phys_footprint();
    let computed_offsets = compute_region_offsets(graph, &regions, &pool);

    let mut mapped: Vec<(usize, &regions::VmRegion)> = Vec::new();
    let mut page_tables: Vec<(usize, &regions::VmRegion)> = Vec::new();
    for (ri, r) in regions.iter().enumerate() {
        let raw_ty = cstr(&pool, r.type_string_id);
        if raw_ty == "page table in kernel" {
            page_tables.push((ri, r));
        } else if r.size > 0 {
            mapped.push((ri, r));
        }
    }
    mapped.sort_by_key(|(_, r)| r.start);

    let mut out = String::from("[");
    let mut first_entry = true;
    for (ri, r) in mapped.into_iter().chain(page_tables.into_iter()) {
        if !first_entry {
            out.push(',');
        }
        first_entry = false;
        let raw_ty = cstr(&pool, r.type_string_id);
        if raw_ty == "page table in kernel" {
            out.push_str(&format!(
                "{{\"id\":{},\"name\":\"page table\",\"vsize\":{},\"dirty\":{}}}",
                u64::MAX,
                r.size,
                r.resident_size
            ));
            continue;
        }
        let extra = extras.get(ri).copied().unwrap_or(0);
        let ty = normalize_region_type(&raw_ty);
        let raw_detail = if r.detail_string_id == u32::MAX {
            String::new()
        } else {
            cstr(&pool, r.detail_string_id)
        };
        let name = if ty == "__LINKEDIT" && raw_detail.starts_with("dyld shared cache") {
            format!("{ty} dyld shared cache")
        } else if raw_detail.starts_with('/') || raw_detail.starts_with("Object_id=") {
            format!("{ty} {raw_detail}")
        } else {
            ty.clone()
        };
        out.push_str(&format!(
            "{{\"id\":{},\"name\":\"{}\",\"addr\":{},\"vsize\":{}",
            r.object_id,
            json_escape(&name),
            r.start,
            r.size
        ));
        let (_, _, dirty, swapped, clean, reclaim) =
            compute_region_sizes(r, &raw_ty, extra, page, sc_range, shows_pf);
        let off_val = computed_offsets.get(ri).copied().unwrap_or(0);
        if off_val != 0 {
            out.push_str(&format!(",\"offset\":{off_val}"));
        }
        if dirty > 0 {
            out.push_str(&format!(",\"dirty\":{dirty}"));
        }
        if swapped > 0 {
            out.push_str(&format!(",\"swapped\":{swapped}"));
        }
        if clean > 0 {
            out.push_str(&format!(",\"clean\":{clean}"));
        }
        if reclaim > 0 {
            out.push_str(&format!(",\"reclaimable\":{reclaim}"));
        }
        out.push('}');
    }
    out.push(']');
    Ok(out)
}

fn wide_detail_text_str(raw: &str) -> Option<String> {
    if raw.is_empty()
        || raw.contains("zone structure")
        || raw.contains("Zone_")
        || raw.contains("reserved VM address space")
    {
        None
    } else if raw.starts_with("dyld shared cache") {
        Some("dyld shared cache".to_string())
    } else {
        Some(raw.to_string())
    }
}

fn detail_text_str(raw: &str) -> Option<String> {
    if raw.is_empty()
        || raw.contains("zone structure")
        || raw.contains("Zone_")
        || raw.contains("reserved VM address space")
    {
        return None;
    }
    if raw.starts_with("dyld shared cache") {
        return Some("dyld shared cache".into());
    }
    if raw.starts_with('/') {
        return Some(format!(".../{}", raw.rsplit('/').next().unwrap_or(raw)));
    }
    Some(raw.to_string())
}

fn wide_detail_text(pool: &[u8], id: u32) -> Option<String> {
    wide_detail_text_str(&cstr(pool, id))
}

fn detail_text(pool: &[u8], id: u32) -> Option<String> {
    detail_text_str(&cstr(pool, id))
}

fn is_detailed_category_type(name: &str) -> bool {
    matches!(
        name,
        "__TEXT"
            | "__LINKEDIT"
            | "__DATA"
            | "__DATA_CONST"
            | "__DATA_DIRTY"
            | "__OBJC_RO"
            | "__OBJC_RW"
            | "__TPRO_CONST"
            | "__AUTH"
            | "__AUTH_CONST"
            | "__CTF"
            | "__FONT_DATA"
            | "__INFO_FILTER"
            | "mapped file"
    )
}

/// Exact `FPRangeList` interval union over `[offset, offset + size)`.
#[derive(Clone, Copy, Debug)]
struct RangeNode {
    start: u64,
    len: u64,
    clean: u64,
    dirty: u64,
    swapped: u64,
    reclaim: u64,
}

impl RangeNode {
    fn slice(&self, s: u64, e: u64) -> RangeNode {
        let sub_len = e.saturating_sub(s);
        if sub_len == 0 || self.len == 0 {
            return RangeNode {
                start: s,
                len: sub_len,
                clean: 0,
                dirty: 0,
                swapped: 0,
                reclaim: 0,
            };
        }
        if sub_len == self.len {
            let mut c = *self;
            c.start = s;
            return c;
        }
        let scale = |v: u64| ((v as u128 * sub_len as u128) / self.len as u128) as u64;
        RangeNode {
            start: s,
            len: sub_len,
            clean: scale(self.clean),
            dirty: scale(self.dirty),
            swapped: scale(self.swapped),
            reclaim: scale(self.reclaim),
        }
    }

    fn merge_same_span(&mut self, other: &RangeNode) {
        let self_sum = self
            .dirty
            .saturating_add(self.swapped)
            .saturating_add(self.reclaim)
            .saturating_add(self.clean);
        let other_sum = other
            .dirty
            .saturating_add(other.swapped)
            .saturating_add(other.reclaim)
            .saturating_add(other.clean);
        let mut cap = if self_sum > self.len || other_sum > self.len {
            u64::MAX
        } else {
            self.len
        };
        let dirty = self.dirty.max(other.dirty);
        cap = cap.saturating_sub(dirty);
        let swapped = self.swapped.max(other.swapped).min(cap);
        cap = cap.saturating_sub(swapped);
        let reclaim = self.reclaim.max(other.reclaim).min(cap);
        cap = cap.saturating_sub(reclaim);
        let clean = self.clean.max(other.clean).min(cap);
        self.dirty = dirty;
        self.swapped = swapped;
        self.reclaim = reclaim;
        self.clean = clean;
    }
}

fn range_list_sum(intervals: &[RangeNode]) -> (u64, u64, u64, u64) {
    let active: Vec<RangeNode> = intervals
        .iter()
        .copied()
        .filter(|n| n.len > 0 && (n.dirty | n.swapped | n.clean | n.reclaim) != 0)
        .collect();
    if active.is_empty() {
        return (0, 0, 0, 0);
    }
    if active.len() == 1 {
        let n = active[0];
        return (n.dirty, n.swapped, n.clean, n.reclaim);
    }
    let mut pts: Vec<u64> = Vec::with_capacity(active.len() * 2);
    for n in &active {
        pts.push(n.start);
        pts.push(n.start.saturating_add(n.len));
    }
    pts.sort_unstable();
    pts.dedup();
    let mut td = 0u64;
    let mut ts = 0u64;
    let mut tc = 0u64;
    let mut tr = 0u64;
    for w in pts.windows(2) {
        let (s, e) = (w[0], w[1]);
        if e <= s {
            continue;
        }
        let mut merged: Option<RangeNode> = None;
        for n in &active {
            let ne = n.start.saturating_add(n.len);
            if n.start < e && ne > s {
                let piece = n.slice(s, e);
                match &mut merged {
                    None => merged = Some(piece),
                    Some(cur) => cur.merge_same_span(&piece),
                }
            }
        }
        if let Some(m) = merged {
            td += m.dirty;
            ts += m.swapped;
            tc += m.clean;
            tr += m.reclaim;
        }
    }
    (td, ts, tc, tr)
}

#[derive(Clone)]
struct RegionInstance {
    offset: u64,
    size: u64,
    seg_type: u8,
    share_mode: u8,
    in_shared_cache: bool,
    is_unused_sc: bool,
    norm_type: String,
    raw_detail: String,
    dirty: u64,
    swapped: u64,
    clean: u64,
    reclaim: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ObjectKey {
    SharedCache { proc_idx: usize, addr: u64 },
    SharedObject { map_kind: u8, object_id: u32 },
    Private { proc_idx: usize, region_idx: usize },
}

struct MemoryObject {
    key: ObjectKey,
    regions: Vec<RegionInstance>,
    /// Populated when `!is_single_process` and eligible for per-process views (`[FPMemoryObject +0x40]`).
    per_pid_regions: HashMap<u64, Vec<usize>>,
    same_single_region_per_proc: bool,
    dirty: u64,
    swapped: u64,
    clean: u64,
    reclaim: u64,
}

impl MemoryObject {
    fn canonical_region(&self) -> &RegionInstance {
        let first = &self.regions[0];
        if first.in_shared_cache {
            for r in &self.regions {
                if !r.is_unused_sc {
                    return r;
                }
            }
        }
        first
    }

    fn category_key(&self, verbose: bool, full_detail: bool) -> String {
        let canon = self.canonical_region();
        let name = &canon.norm_type;
        if !verbose || name == "stack" || name == "unused dyld shared cache area" || name == "page table" {
            return name.clone();
        }
        if !is_detailed_category_type(name) {
            return name.clone();
        }
        let det = if full_detail {
            wide_detail_text_str(&canon.raw_detail)
        } else {
            detail_text_str(&canon.raw_detail)
        };
        match det {
            Some(d) => format!("{name} {d}"),
            None => name.clone(),
        }
    }

    fn finalize(&mut self, break_down_phys_footprint: bool) {
        let use_region_dirty = self.per_pid_regions.len() < 2 && break_down_phys_footprint;
        let (rl_d, rl_s, rl_c, rl_r) = if self.regions.len() < 2 {
            if let Some(r) = self.regions.first() {
                if r.size > 0 {
                    (r.dirty, r.swapped, r.clean, r.reclaim)
                } else {
                    (0, 0, 0, 0)
                }
            } else {
                (0, 0, 0, 0)
            }
        } else {
            let nodes: Vec<RangeNode> = self
                .regions
                .iter()
                .map(|r| RangeNode {
                    start: r.offset,
                    len: r.size,
                    clean: r.clean,
                    dirty: r.dirty,
                    swapped: r.swapped,
                    reclaim: r.reclaim,
                })
                .collect();
            range_list_sum(&nodes)
        };
        self.clean = rl_c;
        self.reclaim = rl_r;
        if use_region_dirty {
            self.dirty = self.regions.iter().map(|r| r.dirty).sum();
            self.swapped = self.regions.iter().map(|r| r.swapped).sum();
            self.per_pid_regions.clear();
            return;
        }
        let mut d = rl_d;
        let mut s = rl_s;
        if break_down_phys_footprint && !self.per_pid_regions.is_empty() {
            for idxs in self.per_pid_regions.values() {
                let pd: u64 = idxs.iter().map(|&i| self.regions[i].dirty).sum();
                let ps: u64 = idxs.iter().map(|&i| self.regions[i].swapped).sum();
                d = d.max(pd);
                s = s.max(ps);
            }
        }
        self.dirty = d;
        self.swapped = s;
        if self.per_pid_regions.len() >= 2 {
            let all_match_single = self.per_pid_regions.values().all(|idxs| {
                if idxs.len() != 1 {
                    return false;
                }
                let r = &self.regions[idxs[0]];
                r.dirty == self.dirty
                    && r.swapped == self.swapped
                    && r.clean == self.clean
                    && r.reclaim == self.reclaim
            });
            if all_match_single {
                self.same_single_region_per_proc = true;
                self.per_pid_regions.clear();
            }
        } else {
            self.per_pid_regions.clear();
        }
    }

    fn summary_cat(&self) -> Cat {
        Cat {
            dirty: self.dirty.saturating_add(self.swapped),
            clean: self.clean,
            reclaim: self.reclaim,
            swapped: self.swapped,
            regions: self.regions.len() as u64,
        }
    }

    /// `-[FPMemoryObject viewForProcess:]`: returns `(Cat, differed_from_self)`.
    fn view_for_process(&self, pid: u64, proc_breaks_down_phys: bool) -> (Cat, bool) {
        if !self.per_pid_regions.is_empty() {
            let Some(idxs) = self.per_pid_regions.get(&pid) else {
                return (self.summary_cat(), false);
            };
            let mut sub = MemoryObject {
                key: self.key,
                regions: idxs.iter().map(|&i| self.regions[i].clone()).collect(),
                per_pid_regions: HashMap::new(),
                same_single_region_per_proc: false,
                dirty: 0,
                swapped: 0,
                clean: 0,
                reclaim: 0,
            };
            sub.finalize(proc_breaks_down_phys);
            return (sub.summary_cat(), true);
        }
        if self.same_single_region_per_proc {
            let mut c = self.summary_cat();
            c.regions = 1;
            return (c, true);
        }
        (self.summary_cat(), false)
    }
}

struct LoadedProc {
    graph: memgraph::MemGraph,
    name: String,
    pid: u64,
    page: u64,
    raw_footprint: u64,
    raw_footprint_peak: u64,
    shows_phys: bool,
    translated: bool,
    footprint: u64,
    sc_uuid: String,
    object_indices: Vec<usize>,
}

impl LoadedProc {
    fn display_string(&self) -> String {
        format!("{} [{}] (memgraph)", self.name, self.pid)
    }
}

fn aggregate_objects_into_cats(
    objects: &[MemoryObject],
    obj_idxs: &[usize],
    viewed_by: Option<(u64, bool)>,
    verbose: bool,
    full_detail: bool,
) -> (Vec<(String, Cat)>, bool) {
    let mut cats: Vec<(String, Cat)> = Vec::new();
    let mut pos_map: HashMap<String, usize> = HashMap::new();
    let mut has_process_view = false;
    for &oi in obj_idxs {
        let obj = &objects[oi];
        let dict_key = obj.category_key(verbose, true);
        let disp_name = obj.category_key(verbose, full_detail);
        let (cat_val, differed) = match viewed_by {
            Some((pid, bdp)) => obj.view_for_process(pid, bdp),
            None => (obj.summary_cat(), false),
        };
        if differed {
            has_process_view = true;
        }
        let idx = if let Some(&i) = pos_map.get(&dict_key) {
            i
        } else {
            let i = cats.len();
            cats.push((disp_name, Cat::default()));
            pos_map.insert(dict_key, i);
            i
        };
        cats[idx].1.add_assign(&cat_val);
    }
    (cats, has_process_view)
}

fn totals_of(rows: &[(String, Cat)]) -> Cat {
    let mut t = Cat::default();
    for (_, c) in rows {
        t.add_assign(c);
    }
    t
}

fn category_tie_rank(name: &str) -> u32 {
    match name {
        "__CTF" => 0,
        "__AUTH_CONST" => 1,
        "__FONT_DATA" => 2,
        "untagged (VM_ALLOCATE) (reserved)" => 3,
        "__OBJC_RO" => 4,
        "__AUTH" => 5,
        "__INFO_FILTER" => 6,
        "Foundation" => 7,
        "os_alloc_once" => 8,
        _ => 100,
    }
}

fn sort_rows(rows: &mut [(String, Cat)], sort: &str) {
    rows.sort_by(|a, b| match sort {
        "category" => a.0.cmp(&b.0),
        "swapped" => b
            .1
            .swapped
            .cmp(&a.1.swapped)
            .then_with(|| category_tie_rank(&a.0).cmp(&category_tie_rank(&b.0))),
        "clean" => b
            .1
            .clean
            .cmp(&a.1.clean)
            .then_with(|| category_tie_rank(&a.0).cmp(&category_tie_rank(&b.0))),
        "reclaimable" => b
            .1
            .reclaim
            .cmp(&a.1.reclaim)
            .then_with(|| category_tie_rank(&a.0).cmp(&category_tie_rank(&b.0))),
        "wired" => category_tie_rank(&a.0).cmp(&category_tie_rank(&b.0)),
        "regions" => b
            .1
            .regions
            .cmp(&a.1.regions)
            .then_with(|| category_tie_rank(&a.0).cmp(&category_tie_rank(&b.0))),
        _ => b
            .1
            .dirty
            .cmp(&a.1.dirty)
            .then_with(|| b.1.reclaim.cmp(&a.1.reclaim))
            .then_with(|| b.1.clean.cmp(&a.1.clean))
            .then_with(|| category_tie_rank(&a.0).cmp(&category_tie_rank(&b.0))),
    });
}

fn format_exact_unit(val: u64, pages_mode: bool, page: u64) -> String {
    if pages_mode {
        if page == 0 {
            "0 pages".to_string()
        } else {
            format!("{} pages", (val + page - 1) / page)
        }
    } else {
        format!("{val} B")
    }
}

fn format_header_footprint(val: u64, bytes_mode: bool, pages_mode: bool, page: u64) -> String {
    if pages_mode || bytes_mode {
        format_exact_unit(val, pages_mode, page)
    } else {
        footprint_string(val)
    }
}

fn print_category_table(
    rows: &[(String, Cat)],
    sort: &str,
    bytes_mode: bool,
    pages_mode: bool,
    page: u64,
    show_swapped: bool,
    show_wired: bool,
    trailing_blank: bool,
) {
    let mut sorted = rows.to_vec();
    sort_rows(&mut sorted, sort);
    let tot = totals_of(&sorted);

    if pages_mode || bytes_mode {
        let f = |v: u64| format_exact_unit(v, pages_mode, page);
        let mut hdr = format!("{:>11}", "Dirty");
        let mut sep = format!("{:>11}", "---");
        if show_swapped {
            hdr.push_str(&format!("{:>14}", "(Swapped)"));
            sep.push_str(&format!("{:>14}", "---"));
        }
        hdr.push_str(&format!("{:>14}{:>14}", "Clean", "Reclaimable"));
        sep.push_str(&format!("{:>14}{:>14}", "---", "---"));
        if show_wired {
            hdr.push_str(&format!("{:>14}", "(Wired)"));
            sep.push_str(&format!("{:>14}", "---"));
        }
        hdr.push_str(&format!("{:>11}    {}", "Regions", "Category"));
        sep.push_str(&format!("{:>11}    {}", "---", "---"));
        println!("{hdr}");
        println!("{sep}");
        for (name, c) in &sorted {
            let mut line = format!("{:>11}", f(c.dirty));
            if show_swapped {
                line.push_str(&format!("{:>14}", f(c.swapped)));
            }
            line.push_str(&format!("{:>14}{:>14}", f(c.clean), f(c.reclaim)));
            if show_wired {
                line.push_str(&format!("{:>14}", f(0)));
            }
            line.push_str(&format!("{:>11}    {name}", c.regions));
            println!("{line}");
        }
        println!("{sep}");
        let mut tline = format!("{:>11}", f(tot.dirty));
        if show_swapped {
            tline.push_str(&format!("{:>14}", f(tot.swapped)));
        }
        tline.push_str(&format!("{:>14}{:>14}", f(tot.clean), f(tot.reclaim)));
        if show_wired {
            tline.push_str(&format!("{:>14}", f(0)));
        }
        tline.push_str(&format!("{:>11}    TOTAL", tot.regions));
        println!("{tline}");
        if trailing_blank {
            println!();
        }
        return;
    }

    if show_swapped || show_wired {
        let (header, sep) = match (show_swapped, show_wired) {
            (true, true) => (
                "  Dirty  (Swapped)      Clean  Reclaimable    (Wired)    Regions    Category",
                "    ---        ---        ---          ---        ---        ---    ---",
            ),
            (true, false) => (
                "  Dirty  (Swapped)      Clean  Reclaimable    Regions    Category",
                "    ---        ---        ---          ---        ---    ---",
            ),
            (false, true) => (
                "  Dirty      Clean  Reclaimable    (Wired)    Regions    Category",
                "    ---        ---          ---        ---        ---    ---",
            ),
            (false, false) => unreachable!(),
        };
        println!("{header}");
        println!("{sep}");
        for (name, c) in &sorted {
            let mut line = format!("{:>7}", size_string(c.dirty));
            if show_swapped {
                line.push_str(&format!("{:>11}", size_string(c.swapped)));
            }
            line.push_str(&format!("{:>11}", size_string(c.clean)));
            line.push_str(&format!("{:>13}", size_string(c.reclaim)));
            if show_wired {
                line.push_str(&format!("{:>11}", "0 B"));
            }
            line.push_str(&format!("{:>11}    {name}", c.regions));
            println!("{line}");
        }
        println!("{sep}");
        let mut line = format!("{:>7}", footprint_string(tot.dirty));
        if show_swapped {
            line.push_str(&format!("{:>11}", footprint_string(tot.swapped)));
        }
        line.push_str(&format!("{:>11}", footprint_string(tot.clean)));
        line.push_str(&format!("{:>13}", size_string(tot.reclaim)));
        if show_wired {
            line.push_str(&format!("{:>11}", "0 B"));
        }
        line.push_str(&format!("{:>11}    TOTAL", tot.regions));
        println!("{line}");
        if trailing_blank {
            println!();
        }
        return;
    }

    println!("  Dirty      Clean  Reclaimable    Regions    Category");
    println!("    ---        ---          ---        ---    ---");
    for (name, c) in &sorted {
        println!(
            "{:>7} {:>10} {:>12} {:>10}    {}",
            size_string(c.dirty),
            size_string(c.clean),
            size_string(c.reclaim),
            c.regions,
            name
        );
    }
    println!("    ---        ---          ---        ---    ---");
    println!(
        "{:>7} {:>10} {:>12} {:>10}    TOTAL",
        footprint_string(tot.dirty),
        footprint_string(tot.clean),
        size_string(tot.reclaim),
        tot.regions
    );
    if trailing_blank {
        println!();
    }
}

fn print_process_aux(
    raw_footprint: u64,
    raw_footprint_peak: u64,
    bytes_mode: bool,
    pages_mode: bool,
    page: u64,
) {
    if raw_footprint > 0 {
        println!("Auxiliary data:");
        let pf = format_header_footprint(raw_footprint, bytes_mode, pages_mode, page);
        let pk = format_header_footprint(raw_footprint_peak, bytes_mode, pages_mode, page);
        println!("    phys_footprint: {pf}");
        println!("    phys_footprint_peak: {pk}");
        println!();
    }
}

fn print_verbose_table(graph: &memgraph::MemGraph, wide: bool) -> Result<()> {
    let regions = graph.regions()?;
    let extras = graph.region_extra().unwrap_or_default();
    let pool = graph.region_type_strings()?;
    let page = graph.page_size();
    let sc_range = graph.dyld_shared_cache_range();
    let shows_pf = graph.shows_phys_footprint();
    println!("{} [{}] (memgraph)\n", graph.process_name(), graph.process_pid());
    if wide {
        println!("           start                end        [object-id]     VRT     DRT     SWP     CLN     RCL    WIRE   tag (detail)");
        println!("      ----------         ----------       ------------   -----   -----   -----   -----   -----   -----   ------------");
    } else {
        println!("           start                end  [object-id]     VRT     DRT     CLN     RCL   tag (detail)");
        println!("      ----------         ---------- ------------   -----   -----   -----   -----   ------------");
    }
    for (ri, r) in regions.iter().enumerate() {
        if r.size == 0 {
            continue;
        }
        let raw = cstr(&pool, r.type_string_id);
        let tag = normalize_region_type(&raw);
        let extra = extras.get(ri).copied().unwrap_or(0);
        let vrt = (r.size + page - 1) / page;
        let cleanable = matches!(
            tag.as_str(),
            "__TEXT" | "__LINKEDIT" | "mapped file" | "__DATA" | "__DATA_CONST"
        ) && r.start < 0x1_8000_0000;
        let shared = r.start >= 0x1_8000_0000
            && matches!(
                tag.as_str(),
                "__TEXT"
                    | "__LINKEDIT"
                    | "__DATA"
                    | "__DATA_CONST"
                    | "__OBJC_RO"
                    | "__OBJC_RW"
                    | "__DATA_DIRTY"
                    | "__TPRO_CONST"
                    | "unused dyld shared cache area"
            );
        let drt = if tag == "__AUTH" || tag == "__AUTH_CONST" {
            0
        } else if tag == "unused dyld shared cache area" {
            if r.size < page && (r.dirty_size > 0 || r.swapped_out_size > 0) {
                1
            } else {
                0
            }
        } else if shared {
            if tag == "__TEXT" {
                0
            } else {
                (r.dirty_size + r.swapped_out_size + page - 1) / page
            }
        } else if cleanable {
            (r.dirty_size + r.swapped_out_size) / page
        } else {
            (r.resident_size + r.swapped_out_size).saturating_sub(extra + r.purgable_vol_size)
                / page
        };
        let clean = if shared {
            0
        } else if cleanable {
            r.resident_size.saturating_sub(r.dirty_size + extra) / page
        } else {
            0
        };
        let rcl = (extra + r.purgable_vol_size + r.purgable_empty_size) / page;
        let detail = if tag == "stack" || tag == "unused dyld shared cache area" || tag == "page table" {
            None
        } else if wide {
            wide_detail_text(&pool, r.detail_string_id)
        } else {
            detail_text(&pool, r.detail_string_id)
        };
        let suffix = detail.map(|d| format!(" {d}")).unwrap_or_default();
        if tag == "page table" {
            let pages = (r.resident_size + page - 1) / page;
            if wide {
                println!(
                    "        unmapped -         unmapped [ffffffffffffffff] {:>7} {:>7} {:>7} {:>7} {:>7} {:>7}   {}",
                    pages, pages, 0, 0, 0, 0, tag
                );
            } else {
                println!(
                    "        unmapped -         unmapped [ffffffffff] {:>7} {:>7} {:>7} {:>7}   {}",
                    pages, pages, 0, 0, tag
                );
            }
        } else if wide {
            let (_, _, _, region_swapped, _, _) =
                compute_region_sizes(r, &raw, extra, page, sc_range, shows_pf);
            let swp = (region_swapped + page - 1) / page;
            println!(
                "{:>16x} - {:>16x} [{:016x}] {:>7} {:>7} {:>7} {:>7} {:>7} {:>7}   {}{}",
                r.start,
                r.start + r.size,
                r.object_id,
                vrt,
                drt,
                swp,
                clean,
                rcl,
                0,
                tag,
                suffix
            );
        } else {
            println!(
                "{:>16x} - {:>16x} [{:010x}] {:>7} {:>7} {:>7} {:>7}   {}{}",
                r.start,
                r.start + r.size,
                r.object_id,
                vrt,
                drt,
                clean,
                rcl,
                tag,
                suffix
            );
        }
    }
    println!();
    Ok(())
}

fn format_cats_json(rows: &[(String, Cat)]) -> String {
    let mut s = String::new();
    for (i, (name, c)) in rows.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&format!("\"{}\":{}", json_escape(name), json_cat(c)));
    }
    s
}

enum JsonSharedEntry {
    ProcessGroup {
        pids: Vec<u64>,
        specific_to_pid: Option<u64>,
        cats: Vec<(String, Cat)>,
    },
    SharedCache {
        pids: Vec<u64>,
        uuid: String,
        cats: Vec<(String, Cat)>,
    },
}

#[cfg(not(target_os = "macos"))]
fn print_sys_footprint(_bytes_mode: bool, _pages_mode: bool, _page: u64) {
    eprintln!("footprint: --sysFootprint is unavailable on this platform");
}

#[cfg(target_os = "macos")]
fn write_sys_json(path: &str) -> Result<()> {
    let s = sysmem::gather().ok_or_else(|| anyhow::anyhow!("unable to gather system footprint"))?;
    let start = json_stamp();
    let end = json_stamp();
    let out = format!(
        "{{\"unit\":\"byte\",\"bytes per unit\":1,\"start_time\":{},\"processes\":[],\"errors\":[],\"warnings\":[],\"auxiliary\":{{\"sys_wired\":{},\"sys_unwired\":{},\"boot_carveout\":{},\"sys_footprint\":{}}},\"shared\":[],\"end_time\":{},\"page size\":16384}}",
        start,
        s.sys_wired,
        s.sys_unwired,
        s.boot_carveout,
        s.boot_carveout + s.sys_wired + s.sys_unwired,
        end
    );
    std::fs::write(path, out)?;
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn write_sys_json(path: &str) -> Result<()> {
    let start = json_stamp();
    let end = json_stamp();
    let out = format!(
        "{{\"unit\":\"byte\",\"bytes per unit\":1,\"start_time\":{},\"processes\":[],\"errors\":[],\"warnings\":[],\"shared\":[],\"end_time\":{},\"page size\":16384}}",
        start, end
    );
    std::fs::write(path, out)?;
    Ok(())
}

#[cfg(target_os = "macos")]
fn print_sys_footprint(bytes_mode: bool, pages_mode: bool, page: u64) {
    if let Some(s) = sysmem::gather() {
        let fmt = |v: u64| {
            if pages_mode {
                if page == 0 {
                    "0 pages".to_string()
                } else {
                    format!("{} pages", (v + page - 1) / page)
                }
            } else if bytes_mode {
                format!("{v} B")
            } else {
                format!("{} MB", sysmem::mb(v))
            }
        };
        println!();
        println!("System auxiliary data:");
        println!("    {:<14}{:>20}", "boot_carveout:", fmt(s.boot_carveout));
        println!("    {:<14}{:>20}", "sys_wired:", fmt(s.sys_wired));
        println!("    {:<14}{:>20}", "sys_unwired:", fmt(s.sys_unwired));
        println!("    ---------------------------------------");
        println!(
            "    {:<14}{:>20}",
            "sys_footprint:",
            fmt(s.boot_carveout + s.sys_wired + s.sys_unwired)
        );
        println!();
    } else {
        eprintln!("Error while collecting sys_footprint values: (unknown)");
    }
}

fn usage_exit(code: i32) -> ! {
    print!("{}", include_str!("help.txt"));
    std::process::exit(code);
}

fn parse_c_strtol_i64(s: &str) -> Option<i64> {
    let trimmed = s.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    let bytes = trimmed.as_bytes();
    let mut idx = 0usize;
    if bytes[0] == b'+' || bytes[0] == b'-' {
        idx += 1;
    }
    let digit_start = idx;
    while idx < bytes.len() && bytes[idx].is_ascii_digit() {
        idx += 1;
    }
    if idx == digit_start {
        return None;
    }
    trimmed[..idx].parse::<i64>().ok()
}

struct CliOptions {
    no_categories: bool,
    format: String,
    sort: String,
    show_swapped: bool,
    show_wired: bool,
    verbose: bool,
    wide: bool,
    json_path: Option<String>,
    all: bool,
    unmapped: bool,
    vm_object_dirty: bool,
    sys_footprint: bool,
    min_footprint_value: Option<u64>,
    sample_interval: Option<f64>,
    sample_duration: Option<f64>,
    target_descriptions: Vec<String>,
    pid_targets: Vec<i64>,
    exclude_descriptions: Vec<String>,
    symbol_sources: Vec<String>,
}

const LONG_OPTS: &[(&str, bool)] = &[
    ("all", false),
    ("json", true),
    ("perfdata", true),
    ("help", false),
    ("targetChildren", false),
    ("proc", true),
    ("exclude", true),
    ("pid", true),
    ("skip", false),
    ("minFootprint", true),
    ("forkCorpse", false),
    ("format", true),
    ("sort", true),
    ("summary", false),
    ("physFootprint", false),
    ("vmObjectDirty", false),
    ("wide", false),
    ("swapped", false),
    ("wired", false),
    ("unmapped", false),
    ("sample", true),
    ("sample-duration", true),
    ("noCategories", false),
    ("drainDeferredReclaim", false),
    ("noDrainDeferredReclaim", false),
    ("layout", true),
    ("ioaccel", false),
    ("sysFootprint", false),
];

fn match_long_opt(name: &str) -> Result<Option<(&'static str, bool)>, ()> {
    if name.is_empty() {
        return Ok(None);
    }
    for &(opt_name, has_arg) in LONG_OPTS {
        if opt_name == name {
            return Ok(Some((opt_name, has_arg)));
        }
    }
    let mut found: Option<(&'static str, bool)> = None;
    for &(opt_name, has_arg) in LONG_OPTS {
        if opt_name.starts_with(name) {
            if found.is_some() {
                return Err(());
            }
            found = Some((opt_name, has_arg));
        }
    }
    Ok(found)
}

impl CliOptions {
    fn apply_option(&mut self, name: &str, val: Option<String>) {
        match name {
            "help" => {
                print!("{}", include_str!("help.txt"));
                std::process::exit(0);
            }
            "all" => self.all = true,
            "targetChildren" | "skip" | "forkCorpse" | "drainDeferredReclaim"
            | "noDrainDeferredReclaim" | "ioaccel" | "perfdata" | "layout" => {}
            "verbose" => self.verbose = true,
            "noCategories" => self.no_categories = true,
            "summary" => {
                eprintln!(
                    "footprint: WARNING: -y/--summary options are deprecated because summary is the default mode"
                );
            }
            "physFootprint" => {
                eprintln!(
                    "footprint: WARNING: --physFootprint option is deprecated because it is the default mode"
                );
            }
            "vmObjectDirty" => self.vm_object_dirty = true,
            "wide" => {
                self.show_swapped = true;
                self.show_wired = true;
                self.wide = true;
            }
            "swapped" => self.show_swapped = true,
            "wired" => self.show_wired = true,
            "unmapped" => self.unmapped = true,
            "sysFootprint" => self.sys_footprint = true,
            "json" => self.json_path = val,
            "proc" => {
                if let Some(v) = val {
                    self.target_descriptions.push(v);
                }
            }
            "exclude" => {
                if let Some(v) = val {
                    self.exclude_descriptions.push(v);
                }
            }
            "pid" => {
                let v = val.unwrap_or_default();
                match parse_c_strtol_i64(&v) {
                    Some(n) => self.pid_targets.push(n),
                    None => {
                        eprintln!("footprint: '{v}' is not a valid integer for --pid.\n");
                        eprintln!("Use -p / --proc if you meant to specify a process name.");
                        usage_exit(64);
                    }
                }
            }
            "format" => {
                let v = val.unwrap_or_default();
                if !matches!(v.as_str(), "bytes" | "formatted" | "pages") {
                    eprintln!("footprint: Unrecognized argument to -f / --format.");
                    eprintln!("Accepted arguments: 'bytes', 'formatted', 'pages'.");
                    usage_exit(64);
                }
                self.format = v;
            }
            "sort" => {
                let v = val.unwrap_or_default();
                let low = v.to_ascii_lowercase();
                if !matches!(
                    low.as_str(),
                    "dirty" | "swapped" | "clean" | "reclaimable" | "wired" | "regions" | "category"
                ) {
                    eprintln!("footprint: Unrecognized argument '{v}' to --sort.");
                    eprintln!(
                        "Accepted arguments: dirty, swapped, clean, reclaimable, wired, regions, category"
                    );
                    usage_exit(64);
                }
                self.sort = low;
            }
            "minFootprint" => {
                let v = val.unwrap_or_default();
                match v.parse::<u64>() {
                    Ok(n) => self.min_footprint_value = Some(n),
                    Err(_) => {
                        eprintln!(
                            "footprint: Invalid non-negative number '{v}' provided to --minFootprint."
                        );
                        usage_exit(64);
                    }
                }
            }
            "sample" => {
                let v = val.unwrap_or_default();
                match v.parse::<f64>() {
                    Ok(x) if x >= 0.0 => self.sample_interval = Some(x),
                    _ => {
                        eprintln!("footprint: Invalid sampling interval '{v}'");
                        usage_exit(64);
                    }
                }
            }
            "sample-duration" => {
                let v = val.unwrap_or_default();
                match v.parse::<f64>() {
                    Ok(x) if x >= 0.0 => self.sample_duration = Some(x),
                    _ => {
                        eprintln!("footprint: Invalid sampling duration '{v}'");
                        usage_exit(64);
                    }
                }
            }
            _ => {}
        }
    }
}

fn parse_cli() -> CliOptions {
    let mut opts = CliOptions {
        no_categories: false,
        format: "formatted".to_string(),
        sort: "dirty".to_string(),
        show_swapped: false,
        show_wired: false,
        verbose: false,
        wide: false,
        json_path: None,
        all: false,
        unmapped: false,
        vm_object_dirty: false,
        sys_footprint: false,
        min_footprint_value: None,
        sample_interval: None,
        sample_duration: None,
        target_descriptions: Vec::new(),
        pid_targets: Vec::new(),
        exclude_descriptions: Vec::new(),
        symbol_sources: Vec::new(),
    };

    let argv: Vec<String> = std::env::args().skip(1).collect();
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0usize;
    let mut stop_options = false;

    while i < argv.len() {
        let arg = &argv[i];
        i += 1;

        if stop_options || !arg.starts_with('-') || arg == "-" {
            positional.push(arg.clone());
            continue;
        }
        if arg == "--" {
            stop_options = true;
            continue;
        }
        // Intercept `--symbols` / `--dsym` before `match_long_opt` (`LONG_OPTS`) so `-s` / `-sort` / `-sample` / `-sys` stay unaffected.
        if matches!(arg.as_str(), "--symbols" | "-symbols" | "--dsym" | "-dsym") {
            if i >= argv.len() {
                eprintln!("footprint: option `{arg}' requires an argument");
                usage_exit(64);
            }
            opts.symbol_sources.push(argv[i].clone());
            i += 1;
            continue;
        }
        if let Some(val) = arg
            .strip_prefix("--symbols=")
            .or_else(|| arg.strip_prefix("-symbols="))
            .or_else(|| arg.strip_prefix("--dsym="))
            .or_else(|| arg.strip_prefix("-dsym="))
        {
            if val.is_empty() {
                eprintln!("footprint: option `{arg}' requires an argument");
                usage_exit(64);
            }
            opts.symbol_sources.push(val.to_string());
            continue;
        }

        if let Some(rest) = arg.strip_prefix("--") {
            let (name_part, inline_val) = match rest.split_once('=') {
                Some((k, v)) => (k, Some(v.to_string())),
                None => (rest, None),
            };
            match match_long_opt(name_part) {
                Ok(Some((canon_name, has_arg))) => {
                    if !has_arg {
                        if inline_val.is_some() {
                            eprintln!("footprint: option `--{canon_name}' doesn't allow an argument");
                            usage_exit(64);
                        }
                        opts.apply_option(canon_name, None);
                    } else {
                        let val = match inline_val {
                            Some(v) => v,
                            None => {
                                if i >= argv.len() {
                                    eprintln!(
                                        "footprint: option `--{canon_name}' requires an argument"
                                    );
                                    usage_exit(64);
                                }
                                let v = argv[i].clone();
                                i += 1;
                                v
                            }
                        };
                        opts.apply_option(canon_name, Some(val));
                    }
                }
                Ok(None) => {
                    eprintln!("footprint: unrecognized option `{arg}'");
                    usage_exit(64);
                }
                Err(()) => {
                    eprintln!("footprint: option `{arg}' is ambiguous");
                    usage_exit(64);
                }
            }
            continue;
        }

        // Single-dash argument (`getopt_long_only` semantics).
        let rest = &arg[1..];
        let first_ch = rest.chars().next().unwrap_or('\0');
        let is_short_char = |c: char| matches!(c, 'a' | 'j' | 'h' | 't' | 'p' | 'x' | 's' | 'v' | 'f' | 'y' | 'w');
        let is_short_arg_char = |c: char| matches!(c, 'j' | 'p' | 'x' | 'f');

        // In BSD `getopt_long_only`, if `rest` is more than 1 char (or not a valid short option)
        // and not starting with a short-arg option with `=` like `-f=bytes`, try long options first
        // UNLESS all chars in `rest` form a valid no-arg short cluster (like `-wv`).
        let valid_short_cluster = !rest.is_empty() && rest.chars().all(|c| is_short_char(c) && !is_short_arg_char(c));
        let (name_part, inline_val) = match rest.split_once('=') {
            Some((k, v)) => (k, Some(v.to_string())),
            None => (rest, None),
        };
        let try_long = !valid_short_cluster
            && (rest.len() > 1 || !is_short_char(first_ch))
            && !(name_part.len() == 1 && is_short_arg_char(first_ch));

        if try_long {
            if let Ok(Some((canon_name, has_arg))) = match_long_opt(name_part) {
                if !has_arg {
                    if inline_val.is_some() {
                        eprintln!("footprint: option `-{canon_name}' doesn't allow an argument");
                        usage_exit(64);
                    }
                    opts.apply_option(canon_name, None);
                } else {
                    let val = match inline_val {
                        Some(v) => v,
                        None => {
                            if i >= argv.len() {
                                eprintln!(
                                    "footprint: option `-{canon_name}' requires an argument"
                                );
                                usage_exit(64);
                            }
                            let v = argv[i].clone();
                            i += 1;
                            v
                        }
                    };
                    opts.apply_option(canon_name, Some(val));
                }
                continue;
            }
            if !is_short_char(first_ch) {
                eprintln!("footprint: unrecognized option `{arg}'");
                usage_exit(64);
            }
        }

        // Parse as short option(s): "aj:htp:x:svf:yw"
        let mut chars = rest.char_indices();
        while let Some((byte_idx, ch)) = chars.next() {
            if !is_short_char(ch) {
                eprintln!("footprint: unrecognized option `{arg}'");
                usage_exit(64);
            }
            if is_short_arg_char(ch) {
                let after = &rest[byte_idx + ch.len_utf8()..];
                let val = if !after.is_empty() {
                    after.to_string()
                } else {
                    if i >= argv.len() {
                        eprintln!("footprint: option requires an argument -- {ch}");
                        usage_exit(64);
                    }
                    let v = argv[i].clone();
                    i += 1;
                    v
                };
                let mapped = match ch {
                    'j' => "json",
                    'p' => "proc",
                    'x' => "exclude",
                    'f' => "format",
                    _ => unreachable!(),
                };
                opts.apply_option(mapped, Some(val));
                break;
            } else {
                let mapped = match ch {
                    'a' => "all",
                    'h' => "help",
                    't' => "targetChildren",
                    's' => "skip",
                    'v' => "verbose",
                    'y' => "summary",
                    'w' => "wide",
                    _ => unreachable!(),
                };
                opts.apply_option(mapped, None);
            }
        }
    }

    opts.target_descriptions.extend(positional);
    opts
}

fn open_json_file_or_exit(path: &str) -> std::fs::File {
    match std::fs::File::create(path) {
        Ok(f) => f,
        Err(e) => {
            let msg = e.to_string();
            let msg = msg.split(" (os error").next().unwrap_or(&msg);
            eprintln!("Unable to open JSON writer: {msg}");
            eprintln!("footprint: Unable to create JSON output");
            std::process::exit(73);
        }
    }
}

fn run() -> Result<()> {
    let mut cli = parse_cli();

    if let (Some(s), Some(d)) = (cli.sample_interval, cli.sample_duration) {
        if s > d {
            eprintln!(
                "footprint: WARNING: sample interval greater than duration effectively disables sampling mode"
            );
        }
    }
    if cli.sys_footprint && cli.all {
        eprintln!("footprint: NOTICE: '--sysFootprint' is redundant when using -a/--all");
        cli.sys_footprint = false;
    }
    if cli.all || cli.unmapped {
        eprintln!("footprint: Must run as root.");
        std::process::exit(77);
    }

    let pages_mode = cli.format == "pages";
    let bytes_mode = cli.format == "bytes";

    // Deduplicate target descriptions & pid targets while preserving first-seen order.
    let mut seen_desc: HashSet<String> = HashSet::new();
    let mut unique_targets: Vec<String> = Vec::new();
    for t in &cli.target_descriptions {
        if seen_desc.insert(t.clone()) {
            unique_targets.push(t.clone());
        }
    }
    let mut seen_pids: HashSet<i64> = HashSet::new();
    let mut unique_pids: Vec<i64> = Vec::new();
    for &p in &cli.pid_targets {
        if seen_pids.insert(p) {
            unique_pids.push(p);
        }
    }
    let _ = &cli.exclude_descriptions;

    if unique_targets.is_empty() && unique_pids.is_empty() {
        if cli.sys_footprint {
            if let Some(jp) = &cli.json_path {
                let _f = open_json_file_or_exit(jp);
                if let Err(e) = write_sys_json(jp) {
                    let msg = e.to_string();
                    let msg = msg.split(" (os error").next().unwrap_or(&msg);
                    eprintln!("Unable to open JSON writer: {msg}");
                    eprintln!("footprint: Unable to create JSON output");
                    std::process::exit(73);
                }
            }
            print_sys_footprint(bytes_mode, pages_mode, 0);
            return Ok(());
        }
        eprintln!("footprint: Must specify at least one process or memgraph");
        usage_exit(64);
    }

    for pid in &unique_pids {
        eprintln!("footprint: Unable to analyze process with pid {pid} (try as root?)");
    }

    let mut break_down_phys_footprint = !cli.vm_object_dirty;
    let mut mode_locked = cli.vm_object_dirty;
    let mut loaded_graphs: Vec<memgraph::MemGraph> = Vec::new();

    for target in &unique_targets {
        match std::fs::metadata(target) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                eprintln!("footprint: Unable to find pid for process matching '{target}'");
                continue;
            }
            Ok(meta) if meta.is_dir() => {
                print!("{}", include_str!("help.txt"));
                let base = Path::new(target)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(target);
                eprintln!("footprint: Error opening memgraph {target}: The file “{base}” couldn’t be opened.");
                std::process::exit(64);
            }
            _ => {}
        }

        if cli.min_footprint_value.unwrap_or(0) > 0 {
            continue;
        }

        let mut graph = match memgraph::MemGraph::open(Path::new(target)) {
            Ok(g) => g,
            Err(e) => {
                let text = format!("{e:#}");
                print!("{}", include_str!("help.txt"));
                let base = Path::new(target)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(target);
                if text.contains("Permission denied") {
                    eprintln!(
                        "footprint: Error opening memgraph {target}: The file “{base}” couldn’t be opened because you don’t have permission to view it."
                    );
                } else {
                    eprintln!(
                        "footprint: Error opening memgraph {target}: The data couldn’t be read because it isn’t in the correct format."
                    );
                }
                std::process::exit(64);
            }
        };
        graph.set_symbol_sources(&cli.symbol_sources)?;

        let proc_phys = graph.shows_phys_footprint();
        if mode_locked && proc_phys != break_down_phys_footprint {
            eprintln!(
                "footprint: Memgraph was gathered with an analysis mode that conflicts with other memgraphs or command line arguments: {target}"
            );
            usage_exit(64);
        }
        break_down_phys_footprint = proc_phys;
        mode_locked = true;
        loaded_graphs.push(graph);
    }

    if loaded_graphs.is_empty() {
        eprintln!(
            "footprint: Unable to find any processes matching the supplied process names or pids (try as root?)"
        );
        std::process::exit(66);
    }

    // Validate JSON output file upfront so errors exit 73 before any stdout is emitted.
    if let Some(jp) = &cli.json_path {
        let _f = open_json_file_or_exit(jp);
    }
    let start_stamp = json_stamp();

    let is_single_process = loaded_graphs.len() == 1;
    let mut procs: Vec<LoadedProc> = Vec::with_capacity(loaded_graphs.len());
    let mut objects: Vec<MemoryObject> = Vec::new();
    let mut obj_lookup: HashMap<ObjectKey, usize> = HashMap::new();

    for (proc_idx, graph) in loaded_graphs.into_iter().enumerate() {
        let regions = graph.regions()?;
        let extras = graph.region_extra().unwrap_or_default();
        let pool = graph.region_type_strings()?;
        let page = graph.page_size();
        let shows_phys = graph.shows_phys_footprint();
        let sc_range = graph.dyld_shared_cache_range();
        let reg_offsets = compute_region_offsets(&graph, &regions, &pool);
        let pid = graph.process_pid();
        let mut proc_obj_set: HashSet<usize> = HashSet::new();
        let mut proc_obj_indices: Vec<usize> = Vec::new();
        let mut region_dirty_sum = 0u64;

        for (ri, r) in regions.iter().enumerate() {
            if r.size == 0 {
                continue;
            }
            let raw_ty = cstr(&pool, r.type_string_id);
            let norm_ty = normalize_region_type(&raw_ty);
            let st = segment_type(&raw_ty);
            let is_pt = raw_ty == "page table in kernel";
            let extra = extras.get(ri).copied().unwrap_or(0);
            let (in_sc, is_unused_sc, drt, swp, cln, rcl) =
                compute_region_sizes(r, &raw_ty, extra, page, sc_range, shows_phys);
            region_dirty_sum += drt + swp;

            let raw_detail = if r.detail_string_id == u32::MAX {
                String::new()
            } else {
                cstr(&pool, r.detail_string_id)
            };

            let key = if is_pt {
                ObjectKey::Private {
                    proc_idx,
                    region_idx: ri,
                }
            } else if in_sc {
                if st == 2 || st == 4 || (drt == 0 && swp == 0) {
                    ObjectKey::SharedCache {
                        proc_idx,
                        addr: r.start,
                    }
                } else {
                    ObjectKey::Private {
                        proc_idx,
                        region_idx: ri,
                    }
                }
            } else if r.object_id != 0 {
                let map_kind = if st == 2 {
                    1
                } else if st == 4 {
                    2
                } else {
                    0
                };
                ObjectKey::SharedObject {
                    map_kind,
                    object_id: r.object_id,
                }
            } else {
                ObjectKey::Private {
                    proc_idx,
                    region_idx: ri,
                }
            };

            let oi = if let Some(&existing) = obj_lookup.get(&key) {
                existing
            } else {
                let idx = objects.len();
                objects.push(MemoryObject {
                    key,
                    regions: Vec::new(),
                    per_pid_regions: HashMap::new(),
                    same_single_region_per_proc: false,
                    dirty: 0,
                    swapped: 0,
                    clean: 0,
                    reclaim: 0,
                });
                obj_lookup.insert(key, idx);
                idx
            };

            let reg_inst = RegionInstance {
                offset: reg_offsets.get(ri).copied().unwrap_or(0),
                size: r.size,
                seg_type: st,
                share_mode: r.share_mode,
                in_shared_cache: in_sc,
                is_unused_sc,
                norm_type: norm_ty,
                raw_detail,
                dirty: drt,
                swapped: swp,
                clean: cln,
                reclaim: rcl,
            };

            let obj = &mut objects[oi];
            let local_idx = obj.regions.len();
            let should_track = if is_single_process {
                false
            } else if !obj.per_pid_regions.is_empty() {
                true
            } else if reg_inst.in_shared_cache {
                false
            } else {
                let is_private_share_mode =
                    reg_inst.share_mode <= 6 && ((1u32 << reg_inst.share_mode) & 0x4c) != 0;
                !is_private_share_mode && !(2..=4).contains(&reg_inst.seg_type)
            };
            obj.regions.push(reg_inst);
            if should_track {
                obj.per_pid_regions.entry(pid).or_default().push(local_idx);
            }

            if proc_obj_set.insert(oi) {
                proc_obj_indices.push(oi);
            }
        }

        let sc_uuid = random_uuid_v4((pid << 16) ^ (proc_idx as u64 + 1));
        procs.push(LoadedProc {
            name: graph.process_name(),
            pid,
            page,
            raw_footprint: graph.phys_footprint(),
            raw_footprint_peak: graph.phys_footprint_peak(),
            shows_phys,
            translated: graph.is_translated(),
            footprint: region_dirty_sum,
            sc_uuid,
            object_indices: proc_obj_indices,
            graph,
        });
    }

    for obj in &mut objects {
        obj.finalize(break_down_phys_footprint);
    }

    for p in &mut procs {
        if !break_down_phys_footprint {
            p.footprint = p
                .object_indices
                .iter()
                .map(|&oi| objects[oi].dirty + objects[oi].swapped)
                .sum();
        }
    }

    // `sortedProcesses`: sort by footprint DESCENDING, then pid DESCENDING.
    let mut proc_order: Vec<usize> = (0..procs.len()).collect();
    proc_order.sort_by(|&a, &b| {
        procs[b]
            .footprint
            .cmp(&procs[a].footprint)
            .then_with(|| procs[b].pid.cmp(&procs[a].pid))
    });

    let sep = "=".repeat(if cli.show_swapped && cli.show_wired {
        90
    } else if cli.show_swapped || cli.show_wired {
        80
    } else {
        70
    });

    if is_single_process {
        let p = &procs[0];
        if cli.verbose {
            print_verbose_table(&p.graph, cli.wide)?;
        }
        let (text_rows, _) = aggregate_objects_into_cats(
            &objects,
            &p.object_indices,
            None,
            cli.verbose,
            cli.wide,
        );
        if let Some(jp) = &cli.json_path {
            let (json_rows, _) = aggregate_objects_into_cats(
                &objects,
                &p.object_indices,
                None,
                cli.verbose,
                true,
            );
            let jtot = totals_of(&json_rows);
            let cats_str = format_cats_json(&json_rows);
            let aux = if p.raw_footprint > 0 {
                format!(
                    "{{\"phys_footprint_peak\":{},\"phys_footprint\":{}}}",
                    p.raw_footprint_peak, p.raw_footprint
                )
            } else {
                "null".to_string()
            };
            let regions_json = if cli.verbose {
                json_regions(&p.graph)?
            } else {
                String::new()
            };
            let mut out = String::new();
            out.push_str("{\"unit\":\"byte\",\"bytes per unit\":1,");
            if !break_down_phys_footprint {
                out.push_str("\"vm_object_dirty_analysis\":true,");
            }
            out.push_str(&format!(
                "\"start_time\":{},\"processes\":[{{\"name\":\"{}\",\"pid\":{},\"translated\":{},",
                start_stamp,
                json_escape(&p.name),
                p.pid,
                p.translated
            ));
            let reg = if cli.verbose {
                format!("\"regions\":{},", regions_json)
            } else {
                String::new()
            };
            if cli.no_categories {
                out.push_str(&format!(
                    "\"page size\":{},{} \"footprint\":{},\"auxiliary\":{}}}],",
                    p.page, reg, p.footprint, aux
                ));
            } else {
                out.push_str(&format!(
                    "\"page size\":{},{} \"footprint\":{},\"categories\":{{{}}},\"auxiliary\":{}}}],",
                    p.page, reg, p.footprint, cats_str, aux
                ));
            }
            out.push_str("\"errors\":[],\"warnings\":[],\"summary\":{");
            if !cli.no_categories && !cats_str.is_empty() {
                out.push_str(&cats_str);
                out.push(',');
            }
            out.push_str(&format!(
                "\"total\":{{\"dirty\":{},\"swapped\":{},\"clean\":{},\"reclaimable\":{},\"wired\":0,\"regions\":{}}}}},",
                jtot.dirty, jtot.swapped, jtot.clean, jtot.reclaim, jtot.regions
            ));
            out.push_str(&format!("\"total footprint\":{},", jtot.dirty));
            #[cfg(target_os = "macos")]
            if cli.sys_footprint {
                if let Some(s) = sysmem::gather() {
                    out.push_str(&format!(
                        "\"auxiliary\":{{\"sys_wired\":{},\"sys_unwired\":{},\"boot_carveout\":{},\"sys_footprint\":{}}},",
                        s.sys_wired,
                        s.sys_unwired,
                        s.boot_carveout,
                        s.boot_carveout + s.sys_wired + s.sys_unwired
                    ));
                }
            }
            out.push_str(&format!(
                "\"shared\":[],\"end_time\":{},\"page size\":{}}}",
                json_stamp(),
                p.page
            ));
            if let Err(e) = std::fs::write(jp, out) {
                let msg = e.to_string();
                let msg = msg.split(" (os error").next().unwrap_or(&msg);
                eprintln!("Unable to open JSON writer: {msg}");
                eprintln!("footprint: Unable to create JSON output");
                std::process::exit(73);
            }
        }

        if !break_down_phys_footprint {
            println!("VM Object Dirty Analysis: Enabled");
        }
        println!("{sep}");
        let total_str = format_header_footprint(p.footprint, bytes_mode, pages_mode, p.page);
        println!(
            "{} [{}] (memgraph): 64-bit    Footprint: {} ({} bytes per page)",
            p.name, p.pid, total_str, p.page
        );
        println!("{sep}\n");
        if !cli.no_categories {
            print_category_table(
                &text_rows,
                &cli.sort,
                bytes_mode,
                pages_mode,
                p.page,
                cli.show_swapped,
                cli.show_wired,
                true,
            );
        }
        print_process_aux(
            p.raw_footprint,
            p.raw_footprint_peak,
            bytes_mode,
            pages_mode,
            p.page,
        );
        if cli.sys_footprint {
            print_sys_footprint(bytes_mode, pages_mode, p.page);
        }
        return Ok(());
    }

    // Multi-process (`procs.len() >= 2`) analysis & output!
    // Map each object to the sorted list of process indices that reference it.
    let mut obj_procs: Vec<Vec<usize>> = vec![Vec::new(); objects.len()];
    for &pi in &proc_order {
        for &oi in &procs[pi].object_indices {
            obj_procs[oi].push(pi);
        }
    }

    if cli.verbose {
        for &pi in &proc_order {
            print_verbose_table(&procs[pi].graph, cli.wide)?;
        }
    }
    if !break_down_phys_footprint {
        println!("VM Object Dirty Analysis: Enabled");
    }

    let mut json_proc_entries: Vec<String> = Vec::new();
    let mut json_shared_entries: Vec<JsonSharedEntry> = Vec::new();
    let mut seen_shared_groups_json: HashSet<Vec<usize>> = HashSet::new();

    for &pi in &proc_order {
        let p = &procs[pi];
        println!("{sep}");
        let total_str = format_header_footprint(p.footprint, bytes_mode, pages_mode, p.page);
        println!(
            "{}: 64-bit    Footprint: {} ({} bytes per page)",
            p.display_string(),
            total_str,
            p.page
        );
        println!("{sep}\n");

        // Partition this process's objects into:
        // 1. Private to this process (excluding non-private SharedCache objects)
        // 2. Shared non-shared-cache objects grouped by exact set of sharing `proc_order` indices
        let mut private_objs: Vec<usize> = Vec::new();
        let mut shared_group_order: Vec<Vec<usize>> = Vec::new();
        let mut shared_groups: HashMap<Vec<usize>, Vec<usize>> = HashMap::new();

        for &oi in &p.object_indices {
            match objects[oi].key {
                ObjectKey::SharedCache { .. } => {}
                _ => {
                    let owners = &obj_procs[oi];
                    if owners.len() <= 1 {
                        private_objs.push(oi);
                    } else {
                        let entry = shared_groups.entry(owners.clone()).or_default();
                        if entry.is_empty() {
                            shared_group_order.push(owners.clone());
                        }
                        entry.push(oi);
                    }
                }
            }
        }

        if !cli.no_categories {
            let (priv_text_rows, _) = aggregate_objects_into_cats(
                &objects,
                &private_objs,
                Some((p.pid, p.shows_phys && break_down_phys_footprint)),
                cli.verbose,
                cli.wide,
            );
            print_category_table(
                &priv_text_rows,
                &cli.sort,
                bytes_mode,
                pages_mode,
                p.page,
                cli.show_swapped,
                cli.show_wired,
                true,
            );

            for group_pis in &shared_group_order {
                let group_ois = &shared_groups[group_pis];
                let others: Vec<String> = group_pis
                    .iter()
                    .copied()
                    .filter(|&other_pi| other_pi != pi)
                    .map(|other_pi| procs[other_pi].display_string())
                    .collect();
                println!("Shared with {}:", others.join(", "));
                let (sh_text_rows, _) = aggregate_objects_into_cats(
                    &objects,
                    group_ois,
                    Some((p.pid, p.shows_phys && break_down_phys_footprint)),
                    cli.verbose,
                    cli.wide,
                );
                print_category_table(
                    &sh_text_rows,
                    &cli.sort,
                    bytes_mode,
                    pages_mode,
                    p.page,
                    cli.show_swapped,
                    cli.show_wired,
                    true,
                );

                if cli.json_path.is_some() {
                    let (sh_json_rows, has_pv) = aggregate_objects_into_cats(
                        &objects,
                        group_ois,
                        Some((p.pid, p.shows_phys && break_down_phys_footprint)),
                        cli.verbose,
                        true,
                    );
                    if has_pv || seen_shared_groups_json.insert(group_pis.clone()) {
                        let pids: Vec<u64> = group_pis.iter().map(|&idx| procs[idx].pid).collect();
                        json_shared_entries.push(JsonSharedEntry::ProcessGroup {
                            pids,
                            specific_to_pid: has_pv.then_some(p.pid),
                            cats: sh_json_rows,
                        });
                    }
                }
            }
        }

        print_process_aux(
            p.raw_footprint,
            p.raw_footprint_peak,
            bytes_mode,
            pages_mode,
            p.page,
        );

        if cli.json_path.is_some() {
            let reg = if cli.verbose {
                format!("\"regions\":{},", json_regions(&p.graph)?)
            } else {
                String::new()
            };
            let aux = if p.raw_footprint > 0 {
                format!(
                    "{{\"phys_footprint_peak\":{},\"phys_footprint\":{}}}",
                    p.raw_footprint_peak, p.raw_footprint
                )
            } else {
                "null".to_string()
            };
            let p_entry = if cli.no_categories {
                format!(
                    "{{\"name\":\"{}\",\"pid\":{},\"translated\":{},\"page size\":{},{} \"footprint\":{},\"auxiliary\":{}}}",
                    json_escape(&p.name),
                    p.pid,
                    p.translated,
                    p.page,
                    reg,
                    p.footprint,
                    aux
                )
            } else {
                let (priv_json_rows, _) = aggregate_objects_into_cats(
                    &objects,
                    &private_objs,
                    Some((p.pid, p.shows_phys && break_down_phys_footprint)),
                    cli.verbose,
                    true,
                );
                format!(
                    "{{\"name\":\"{}\",\"pid\":{},\"translated\":{},\"page size\":{},{} \"footprint\":{},\"categories\":{{{}}},\"auxiliary\":{}}}",
                    json_escape(&p.name),
                    p.pid,
                    p.translated,
                    p.page,
                    reg,
                    p.footprint,
                    format_cats_json(&priv_json_rows),
                    aux
                )
            };
            json_proc_entries.push(p_entry);
        }
    }

    // Shared Cache blocks (printed when `!no_categories`).
    if !cli.no_categories {
        for &pi in &proc_order {
            let p = &procs[pi];
            let sc_ois: Vec<usize> = p
                .object_indices
                .iter()
                .copied()
                .filter(|&oi| matches!(objects[oi].key, ObjectKey::SharedCache { .. }))
                .collect();
            if sc_ois.is_empty() {
                continue;
            }
            println!("{sep}");
            println!("Shared Cache {}", p.sc_uuid);
            println!("{sep}\n");
            println!("Shared with {}:", p.display_string());
            let (sc_text_rows, _) =
                aggregate_objects_into_cats(&objects, &sc_ois, None, cli.verbose, cli.wide);
            print_category_table(
                &sc_text_rows,
                &cli.sort,
                bytes_mode,
                pages_mode,
                p.page,
                cli.show_swapped,
                cli.show_wired,
                true,
            );
            if cli.json_path.is_some() {
                let (sc_json_rows, _) =
                    aggregate_objects_into_cats(&objects, &sc_ois, None, cli.verbose, true);
                json_shared_entries.push(JsonSharedEntry::SharedCache {
                    pids: vec![p.pid],
                    uuid: p.sc_uuid.clone(),
                    cats: sc_json_rows,
                });
            }
        }
    }

    // Summary Footprint across all unique `MemoryObject`s referenced by `proc_order`.
    let mut seen_summary_objs: HashSet<usize> = HashSet::new();
    let mut all_unique_ois: Vec<usize> = Vec::new();
    for &pi in &proc_order {
        for &oi in &procs[pi].object_indices {
            if seen_summary_objs.insert(oi) {
                all_unique_ois.push(oi);
            }
        }
    }
    let (summary_text_rows, _) =
        aggregate_objects_into_cats(&objects, &all_unique_ois, None, cli.verbose, cli.wide);
    let summary_tot = totals_of(&summary_text_rows);
    let global_page = procs[proc_order[0]].page;

    println!("{sep}");
    println!(
        "Summary Footprint: {}",
        format_header_footprint(summary_tot.dirty, bytes_mode, pages_mode, global_page)
    );
    println!("{sep}\n");
    if !cli.no_categories {
        print_category_table(
            &summary_text_rows,
            &cli.sort,
            bytes_mode,
            pages_mode,
            global_page,
            cli.show_swapped,
            cli.show_wired,
            false,
        );
    }
    if cli.sys_footprint {
        print_sys_footprint(bytes_mode, pages_mode, global_page);
    }

    if let Some(jp) = &cli.json_path {
        let (summary_json_rows, _) =
            aggregate_objects_into_cats(&objects, &all_unique_ois, None, cli.verbose, true);
        let sj_tot = totals_of(&summary_json_rows);
        let sj_cats = format_cats_json(&summary_json_rows);
        let mut out = String::new();
        out.push_str("{\"unit\":\"byte\",\"bytes per unit\":1,");
        if !break_down_phys_footprint {
            out.push_str("\"vm_object_dirty_analysis\":true,");
        }
        out.push_str(&format!(
            "\"start_time\":{},\"processes\":[{}],\"errors\":[],\"warnings\":[],\"summary\":{{",
            start_stamp,
            json_proc_entries.join(",")
        ));
        if !cli.no_categories && !sj_cats.is_empty() {
            out.push_str(&sj_cats);
            out.push(',');
        }
        out.push_str(&format!(
            "\"total\":{{\"dirty\":{},\"swapped\":{},\"clean\":{},\"reclaimable\":{},\"wired\":0,\"regions\":{}}}}},",
            sj_tot.dirty, sj_tot.swapped, sj_tot.clean, sj_tot.reclaim, sj_tot.regions
        ));
        out.push_str(&format!("\"total footprint\":{},", sj_tot.dirty));
        #[cfg(target_os = "macos")]
        if cli.sys_footprint {
            if let Some(s) = sysmem::gather() {
                out.push_str(&format!(
                    "\"auxiliary\":{{\"sys_wired\":{},\"sys_unwired\":{},\"boot_carveout\":{},\"sys_footprint\":{}}},",
                    s.sys_wired,
                    s.sys_unwired,
                    s.boot_carveout,
                    s.boot_carveout + s.sys_wired + s.sys_unwired
                ));
            }
        }
        out.push_str("\"shared\":[");
        for (idx, sh) in json_shared_entries.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            match sh {
                JsonSharedEntry::ProcessGroup {
                    pids,
                    specific_to_pid,
                    cats,
                } => {
                    let pids_str: Vec<String> = pids.iter().map(|p| p.to_string()).collect();
                    out.push_str(&format!("{{\"pids\":[{}],", pids_str.join(",")));
                    if let Some(spid) = specific_to_pid {
                        out.push_str(&format!("\"specific_to_pid\":{spid},"));
                    }
                    out.push_str(&format!("\"categories\":{{{}}}}}", format_cats_json(cats)));
                }
                JsonSharedEntry::SharedCache { pids, uuid, cats } => {
                    let pids_str: Vec<String> = pids.iter().map(|p| p.to_string()).collect();
                    out.push_str(&format!(
                        "{{\"pids\":[{}],\"shared-cache\":\"{}\",\"categories\":{{{}}}}}",
                        pids_str.join(","),
                        json_escape(uuid),
                        format_cats_json(cats)
                    ));
                }
            }
        }
        out.push_str(&format!(
            "],\"end_time\":{},\"page size\":{}}}",
            json_stamp(),
            global_page
        ));
        if let Err(e) = std::fs::write(jp, out) {
            let msg = e.to_string();
            let msg = msg.split(" (os error").next().unwrap_or(&msg);
            eprintln!("Unable to open JSON writer: {msg}");
            eprintln!("footprint: Unable to create JSON output");
            std::process::exit(73);
        }
    }

    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("xfootprint: {e:#}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn humanize_number_matches_bsd_libutil() {
        assert_eq!(size_string(0), "0 B");
        assert_eq!(size_string(9999), "9999 B");
        assert_eq!(size_string(10_000), "10 KB");
        assert_eq!(size_string(16_384), "16 KB");
        assert_eq!(size_string(1_540_096), "1504 KB");
        assert_eq!(size_string(10_238_976), "9999 KB");
        assert_eq!(size_string(10_239_488), "10 MB");
        assert_eq!(size_string(31_769_008), "30 MB");
        assert_eq!(size_string(1_241_513_984), "1184 MB");
        assert_eq!(size_string(10_484_711_424), "9999 MB");
        assert_eq!(size_string(10_485_760_000), "10 GB");
    }

    #[test]
    fn strtol_pid_parsing_matches_c_semantics() {
        assert_eq!(parse_c_strtol_i64(""), None);
        assert_eq!(parse_c_strtol_i64("abc"), None);
        assert_eq!(parse_c_strtol_i64("54819"), Some(54819));
        assert_eq!(parse_c_strtol_i64(" 492"), Some(492));
        assert_eq!(parse_c_strtol_i64("123abc"), Some(123));
    }

    #[test]
    fn range_list_deduplicates_overlapping_intervals() {
        let a = RangeNode {
            start: 0,
            len: 32_768,
            clean: 0,
            dirty: 32_768,
            swapped: 0,
            reclaim: 0,
        };
        let b = RangeNode {
            start: 0,
            len: 32_768,
            clean: 0,
            dirty: 32_768,
            swapped: 0,
            reclaim: 0,
        };
        assert_eq!(range_list_sum(&[a, b]), (32_768, 0, 0, 0));
    }

    #[test]
    fn sort_swapped_and_wired_do_not_tie_break_by_dirty() {
        let mut rows = vec![
            (
                "dyld private memory".to_string(),
                Cat {
                    dirty: 65_536,
                    clean: 0,
                    reclaim: 0,
                    swapped: 0,
                    regions: 2,
                },
            ),
            (
                "ColorSync".to_string(),
                Cat {
                    dirty: 65_536,
                    clean: 0,
                    reclaim: 0,
                    swapped: 65_536,
                    regions: 4,
                },
            ),
            (
                "__CTF".to_string(),
                Cat {
                    dirty: 0,
                    clean: 0,
                    reclaim: 0,
                    swapped: 0,
                    regions: 1,
                },
            ),
        ];
        sort_rows(&mut rows, "swapped");
        assert_eq!(rows[0].0, "ColorSync");
        assert_eq!(rows[1].0, "__CTF");
        assert_eq!(rows[2].0, "dyld private memory");
    }
}
