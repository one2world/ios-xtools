//! Output formatters — byte-exact ports of the size formatters used by the
//! original tool, calibrated against the baseline outputs.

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
