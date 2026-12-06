use super::*;

static ALLOCS: AtomicU64 = AtomicU64::new(0);
static ALLOC_BYTES: AtomicU64 = AtomicU64::new(0);
static LIVE_BYTES: AtomicU64 = AtomicU64::new(0);

/// Installed only by benchmark-enabled frontends and `t44_draw_memory`; no logging or
/// allocation inside allocator callbacks. Requested Rust bytes exclude
/// V8 / native / GPU allocators.
pub struct CountingAllocator;

#[cfg(not(feature = "memory-profile-no-alloc"))]
pub type BenchmarkAllocator = CountingAllocator;
#[cfg(not(feature = "memory-profile-no-alloc"))]
pub const BENCHMARK_ALLOCATOR: BenchmarkAllocator = CountingAllocator;
#[cfg(feature = "memory-profile-no-alloc")]
pub type BenchmarkAllocator = System;
#[cfg(feature = "memory-profile-no-alloc")]
pub const BENCHMARK_ALLOCATOR: BenchmarkAllocator = System;

/// Process CPU time, distinct from overlapping per-thread wall durations.
/// Returns `(user_seconds, kernel/system_seconds)` when the OS sampler works.
pub(super) fn process_cpu_seconds() -> Option<(f64, f64)> {
    crate::rss::process_cpu_user_kernel()
}

// SAFETY: every method forwards its arguments unchanged to `System`, so the
// `GlobalAlloc` layout, alignment and pointer-provenance contracts are exactly
// `System`'s; the counters are atomics and never allocate, so no callback can
// re-enter the allocator.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = System.alloc(layout);
        if !p.is_null() {
            ALLOCS.fetch_add(1, Relaxed);
            ALLOC_BYTES.fetch_add(layout.size() as u64, Relaxed);
            LIVE_BYTES.fetch_add(layout.size() as u64, Relaxed);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = System.alloc_zeroed(layout);
        if !p.is_null() {
            ALLOCS.fetch_add(1, Relaxed);
            ALLOC_BYTES.fetch_add(layout.size() as u64, Relaxed);
            LIVE_BYTES.fetch_add(layout.size() as u64, Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        System.dealloc(p, layout);
        LIVE_BYTES.fetch_sub(layout.size() as u64, Relaxed);
    }

    unsafe fn realloc(&self, p: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let new = System.realloc(p, layout, size);
        if !new.is_null() {
            ALLOCS.fetch_add(1, Relaxed);
            ALLOC_BYTES.fetch_add(size as u64, Relaxed);
            LIVE_BYTES.fetch_add(size as u64, Relaxed);
            LIVE_BYTES.fetch_sub(layout.size() as u64, Relaxed);
        }
        new
    }
}

/// Snapshot of the counting allocator atomics; meaningful only after a
/// frontend installs [`CountingAllocator`]. Until then prefer JSON null.
pub fn rust_allocator_counts() -> (u64, u64, u64) {
    (
        ALLOCS.load(Relaxed),
        ALLOC_BYTES.load(Relaxed),
        LIVE_BYTES.load(Relaxed),
    )
}

/// Process allocator attribution from the native allocator's own counters,
/// sampled only by memory-profile receipts. Its domains overlap Rust and V8
/// allocations, so it is not additive with RSS and omits direct VM/GPU/driver
/// allocations.
pub fn native_allocator_sample() -> Option<serde_json::Value> {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        glibc_native_allocator_sample()
    }
    #[cfg(target_os = "macos")]
    {
        macos_native_allocator_sample()
    }
    #[cfg(not(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos")))]
    {
        None
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct GlibcAllocatorStats {
    pub(super) arena_count: u64,
    pub(super) arena_in_use_bytes: u64,
    pub(super) arena_free_bytes: u64,
    pub(super) fastbin_free_bytes: Option<u64>,
    pub(super) arena_system_bytes: u64,
    pub(super) arena_aspace_total_bytes: u64,
    pub(super) arena_aspace_mprotect_bytes: u64,
    pub(super) mmap_bytes: u64,
    pub(super) mmap_regions: u64,
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(super) const GLIBC_ALLOCATOR_SOURCE: &str = "glibc malloc_info(3)";

#[cfg(all(target_os = "linux", target_env = "gnu"))]
const GLIBC_ALLOCATOR_COVERAGE: &str = "All glibc arenas plus direct glibc mmap allocations. Arena in-use is system-current minus the reported free totals (rest and fast, when present) and can include thread-cache-held chunks and allocator bookkeeping; it is not application-requested live bytes. Rust System and some V8 allocations overlap. Direct VM mappings outside glibc malloc and GPU/driver allocations are excluded. Do not add these values to RSS or other allocator counters.";

#[cfg(all(target_os = "linux", target_env = "gnu"))]
impl GlibcAllocatorStats {
    pub(super) fn to_json(self) -> serde_json::Value {
        serde_json::json!({
            "source": GLIBC_ALLOCATOR_SOURCE,
            "coverage": GLIBC_ALLOCATOR_COVERAGE,
            "glibc_arena_count": self.arena_count,
            "glibc_arena_in_use_bytes": self.arena_in_use_bytes,
            "glibc_arena_free_bytes": self.arena_free_bytes,
            "glibc_fastbin_free_bytes": self.fastbin_free_bytes,
            "glibc_arena_system_bytes": self.arena_system_bytes,
            "glibc_arena_aspace_total_bytes": self.arena_aspace_total_bytes,
            "glibc_arena_aspace_mprotect_bytes": self.arena_aspace_mprotect_bytes,
            "glibc_mmap_bytes": self.mmap_bytes,
            "glibc_mmap_regions": self.mmap_regions,
        })
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[derive(Default)]
struct GlibcHeapFields {
    fast: bool,
    rest: bool,
    system_current: bool,
    aspace_total: bool,
    aspace_mprotect: bool,
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
impl GlibcHeapFields {
    fn complete(&self) -> bool {
        self.rest && self.system_current && self.aspace_total && self.aspace_mprotect
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn xml_attribute<'a>(element: &'a str, name: &str) -> Option<&'a str> {
    for attribute in element.strip_prefix('<')?.split_ascii_whitespace().skip(1) {
        let attribute = attribute.trim_end_matches('>').trim_end_matches('/');
        let (key, value) = attribute.split_once('=')?;
        if key == name {
            return value.strip_prefix('"')?.strip_suffix('"');
        }
    }
    None
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn set_once(slot: &mut Option<u64>, value: u64) -> Option<()> {
    if slot.replace(value).is_some() {
        None
    } else {
        Some(())
    }
}

/// Parse the version-1 XML emitted by glibc `malloc_info`. Accept only
/// complete, consistent summaries, so a changed schema cannot look like a
/// plausible zero; glibc without fastbins omits `fast` totals everywhere, and
/// mixed forms are rejected.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(super) fn parse_glibc_malloc_info(xml: &str) -> Option<GlibcAllocatorStats> {
    let mut parse = MallocInfoParse::default();
    for raw_line in xml.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        parse.line(line)?;
    }
    parse.finish()
}

/// The running state of one `malloc_info` document.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[derive(Default)]
struct MallocInfoParse {
    root_started: bool,
    root_closed: bool,
    in_heap: bool,
    heap_fields: GlibcHeapFields,
    arena_count: u64,
    fast_arena_count: u64,
    fast_free: Option<u64>,
    rest_free: Option<u64>,
    arena_system_bytes: Option<u64>,
    arena_aspace_total_bytes: Option<u64>,
    arena_aspace_mprotect_bytes: Option<u64>,
    mmap_bytes: Option<u64>,
    mmap_regions: Option<u64>,
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
impl MallocInfoParse {
    /// Consume one trimmed, non-empty line. `None` rejects the document.
    fn line(&mut self, line: &str) -> Option<()> {
        if !self.root_started {
            return self.root_line(line);
        }
        if self.root_closed {
            return None;
        }
        match line {
            "</malloc>" => self.close_root(),
            "</heap>" => self.close_heap(),
            _ if line.starts_with("<heap ") => self.open_heap(line),
            _ if self.in_heap => self.heap_line(line),
            _ => self.top_line(line),
        }
    }

    fn close_root(&mut self) -> Option<()> {
        if self.in_heap {
            return None;
        }
        self.root_closed = true;
        Some(())
    }

    fn root_line(&mut self, line: &str) -> Option<()> {
        if !line.starts_with("<malloc ") || xml_attribute(line, "version") != Some("1") {
            return None;
        }
        self.root_started = true;
        Some(())
    }

    fn open_heap(&mut self, line: &str) -> Option<()> {
        if self.in_heap || xml_attribute(line, "nr")?.parse::<u64>().is_err() {
            return None;
        }
        self.in_heap = true;
        self.heap_fields = GlibcHeapFields::default();
        Some(())
    }

    fn close_heap(&mut self) -> Option<()> {
        if !self.in_heap || !self.heap_fields.complete() {
            return None;
        }
        self.in_heap = false;
        self.arena_count = self.arena_count.checked_add(1)?;
        self.fast_arena_count = self
            .fast_arena_count
            .checked_add(u64::from(self.heap_fields.fast))?;
        Some(())
    }

    /// Lines inside a `<heap>`: each completes its field once; unknown kinds
    /// are ignored.
    fn heap_line(&mut self, line: &str) -> Option<()> {
        if line.starts_with("<total ") {
            self.heap_total(line)
        } else if line.starts_with("<system ") {
            self.heap_system(line)
        } else if line.starts_with("<aspace ") {
            self.heap_aspace(line)
        } else {
            Some(())
        }
    }

    fn heap_total(&mut self, line: &str) -> Option<()> {
        let kind = xml_attribute(line, "type")?;
        let _count = xml_attribute(line, "count")?.parse::<u64>().ok()?;
        let _size = xml_attribute(line, "size")?.parse::<u64>().ok()?;
        let seen = match kind {
            "fast" => &mut self.heap_fields.fast,
            "rest" => &mut self.heap_fields.rest,
            _ => return Some(()),
        };
        if std::mem::replace(seen, true) {
            return None;
        }
        Some(())
    }

    fn heap_system(&mut self, line: &str) -> Option<()> {
        if xml_attribute(line, "type")? == "current" {
            let _size = xml_attribute(line, "size")?.parse::<u64>().ok()?;
            if std::mem::replace(&mut self.heap_fields.system_current, true) {
                return None;
            }
        }
        Some(())
    }

    fn heap_aspace(&mut self, line: &str) -> Option<()> {
        let kind = xml_attribute(line, "type")?;
        let _size = xml_attribute(line, "size")?.parse::<u64>().ok()?;
        let seen = match kind {
            "total" => &mut self.heap_fields.aspace_total,
            "mprotect" => &mut self.heap_fields.aspace_mprotect,
            _ => return Some(()),
        };
        if std::mem::replace(seen, true) {
            return None;
        }
        Some(())
    }

    /// Lines outside a `<heap>`: the arena-wide totals.
    fn top_line(&mut self, line: &str) -> Option<()> {
        if line.starts_with("<total ") {
            self.top_total(line)
        } else if line.starts_with("<system ") {
            self.top_system(line)
        } else if line.starts_with("<aspace ") {
            self.top_aspace(line)
        } else {
            Some(())
        }
    }

    fn top_total(&mut self, line: &str) -> Option<()> {
        let kind = xml_attribute(line, "type")?;
        let count = xml_attribute(line, "count")?.parse::<u64>().ok()?;
        let size = xml_attribute(line, "size")?.parse::<u64>().ok()?;
        match kind {
            "fast" => set_once(&mut self.fast_free, size),
            "rest" => set_once(&mut self.rest_free, size),
            "mmap" => {
                set_once(&mut self.mmap_regions, count)?;
                set_once(&mut self.mmap_bytes, size)
            }
            _ => None,
        }
    }

    fn top_system(&mut self, line: &str) -> Option<()> {
        if xml_attribute(line, "type")? == "current" {
            let size = xml_attribute(line, "size")?.parse::<u64>().ok()?;
            set_once(&mut self.arena_system_bytes, size)?;
        }
        Some(())
    }

    fn top_aspace(&mut self, line: &str) -> Option<()> {
        let kind = xml_attribute(line, "type")?;
        let size = xml_attribute(line, "size")?.parse::<u64>().ok()?;
        match kind {
            "total" => set_once(&mut self.arena_aspace_total_bytes, size),
            "mprotect" => set_once(&mut self.arena_aspace_mprotect_bytes, size),
            "subheaps" => Some(()),
            _ => None,
        }
    }

    /// Check the document is complete and consistent, then derive the stats.
    fn finish(self) -> Option<GlibcAllocatorStats> {
        if !self.root_started || !self.root_closed || self.in_heap || self.arena_count == 0 {
            return None;
        }
        let fastbin_free_bytes = match (self.fast_free, self.fast_arena_count) {
            (Some(free), count) if count == self.arena_count => Some(free),
            (None, 0) => None,
            _ => return None,
        };
        let rest_free = self.rest_free?;
        let arena_free_bytes = match fastbin_free_bytes {
            Some(free) => free.checked_add(rest_free)?,
            None => rest_free,
        };
        let arena_system_bytes = self.arena_system_bytes?;
        let arena_in_use_bytes = arena_system_bytes.checked_sub(arena_free_bytes)?;

        Some(GlibcAllocatorStats {
            arena_count: self.arena_count,
            arena_in_use_bytes,
            arena_free_bytes,
            fastbin_free_bytes,
            arena_system_bytes,
            arena_aspace_total_bytes: self.arena_aspace_total_bytes?,
            arena_aspace_mprotect_bytes: self.arena_aspace_mprotect_bytes?,
            mmap_bytes: self.mmap_bytes?,
            mmap_regions: self.mmap_regions?,
        })
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn glibc_native_allocator_sample() -> Option<serde_json::Value> {
    // malloc_info is available since glibc 2.10; the project's Linux release
    // runtime floor is glibc 2.39. Unlike mallinfo2, it reports every arena.
    let mut buffer = std::ptr::null_mut();
    let mut length = 0;
    // SAFETY: open_memstream initializes the output pointer/length and returns
    // an owned FILE stream whose buffer is finalized by fclose.
    let stream = unsafe { libc::open_memstream(&mut buffer, &mut length) };
    if stream.is_null() {
        return None;
    }
    // SAFETY: stream is an open writable stream owned by this function.
    let info_result = unsafe { libc::malloc_info(0, stream) };
    // SAFETY: closes the stream returned above and finalizes its buffer.
    let close_result = unsafe { libc::fclose(stream) };
    if info_result != 0 || close_result != 0 || buffer.is_null() || length > isize::MAX as usize {
        if !buffer.is_null() {
            // SAFETY: open_memstream returned this buffer for libc to free.
            unsafe { libc::free(buffer.cast()) };
        }
        return None;
    }
    // SAFETY: fclose finalized a readable buffer of `length` bytes.
    let xml = unsafe { std::slice::from_raw_parts(buffer.cast::<u8>(), length) };
    let parsed = std::str::from_utf8(xml)
        .ok()
        .and_then(parse_glibc_malloc_info)
        .map(GlibcAllocatorStats::to_json);
    // SAFETY: open_memstream allocated the returned buffer with libc malloc.
    unsafe { libc::free(buffer.cast()) };
    parsed
}

#[cfg(target_os = "macos")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct MacosAllocatorStats {
    pub(super) in_use_bytes: u64,
    pub(super) allocated_bytes: u64,
}

#[cfg(target_os = "macos")]
pub(super) const MACOS_ALLOCATOR_SOURCE: &str = "macOS malloc_zone_statistics";

#[cfg(target_os = "macos")]
const MACOS_ALLOCATOR_COVERAGE: &str = "malloc_zone_statistics with a null zone reports all registered malloc zones. Rust System and some V8 allocations can overlap. Allocations outside malloc zones, including direct VM and GPU/driver allocations, are excluded. Do not add these values to RSS or other allocator counters.";

#[cfg(target_os = "macos")]
impl MacosAllocatorStats {
    pub(super) fn to_json(self) -> serde_json::Value {
        serde_json::json!({
            "source": MACOS_ALLOCATOR_SOURCE,
            "coverage": MACOS_ALLOCATOR_COVERAGE,
            "malloc_zone_in_use_bytes": self.in_use_bytes,
            "malloc_zone_allocated_bytes": self.allocated_bytes,
        })
    }
}

#[cfg(target_os = "macos")]
pub(super) fn macos_native_allocator_sample() -> Option<serde_json::Value> {
    // SAFETY: `malloc_statistics_t` is a plain C output struct, and zeroing it
    // initializes every field before the system function writes its values.
    let mut stats: libc::malloc_statistics_t = unsafe { std::mem::zeroed() };
    // SAFETY: a null zone requests the supported aggregate across all registered
    // malloc zones, and `stats` is a valid writable output structure.
    unsafe { libc::malloc_zone_statistics(std::ptr::null_mut(), &mut stats) };
    Some(
        MacosAllocatorStats {
            in_use_bytes: stats.size_in_use as u64,
            allocated_bytes: stats.size_allocated as u64,
        }
        .to_json(),
    )
}
