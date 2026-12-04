//! Output formatters — byte-exact port of `Symbolication`'s `VMUMemorySizeString` (`_memorySizeString`).

/// `VMUMemorySizeString` (`_memorySizeString` at `Symbolication+0x1cf8ad884`):
///   0          → `"0K"`
///   kb < 4.0   → `"%llu"` (plain bytes)
///   kb < 10000 → `"%.0fK"`
///   mb < 1000  → `"%.1fM"`
///   gb < 1000  → `"%.1fG"`
///   otherwise  → `"%.1fT"`
pub fn vmu_memory_size_string(bytes: u64) -> String {
    if bytes == 0 {
        return "0K".to_string();
    }
    let kb = (bytes as f64) / 1024.0;
    if kb < 4.0 {
        return format!("{bytes}");
    }
    if kb < 10_000.0 {
        return format!("{kb:.0}K");
    }
    let mb = kb * (1.0 / 1024.0);
    if mb < 1_000.0 {
        return format!("{mb:.1}M");
    }
    let gb = mb * (1.0 / 1024.0);
    if gb < 1_000.0 {
        return format!("{gb:.1}G");
    }
    let tb = gb * (1.0 / 1024.0);
    format!("{tb:.1}T")
}

#[cfg(test)]
mod vmu_tests {
    use super::*;

    #[test]
    fn matches_framework_samples() {
        assert_eq!(vmu_memory_size_string(0), "0K");
        assert_eq!(vmu_memory_size_string(1024), "1024");
        assert_eq!(vmu_memory_size_string(4095), "4095");
        assert_eq!(vmu_memory_size_string(4096), "4K");
        assert_eq!(vmu_memory_size_string(11856), "12K");
        assert_eq!(vmu_memory_size_string(999999), "977K");
        assert_eq!(vmu_memory_size_string(1048576), "1024K");
        assert_eq!(vmu_memory_size_string(10239999), "10000K");
        assert_eq!(vmu_memory_size_string(10240000), "9.8M");
        assert_eq!(vmu_memory_size_string(18972672), "18.1M");
        assert_eq!(vmu_memory_size_string(642954288), "613.2M");
        assert_eq!(vmu_memory_size_string(1048576000), "1.0G");
    }
}
