//! Output formatters — byte-exact ports of the size formatters used by the
//! original tool, calibrated against the baseline outputs.
#![allow(dead_code)]

/// VMUMemorySizeString (tree nodes, "no stack" summary lines) — binary units
/// with adaptive decimals, calibrated from baseline_callTree.txt.gz:
///   value <  10  → 2 decimals   ("1.00K", "3.77K", "9.55M")
///   value < 100  → 1 decimal    ("18.1M", "67.8K")
///   value ≥ 100  → 0 decimals   ("121M", "391M", "747M")
pub fn memory_size_string(bytes: u64) -> String {
    const K: f64 = 1024.0;
    let b = bytes as f64;
    let (v, suffix) = if b >= K * K * K {
        (b / (K * K * K), "G")
    } else if b >= K * K {
        (b / (K * K), "M")
    } else if b >= K {
        (b / K, "K")
    } else {
        return format!("{bytes} bytes");
    };
    let s = if v < 10.0 {
        format!("{v:.2}")
    } else if v < 100.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.0}")
    };
    format!("{s}{suffix}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_baseline_tree_values() {
        // samples lifted verbatim from baseline_callTree / allBySize outputs
        assert_eq!(memory_size_string(1024), "1.00K");
        assert_eq!(memory_size_string(12 * 1024), "12.0K"); // footer shows 12K via the other formatter
        assert_eq!(memory_size_string(18_956_800), "18.1M");
        assert_eq!(memory_size_string(126_877_696), "121M");
        assert_eq!(memory_size_string(782_292_992), "746M");
    }
}

/// `VMUMemorySizeString` as exported by Symbolication (used by the no-stack
/// footer and other legacy paths).  Calibrated by calling the framework:
///   < 10K     → plain bytes ("1024", "1500")
///   < 10M     → rounded whole K ("12K", "977K", "1024K")
///   < 10G     → one decimal M ("18.1M", "613.2M")
///   otherwise → one decimal G/T
pub fn vmu_memory_size_string(bytes: u64) -> String {
    const K: f64 = 1024.0;
    let b = bytes as f64;
    if bytes < 10 * 1024 {
        return format!("{bytes}");
    }
    if bytes < 10 * 1024 * 1024 {
        return format!("{:.0}K", b / K);
    }
    if bytes < 10 * 1024 * 1024 * 1024 {
        return format!("{:.1}M", b / (K * K));
    }
    if b < 10.0 * K * K * K * K {
        return format!("{:.1}G", b / (K * K * K));
    }
    format!("{:.1}T", b / (K * K * K * K))
}

#[cfg(test)]
mod vmu_tests {
    use super::*;

    #[test]
    fn matches_framework_samples() {
        assert_eq!(vmu_memory_size_string(1024), "1024");
        assert_eq!(vmu_memory_size_string(11856), "12K");
        assert_eq!(vmu_memory_size_string(999999), "977K");
        assert_eq!(vmu_memory_size_string(1048576), "1024K");
        assert_eq!(vmu_memory_size_string(18972672), "18.1M");
        assert_eq!(vmu_memory_size_string(642954288), "613.2M");
    }
}

/// Exact port of Symbolication `_VMUMemorySizeString` / `_memorySizeString`
/// (`0x1cf8ad884`):
///   - `bytes == 0` -> `"0K"`
///   - `bytes < 4096` (`bytes / 1024.0 < 4.0`) -> `"{bytes}"`
///   - `bytes / 1024.0 < 10000.0` -> `"{:.0}K"`
///   - `M < 1000.0` -> `"{:.1}M"`
///   - `G < 1000.0` -> `"{:.1}G"`
///   - otherwise -> `"{:.1}T"`
pub fn symbolication_memory_size_string(bytes: u64) -> String {
    if bytes == 0 {
        return "0K".to_string();
    }
    let mut d = (bytes as f64) / 1024.0;
    if d < 4.0 {
        return format!("{bytes}");
    }
    if d < 10000.0 {
        return format!("{d:.0}K");
    }
    d *= 1.0 / 1024.0;
    if d < 1000.0 {
        return format!("{d:.1}M");
    }
    d *= 1.0 / 1024.0;
    if d < 1000.0 {
        return format!("{d:.1}G");
    }
    d *= 1.0 / 1024.0;
    format!("{d:.1}T")
}

/// Exact port of Symbolication `_pageCountString` (`0x1cf8ad9a4`).
pub fn page_count_string(bytes: u64, divisor: u32, fractional: bool) -> String {
    if divisor < 2 {
        return symbolication_memory_size_string(bytes);
    }
    let div = divisor as u64;
    if !fractional || bytes % div == 0 {
        format!("{}", bytes / div)
    } else {
        format!("{:.1}", (bytes as f64) / (divisor as f64))
    }
}

/// Exact port of `-[VMUCallTreeNode getBrowserName:]` (`0x1cf854d3c`),
/// preserving 32-bit float reciprocal scaling before `f64` formatting.
pub fn calltree_browser_name(count: u32, num_bytes: u64, name: &str) -> String {
    if num_bytes == 0 {
        return format!("{} {}", count as i32, name);
    }
    let s0 = num_bytes as f32;
    if num_bytes >= 0x10_0000 {
        let m = s0 * (1.0f32 / 1_048_576.0f32);
        let d = m as f64;
        if m < 10.0 {
            format!("{count} ({d:.2}M) {name}")
        } else if m < 100.0 {
            format!("{count} ({d:.1}M) {name}")
        } else {
            format!("{count} ({d:.0}M) {name}")
        }
    } else if num_bytes >= 0x400 {
        let k = s0 * (1.0f32 / 1024.0f32);
        let d = k as f64;
        if k < 10.0 {
            format!("{count} ({d:.2}K) {name}")
        } else if k < 100.0 {
            format!("{count} ({d:.1}K) {name}")
        } else {
            format!("{count} ({d:.0}K) {name}")
        }
    } else {
        format!("{count} ({num_bytes} bytes) {name}")
    }
}

/// Exact port of Symbolication `_shortenString` (`0x1cf853188`) used by
/// `-[VMUProcessObjectGraph shortLabelForNode:]`, operating on UTF-16 code
/// units just like `NSString`.
pub fn shorten_string(input: &str) -> String {
    fn is_newline(u: u16) -> bool {
        matches!(u, 0x000A | 0x000B | 0x000C | 0x000D | 0x0085 | 0x2028 | 0x2029)
    }
    fn is_ws_or_newline(u: u16) -> bool {
        is_newline(u)
            || matches!(
                u,
                0x0009
                    | 0x0020
                    | 0x00A0
                    | 0x1680
                    | 0x2000..=0x200A
                    | 0x202F
                    | 0x205F
                    | 0x3000
            )
    }
    let mut units: Vec<u16> = input.encode_utf16().collect();
    if input.contains("binary plist:  {") {
        let eq_pat: [u16; 4] = [b' ' as u16, b'=' as u16, b' ' as u16, b' ' as u16];
        let mut search_from = 0usize;
        loop {
            let limit = units.len().min(96);
            let nl = units
                .get(search_from..)
                .and_then(|s| s.iter().position(|&u| is_newline(u)).map(|i| search_from + i));
            let Some(nl_pos) = nl else { break };
            if nl_pos > limit {
                break;
            }
            let non_ws = units[nl_pos..]
                .iter()
                .position(|&u| !is_ws_or_newline(u))
                .map(|i| nl_pos + i)
                .unwrap_or(units.len());
            units.splice(nl_pos..non_ws, [b' ' as u16]);
            if let Some(rel_eq) = units[nl_pos..]
                .windows(4)
                .position(|w| w == eq_pat)
            {
                let after_eq = nl_pos + rel_eq + 4;
                let val_pos = units[after_eq..]
                    .iter()
                    .position(|&u| !is_ws_or_newline(u))
                    .map(|i| after_eq + i)
                    .unwrap_or(units.len());
                let del_start = after_eq - 1;
                if val_pos > del_start {
                    units.drain(del_start..val_pos);
                }
            }
            search_from = nl_pos;
        }
    } else {
        let limit = units.len().min(96);
        let mut out = Vec::with_capacity(units.len() + 8);
        for (idx, &u) in units.iter().enumerate() {
            if idx < limit && u == b'\n' as u16 {
                out.push(b'\\' as u16);
                out.push(b'n' as u16);
            } else {
                out.push(u);
            }
        }
        units = out;
    }

    if units.len() < 97 {
        return String::from_utf16_lossy(&units);
    }
    let full_len = units.len();
    let ends_with_nl_quote =
        full_len >= 2 && units[full_len - 2] == b'\n' as u16 && units[full_len - 1] == b'"' as u16;
    let prefix = if let Ok(s) = String::from_utf16(&units[..96]) {
        (s, 96usize)
    } else if let Ok(s) = String::from_utf16(&units[..95]) {
        (s, 95usize)
    } else {
        return "<<couldn't convert to UTF8>>".to_string();
    };
    if prefix.1 == full_len - 2 && ends_with_nl_quote {
        format!("{}\"", prefix.0)
    } else {
        format!("{}...\"", prefix.0)
    }
}

