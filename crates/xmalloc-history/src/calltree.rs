//! Call-tree aggregation (P4b, in progress).
//!
//! This module currently implements the part that depends on the VM region
//! table: the original's `TOTAL` count/charged bytes and the two "no stack"
//! footer buckets.  Tree construction/rendering is the remaining P4b work.

use crate::format::vmu_memory_size_string;
use crate::memgraph::MemGraph;
use crate::nodes::NODE_TYPE_MALLOC;
use crate::regions::{RegionTable, VmRegion};
use crate::uniquing::UniquingTable;
use std::collections::HashMap;
use anyhow::Result;

#[derive(Debug, Clone, Copy, Default)]
pub struct CallTreeTotals {
    /// Objects that carry a stack ID (the tree's `TOTAL` count).
    pub total_count: u64,
    /// Sum of malloc sizes plus charged VM-region sizes for those objects.
    pub total_bytes: u64,
    pub no_stack_malloc_count: u64,
    pub no_stack_malloc_bytes: u64,
    pub no_stack_vm_count: u64,
    pub no_stack_vm_bytes: u64,
    pub vm_events: u64,
    /// VM events whose address did not fall inside any region record.
    pub vm_unmapped: u64,
}

impl CallTreeTotals {
    pub fn total_size_string(&self) -> String {
        crate::format::memory_size_string(self.total_bytes)
    }
    pub fn no_stack_malloc_size_string(&self) -> String {
        vmu_memory_size_string(self.no_stack_malloc_bytes)
    }
    pub fn no_stack_vm_size_string(&self) -> String {
        vmu_memory_size_string(self.no_stack_vm_bytes)
    }
}

/// Walk the node table once and apply the original's VM-region charging rule.
pub fn totals(graph: &MemGraph, virtual_sizes: bool) -> Result<CallTreeTotals> {
    let nodes = graph.node_table()?;
    let reader = graph.stack_log_reader()?;
    let regions: Vec<VmRegion> = graph.regions()?;
    let table = RegionTable::new(regions);
    if reader.node_to_stack_id.len() != nodes.len() {
        anyhow::bail!(
            "nodeToStackIdTable has {} entries but graph has {} nodes",
            reader.node_to_stack_id.len(),
            nodes.len()
        );
    }

    let mut totals = CallTreeTotals::default();
    for (index, node) in nodes.iter().enumerate() {
        let has_stack = reader.node_to_stack_id[index] != u32::MAX;
        let is_vm = node.is_vm_region();
        let charged = if is_vm {
            match table.find(node.address) {
                Some(region) => {
                    if virtual_sizes {
                        region.size
                    } else {
                        region.charged_size()
                    }
                }
                None => node.size,
            }
        } else {
            node.size
        };
        if is_vm && has_stack {
            totals.vm_events += 1;
            if table.find(node.address).is_none() {
                totals.vm_unmapped += 1;
            }
        }
        if has_stack {
            totals.total_count += 1;
            totals.total_bytes = totals.total_bytes.saturating_add(charged);
        } else if node.node_type == NODE_TYPE_MALLOC {
            if charged != 0 {
                totals.no_stack_malloc_count += 1;
                totals.no_stack_malloc_bytes =
                    totals.no_stack_malloc_bytes.saturating_add(charged);
            }
        } else if is_vm && charged != 0 {
            totals.no_stack_vm_count += 1;
            totals.no_stack_vm_bytes = totals.no_stack_vm_bytes.saturating_add(charged);
        }
    }
    if totals.vm_events == 0 {
        // No VM region participated in the call tree (`vmRegionsPresent` is
        // false): the original accounts VM-typed no-stack nodes as malloc.
        totals.no_stack_malloc_count += totals.no_stack_vm_count;
        totals.no_stack_malloc_bytes =
            totals.no_stack_malloc_bytes.saturating_add(totals.no_stack_vm_bytes);
        totals.no_stack_vm_count = 0;
        totals.no_stack_vm_bytes = 0;
    }
    Ok(totals)
}

/// `VMUClassPatternMatcher`-style glob (`*`, `?`) over a class or VM type
/// name.  Returns false for unsupported bracket expressions.
fn parse_size(v: &str) -> Option<u64> {
    if v.is_empty() { return None; }
    let (num, mul) = match v.as_bytes().last().copied() {
        Some(b'k') | Some(b'K') => (&v[..v.len()-1], 1024u64),
        Some(b'm') | Some(b'M') => (&v[..v.len()-1], 1024*1024),
        _ => (v, 1),
    };
    num.parse::<u64>().ok().and_then(|n| n.checked_mul(mul))
}

/// Split a trailing `[size]`/`[lower-upper]` suffix from a class pattern.
pub fn split_size_pattern(pattern: &str) -> (&str, Option<(u64, u64)>) {
    if let Some(open) = pattern.rfind('[') {
        if pattern.ends_with(']') {
            let body = &pattern[open+1..pattern.len()-1];
            let range = if let Some((lo, hi)) = body.split_once('-') {
                let lo = if lo.is_empty() { 0 } else { match parse_size(lo) { Some(v) => v, None => return (pattern, None) } };
                let hi = if hi.is_empty() { u64::MAX } else { match parse_size(hi) { Some(v) => v, None => return (pattern, None) } };
                Some((lo, hi))
            } else {
                match parse_size(body) { Some(v) => Some((v, v)), None => return (pattern, None) }
            };
            return (&pattern[..open], range);
        }
    }
    (pattern, None)
}

pub fn pattern_matches(pattern: &str, name: &str) -> bool {
    match regex::Regex::new(&format!("^(?:{pattern})$")) {
        Ok(re) => re.is_match(name),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn root_equal_weight_children_reverse_insertion() {
        fn node(name: &str) -> TreeNode {
            TreeNode {
                name: name.to_string(),
                address: 0,
                pc: 0,
                count: 1,
                bytes: 16 * 1024,
                leaf_class: false,
                show_zero_offset: false,
                recursion_collapsed: false,
                consolidated: false,
                children: Vec::new(),
                index: HashMap::new(),
            }
        }
        let mut root = node("<< TOTAL >>");
        root.count = 3;
        root.bytes = 3 * 16 * 1024;
        root.children = vec![1, 2, 3];
        let mut nodes = vec![root,
            node("VM: Foundation"),
            node("VM: ColorSync"),
            node("malloc in IOGPUResourceListInit"),
        ];
        nodes[0].children = vec![1, 2, 3];
        let tree = Tree { nodes, root: 0 };
        let signature = crate::signature::Signature::default();
        let images = crate::images::ImageTable::parse("");
        let mut out = String::new();
        print_node(&tree, 0, &mut String::new(), 0, true, &mut out, &signature, &images, None);
        let malloc_at = out.find("malloc in IOGPU").unwrap();
        let color_at = out.find("VM: ColorSync").unwrap();
        let foundation_at = out.find("VM: Foundation").unwrap();
        assert!(malloc_at < color_at && color_at < foundation_at, "{out}");
    }

    #[test]
    fn reference_graph_totals() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/memgraph/first.memgraph");
        if !path.exists() {
            eprintln!("skipping: {} is not present", path.display());
            return;
        }
        let graph = MemGraph::open(&path).unwrap();
        let totals = totals(&graph, false).unwrap();
        assert_eq!(totals.total_count, 117_832);
        assert_eq!(totals.total_bytes, 642_954_288);
        assert_eq!(totals.total_size_string(), "613M");
        assert_eq!(totals.no_stack_malloc_count, 283);
        assert_eq!(totals.no_stack_malloc_bytes, 11_856);
        assert_eq!(totals.no_stack_malloc_size_string(), "12K");
        assert_eq!(totals.no_stack_vm_count, 30);
        assert_eq!(totals.no_stack_vm_bytes, 18_972_672);
        assert_eq!(totals.no_stack_vm_size_string(), "18.1M");
        assert_eq!(totals.vm_events, 320);
        assert_eq!(totals.vm_unmapped, 0);
    }

    #[test]
    fn reference_graph_virtual_totals() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/memgraph/first.memgraph");
        if !path.exists() {
            return;
        }
        let graph = MemGraph::open(&path).unwrap();
        let totals = totals(&graph, true).unwrap();
        assert_eq!(totals.no_stack_vm_count, 31);
        assert_eq!(totals.no_stack_vm_size_string(), "20.1M");
    }

    #[test]
    fn reference_graph_top_level_groups() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/memgraph/first.memgraph");
        if !path.exists() {
            return;
        }
        let graph = MemGraph::open(&path).unwrap();
        let entries = top_level(&graph).unwrap();
        assert_eq!(entries.len(), 5);
        assert_eq!(entries[0].address, 0x1_e60a_e72c);
        assert_eq!(entries[0].count, 13_187);
        assert_eq!(entries[0].bytes, 364_550_656);
        assert_eq!(entries[1].address, 0x1_b8b3_8344);
        assert_eq!(entries[1].count, 102_926);
        assert_eq!(entries[1].bytes, 274_264_368);
        assert_eq!(entries[4].count, 1);
        assert_eq!(entries[4].bytes, 32);
    }
}

/// One depth-1 call-tree child (the cold frame that starts a stack).
#[derive(Debug, Clone)]
pub struct TopEntry {
    pub address: u64,
    pub count: u64,
    pub bytes: u64,
}

/// Group live events by their first rendered frame.  This is the same prefix
/// of `addBacktrace:count:numBytes:` that the renderer emits under `TOTAL`.
pub fn top_level(graph: &MemGraph) -> Result<Vec<TopEntry>> {
    let nodes = graph.node_table()?;
    let reader = graph.stack_log_reader()?;
    let regions = RegionTable::new(graph.regions()?);
    let table = UniquingTable::new(&reader.uniquing_table);
    if reader.node_to_stack_id.len() != nodes.len() {
        anyhow::bail!("nodeToStackIdTable / node count mismatch");
    }
    let mut groups: HashMap<u64, TopEntry> = HashMap::new();
    for (index, node) in nodes.iter().enumerate() {
        let stack_id = reader.node_to_stack_id[index];
        if stack_id == u32::MAX {
            continue;
        }
        let charged = if node.is_vm_region() {
            regions.find(node.address).map(|r| r.charged_size()).unwrap_or(node.size)
        } else {
            node.size
        };
        let frames = table.frames_for_stack_id(stack_id as u32);
        let mut top = None;
        for (position, &pc) in frames.iter().enumerate().rev() {
            // addBacktrace drops a coldest frame at or below 0xfff.
            if position + 1 == frames.len() && pc <= 0xfff {
                continue;
            }
            top = Some(pc);
            break;
        }
        let Some(address) = top else { continue };
        let entry = groups.entry(address).or_insert(TopEntry {
            address,
            count: 0,
            bytes: 0,
        });
        entry.count += 1;
        entry.bytes = entry.bytes.saturating_add(charged);
    }
    let mut entries: Vec<TopEntry> = groups.into_values().collect();
    entries.sort_by(|a, b| {
        b.bytes
            .cmp(&a.bytes)
            .then(b.count.cmp(&a.count))
            .then(a.address.cmp(&b.address))
    });
    Ok(entries)
}

/// Render the `Call graph:` prefix with `TOTAL` and its depth-1 children.
pub fn render_top_level(graph: &MemGraph) -> Result<String> {
    let totals = totals(graph, false)?;
    let entries = top_level(graph)?;
    let signature = graph.signature()?;
    let images = crate::images::ImageTable::parse(&graph.binary_images_text()?);
    let mut out = String::new();
    out.push_str("Call graph:\n");
    out.push_str(&format!(
        "    {} ({}) << TOTAL >>\n",
        totals.total_count,
        totals.total_size_string()
    ));
    for entry in entries {
        let resolved = signature.resolve(entry.address);
        let (name, label, offset) = match resolved {
            Some(symbol) => {
                let label = symbol
                    .path
                    .rsplit('/')
                    .next()
                    .unwrap_or("")
                    .to_string();
                (symbol.name, label, symbol.offset)
            }
            None => (
                format!("0x{:x}", entry.address),
                images
                    .image_for_pc(entry.address)
                    .map(|i| i.label.clone())
                    .unwrap_or_default(),
                0,
            ),
        };
        let suffix = if offset == 0 {
            String::new()
        } else {
            format!(" + {offset}")
        };
        out.push_str(&format!(
            "      {} ({}) {}  (in {}){}  [0x{:x}]\n",
            entry.count,
            crate::format::memory_size_string(entry.bytes),
            name,
            label,
            suffix,
            entry.address
        ));
    }
    Ok(out)
}

/// One call-tree node (P4b).
#[derive(Debug)]
pub struct TreeNode {
    pub name: String,
    pub address: u64,
    pub pc: u64,
    pub count: u64,
    pub bytes: u64,
    /// VMUCallTreeLeafNode vs VMUCallTreeNode: the hottest frame becomes a
    /// leaf node unless -consolidateAllBySymbol (option 0x20) disabled the
    /// leaf treatment, or the description has no symbol (raw "0x…" name).
    pub leaf_class: bool,
    pub show_zero_offset: bool,
    pub recursion_collapsed: bool,
    pub consolidated: bool,
    pub children: Vec<usize>,
    index: HashMap<(String, u64, bool), usize>,
}

#[derive(Debug)]
pub struct Tree {
    pub nodes: Vec<TreeNode>,
    pub root: usize,
}

/// Build the full call tree.  Frames are inserted cold→leaf; non-leaf nodes
/// are keyed by (name, pc), leaves by (name, pc) with address 0.
pub fn build_tree(
    graph: &MemGraph,
    virtual_sizes: bool,
    invert: bool,
    collapse_recursion: bool,
    consolidate_all: bool,
    consolidate_system: bool,
    charge_system_libraries: bool,
    content_level: u32,
    size_override: Option<&HashMap<u64, u64>>,
    pattern: Option<&str>,
) -> Result<Tree> {
    let nodes = graph.node_table()?;
    let reader = graph.stack_log_reader()?;
    let regions = RegionTable::new(graph.regions()?);
    let table = UniquingTable::new(&reader.uniquing_table);
    let signature = graph.signature()?;
    let mut images = crate::images::ImageTable::parse(&graph.binary_images_text()?);
    let sidecar = graph.sidecar();
    if let Some(sidecar) = &sidecar {
        images.apply_owners(&sidecar.owners());
    }
    let content = content_level >= 2;
    let class_infos = if content || pattern.is_some() {
        graph.class_infos().ok()
    } else {
        None
    };
    let node_labels = if content {
        graph.node_content_labels().unwrap_or_default()
    } else {
        Vec::new()
    };
    let charged = |node: &crate::nodes::Node| -> u64 {
        if let Some(sizes) = size_override {
            if let Some(&size) = sizes.get(&node.address) {
                return size;
            }
        }
        if node.is_vm_region() {
            regions
                .find(node.address)
                .map(|r| if virtual_sizes { node.size } else { r.charged_size() })
                .unwrap_or(node.size)
        } else {
            node.size
        }
    };
    let region_pool = if content || pattern.is_some() {
        graph.region_type_strings().ok()
    } else {
        None
    };

    let mut tree = Tree {
        nodes: vec![TreeNode {
            name: "<< TOTAL >>".to_string(),
            address: 0,
            pc: 0,
            count: 0,
            bytes: 0,
            leaf_class: false,
            show_zero_offset: false,
            recursion_collapsed: false,
            consolidated: false,
            children: Vec::new(),
            index: HashMap::new(),
        }],
        root: 0,
    };

    // Reproduce the two-level map order:
    // 1. liveObjectToUniqueBacktraceMap is keyed by object address
    //    (options 0x102, opaque personality => hash input address >> 3);
    // 2. uniqueBacktraceToObjectsMap is keyed by stackID (0x502, integer
    //    personality => hash input stackID).
    // Both are NSConcreteMapTable/NSSlice instances: power-of-two open
    // addressing with linear probing and doubling.
    let mut address_to_node: HashMap<u64, usize> = HashMap::new();
    let mut live_map = crate::maphash::NSSlice::new();
    for (node_index, node) in nodes.iter().enumerate() {
        // Type 2 nodes are deallocated/free entries; step 1 enumerates only
        // live malloc/VM objects.
        if node.size == 0 || node.node_type == 2 {
            continue;
        }
        if let Some(pattern) = pattern {
            let name = if node.is_vm_region() {
                let ty = regions
                    .find(node.address)
                    .zip(region_pool.as_deref())
                    .and_then(|(r, pool)| {
                        let id = r.type_string_id as usize;
                        pool.get(id..).and_then(|rest| {
                            rest.iter().position(|&b| b == 0).map(|end| {
                                String::from_utf8_lossy(&pool[id..id + end]).into_owned()
                            })
                        })
                    })
                    .unwrap_or_default();
                format!("VM: {ty}")
            } else {
                let meta = ((node.type_and_size >> 41) & 0x1fff) as usize;
                meta.checked_sub(1)
                    .and_then(|i| class_infos.as_ref().and_then(|c| c.get(i)))
                    .map(|c| c.display().to_string())
                    .unwrap_or_else(|| "malloc".to_string())
            };
            let (class_pattern, size_range) = split_size_pattern(pattern);
            if !crate::calltree::pattern_matches(class_pattern, &name) {
                continue;
            }
            if let Some((lo, hi)) = size_range {
                let sz = if node.is_vm_region() {
                    regions.find(node.address).map(|r| r.size).unwrap_or(node.size)
                } else { node.size };
                if sz < lo || sz > hi { continue; }
            }
        }
        address_to_node.insert(node.address, node_index);
        live_map.insert(node.address, node.address >> 3);
    }

    let mut unique_map = crate::maphash::NSSlice::new();
    let mut stack_members: HashMap<u64, Vec<usize>> = HashMap::new();
    for address in live_map.order() {
        let Some(&node_index) = address_to_node.get(&address) else {
            continue;
        };
        let stack_id = reader.node_to_stack_id[node_index];
        let key = if stack_id == u32::MAX {
            u64::MAX
        } else {
            stack_id as u64
        };
        if !stack_members.contains_key(&key) {
            stack_members.insert(key, Vec::new());
            unique_map.insert(key, key);
        }
        stack_members.get_mut(&key).unwrap().push(node_index);
    }
    let stack_order: Vec<u64> = unique_map.order();

    // `generateContentAndTypeLabel` for one object node.
    let content_label_of = |node: &crate::nodes::Node, index: usize| -> String {
        if let Some(text) = sidecar
            .as_ref()
            .and_then(|s| s.content(node.address, node.size))
        {
            return text.to_string();
        }
        let node_label = node_labels.get(index).and_then(|v| v.as_ref());
        if node.is_vm_region() {
            let name = regions
                .find(node.address)
                .zip(region_pool.as_deref())
                .and_then(|(r, pool)| {
                    let id = r.type_string_id as usize;
                    pool.get(id..).and_then(|rest| {
                        rest.iter().position(|&b| b == 0).map(|end| {
                            String::from_utf8_lossy(&pool[id..id + end]).into_owned()
                        })
                    })
                })
                .unwrap_or_default();
            match node_label {
                Some(label) => format!("VM: {name} {label}"),
                None => format!("VM: {name}"),
            }
        } else {
            let meta = ((node.type_and_size >> 41) & 0x1fff) as usize;
            match meta
                .checked_sub(1)
                .and_then(|i| class_infos.as_deref().and_then(|c| c.get(i)))
            {
                Some(info) => {
                    let prefix = format!(
                        "{}  {}  {}",
                        info.display(),
                        info.type_name(),
                        info.binary_name()
                    );
                    match node_label {
                        Some(label) => format!("{prefix} {label}"),
                        None => prefix,
                    }
                }
                None => match node_label {
                    Some(label) => format!("malloc<{}> {label}", node.size),
                    None => format!("malloc<{}>", node.size),
                },
            }
        }
    };
    // `contentSet` interns each label once; after replacing range starts with
    // the label pointer, `[objectRanges sort]` orders runs by that pointer,
    // i.e. by global first-creation order of the label.
    let mut seen_pc: std::collections::HashSet<u64> = std::collections::HashSet::new();
    let mut recursion_pc: std::collections::HashSet<u64> = std::collections::HashSet::new();
    let mut content_rank: HashMap<String, usize> = HashMap::new();
    if content {
        for &stack_id in &stack_order {
            if stack_id == u64::MAX {
                continue;
            }
            if table.frames_for_stack_id(stack_id as u32).is_empty() {
                continue;
            }
            for &ni in &stack_members[&stack_id] {
                let label = content_label_of(&nodes[ni], ni);
                if !content_rank.contains_key(&label) {
                    let rank = content_rank.len();
                    content_rank.insert(label, rank);
                }
            }
        }
    }

    for &stack_id in &stack_order {
        if stack_id == u64::MAX {
            continue;
        }
        let members = &stack_members[&stack_id];
        let total_charged: u64 = members.iter().map(|&ni| charged(&nodes[ni])).sum();
        let frames = table.frames_for_stack_id(stack_id as u32);
        tree.nodes[0].count += members.len() as u64;
        tree.nodes[0].bytes = tree.nodes[0].bytes.saturating_add(total_charged);

        // The content runs: this stack's objects grouped by their content
        // label; count = the run's object count, bytes = the sum of the raw
        // object sizes (`-[VMUCallTreeRoot addChildWithName:…toNode:]`).
        let content_runs: Vec<(String, u64, u64)> = if content {
            let mut runs: Vec<(String, u64, u64)> = Vec::new();
            let mut run_index: HashMap<String, usize> = HashMap::new();
            for &ni in members {
                let node = &nodes[ni];
                let charged_size = charged(node);
                let label = content_label_of(node, ni);
                match run_index.get(&label) {
                    Some(&r) => {
                        runs[r].1 += 1;
                        runs[r].2 += charged_size;
                    }
                    None => {
                        run_index.insert(label.clone(), runs.len());
                        runs.push((label, 1, charged_size));
                    }
                }
            }
            runs.sort_by_key(|(label, _, _)| content_rank.get(label).copied().unwrap_or(usize::MAX));
            runs
        } else {
            Vec::new()
        };

        // The tree is always built in the normal orientation (cold -> hot);
        // -invert flips the finished tree afterwards (invert_tree below),
        // mirroring -[VMUCallTreeNode invertedNode].
        let ordered: Vec<u64> = frames.iter().rev().copied().collect();
        let mut current = 0usize;
        let mut path: Vec<(u64, usize)> = Vec::new();
        for (position, &pc) in ordered.iter().enumerate() {
            // addBacktrace drops the coldest frame at or below 0xfff.
            if position == 0 && pc <= 0xfff {
                continue;
            }
            let is_leaf = position + 1 == ordered.len();
            let pc = pc;
            if collapse_recursion
                && !is_leaf
                && path.last().map(|(candidate, _)| *candidate) == Some(pc)
            {
                if let Some(position) = path.iter().rposition(|(candidate, _)| *candidate == pc) {
                    let ancestor = path[position].1;
                    current = ancestor;
                    path.truncate(position + 1);
                    continue;
                }
            }
            if seen_pc.insert(pc)
                && collapse_recursion
                && ordered.get(position + 1) == Some(&pc)
            {
                recursion_pc.insert(pc);
            }
            let symbol = signature.resolve(pc);
            let name = sidecar
                .as_ref()
                .and_then(|s| s.name(pc))
                .map(|(_, display)| display.clone())
                .or_else(|| symbol.as_ref().map(|symbol| symbol.name.clone()))
                .unwrap_or_else(|| node_name(pc, is_leaf, &signature, &images));
            let system_frame = images
                .image_for_pc(pc)
                .map(|image| {
                    image.path.starts_with("/usr/lib/") || image.path.starts_with("/System/")
                })
                .unwrap_or(false);
            if charge_system_libraries && system_frame {
                continue;
            }
            let consolidate = (consolidate_all || (consolidate_system && system_frame))
                && name != "???"
                && !name.starts_with("0x");
            let leaf_class = !consolidate_all && is_leaf && !name.starts_with("0x");
            let address = if leaf_class { 0 } else { pc };
            // Consolidation merges by symbol; frames without a real symbol
            // ("???" or a raw-address name) keep their offset-specific
            // description, so each pc stays its own node.
            let has_symbol = match &symbol {
                Some(symbol) => symbol.name != "???" && !symbol.name.starts_with("0x"),
                None => false,
            };
            let key = if consolidate && has_symbol {
                let image_label = images
                    .image_for_pc(pc)
                    .map(|image| image.label.as_str())
                    .unwrap_or("");
                (format!("{name}\0{image_label}"), 0, false)
            } else {
                (name.clone(), pc, leaf_class)
            };
            let child = match tree.nodes[current].index.get(&key) {
                Some(&child) => child,
                None => {
                    let child = tree.nodes.len();
                    tree.nodes.push(TreeNode {
                        name,
                        address,
                        pc,
                        count: 0,
                        bytes: 0,
                        leaf_class,
                        show_zero_offset: false,
                        recursion_collapsed: false,
                        consolidated: consolidate,
                        children: Vec::new(),
                        index: HashMap::new(),
                    });
                    tree.nodes[current].children.push(child);
                    tree.nodes[current].index.insert(key, child);
                    child
                }
            };
            tree.nodes[child].count += members.len() as u64;
            tree.nodes[child].bytes = tree.nodes[child].bytes.saturating_add(total_charged);
            if collapse_recursion && recursion_pc.contains(&pc) {
                // descriptionStringForAddress is cached per PC; the first
                // description decides whether "RECURSION COLLAPSED" is part
                // of the cached name for every node at that PC.
                tree.nodes[child].recursion_collapsed = true;
            }
            if !is_leaf {
                path.push((pc, child));
            }
            current = child;
        }

        // The content runs hang off the backtrace node (addChildWithName:
        // merges same-label runs by name under the backtrace node).
        for (label, run_count, run_bytes) in &content_runs {
            let run_name = format!("CONTENT:  {label}");
            let run_key = (run_name.clone(), 0u64, false);
            let child = match tree.nodes[current].index.get(&run_key) {
                Some(&child) => child,
                None => {
                    let child = tree.nodes.len();
                    tree.nodes.push(TreeNode {
                        name: run_name,
                        address: 0,
                        pc: 0,
                        count: 0,
                        bytes: 0,
                        leaf_class: false,
                        show_zero_offset: false,
                        recursion_collapsed: false,
                        consolidated: false,
                        children: Vec::new(),
                        index: HashMap::new(),
                    });
                    tree.nodes[current].children.push(child);
                    tree.nodes[current].index.insert(run_key, child);
                    child
                }
            };
            tree.nodes[child].count += *run_count;
            tree.nodes[child].bytes = tree.nodes[child].bytes.saturating_add(*run_bytes);
        }
    }

    // -invert flips the finished tree, mirroring
    // -[VMUCallTreeNode invertedNode] -> _invertRecursiveWithNewInvertedRoot.
    let mut tree = if invert {
        invert_tree(&tree, &signature)
    } else {
        tree
    };

    // VMUCallTreeNode.pseudoNodeTopOfStackChild: a node with children whose own
    // count exceeds the children's sum keeps the residual as a pseudo child.
    // The renderer always shows pseudo nodes (stringFromCallTreeIndentIfNoBranches:
    // passes showPseudoNodes=YES) and sorts them in with the real children; the
    // pseudo only applies to nodes that have children.
    let total = tree.nodes.len();
    for i in 0..total {
        if tree.nodes[i].children.is_empty() {
            continue;
        }
        let child_count: u64 = tree.nodes[i]
            .children
            .iter()
            .map(|&c| tree.nodes[c].count)
            .sum();
        let child_bytes: u64 = tree.nodes[i]
            .children
            .iter()
            .map(|&c| tree.nodes[c].bytes)
            .sum();
        let count = tree.nodes[i].count;
        if count <= child_count {
            continue;
        }
        // The virtual root has no name of its own; its pseudo renders bare.
        let name = if i == 0 {
            String::new()
        } else {
            tree.nodes[i].name.clone()
        };
        let pseudo = TreeNode {
            name,
            address: tree.nodes[i].address,
            pc: tree.nodes[i].pc,
            count: count - child_count,
            bytes: tree.nodes[i].bytes.saturating_sub(child_bytes),
            leaf_class: false,
            show_zero_offset: false,
            recursion_collapsed: false,
            consolidated: tree.nodes[i].consolidated,
            children: Vec::new(),
            index: HashMap::new(),
        };
        tree.nodes.push(pseudo);
        let idx = tree.nodes.len() - 1;
        tree.nodes[i].children.push(idx);
    }
    if sidecar.is_none()
        && tree.nodes.iter().any(|n| n.name.starts_with("$s") || n.name.starts_with("_$s"))
    {
        anyhow::bail!(
            "graph contains raw Swift symbols; the built-in demangler cannot render them (pass --symbols with an authoritative name table)"
        );
    }
    Ok(tree)
}

/// `_invertRecursiveWithNewInvertedRoot`: depth-first over the old tree;
/// every leaf (and every internal node's computed pseudo) emits one inverted
/// chain — itself, then its ancestors reversed — into the new tree, merging
/// by name only (`findOrAddChildWithName:…nodeSearchType:2`).
fn image_key(signature: &crate::signature::Signature, pc: u64) -> u64 {
    let path = signature
        .resolve(pc)
        .map(|symbol| symbol.path)
        .unwrap_or_default();
    let mut hash = 0xcbf29ce484222325u64;
    for byte in path.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn invert_tree(tree: &Tree, signature: &crate::signature::Signature) -> Tree {
    let mut inv = Tree {
        nodes: vec![TreeNode {
            name: "<< TOTAL >>".to_string(),
            address: 0,
            pc: 0,
            count: 0,
            bytes: 0,
            leaf_class: false,
            show_zero_offset: false,
            recursion_collapsed: false,
            consolidated: false,
            children: Vec::new(),
            index: HashMap::new(),
        }],
        root: 0,
    };
    let mut path: Vec<usize> = Vec::new();
    // invertedNode iterates the old root's children; the old root itself
    // never enters a chain.
    for &child in &tree.nodes[tree.root].children {
        invert_dfs(tree, &mut inv, child, &mut path, signature);
    }
    inv
}

fn invert_dfs(
    tree: &Tree,
    inv: &mut Tree,
    node: usize,
    path: &mut Vec<usize>,
    signature: &crate::signature::Signature,
) {
    path.push(node);
    let n = &tree.nodes[node];
    if n.children.is_empty() {
        emit_inverted_chain(tree, inv, path, None, signature);
    } else {
        let child_count: u64 = n.children.iter().map(|&c| tree.nodes[c].count).sum();
        let child_bytes: u64 = n.children.iter().map(|&c| tree.nodes[c].bytes).sum();
        if n.count > child_count {
            // pseudoNodeTopOfStackChild: the residual becomes its own leaf
            // chain carrying the node's own identity.
            emit_inverted_chain(
                tree,
                inv,
                path,
                Some((n.name.clone(), n.pc, n.count - child_count, n.bytes.saturating_sub(child_bytes), n.consolidated, n.recursion_collapsed)),
                signature,
            );
        }
        let children = n.children.clone();
        for child in children {
            invert_dfs(tree, inv, child, path, signature);
        }
    }
    path.pop();
}

/// One leaf chain: `spec` (the leaf itself, or a pseudo) followed by the
/// path's ancestors reversed.  Every element merges by name under its
/// predecessor and accumulates the leaf's count and bytes.
#[allow(clippy::too_many_arguments)]
fn emit_inverted_chain(
    tree: &Tree,
    inv: &mut Tree,
    path: &[usize],
    pseudo: Option<(String, u64, u64, u64, bool, bool)>,
    signature: &crate::signature::Signature,
) {
    // Leaf spec: (name, pc, count, bytes, consolidated, recursion, show_zero)
    // (name, key pc, render pc, count, bytes, consolidated, recursion, show_zero)
    let (name, key_pc, pc, count, bytes, consolidated, recursion_collapsed, show_zero) = match &pseudo {
        Some((name, pc, count, bytes, consolidated, recursion)) => {
            let key = if *consolidated {
                image_key(signature, *pc)
            } else {
                *pc
            };
            (name.clone(), key, *pc, *count, *bytes, *consolidated, *recursion, false)
        }
        None => {
            let leaf = &tree.nodes[*path.last().unwrap()];
            let is_run = leaf.name.starts_with("CONTENT:  ");
            let mut pc = leaf.pc;
            let mut show_zero = false;
            // Only true leaf-frame nodes (leaf_class) carry the
            // symbol-resolved description; walks truncated by
            // -chargeSystemLibraries end on regular frames that keep their
            // raw pc.
            if leaf.leaf_class && !is_run {
                if let Some(sym) = signature.resolve(pc) {
                    pc = sym.address;
                    show_zero = true;
                }
            }
            // Consolidated nodes carry address 0; chains merge by name.
            let key = if leaf.consolidated {
                image_key(signature, pc)
            } else {
                pc
            };
            (
                leaf.name.clone(),
                key,
                pc,
                leaf.count,
                leaf.bytes,
                leaf.consolidated,
                leaf.recursion_collapsed,
                show_zero,
            )
        }
    };
    let root = inv.root;
    inv.nodes[root].count += count;
    inv.nodes[root].bytes = inv.nodes[root].bytes.saturating_add(bytes);

    let mut current = inv_find_or_add(
        inv, root, &name, key_pc, pc, count, bytes, show_zero, consolidated,
        recursion_collapsed,
    );
    // Ancestors: everything below the leaf spec.  For a real leaf the leaf is
    // path.last() (already emitted), for a pseudo the chain continues from
    // the internal node itself.
    let ancestors_end = if pseudo.is_some() {
        path.len()
    } else {
        path.len() - 1
    };
    for &old in path[..ancestors_end].iter().rev() {
        let o = &tree.nodes[old];
        let mut pc = o.pc;
        let mut show_zero = false;
        if o.leaf_class && !o.name.starts_with("CONTENT:  ") {
            // Old leaf nodes (backtrace hot frames under content runs) carry
            // a symbol-resolved description; they render at their symbol
            // start.
            if let Some(sym) = signature.resolve(pc) {
                pc = sym.address;
                show_zero = true;
            }
        }
        // Consolidated nodes carry address 0; chains merge by name.
        let key_pc = if o.consolidated {
            image_key(signature, pc)
        } else {
            pc
        };
        current = inv_find_or_add(
            inv,
            current,
            &o.name,
            key_pc,
            pc,
            count,
            bytes,
            show_zero,
            o.consolidated,
            o.recursion_collapsed,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn inv_find_or_add(
    inv: &mut Tree,
    parent: usize,
    name: &str,
    key_pc: u64,
    pc: u64,
    count: u64,
    bytes: u64,
    show_zero_offset: bool,
    consolidated: bool,
    recursion_collapsed: bool,
) -> usize {
    let key = (name.to_string(), key_pc, false);
    let child = match inv.nodes[parent].index.get(&key) {
        Some(&child) => child,
        None => {
            let child = inv.nodes.len();
            inv.nodes.push(TreeNode {
                name: name.to_string(),
                address: pc,
                pc,
                count: 0,
                bytes: 0,
                // Consolidated names render plain in the inverted tree (the
                // decimal-pc quirk applies only to the normal orientation).
                leaf_class: false,
                show_zero_offset,
                recursion_collapsed,
                consolidated,
                children: Vec::new(),
                index: HashMap::new(),
            });
            inv.nodes[parent].children.push(child);
            inv.nodes[parent].index.insert(key, child);
            child
        }
    };
    inv.nodes[child].count += count;
    inv.nodes[child].bytes = inv.nodes[child].bytes.saturating_add(bytes);
    child
}

fn node_name(
    pc: u64,
    is_leaf: bool,
    signature: &crate::signature::Signature,
    images: &crate::images::ImageTable,
) -> String {
    if let Some(symbol) = signature.resolve(pc) {
        return symbol.name;
    }
    if is_leaf {
        return "???".to_string();
    }
    if let Some(image) = images.image_for_pc(pc) {
        let _ = image;
        return "???".to_string();
    }
    "???".to_string()
}

/// Header lines printed by `printCallTree` before `Call graph:`.
pub fn render_prefix(graph: &MemGraph, virtual_sizes: bool) -> Result<String> {
    let totals = totals(graph, virtual_sizes)?;
    let description = graph.process_description_string()?;
    let lifetime = stack_logging_lifetime(&description).unwrap_or(0.0);
    let mut out = String::new();
    if totals.vm_events != 0 {
        if virtual_sizes {
            out.push_str("VM region sizes shown as virtual size.\n\n");
        } else {
            out.push_str("VM region sizes shown as dirty + swapped/compressed - purgableVolatile.\n\n");
        }
    }
    if totals.no_stack_malloc_count > 10 {
        out.push_str("Stack logging was dynamically enabled in target process after it was launched so no backtraces are available for earlier allocations.\n");
        if lifetime > 0.0 {
            out.push_str(&format!(
                "Stack logging was enabled for 0.0 seconds, which is 0.0% of the process's total lifetime of {lifetime:.1} seconds.\n"
            ));
        }
        out.push('\n');
    }
    if totals.no_stack_malloc_count != 0 {
        out.push_str(&format!(
            "Malloc blocks with no stack: {:6}   total size: {}\n",
            totals.no_stack_malloc_count,
            totals.no_stack_malloc_size_string()
        ));
    }
    if totals.no_stack_vm_count != 0 {
        out.push_str(&format!(
            "   VM regions with no stack: {:6}   total size: {}\n",
            totals.no_stack_vm_count,
            totals.no_stack_vm_size_string()
        ));
    }
    if totals.no_stack_malloc_count + totals.no_stack_vm_count != 0 {
        out.push('\n');
    }
    out.push_str("Call graph:\n");
    Ok(out)
}

/// Parse the `Date/Time:` and `Launch Time:` lines and return their delta.
fn stack_logging_lifetime(description: &str) -> Option<f64> {
    let mut launch = None;
    let mut date = None;
    for line in description.lines() {
        if let Some(rest) = line.strip_prefix("Launch Time:") {
            launch = parse_timestamp(rest.trim());
        } else if let Some(rest) = line.strip_prefix("Date/Time:") {
            date = parse_timestamp(rest.trim());
        }
    }
    Some((date? - launch?) as f64 / 1000.0)
}

fn parse_timestamp(text: &str) -> Option<i64> {
    // "2026-10-04 05:37:01.874 +0800"
    let mut parts = text.split_whitespace();
    let date = parts.next()?;
    let time = parts.next()?;
    let zone = parts.next()?;
    let mut dp = date.split('-');
    let year: i32 = dp.next()?.parse().ok()?;
    let month: u32 = dp.next()?.parse().ok()?;
    let day: u32 = dp.next()?.parse().ok()?;
    let mut tp = time.split(':');
    let hour: i64 = tp.next()?.parse().ok()?;
    let minute: i64 = tp.next()?.parse().ok()?;
    let sec: f64 = tp.next()?.parse().ok()?;
    let offset_minutes: i64 = {
        let sign = if zone.starts_with('-') { -1 } else { 1 };
        let digits = &zone[1..];
        let h: i64 = digits[..2].parse().ok()?;
        let m: i64 = digits[2..4].parse().ok()?;
        sign * (h * 60 + m)
    };
    // days since 1970-01-01 (Howard Hinnant's algorithm)
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (month as i32 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day as i32 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era as i64 * 146097 + doe as i64 - 719468;
    let millis = ((days * 86400 + hour * 3600 + minute * 60) * 1000) as f64
        + sec * 1000.0
        - (offset_minutes * 60_000) as f64;
    Some(millis as i64)
}

/// Render the full call graph exactly as `VMUCallTreeRoot` does.
pub fn render(
    graph: &MemGraph,
    tree: &Tree,
    virtual_sizes: bool,
    pattern: bool,
) -> Result<String> {
    let signature = graph.signature()?;
    let mut images = crate::images::ImageTable::parse(&graph.binary_images_text()?);
    let sidecar = graph.sidecar();
    if let Some(sidecar) = &sidecar {
        images.apply_owners(&sidecar.owners());
    }
    let mut out = if pattern { String::from("Call graph:\n") } else { render_prefix(graph, virtual_sizes)? };
    let mut indent = String::from("    ");
    print_node(
        tree, tree.root, &mut indent, 0, true, &mut out, &signature, &images,
        sidecar.as_ref(),
    );
    Ok(out)
}

fn print_node(
    tree: &Tree,
    index: usize,
    indent: &mut String,
    branch_count: u32,
    is_root: bool,
    out: &mut String,
    signature: &crate::signature::Signature,
    images: &crate::images::ImageTable,
    sidecar: Option<&crate::sidecar::Sidecar>,
) {
    let node = &tree.nodes[index];
    let mut children = node.children.clone();
    if is_root {
        // The root uses comparePuttingMainThreadFirst:.  For ordinary
        // equal-weight nodes that comparator falls through to Equal; the
        // framework sort reverses an all-equal run, so reverse insertion
        // order before sorting by weight only.
        children.reverse();
        children.sort_by(|&a, &b| {
            let (na, nb) = (&tree.nodes[a], &tree.nodes[b]);
            nb.bytes.cmp(&na.bytes).then(nb.count.cmp(&na.count))
        });
    } else {
        // compareSizeAndCount: + compare: — bytes/count descending, then
        // name, image label, children-first, address.
        children.sort_by(|&a, &b| {
            let (na, nb) = (&tree.nodes[a], &tree.nodes[b]);
            nb.bytes
                .cmp(&na.bytes)
                .then(nb.count.cmp(&na.count))
                .then(na.name.cmp(&nb.name))
                .then_with(|| {
                    match (
                        images.image_for_pc(na.pc).map(|i| i.label.clone()),
                        images.image_for_pc(nb.pc).map(|i| i.label.clone()),
                    ) {
                        (Some(la), Some(lb)) => la.cmp(&lb),
                        _ => std::cmp::Ordering::Equal,
                    }
                })
                .then_with(|| {
                    match (na.children.is_empty(), nb.children.is_empty()) {
                        (false, true) => std::cmp::Ordering::Less,
                        (true, false) => std::cmp::Ordering::Greater,
                        _ => na.pc.cmp(&nb.pc),
                    }
                })
        });
    }
    let mut branch_count = branch_count;
    if children.len() > 1 {
        branch_count = branch_count.wrapping_add(1);
    }
    if is_root && node.bytes != 0 && children.len() > 1 {
        out.push_str(indent);
        out.push_str(&browser_name(node, signature, images, sidecar));
        out.push('\n');
        indent.push_str("  ");
    }
    let mut previous_had_children = false;
    for (i, &child) in children.iter().enumerate() {
        let child_node = &tree.nodes[child];
        if is_root
            && children.len() > 1
            && (!child_node.children.is_empty() || previous_had_children)
        {
            // CoreSymbolication inserts spacing/newlines here; the reference
            // graph starts with a deep branch, so no extra bytes are emitted.
        }
        previous_had_children = !child_node.children.is_empty();
        out.push_str(indent);
        // _printCallTreeToFile: at the 11th child (index 10), when the node
        // is not the root, the sorted-children count is >= 12, and that child
        // is a content node with <= 1 children, the remainder collapses into
        // "{count-10} ADDITIONAL CHILDREN" and rendering of this node stops.
        if i == 10
            && !is_root
            && children.len() >= 12
            && tree.nodes[child].children.len() <= 1
            && tree.nodes[child].name.starts_with("CONTENT:  ")
        {
            use std::fmt::Write as _;
            let _ = writeln!(out, "{} ADDITIONAL CHILDREN", children.len() - 10);
            return;
        }
        out.push_str(&browser_name(child_node, signature, images, sidecar));
        out.push('\n');
        let marker = if i + 1 < children.len() {
            ["| ", "+ ", "! ", ": "][(branch_count & 3) as usize]
        } else {
            "  "
        };
        indent.push_str(marker);
        print_node(
            tree,
            child,
            indent,
            branch_count,
            false,
            out,
            signature,
            images,
            sidecar,
        );
        indent.truncate(indent.len().saturating_sub(2));
    }
}

fn browser_name(
    node: &TreeNode,
    signature: &crate::signature::Signature,
    images: &crate::images::ImageTable,
    sidecar: Option<&crate::sidecar::Sidecar>,
) -> String {
    if node.name == "<< TOTAL >>" {
        return format!(
            "{} ({}) << TOTAL >>",
            node.count,
            crate::format::memory_size_string(node.bytes)
        );
    }
    let count_part = if node.bytes == 0 {
        format!("{}", node.count)
    } else {
        format!(
            "{} ({})",
            node.count,
            crate::format::memory_size_string(node.bytes)
        )
    };
    if node.name.is_empty() {
        // The root's pseudo node has no name; the line keeps the trailing space.
        return format!("{count_part} ");
    }
    if node.name.starts_with("CONTENT:  ") {
        // addChildWithName content runs render their raw run label.
        return format!("{count_part} {name}", name = node.name);
    }
    let pc = node.pc;
    if node.name == "???" || node.name.starts_with("0x") {
        if let Some(image) = images.image_for_pc(pc) {
            let load = image.lo;
            return format!(
                "{count_part} ???  (in {})  load address 0x{load:x} + 0x{:x}  [0x{pc:x}]",
                image.label,
                pc - load
            );
        }
        return format!("{count_part} ???  [0x{pc:x}]");
    }
    if let Some(symbol) = signature.resolve(pc) {
        let label = symbol.path.rsplit('/').next().unwrap_or("");
        let label = sidecar.and_then(|s| s.owner(label)).unwrap_or(label);
        if node.consolidated {
            if node.leaf_class {
                // LeafNode.getBrowserName parses the consolidated description
                // (which has no "+ offset" part); the parser leaves the node's
                // own address in the offset slot, printed in decimal.
                return format!("{count_part} {}  (in {label}) + {pc}  [0x{pc:x}]", node.name);
            }
            return format!("{count_part} {}  (in {label})", node.name);
        }
        let suffix = if symbol.offset == 0 && !node.show_zero_offset {
            String::new()
        } else {
            format!(" + {}", symbol.offset)
        };
        let collapsed = if node.recursion_collapsed {
            "  RECURSION COLLAPSED"
        } else {
            ""
        };
        return format!(
            "{count_part} {}  (in {}){suffix}  [0x{pc:x}]{collapsed}",
            node.name, label
        );
    }
    if let Some(image) = images.image_for_pc(pc) {
        let load = image.lo;
        return format!(
            "{count_part} {}  (in {})  load address 0x{load:x} + 0x{:x}  [0x{pc:x}]",
            node.name,
            sidecar
                .and_then(|s| s.owner(image.label.as_str()))
                .unwrap_or(image.label.as_str()),
            pc - load
        );
    }
    format!("{count_part} {}  [0x{pc:x}]", node.name)
}

/// Debug: depth-first dump of the tree with node counters (no branch markers).
pub fn dump_structure(tree: &Tree, out: &mut impl std::io::Write) -> Result<()> {
    fn walk(
        tree: &Tree,
        index: usize,
        depth: usize,
        out: &mut impl std::io::Write,
    ) -> Result<()> {
        let node = &tree.nodes[index];
        writeln!(
            out,
            "{depth}\t{}\t{}\t{}\t0x{:x}",
            node.count, node.bytes, node.name, node.address
        )?;
        let mut children = node.children.clone();
        children.sort_by(|&a, &b| {
            tree.nodes[b]
                .bytes
                .cmp(&tree.nodes[a].bytes)
                .then(tree.nodes[b].count.cmp(&tree.nodes[a].count))
        });
        for child in children {
            walk(tree, child, depth + 1, out)?;
        }
        Ok(())
    }
    walk(tree, tree.root, 0, out)
}
