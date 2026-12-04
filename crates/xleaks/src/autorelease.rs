use crate::format::symbolication_memory_size_string;
use crate::memgraph::{
    is_owning_reference, node_is_root, node_type_is_vm_region, ProcessObjectGraph,
};
use crate::reftree::{leak_detector_reference_description, CallTreeArena};
use std::collections::HashSet;
use std::io::{self, Write};

fn find_hottest_pool_page(
    pg: &ProcessObjectGraph,
    start_page: usize,
    child_offset: u64,
    max_steps: usize,
) -> usize {
    let mut cur = start_page;
    for _ in 0..=max_steps {
        let mut next_child = None;
        for &(ename, _, dst_u32) in pg.edges_of_node(cur) {
            let ri = pg.reference_info(ename);
            if ri.src_offset == child_offset {
                let dst = dst_u32 as usize;
                if pg.node_is_autorelease_pool_content_page(dst) {
                    next_child = Some(dst);
                }
                break;
            }
            if ri.src_offset > child_offset {
                break;
            }
        }
        if let Some(c) = next_child {
            cur = c;
        } else {
            break;
        }
    }
    cur
}

/// Returns chain of pool pages ordered `[hottest, ..., coldest]`, removing each from `orphan_set`.
fn reattach_chain_hottest_to_coldest(
    pg: &ProcessObjectGraph,
    start_page: usize,
    orphan_set: &mut Vec<usize>,
    parent_offset: u64,
    child_offset: u64,
) -> Vec<usize> {
    let max_chain = orphan_set.len().max(1);
    let mut cur = find_hottest_pool_page(pg, start_page, child_offset, max_chain);
    let mut chain = Vec::new();
    while chain.len() < max_chain {
        chain.push(cur);
        if let Some(pos) = orphan_set.iter().position(|&p| p == cur) {
            orphan_set.remove(pos);
        }
        let mut parent_node = None;
        for &(ename, _, dst_u32) in pg.edges_of_node(cur) {
            let ri = pg.reference_info(ename);
            if ri.src_offset == parent_offset {
                let dst = dst_u32 as usize;
                if pg.node_is_autorelease_pool_content_page(dst) {
                    parent_node = Some(dst);
                }
                break;
            }
            if ri.src_offset > parent_offset {
                break;
            }
        }
        if let Some(p) = parent_node {
            cur = p;
        } else {
            break;
        }
    }
    chain
}

fn memory_tree_held_by_autoreleased_node(
    pg: &ProcessObjectGraph,
    root_node: usize,
    already_seen: &mut [bool],
    group_by_type: bool,
    show_virtual: bool,
) -> Option<String> {
    let n = pg.node_namespace_size();
    if root_node >= n || already_seen[root_node] {
        return None;
    }
    let mut tree = CallTreeArena::new_root();
    let mut ct_nodes: Vec<Option<usize>> = vec![None; n];
    let mut queue = Vec::new();

    already_seen[root_node] = true;
    queue.push(root_node);

    let root_desc = pg.node_description(root_node).unwrap_or_default();
    let mut root_bytes = pg.nodes[root_node].size;
    if !show_virtual && node_type_is_vm_region(pg.nodes[root_node].node_type) {
        root_bytes = pg
            .vmu_vm_region_for_node(root_node)
            .map(|(_, r)| r.charged_size())
            .unwrap_or(0);
    }
    let root_ct = if group_by_type {
        tree.add_child(CallTreeArena::ROOT, root_desc, 0, 1, root_bytes)
    } else {
        tree.add_unique_child(CallTreeArena::ROOT, root_desc, 0, 1, root_bytes)
    };
    ct_nodes[root_node] = Some(root_ct);

    let mut has_children = false;
    let mut qi = 0usize;
    while qi < queue.len() {
        let u = queue[qi];
        qi += 1;
        let parent_ct = ct_nodes[u].unwrap_or(CallTreeArena::ROOT);
        for &(ename, _, dst_u32) in pg.edges_of_node(u) {
            let dst = dst_u32 as usize;
            if dst >= n || pg.is_node_dead(dst) {
                continue;
            }
            let ri = pg.reference_info(ename);
            if !is_owning_reference(ri.scan_type) || already_seen[dst] {
                continue;
            }
            already_seen[dst] = true;
            queue.push(dst);

            let dst_details = &pg.nodes[dst];
            let base_desc = pg.node_description(dst).unwrap_or_default();
            let mut child_name = leak_detector_reference_description(pg, u, dst, ri, base_desc);
            let mut child_bytes = dst_details.size;
            if !show_virtual && node_type_is_vm_region(dst_details.node_type) {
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
            let child_ct = if group_by_type {
                tree.add_child(parent_ct, child_name, 0, 1, child_bytes)
            } else {
                tree.add_unique_child(parent_ct, child_name, 0, 1, child_bytes)
            };
            ct_nodes[dst] = Some(child_ct);
            has_children = true;
        }
    }

    if !has_children {
        return None;
    }
    tree.add_child_counts_into_node();
    Some(tree.string_from_call_tree_with_options(0x38))
}

/// Runs `--autoreleasePools` and returns the process exit code (`1` if `total_entries != 0`, else `0`).
pub fn run_autorelease_pools<W: Write>(
    pg: &ProcessObjectGraph,
    group_by_type: bool,
    show_virtual: bool,
    quiet: bool,
    out: &mut W,
) -> io::Result<i32> {
    let n = pg.node_namespace_size();
    let (parent_off, child_off, first_entry_off) = pg.autorelease_pool_offsets;

    let mut roots = vec![false; n];
    for u in 0..n {
        if !pg.is_node_dead(u) && node_is_root(&pg.nodes[u]) {
            roots[u] = true;
        }
    }
    let reach_no_pools = pg.mark_reachable_nodes(&roots, 2);
    let reach_with_pools = pg.mark_reachable_nodes(&roots, 0);

    let mut total_held_blocks = 0u64;
    let mut total_held_bytes = 0u64;
    for u in 0..n {
        if !pg.is_node_dead(u) && reach_with_pools[u] && !reach_no_pools[u] {
            total_held_blocks += 1;
            total_held_bytes += pg.nodes[u].size;
        }
    }

    let mut thread_names: Vec<String> = Vec::new();
    let mut thread_pools: Vec<Option<usize>> = Vec::new();
    let mut orphan_pages: Vec<usize> = Vec::new();
    let mut content_blocks_count = 0u64;
    let mut content_blocks_bytes = 0u64;

    // Pass over active nodes to collect threads, stack/pthread pool links, and pool content pages
    let mut pending_vm_nodes = Vec::new();
    for u in 0..n {
        if pg.is_node_dead(u) {
            continue;
        }
        let nd = &pg.nodes[u];
        if nd.node_type == 4 {
            let tname = pg
                .thread_name_ranges
                .string_for_address(nd.address)
                .unwrap_or("<unknown-thread-name>")
                .to_string();
            thread_names.push(tname);
        } else if nd.node_type == 2 {
            pending_vm_nodes.push(u);
        } else if pg.node_is_autorelease_pool_content_page(u) {
            orphan_pages.push(u);
            content_blocks_count += 1;
            content_blocks_bytes += nd.size;
        }
    }

    thread_pools.resize(thread_names.len(), None);
    let mut found_main_thread_pool = false;

    for u in pending_vm_nodes {
        let Some((_, r)) = pg.vmu_vm_region_for_node(u) else {
            continue;
        };
        if r.is_stack() {
            let rpath = pg.region_path(r);
            if rpath.len() >= 8 && rpath.starts_with("thread ") {
                if let Ok(tid) = rpath[7..].trim().parse::<usize>() {
                    if (tid > 0 && tid < thread_pools.len())
                        || (tid == 0 && !found_main_thread_pool && !thread_pools.is_empty())
                    {
                        for &(ename, _, dst_u32) in pg.edges_of_node(u) {
                            let dst = dst_u32 as usize;
                            if !pg.node_is_autorelease_pool_content_page(dst) {
                                continue;
                            }
                            let ri = pg.reference_info(ename);
                            let desc = pg
                                .node_description_with_dest(u, dst, ri)
                                .unwrap_or_default();
                            if desc.contains("thread-specific-data key 43") {
                                thread_pools[tid] = Some(dst);
                            }
                        }
                    }
                }
            }
        } else if !found_main_thread_pool && !thread_pools.is_empty() {
            let rtype = pg.region_type(r);
            let last_comp = pg.region_path(r).rsplit('/').next().unwrap_or("");
            if rtype.starts_with("__DATA") && last_comp.starts_with("dyld") {
                if let Some((sym_loc, _)) = pg.range_for_symbol_name_in_region("_main_thread", r) {
                    let tsd_off = sym_loc
                        .wrapping_sub(pg.nodes[u].address)
                        .wrapping_add(if pg.pointer_size == 8 { 0x238 } else { 0x15c });
                    for &(ename, _, dst_u32) in pg.edges_of_node(u) {
                        if pg.reference_info(ename).src_offset == tsd_off {
                            thread_pools[0] = Some(dst_u32 as usize);
                            found_main_thread_pool = true;
                            break;
                        }
                    }
                } else {
                    for &(_, _, dst_u32) in pg.edges_of_node(u) {
                        let dst = dst_u32 as usize;
                        if pg.node_is_autorelease_pool_content_page(dst) {
                            thread_pools[0] = Some(dst);
                            found_main_thread_pool = true;
                            break;
                        }
                    }
                }
            }
        }
    }

    // Pre-tally total entries, unique entries, and direct pool-only blocks/bytes across all pool pages
    let mut total_entries = 0u64;
    let mut unique_entries_set: HashSet<usize> = HashSet::new();
    let mut direct_only_set: HashSet<usize> = HashSet::new();
    let mut direct_only_bytes = 0u64;

    for u in 0..n {
        if !pg.node_is_autorelease_pool_content_page(u) {
            continue;
        }
        for &(ename, _, dst_u32) in pg.edges_of_node(u) {
            let ri = pg.reference_info(ename);
            if ri.src_offset < first_entry_off as u64 {
                continue;
            }
            let dst = dst_u32 as usize;
            if dst >= n || pg.is_node_dead(dst) {
                continue;
            }
            let dst_nd = &pg.nodes[dst];
            if dst_nd.size == 0
                && pg
                    .class_info_for_node(dst)
                    .map(|c| c.class_name == "autoreleasepool boundary" || c.display_name() == "autoreleasepool boundary" || c.class_name == "POOL BOUNDARY")
                    .unwrap_or(false)
            {
                continue;
            }
            total_entries += 1;
            unique_entries_set.insert(dst);
            if !reach_no_pools[dst] && direct_only_set.insert(dst) {
                direct_only_bytes += dst_nd.size;
            }
        }
    }

    let unique_entries = unique_entries_set.len() as u64;
    let direct_only_blocks = direct_only_set.len() as u64;
    let indirect_only_blocks = total_held_blocks.saturating_sub(direct_only_blocks);
    let indirect_only_bytes = total_held_bytes.saturating_sub(direct_only_bytes);
    let grand_total_blocks = content_blocks_count + total_held_blocks;
    let grand_total_bytes = content_blocks_bytes + total_held_bytes;

    // Generate per-thread body while counting coalesced extra releases
    let mut body = String::new();
    let mut extra_releases: u32 = 0;
    let mut tree_visited = reach_no_pools.clone();

    if thread_names.is_empty() {
        body.push_str("<no threads found>\n");
    } else {
        for (tid, tname) in thread_names.iter().enumerate() {
            body.push_str(&format!("Thread {tid}  {tname}\n"));
            if let Some(start_page) = thread_pools[tid] {
                let chain = reattach_chain_hottest_to_coldest(
                    pg,
                    start_page,
                    &mut orphan_pages,
                    parent_off as u64,
                    child_off as u64,
                );
                let mut entry_idx = 0u32;
                for &page in chain.iter().rev() {
                    let page_desc = pg.node_description(page).unwrap_or_default();
                    body.push_str(&format!("    {page_desc}\n"));
                    let page_nd = &pg.nodes[page];
                    let page_extra_adj = if page_nd.size == 0x2800 {
                        page_nd.address & 0x800
                    } else {
                        0
                    };
                    for &(ename, _, dst_u32) in pg.edges_of_node(page) {
                        let ri = pg.reference_info(ename);
                        if ri.src_offset < first_entry_off as u64 {
                            continue;
                        }
                        let dst = dst_u32 as usize;
                        if dst >= n || pg.is_node_dead(dst) {
                            continue;
                        }
                        let dst_nd = &pg.nodes[dst];
                        let is_boundary = dst_nd.size == 0
                            && pg
                                .class_info_for_node(dst)
                                .map(|c| {
                                    c.class_name == "autoreleasepool boundary"
                                        || c.display_name() == "autoreleasepool boundary"
                                        || c.class_name == "POOL BOUNDARY"
                                })
                                .unwrap_or(false);
                        if is_boundary {
                            body.push_str("      POOL BOUNDARY\n");
                            continue;
                        }

                        let slot_addr = page_nd
                            .address
                            .wrapping_add(page_extra_adj)
                            .wrapping_add(ri.src_offset);
                        let coalesced_suffix =
                            if let Some(&cnt) = pg.extra_autorelease_counts.get(&slot_addr) {
                                extra_releases = extra_releases.saturating_add(cnt.saturating_sub(1));
                                format!("   COALESCED AUTORELEASES: {cnt}")
                            } else {
                                String::new()
                            };

                        let only_in_pool = !reach_no_pools[dst];
                        let prefix = if only_in_pool {
                            format!("     ** {entry_idx}:  ")
                        } else {
                            format!("        {entry_idx}:  ")
                        };
                        entry_idx += 1;

                        if only_in_pool {
                            if let Some(tree_str) = memory_tree_held_by_autoreleased_node(
                                pg,
                                dst,
                                &mut tree_visited,
                                group_by_type,
                                show_virtual,
                            ) {
                                let pad = " ".repeat(prefix.len());
                                let mut lines = tree_str.lines();
                                if let Some(first_line) = lines.next() {
                                    body.push_str(&prefix);
                                    body.push_str(first_line);
                                    body.push_str(&coalesced_suffix);
                                    body.push('\n');
                                }
                                for sub_line in lines {
                                    body.push_str(&pad);
                                    body.push_str(sub_line);
                                    body.push('\n');
                                }
                                continue;
                            }
                        }
                        let dst_desc = pg.node_description(dst).unwrap_or_default();
                        body.push_str(&prefix);
                        body.push_str(&dst_desc);
                        body.push_str(&coalesced_suffix);
                        body.push('\n');
                    }
                }
                if entry_idx == 0 {
                    body.push_str("        Empty\n");
                }
            } else {
                body.push_str("    no autorelease pool\n");
            }
            body.push('\n');
        }

        if !orphan_pages.is_empty() {
            body.push_str("Unattached autorelease pools:\n");
            for page in orphan_pages {
                let page_desc = pg.node_description(page).unwrap_or_default();
                body.push_str(&format!("    {page_desc}\n"));
            }
            body.push('\n');
        }
    }

    if !quiet {
        write!(out, "{}", pg.process_description_string)?;
    }

    let fmt_count_line = |label: &str, val: u64| -> String {
        format!("{label:>55}  {val:8}\n")
    };
    let fmt_mem_line = |label: &str, blocks: u64, bytes: u64| -> String {
        let s_char = if blocks == 1 { " " } else { "s" };
        let sz = symbolication_memory_size_string(bytes);
        format!("{label:>55}  {blocks:8} block{s_char}  {sz:>8} bytes\n")
    };

    writeln!(out, "Entries held only by autorelease pools are marked with **")?;
    writeln!(out)?;
    write!(
        out,
        "{}",
        fmt_count_line("Total entries in autoreleasepools:", total_entries)
    )?;
    write!(
        out,
        "{}",
        fmt_count_line("Unique entries in autoreleasepools:", unique_entries)
    )?;
    writeln!(out)?;
    write!(
        out,
        "{}",
        fmt_mem_line(
            "Memory size of autoreleasepool content blocks:",
            content_blocks_count,
            content_blocks_bytes
        )
    )?;
    write!(
        out,
        "{}",
        fmt_mem_line(
            "Memory directly held only by autorelease pools:",
            direct_only_blocks,
            direct_only_bytes
        )
    )?;
    write!(
        out,
        "{}",
        fmt_mem_line(
            "Memory indirectly held only by autorelease pools:",
            indirect_only_blocks,
            indirect_only_bytes
        )
    )?;
    writeln!(
        out,
        "{:>55}  {:>8}         {:>8}",
        "", "======", "======"
    )?;
    write!(
        out,
        "{}",
        fmt_mem_line(
            "Total memory of autorelease pools and content blocks:",
            grand_total_blocks,
            grand_total_bytes
        )
    )?;
    writeln!(out)?;
    writeln!(out)?;

    write!(out, "{body}")?;
    writeln!(
        out,
        "Number of autoreleases coalesced into previous entries: {extra_releases}"
    )?;

    Ok(if total_entries != 0 { 1 } else { 0 })
}
