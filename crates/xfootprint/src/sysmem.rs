//! Host system-footprint values (FPSystemMem).
use std::ffi::CString;
use std::os::raw::{c_char, c_int, c_uint, c_void};

#[repr(C)]
struct VmStatistics64 {
    free_count: u32,
    active_count: u32,
    inactive_count: u32,
    wire_count: u32,
    zero_fill_count: u64,
    reactivations: u64,
    pageins: u64,
    pageouts: u64,
    faults: u64,
    cow_faults: u64,
    lookups: u64,
    hits: u64,
    purges: u64,
    purgeable_count: u32,
    speculative_count: u32,
    decompressions: u64,
    compressions: u64,
    swapins: u64,
    swapouts: u64,
    compressor_page_count: u32,
    throttled_count: u32,
    external_page_count: u32,
    internal_page_count: u32,
    total_uncompressed_pages_in_compressor: u64,
    swapped_count: u64,
}

#[link(name = "System")]
extern "C" {
    fn mach_host_self() -> c_uint;
    fn host_statistics64(host: c_uint, flavor: c_int, info: *mut VmStatistics64, count: *mut c_uint) -> c_int;
    fn sysctlbyname(name: *const c_char, oldp: *mut c_void, oldlenp: *mut usize, newp: *mut c_void, newlen: usize) -> c_int;
    fn mach_memory_info(
        host: c_uint,
        names: *mut *mut c_void,
        names_cnt: *mut c_uint,
        zones: *mut *mut c_void,
        zones_cnt: *mut c_uint,
        info: *mut *mut u8,
        info_cnt: *mut c_uint,
    ) -> c_int;
}

fn sysctl<T: Default>(name: &str) -> Option<T> {
    let c = CString::new(name).ok()?;
    let mut v = T::default();
    let mut len = std::mem::size_of::<T>();
    let r = unsafe { sysctlbyname(c.as_ptr(), &mut v as *mut T as *mut c_void, &mut len, std::ptr::null_mut(), 0) };
    if r == 0 && len == std::mem::size_of::<T>() { Some(v) } else { None }
}

fn boot_carveout() -> u64 {
    let host = unsafe { mach_host_self() };
    let mut names: *mut c_void = std::ptr::null_mut();
    let mut names_cnt: c_uint = 0;
    let mut zones: *mut c_void = std::ptr::null_mut();
    let mut zones_cnt: c_uint = 0;
    let mut info: *mut u8 = std::ptr::null_mut();
    let mut info_cnt: c_uint = 0;
    let kr = unsafe { mach_memory_info(host, &mut names, &mut names_cnt, &mut zones, &mut zones_cnt, &mut info, &mut info_cnt) };
    if kr != 0 || info.is_null() { return 0; }
    for i in 0..info_cnt as usize {
        let p = unsafe { info.add(i * 0xb0) };
        let ty = unsafe { *p };
        let subtype = unsafe { *(p.add(8) as *const u64) };
        if ty == 3 && subtype == 10 {
            return unsafe { *(p.add(16) as *const u64) };
        }
    }
    0
}

pub struct SysFootprint {
    pub boot_carveout: u64,
    pub sys_wired: u64,
    pub sys_unwired: u64,
}

pub fn gather() -> Option<SysFootprint> {
    let host = unsafe { mach_host_self() };
    let mut vm = VmStatistics64 { free_count:0, active_count:0, inactive_count:0, wire_count:0, zero_fill_count:0, reactivations:0, pageins:0, pageouts:0, faults:0, cow_faults:0, lookups:0, hits:0, purges:0, purgeable_count:0, speculative_count:0, decompressions:0, compressions:0, swapins:0, swapouts:0, compressor_page_count:0, throttled_count:0, external_page_count:0, internal_page_count:0, total_uncompressed_pages_in_compressor:0, swapped_count:0 };
    let mut count: c_uint = (std::mem::size_of::<VmStatistics64>() / 4) as c_uint;
    let kr = unsafe { host_statistics64(host, 4, &mut vm, &mut count) };
    if kr != 0 { return None; }
    let page = sysctl::<u64>("hw.pagesize").unwrap_or(16384);
    let reusable = sysctl::<u32>("vm.page_reusable_count").unwrap_or(0) as u64;
    let collectable = sysctl::<u64>("kern.zones_collectable_bytes").unwrap_or(0);
    #[repr(C)]
    #[derive(Default)]
    struct SwapUsage { total: u64, avail: u64, used: u64, pagesize: u32, encrypted: u32 }
    let swap: SwapUsage = sysctl::<SwapUsage>("vm.swapusage").unwrap_or_default();
    let wired = (vm.wire_count as u64).saturating_mul(page).saturating_sub(collectable);
    let unwired = (vm.internal_page_count as u64 + vm.total_uncompressed_pages_in_compressor)
        .saturating_mul(page)
        .saturating_add(swap.used)
        .saturating_sub(reusable.saturating_mul(page));
    Some(SysFootprint { boot_carveout: boot_carveout(), sys_wired: wired, sys_unwired: unwired })
}

pub fn mb(v: u64) -> u64 { (v as f64 / (1024.0 * 1024.0)).round() as u64 }
