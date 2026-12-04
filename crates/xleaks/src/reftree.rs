use crate::format::{calltree_browser_name, symbolication_memory_size_string};
use crate::memgraph::{
    is_owning_reference, node_is_root, node_type_is_vm_region, scan_type_keyword_description,
    ProcessObjectGraph, ReferenceInfo,
};
use crate::nodes::Node;
use regex::Regex;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::io::{self, Write};
use std::sync::OnceLock;

// ============================================================================
// Pure-Rust port of CoreFoundation `__CFSimpleMergeSort` (`CFSortIndexes`)
// used by `-[NSArray sortedArrayUsingSelector:]`.
// Preserves exact behavior even when comparator is non-antisymmetric on ties
// (as in `-[VMUCallTreeNode comparePuttingMainThreadFirst:]`).
// ============================================================================

pub fn cf_merge_sort<T: Copy, F: FnMut(&T, &T) -> i32>(slice: &mut [T], cmp: &mut F) {
    let mut scratch = vec![slice[0]; slice.len()];
    cf_merge_sort_rec(slice, &mut scratch, cmp);
}

fn cf_merge_sort_rec<T: Copy, F: FnMut(&T, &T) -> i32>(
    slice: &mut [T],
    scratch: &mut [T],
    cmp: &mut F,
) {
    let n = slice.len();
    if n <= 1 {
        return;
    }
    if n <= 3 {
        for i in 1..n {
            let mut j = i;
            while j > 0 && cmp(&slice[j - 1], &slice[j]) > 0 {
                slice.swap(j - 1, j);
                j -= 1;
            }
        }
        return;
    }
    let mid = n / 2;
    cf_merge_sort_rec(&mut slice[..mid], &mut scratch[..mid], cmp);
    cf_merge_sort_rec(&mut slice[mid..], &mut scratch[mid..], cmp);
    scratch[..n].copy_from_slice(slice);
    let (left, right) = scratch[..n].split_at(mid);
    let mut li = 0usize;
    let mut ri = 0usize;
    let mut oi = 0usize;
    while li < left.len() && ri < right.len() {
        if cmp(&left[li], &right[ri]) <= 0 {
            slice[oi] = left[li];
            li += 1;
        } else {
            slice[oi] = right[ri];
            ri += 1;
        }
        oi += 1;
    }
    if li < left.len() {
        let rem = left.len() - li;
        slice[oi..oi + rem].copy_from_slice(&left[li..]);
    } else if ri < right.len() {
        let rem = right.len() - ri;
        slice[oi..oi + rem].copy_from_slice(&right[ri..]);
    }
}

pub fn cmp_utf16(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

fn objc_long_long_after_utf16_index(s: &str, utf16_idx: usize) -> i64 {
    let mut cur_u16 = 0usize;
    let mut byte_start = None;
    for (bi, ch) in s.char_indices() {
        if cur_u16 == utf16_idx {
            byte_start = Some(bi);
            break;
        }
        cur_u16 += ch.len_utf16();
        if cur_u16 > utf16_idx {
            return 0;
        }
    }
    let Some(start) = byte_start else {
        return 0;
    };
    let rest = &s.as_bytes()[start..];
    let mut i = 0usize;
    while i < rest.len() && matches!(rest[i], b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c) {
        i += 1;
    }
    if i >= rest.len() {
        return 0;
    }
    let mut neg = false;
    if rest[i] == b'-' {
        neg = true;
        i += 1;
    } else if rest[i] == b'+' {
        i += 1;
    }
    let mut acc: u128 = 0;
    let mut any = false;
    while i < rest.len() && rest[i].is_ascii_digit() {
        any = true;
        acc = acc.saturating_mul(10).saturating_add((rest[i] - b'0') as u128);
        i += 1;
    }
    if !any {
        return 0;
    }
    if neg {
        let max_neg = (i64::MAX as u128) + 1;
        if acc >= max_neg {
            i64::MIN
        } else {
            -(acc as i64)
        }
    } else if acc >= i64::MAX as u128 {
        i64::MAX
    } else {
        acc as i64
    }
}

// ============================================================================
// Pure-Rust port of `VMUCallTreeRoot` / `VMUCallTreeNode` (`Symbolication`)
// ============================================================================

#[derive(Clone, Debug)]
pub struct CallTreeNode {
    pub parent: Option<usize>,
    pub name: String,
    pub address: u64,
    pub count: u32,
    pub num_bytes: u64,
    pub children: Vec<usize>,
    child_by_name: HashMap<String, usize>,
}

pub struct CallTreeArena {
    pub nodes: Vec<CallTreeNode>,
    pub backtrace_string: Option<String>,
}

#[derive(Clone, Copy)]
enum CompareMode {
    Standard,
    RetainCycleTop,
    MainThreadFirst,
}

impl CallTreeArena {
    pub fn new_root() -> Self {
        Self {
            nodes: vec![CallTreeNode {
                parent: None,
                name: String::new(),
                address: 0,
                count: 0,
                num_bytes: 0,
                children: Vec::new(),
                child_by_name: HashMap::new(),
            }],
            backtrace_string: None,
        }
    }

    pub const ROOT: usize = 0;

    /// Exact port of `-[VMUCallTreeRoot addUniqueChildWithName:address:count:numBytes:toNode:]`.
    pub fn add_unique_child(
        &mut self,
        parent: usize,
        name: String,
        address: u64,
        count: u32,
        num_bytes: u64,
    ) -> usize {
        let id = self.nodes.len();
        self.nodes.push(CallTreeNode {
            parent: Some(parent),
            name,
            address,
            count,
            num_bytes,
            children: Vec::new(),
            child_by_name: HashMap::new(),
        });
        self.nodes[parent].children.push(id);
        id
    }

    /// Exact port of `-[VMUCallTreeRoot addChildWithName:address:count:numBytes:toNode:]`.
    pub fn add_child(
        &mut self,
        parent: usize,
        name: String,
        address: u64,
        count: u32,
        num_bytes: u64,
    ) -> usize {
        if let Some(&existing) = self.nodes[parent].child_by_name.get(&name) {
            self.nodes[existing].count = self.nodes[existing].count.wrapping_add(count);
            self.nodes[existing].num_bytes = self.nodes[existing].num_bytes.wrapping_add(num_bytes);
            return existing;
        }
        // Fallback check if any unique child with the same name was already inserted
        for &cid in &self.nodes[parent].children {
            if self.nodes[cid].name == name {
                self.nodes[parent].child_by_name.insert(name, cid);
                self.nodes[cid].count = self.nodes[cid].count.wrapping_add(count);
                self.nodes[cid].num_bytes = self.nodes[cid].num_bytes.wrapping_add(num_bytes);
                return cid;
            }
        }
        let id = self.nodes.len();
        self.nodes[parent].child_by_name.insert(name.clone(), id);
        self.nodes.push(CallTreeNode {
            parent: Some(parent),
            name,
            address,
            count,
            num_bytes,
            children: Vec::new(),
            child_by_name: HashMap::new(),
        });
        self.nodes[parent].children.push(id);
        id
    }

    /// Exact port of `-[VMUCallTreeRoot addChildCountsIntoNode]` (`0x1cf8a239c`).
    pub fn add_child_counts_into_node(&mut self) {
        let mut queue = Vec::with_capacity(self.nodes.len());
        queue.push(Self::ROOT);
        let mut qi = 0usize;
        while qi < queue.len() {
            let u = queue[qi];
            qi += 1;
            let len = self.nodes[u].children.len();
            for ci in 0..len {
                queue.push(self.nodes[u].children[ci]);
            }
        }
        for &u in queue[1..].iter().rev() {
            if let Some(p) = self.nodes[u].parent {
                let c = self.nodes[u].count;
                let b = self.nodes[u].num_bytes;
                self.nodes[p].num_bytes = self.nodes[p].num_bytes.wrapping_add(b);
                self.nodes[p].count = self.nodes[p].count.wrapping_add(c);
            }
        }
    }

    fn compare_size_and_count(&self, a: usize, b: usize) -> i32 {
        let na = &self.nodes[a];
        let nb = &self.nodes[b];
        match nb.num_bytes.cmp(&na.num_bytes) {
            Ordering::Less => -1,
            Ordering::Greater => 1,
            Ordering::Equal => match nb.count.cmp(&na.count) {
                Ordering::Less => -1,
                Ordering::Greater => 1,
                Ordering::Equal => 0,
            },
        }
    }

    fn parse_call_frame_parts(name: &str) -> (&str, Option<&str>, &str) {
        let Some(in_pos) = name.find("  (in ") else {
            return (name, None, "");
        };
        let sym = &name[..in_pos];
        let after_in = &name[in_pos + "  (in ".len()..];
        let Some(close_paren) = after_in.find(')') else {
            return (sym, Some(after_in), "");
        };
        let lib = &after_in[..close_paren];
        let mut rest = &after_in[close_paren + 1..];
        if let Some(after_load) = rest.strip_prefix("  load address ") {
            let trimmed = after_load
                .strip_prefix("0x")
                .or_else(|| after_load.strip_prefix("0X"))
                .unwrap_or(after_load);
            let hex_len = trimmed
                .bytes()
                .take_while(|b| b.is_ascii_hexdigit())
                .count();
            rest = &trimmed[hex_len..];
        }
        if let Some(after_plus) = rest.strip_prefix(" + ") {
            if let Some(hex_body) = after_plus
                .strip_prefix("0x")
                .or_else(|| after_plus.strip_prefix("0X"))
            {
                let hex_len = hex_body
                    .bytes()
                    .take_while(|b| b.is_ascii_hexdigit())
                    .count();
                rest = &hex_body[hex_len..];
            } else {
                let dec_len = after_plus
                    .bytes()
                    .take_while(|b| b.is_ascii_digit())
                    .count();
                rest = &after_plus[dec_len..];
            }
        }
        if let Some(after_br) = rest.strip_prefix("  [") {
            let trimmed = after_br
                .strip_prefix("0x")
                .or_else(|| after_br.strip_prefix("0X"))
                .unwrap_or(after_br);
            let hex_len = trimmed
                .bytes()
                .take_while(|b| b.is_ascii_hexdigit())
                .count();
            let after_hex = &trimmed[hex_len..];
            rest = after_hex.strip_prefix(']').unwrap_or(after_hex);
        }
        (sym, Some(lib), rest)
    }

    fn compare_standard(&self, a: usize, b: usize) -> i32 {
        let sc = self.compare_size_and_count(a, b);
        if sc != 0 {
            return sc;
        }
        let na = &self.nodes[a];
        let nb = &self.nodes[b];
        if na.address != 0 && na.name.contains("  (in ") {
            let (sym_a, lib_a, suf_a) = Self::parse_call_frame_parts(&na.name);
            let (sym_b, lib_b, suf_b) = Self::parse_call_frame_parts(&nb.name);
            let c1 = cmp_utf16(sym_a, sym_b);
            if c1 != Ordering::Equal {
                return if c1 == Ordering::Less { -1 } else { 1 };
            }
            if let (Some(la), Some(lb)) = (lib_a, lib_b) {
                let c2 = cmp_utf16(la, lb);
                if c2 != Ordering::Equal {
                    return if c2 == Ordering::Less { -1 } else { 1 };
                }
            }
            let c3 = cmp_utf16(suf_a, suf_b);
            if c3 != Ordering::Equal {
                return if c3 == Ordering::Less { -1 } else { 1 };
            }
            let ka = !na.children.is_empty();
            let kb = !nb.children.is_empty();
            if ka != kb {
                return if !ka { 1 } else { -1 };
            }
            return match na.address.cmp(&nb.address) {
                Ordering::Less => -1,
                Ordering::Equal => 0,
                Ordering::Greater => 1,
            };
        }
        match cmp_utf16(&na.name, &nb.name) {
            Ordering::Less => -1,
            Ordering::Equal => 0,
            Ordering::Greater => 1,
        }
    }

    fn compare_retain_cycle_top(&self, a: usize, b: usize) -> i32 {
        let gp_a = self.nodes[a].parent.and_then(|p| self.nodes[p].parent);
        let gp_b = self.nodes[b].parent.and_then(|p| self.nodes[p].parent);
        if gp_a.is_some() || gp_b.is_some() {
            let na = &self.nodes[a];
            let nb = &self.nodes[b];
            if na.num_bytes != 0 && nb.num_bytes != 0 {
                let ca = na.name.contains("ROOT CYCLE: ");
                let cb = nb.name.contains("ROOT CYCLE: ");
                if ca && !cb {
                    return -1;
                }
                if !ca && cb {
                    return 1;
                }
            } else if na.num_bytes != 0 && nb.num_bytes == 0 {
                return 1;
            } else if na.num_bytes == 0 && nb.num_bytes != 0 {
                return -1;
            }
        }
        self.compare_standard(a, b)
    }

    fn compare_main_thread_first(&self, a: usize, b: usize) -> i32 {
        let is_main = |s: &str| {
            s.starts_with("Thread_")
                && (s.contains("Main Thread") || s.contains("com.apple.main-thread"))
        };
        let na = &self.nodes[a];
        let nb = &self.nodes[b];
        if is_main(&na.name) {
            return -1;
        }
        if is_main(&nb.name) {
            return 1;
        }
        let sc = self.compare_size_and_count(a, b);
        if sc != 0 {
            return sc;
        }
        let va = objc_long_long_after_utf16_index(&na.name, 7) as u64;
        let vb = objc_long_long_after_utf16_index(&nb.name, 7) as u64;
        if va >= vb {
            1
        } else {
            -1
        }
    }

    /// Exact port of `-[VMUCallTreeNode printCallTreeToFile:cumulativeOutput:options:]`.
    pub fn print_call_tree<W: Write>(&self, out: &mut W, options: u64) -> io::Result<()> {
        let mut indent = String::from("    ");
        self.print_node(out, Self::ROOT, Some(&mut indent), 0, options)
    }

    /// Exact port of `-[VMUCallTreeNode callTreeHasBranches]` (`0x1cf856ac4`).
    pub fn call_tree_has_branches(&self) -> bool {
        let mut cur = Self::ROOT;
        while self.nodes[cur].children.len() == 1 {
            cur = self.nodes[cur].children[0];
        }
        self.nodes[cur].children.len() > 1
    }

    /// Exact port of `-[VMUCallTreeNode stringFromCallTreeWithOptions:]` (`0x1cf856b40`).
    pub fn string_from_call_tree_with_options(&self, options: u64) -> String {
        let mut out = Vec::new();
        if (options & 0x10) != 0 || self.call_tree_has_branches() {
            let mut indent = if (options & 0x20) != 0 {
                String::new()
            } else {
                String::from("    ")
            };
            let _ = self.print_node(&mut out, Self::ROOT, Some(&mut indent), 0, options);
        } else {
            let _ = self.print_node(&mut out, Self::ROOT, None, 0, options);
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    /// Exact port of `-[VMUCallTreeNode sumOfChildCounts]`.
    pub fn sum_of_child_counts(&self, node_id: usize) -> u32 {
        self.nodes[node_id]
            .children
            .iter()
            .fold(0u32, |acc, &cid| acc.wrapping_add(self.nodes[cid].count))
    }

    /// Exact port of `-[VMUCallTreeNode sortedChildren]` (`compare:` on children).
    pub fn sorted_children(&self, node_id: usize) -> Vec<usize> {
        let mut sorted = self.nodes[node_id].children.clone();
        if sorted.len() >= 2 {
            cf_merge_sort(&mut sorted, &mut |&lhs, &rhs| self.compare_standard(lhs, rhs));
        }
        sorted
    }

    /// Exact port of `-[VMUCallTreeNode compare:]` between two root trees (`0x1cf83be94`).
    pub fn compare_roots(&self, other: &Self) -> i32 {
        let na = &self.nodes[Self::ROOT];
        let nb = &other.nodes[Self::ROOT];
        match nb.num_bytes.cmp(&na.num_bytes) {
            Ordering::Less => -1,
            Ordering::Greater => 1,
            Ordering::Equal => match nb.count.cmp(&na.count) {
                Ordering::Less => -1,
                Ordering::Greater => 1,
                Ordering::Equal => match cmp_utf16(&na.name, &nb.name) {
                    Ordering::Less => -1,
                    Ordering::Equal => 0,
                    Ordering::Greater => 1,
                },
            },
        }
    }

    #[allow(dead_code)]
    /// Exact port of `-[VMUCallTreeNode invertedNode]` (`0x1cf856cdc`).
    pub fn inverted_node(&self) -> CallTreeArena {
        let mut inv = CallTreeArena::new_root();
        let mut path = Vec::new();
        for &cid in &self.nodes[Self::ROOT].children {
            self.invert_recursive(cid, &mut inv, &mut path);
        }
        inv
    }

    #[allow(dead_code)]
    fn invert_recursive(&self, node_id: usize, inv: &mut CallTreeArena, path: &mut Vec<usize>) {
        path.push(node_id);
        let node = &self.nodes[node_id];
        if !node.children.is_empty() {
            let child_sum = self.sum_of_child_counts(node_id);
            if node.count > child_sum {
                let pseudo_count = node.count - child_sum;
                inv.nodes[Self::ROOT].count =
                    inv.nodes[Self::ROOT].count.wrapping_add(pseudo_count);
                inv.nodes[Self::ROOT].num_bytes =
                    inv.nodes[Self::ROOT].num_bytes.wrapping_add(node.num_bytes);
                let mut cur = inv.add_child(
                    Self::ROOT,
                    format!("{}  [TOP OF STACK]", node.name),
                    node.address,
                    pseudo_count,
                    node.num_bytes,
                );
                for &anc_id in path.iter().rev() {
                    let anc = &self.nodes[anc_id];
                    cur = inv.add_child(cur, anc.name.clone(), anc.address, pseudo_count, node.num_bytes);
                }
            }
            for &cid in &node.children {
                self.invert_recursive(cid, inv, path);
            }
        } else {
            let leaf_count = node.count;
            let leaf_bytes = node.num_bytes;
            inv.nodes[Self::ROOT].count = inv.nodes[Self::ROOT].count.wrapping_add(leaf_count);
            inv.nodes[Self::ROOT].num_bytes =
                inv.nodes[Self::ROOT].num_bytes.wrapping_add(leaf_bytes);
            let mut cur = Self::ROOT;
            for &anc_id in path.iter().rev() {
                let anc = &self.nodes[anc_id];
                cur = inv.add_child(cur, anc.name.clone(), anc.address, leaf_count, leaf_bytes);
            }
        }
        path.pop();
    }

    fn print_node<W: Write>(
        &self,
        out: &mut W,
        node_id: usize,
        mut indent: Option<&mut String>,
        branch_point_count: u32,
        options: u64,
    ) -> io::Result<()> {
        let node = &self.nodes[node_id];
        if node.children.is_empty() {
            return Ok(());
        }
        let mode = if (options & 0x80) != 0 {
            CompareMode::Standard
        } else if (options & 0x40) != 0 {
            CompareMode::RetainCycleTop
        } else if node.parent.is_none()
            || (node.children.is_empty() && node.name.starts_with("Thread_"))
        {
            CompareMode::MainThreadFirst
        } else {
            CompareMode::Standard
        };

        let mut sorted = node.children.clone();
        if sorted.len() >= 2 {
            cf_merge_sort(&mut sorted, &mut |&lhs, &rhs| match mode {
                CompareMode::Standard => self.compare_standard(lhs, rhs),
                CompareMode::RetainCycleTop => self.compare_retain_cycle_top(lhs, rhs),
                CompareMode::MainThreadFirst => self.compare_main_thread_first(lhs, rhs),
            });
        }

        let num_sorted = sorted.len();
        let next_branch_point_count = if num_sorted > 1 {
            branch_point_count + 1
        } else {
            branch_point_count
        };

        if node.parent.is_none() && node.num_bytes != 0 && node.children.len() >= 2 {
            let bname = calltree_browser_name(node.count, node.num_bytes, &node.name);
            let pfx = indent.as_deref().map(String::as_str).unwrap_or("");
            writeln!(out, "{pfx}{bname}<< TOTAL >>")?;
            if let Some(ind) = indent.as_deref_mut() {
                ind.push_str("  ");
            }
        }

        let space_step = if (options & 8) != 0 { "   " } else { "  " };
        const MARKERS: [&str; 4] = ["| ", "+ ", "! ", ": "];
        let marker = MARKERS[((branch_point_count + 1) & 3) as usize];
        let mut prev_had_kids = false;

        for (i, &child_id) in sorted.iter().enumerate() {
            let child = &self.nodes[child_id];
            let child_has_kids = !child.children.is_empty();
            if node.parent.is_none() && node.children.len() >= 2 && (child_has_kids || prev_had_kids)
            {
                let pfx = indent.as_deref().map(String::as_str).unwrap_or("");
                if (options & 2) != 0 {
                    writeln!(out)?;
                } else if (options & 4) != 0 {
                    writeln!(out, "{pfx}----")?;
                }
            }
            prev_had_kids = child_has_kids;

            if i == 10
                && node.parent.is_some()
                && num_sorted >= 12
                && child.children.len() <= 1
                && child.address == 0
                && child.name.starts_with("CONTENT:")
            {
                let pfx = indent.as_deref().map(String::as_str).unwrap_or("");
                writeln!(out, "{pfx}{} ADDITIONAL CHILDREN", num_sorted - 10)?;
                break;
            }

            let line_body = if (options & 0x40) != 0 && child.count == 0 {
                child.name.clone()
            } else {
                calltree_browser_name(child.count, child.num_bytes, &child.name)
            };
            let pfx = indent.as_deref().map(String::as_str).unwrap_or("");
            writeln!(out, "{pfx}{line_body}")?;

            if let Some(ind) = indent.as_deref_mut() {
                let prev_len = ind.len();
                if (options & 8) != 0 || i + 1 >= num_sorted {
                    ind.push_str(space_step);
                } else {
                    ind.push_str(marker);
                }
                self.print_node(out, child_id, Some(ind), next_branch_point_count, options)?;
                ind.truncate(prev_len);
            } else {
                self.print_node(out, child_id, None, next_branch_point_count, options)?;
            }
        }
        Ok(())
    }
}

// ============================================================================
// Exact port of `_VMUSortIndexForLibraryPath` (`0x1cf8afc48`)
// ============================================================================

pub fn sort_index_for_library_path(path: &str) -> u32 {
    if path.is_empty() {
        return 0;
    }
    static REGEXES: OnceLock<[Regex; 12]> = OnceLock::new();
    let regexes = REGEXES.get_or_init(|| {
        [
            Regex::new(r"/(AppKit|UIKit(Core))\.framework|/libswiftAppKit.dylib").unwrap(),
            Regex::new(r"/Foundation.framework|/libswiftFoundation.dylib").unwrap(),
            Regex::new(r"/CoreFoundation.framework").unwrap(),
            Regex::new(r"/CoreData\.framework/|/libsql[^/]*\.dylib|/libswiftCoreData.dylib")
                .unwrap(),
            Regex::new(r"/(Web(Kit|Core)|JavaScriptCore)\.framework/").unwrap(),
            Regex::new(r"/(CFNetwork|IO)\.framework/").unwrap(),
            Regex::new(r"/(Core(Text|UI|Graphics|Video|Image|Media(IOServices)?|PDF)|ATS|ColorSync|ImageIO|Metal(Kit)?|OpenGL|Quartz(Core)?|QTKit|VideoToolbox|OpenCL|QD|IOSurface)\.framework|/libswiftCore(Graphics|Image).dylib").unwrap(),
            Regex::new(r"/(Speech[^/]*\.framework|[^/]*(A|a)udio[^/]*\.(framework|component|bundle|kext)|AppleHDA.kext)/").unwrap(),
            Regex::new(r"/(Security(Foundation|Interface|HI)?|Kerberos(Helper)?|TrustEvaluationAgent)\.framework/|/lib(crypto|ssl|sasl2)[^/]*\.dylib|/sasl2/").unwrap(),
            Regex::new(r"/(JavaVM|Ruby|Python|Tcl|Tk)\.framework/|/ruby/|/lib(tcl|tk|python|perl|swiftCore|swiftObjectiveC|c\+\+abi)[^/]*\.dylib").unwrap(),
            Regex::new(r"/usr/lib/((lib[^/]*\.dylib)|dyld|system)|/libswift(Darwin|Dispatch).dylib").unwrap(),
            Regex::new(r"/System/Library/(Private)?Frameworks/[^/]*\.framework/").unwrap(),
        ]
    });
    for (i, re) in regexes.iter().enumerate() {
        if re.is_match(path) {
            return (i + 1) as u32;
        }
    }
    const PREFIXES: [&str; 4] = [
        "/System/Library/Extensions",
        "/System",
        "/usr",
        "thread",
    ];
    for (i, pfx) in PREFIXES.iter().enumerate() {
        if path.starts_with(pfx) {
            return (13 + i) as u32;
        }
    }
    0
}

// ============================================================================
// Exact ports of `VMULeakDetector` node/reference helpers used by referenceTree
// ============================================================================

pub fn leak_detector_node_type_description(
    pg: &ProcessObjectGraph,
    node_idx: usize,
    details: &Node,
    malloc_by_size: bool,
) -> String {
    if details.node_type == 1 {
        if let Some(cls) = pg.class_info_for_node(node_idx) {
            let cname = pg.class_display_or_raw(cls);
            if !cname.is_empty() {
                return cname.to_string();
            }
        }
        if malloc_by_size {
            return format!("malloc<{}>", symbolication_memory_size_string(details.size));
        }
        return "malloc-block".to_string();
    }
    if node_type_is_vm_region(details.node_type) {
        let rtype = pg
            .vmu_vm_region_for_node(node_idx)
            .map(|(_, r)| pg.region_type(r))
            .unwrap_or("");
        return format!("VM: {rtype}");
    }
    match details.node_type {
        4 => "thread".to_string(),
        3 => "kernel".to_string(),
        _ => String::new(),
    }
}

pub fn leak_detector_reference_description(
    pg: &ProcessObjectGraph,
    src_node: usize,
    dst_node: usize,
    ri: ReferenceInfo,
    dst_desc: String,
) -> String {
    let src_details = &pg.nodes[src_node];
    let align_mask = if pg.pointer_size == 8 { 7u64 } else { 3u64 };
    if (ri.src_offset & align_mask) != 0 && src_details.node_type != 3 {
        return format!("unaligned +{}:  --> {dst_desc}", ri.src_offset as i64);
    }
    if let Some(dst_cls) = pg.class_info_for_node(dst_node) {
        if dst_cls.display_name().ends_with("Storage)") {
            return dst_desc;
        }
    }
    if let Some(src_cls) = pg.class_info_for_node(src_node) {
        if let Some(field) =
            src_cls.field_at_or_before_offset(ri.src_offset as u32, &pg.classes, &pg.fields)
        {
            let rel_off = (ri.src_offset as u32).saturating_sub(field.offset);
            let mut leaf_off = 0u32;
            let leaf = field.get_leaf_field_at_offset(rel_off, &mut leaf_off, &pg.fields);
            let ivar_name = field.full_ivar_name_at_offset(rel_off, &pg.fields);
            let kw = scan_type_keyword_description(leaf.scan_type);
            let kw_prefix = if kw.is_empty() {
                String::new()
            } else {
                format!("{kw} ")
            };
            return format!("{kw_prefix}{ivar_name} --> {dst_desc}");
        }
    }
    dst_desc
}

fn find_range_containing(sorted_ranges: &[(u64, u64)], addr: u64) -> Option<(u64, u64)> {
    let pos = sorted_ranges.partition_point(|r| r.0 <= addr);
    if pos == 0 {
        return None;
    }
    let (loc, len) = sorted_ranges[pos - 1];
    if addr.wrapping_sub(loc) < len {
        Some((loc, len))
    } else {
        None
    }
}

fn bsd_med3<T, F: FnMut(&T, &T) -> Ordering>(a: &[T], x: usize, y: usize, z: usize, cmp: &mut F) -> usize {
    if cmp(&a[x], &a[y]) == Ordering::Less {
        if cmp(&a[y], &a[z]) == Ordering::Less {
            y
        } else if cmp(&a[x], &a[z]) == Ordering::Less {
            z
        } else {
            x
        }
    } else if cmp(&a[y], &a[z]) == Ordering::Greater {
        y
    } else if cmp(&a[x], &a[z]) == Ordering::Less {
        x
    } else {
        z
    }
}

/// Exact port of Darwin `libsystem_c` `_qsort_b` (FreeBSD Bentley & McIlroy 1993 `qsort.c`).
fn bsd_qsort<T, F: FnMut(&T, &T) -> Ordering>(mut a: &mut [T], cmp: &mut F) {
    loop {
        let n = a.len();
        if n < 7 {
            for pm in 1..n {
                let mut pl = pm;
                while pl > 0 && cmp(&a[pl - 1], &a[pl]) == Ordering::Greater {
                    a.swap(pl, pl - 1);
                    pl -= 1;
                }
            }
            return;
        }
        let mut pm = n / 2;
        if n > 7 {
            let mut pl = 0usize;
            let mut pn = n - 1;
            if n > 40 {
                let d = n / 8;
                pl = bsd_med3(a, pl, pl + d, pl + 2 * d, cmp);
                pm = bsd_med3(a, pm - d, pm, pm + d, cmp);
                pn = bsd_med3(a, pn - 2 * d, pn - d, pn, cmp);
            }
            pm = bsd_med3(a, pl, pm, pn, cmp);
        }
        a.swap(0, pm);
        let mut pa = 1isize;
        let mut pb = 1isize;
        let mut pc = (n as isize) - 1;
        let mut pd = (n as isize) - 1;
        let mut swap_cnt = false;
        loop {
            while pb <= pc {
                let r = cmp(&a[pb as usize], &a[0]);
                if r == Ordering::Greater {
                    break;
                }
                if r == Ordering::Equal {
                    swap_cnt = true;
                    a.swap(pa as usize, pb as usize);
                    pa += 1;
                }
                pb += 1;
            }
            while pb <= pc {
                let r = cmp(&a[pc as usize], &a[0]);
                if r == Ordering::Less {
                    break;
                }
                if r == Ordering::Equal {
                    swap_cnt = true;
                    a.swap(pc as usize, pd as usize);
                    pd -= 1;
                }
                pc -= 1;
            }
            if pb > pc {
                break;
            }
            a.swap(pb as usize, pc as usize);
            swap_cnt = true;
            pb += 1;
            pc -= 1;
        }
        if !swap_cnt {
            for pm_i in 1..n {
                let mut pl_i = pm_i;
                while pl_i > 0 && cmp(&a[pl_i - 1], &a[pl_i]) == Ordering::Greater {
                    a.swap(pl_i, pl_i - 1);
                    pl_i -= 1;
                }
            }
            return;
        }
        let s1 = pa.min(pb - pa) as usize;
        for i in 0..s1 {
            a.swap(i, (pb as usize) - s1 + i);
        }
        let s2 = (pd - pc).min((n as isize) - 1 - pd) as usize;
        for i in 0..s2 {
            a.swap((pb as usize) + i, n - s2 + i);
        }
        let left_len = (pb - pa) as usize;
        let right_len = (pd - pc) as usize;
        if left_len > 1 {
            bsd_qsort(&mut a[..left_len], cmp);
        }
        if right_len > 1 {
            a = &mut a[n - right_len..];
        } else {
            return;
        }
    }
}

// ============================================================================
// Exact port of `-[VMUReferenceTreeAnalyzer buildReferenceTree]` (`0x1cf80de70`)
// ============================================================================

pub fn build_reference_tree(
    pg: &ProcessObjectGraph,
    group_by_type: bool,
    show_region_virtual_size: bool,
) -> CallTreeArena {
    let n = pg.node_namespace_size();
    let mut tree = CallTreeArena::new_root();
    if n == 0 {
        return tree;
    }

    let mut calltree_nodes: Vec<Option<usize>> = vec![None; n];
    let mut visited = vec![false; n];
    let mut bfs_queue: Vec<u32> = Vec::with_capacity(n);

    // 1. Discover all root nodes (`_VMUWithRootNodeMarkingMap` + root callback)
    let mut first_vm_root: Option<u32> = None;
    for u in 0..n {
        if pg.is_node_dead(u) {
            continue;
        }
        let nd = &pg.nodes[u];
        if node_is_root(nd) {
            if first_vm_root.is_none() && nd.node_type == 2 {
                first_vm_root = Some(u as u32);
            }
            visited[u] = true;
            bfs_queue.push(u as u32);
        }
    }

    // 2. Sort roots (`_qsort_b` with `block_invoke.9`)
    bsd_qsort(&mut bfs_queue, &mut |&a, &b| {
        if Some(a) == first_vm_root && Some(b) != first_vm_root {
            return Ordering::Less;
        }
        if Some(b) == first_vm_root && Some(a) != first_vm_root {
            return Ordering::Greater;
        }
        if a == b {
            return Ordering::Equal;
        }
        let sa = pg
            .vmu_vm_region_for_node(a as usize)
            .map(|(_, r)| sort_index_for_library_path(pg.region_path(r)))
            .unwrap_or(0);
        let sb = pg
            .vmu_vm_region_for_node(b as usize)
            .map(|(_, r)| sort_index_for_library_path(pg.region_path(r)))
            .unwrap_or(0);
        match (sa != 0, sb != 0) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => Ordering::Equal,
            (true, true) => sa.cmp(&sb),
        }
    });

    // 3. BFS spanning tree over owning references
    let mut qi = 0usize;
    while qi < bfs_queue.len() {
        let u = bfs_queue[qi] as usize;
        qi += 1;

        let mut pending_ct_node: Option<usize> = calltree_nodes[u];
        let mut root_label: Option<String> = None;
        let mut binary_name: Option<&str> = None;
        let mut multi_ref_sym_ranges: Vec<(u64, u64)> = Vec::new();

        if pending_ct_node.is_none() {
            let reg = pg.vmu_vm_region_for_node(u).map(|(_, r)| r);
            if let Some(r) = reg {
                if r.is_submap() {
                    continue;
                }
            }
            let rtype = reg.map(|r| pg.region_type(r)).unwrap_or("");
            let rpath = reg.map(|r| pg.region_path(r)).unwrap_or("");
            let last_comp = rpath.rsplit('/').next().unwrap_or("");
            if reg.is_some() && rtype.starts_with("__DATA") && !last_comp.is_empty() {
                binary_name = Some(last_comp);
                pending_ct_node = Some(CallTreeArena::ROOT);

                // Pre-pass (`block_invoke.27`): find non-objc symbol ranges with >=2 consecutive owning refs
                let mut temp_visited = visited.clone();
                let mut cur_sec_range: (u64, u64) = (0, 0);
                let mut cur_sec_is_objc = false;
                let mut prev_sym_range: (u64, u64) = (0, 0);
                let mut prev_added = false;
                let src_base = pg.nodes[u].address;

                for &(ename, _, dst_u32) in pg.edges_of_node(u) {
                    let dst = dst_u32 as usize;
                    if dst >= n {
                        continue;
                    }
                    let ri = pg.reference_info(ename);
                    if !is_owning_reference(ri.scan_type) || temp_visited[dst] {
                        continue;
                    }
                    temp_visited[dst] = true;
                    let src_addr = src_base.wrapping_add(ri.src_offset);
                    if src_addr.wrapping_sub(cur_sec_range.0) >= cur_sec_range.1 {
                        if let Some((sloc, slen, sname)) = pg.binary_section_ranges.lookup(src_addr)
                        {
                            cur_sec_range = (sloc, slen);
                            cur_sec_is_objc = sname.starts_with("__DATA __objc");
                        } else {
                            cur_sec_range = (0, 0);
                            cur_sec_is_objc = false;
                        }
                    }
                    if cur_sec_is_objc {
                        continue;
                    }
                    if src_addr.wrapping_sub(prev_sym_range.0) < prev_sym_range.1 {
                        if !prev_added {
                            multi_ref_sym_ranges.push(prev_sym_range);
                            prev_added = true;
                        }
                    } else if let Some((rloc, rlen, _)) = pg.region_symbol_lookup(src_addr) {
                        prev_sym_range = (rloc, rlen);
                        prev_added = false;
                    } else {
                        prev_sym_range = (0, 0);
                        prev_added = false;
                    }
                }
                multi_ref_sym_ranges.sort_by_key(|r| r.0);
            } else {
                root_label = if rtype == "Stack" {
                    Some(format!("Stack of {rpath}"))
                } else {
                    pg.node_description(u)
                };
            }
        }

        // Main outgoing edge pass (`block_invoke.33`)
        let src_base = pg.nodes[u].address;
        let mut cur_group_range: (u64, u64) = (0, 0);
        let mut cur_group_ct_node: Option<usize> = None;

        for &(ename, _, dst_u32) in pg.edges_of_node(u) {
            let dst = dst_u32 as usize;
            if dst >= n {
                continue;
            }
            let ri = pg.reference_info(ename);
            if !is_owning_reference(ri.scan_type) || visited[dst] {
                continue;
            }
            visited[dst] = true;
            bfs_queue.push(dst_u32);

            if let Some(lbl) = root_label.take() {
                let root_ct = tree.add_unique_child(CallTreeArena::ROOT, lbl, 0, 1, 0);
                pending_ct_node = Some(root_ct);
                calltree_nodes[u] = Some(root_ct);
            }

            let dst_details = &pg.nodes[dst];
            let mut child_name = if let Some(bin) = binary_name {
                let src_addr = src_base.wrapping_add(ri.src_offset);
                if src_addr.wrapping_sub(cur_group_range.0) >= cur_group_range.1 {
                    let sec_name = pg.binary_section_ranges.string_for_address(src_addr);
                    if let Some(sname) = sec_name.filter(|s| s.starts_with("__DATA __objc")) {
                        if let Some((sloc, slen, _)) = pg.binary_section_ranges.lookup(src_addr) {
                            cur_group_range = (sloc, slen);
                        } else {
                            cur_group_range = (0, 0);
                        }
                        let grp_parent = pending_ct_node.unwrap_or(CallTreeArena::ROOT);
                        cur_group_ct_node = Some(tree.add_unique_child(
                            grp_parent,
                            format!("{bin} {sname}"),
                            0,
                            0,
                            0,
                        ));
                    } else if let Some((mloc, mlen)) =
                        find_range_containing(&multi_ref_sym_ranges, src_addr)
                            .filter(|&(_, l)| l != 0)
                    {
                        cur_group_range = (mloc, mlen);
                        let sname = sec_name.unwrap_or("");
                        let sym_name = pg
                            .region_symbol_name_for_address(src_addr)
                            .unwrap_or("");
                        let grp_parent = pending_ct_node.unwrap_or(CallTreeArena::ROOT);
                        cur_group_ct_node = Some(tree.add_unique_child(
                            grp_parent,
                            format!("{bin} {sname}: '{sym_name}[]'"),
                            0,
                            0,
                            0,
                        ));
                    } else {
                        cur_group_range = (0, 0);
                        cur_group_ct_node = None;
                    }
                }
                if group_by_type && cur_group_ct_node.is_some() {
                    leak_detector_node_type_description(pg, dst, dst_details, false)
                } else {
                    let ref_desc = pg
                        .reference_description(ri, u, dst, 0)
                        .unwrap_or_default();
                    format!("{bin} {ref_desc}")
                }
            } else {
                let dst_desc = if group_by_type {
                    leak_detector_node_type_description(pg, dst, dst_details, false)
                } else {
                    pg.node_description(dst).unwrap_or_default()
                };
                leak_detector_reference_description(pg, u, dst, ri, dst_desc)
            };

            let mut child_bytes = dst_details.size;
            if !show_region_virtual_size && node_type_is_vm_region(dst_details.node_type) {
                if let Some((_, r)) = pg.vmu_vm_region_for_node(dst) {
                    child_bytes = r.charged_size();
                    if !group_by_type {
                        let d_str = symbolication_memory_size_string(r.dirty_size);
                        let s_str = symbolication_memory_size_string(r.swapped_out_size);
                        child_name = format!("{child_name}  dirty: {d_str}  swapped: {s_str}");
                        if r.purgable_vol_size != 0 {
                            let pv_str = symbolication_memory_size_string(r.purgable_vol_size);
                            child_name = format!("{child_name}  purgableVolatile: {pv_str}");
                        }
                    }
                } else {
                    child_bytes = 0;
                }
            }

            let parent_ct = cur_group_ct_node
                .or(pending_ct_node)
                .unwrap_or(CallTreeArena::ROOT);
            let child_ct = if group_by_type {
                tree.add_child(parent_ct, child_name, 0, 1, child_bytes)
            } else {
                tree.add_unique_child(parent_ct, child_name, 0, 1, child_bytes)
            };
            calltree_nodes[dst] = Some(child_ct);
        }
    }

    tree.add_child_counts_into_node();
    tree
}

pub fn run_reference_tree<W: Write>(
    pg: &ProcessObjectGraph,
    group_by_type: bool,
    show_region_virtual_size: bool,
    out: &mut W,
) -> io::Result<()> {
    let tree = build_reference_tree(pg, group_by_type, show_region_virtual_size);
    tree.print_call_tree(out, 0)?;
    writeln!(out)
}
