use super::SearchCursorError;
use libc::{mmap, munmap, MAP_ANON, MAP_PRIVATE, PROT_READ, PROT_WRITE};
use std::ffi::c_void;
use std::mem::{align_of, size_of};
use std::ops::{Deref, DerefMut};
use std::ptr::NonNull;
use std::slice;

const MAPPED_THRESHOLD: usize = 64 * 1024;
// This covers the 4, 16 and 64 KiB base pages used by supported Unix hosts.
const ADMISSION_PAGE_SIZE: usize = 64 * 1024;

mod sealed {
    pub trait Sealed {}
}

pub(super) trait ZeroedElement: sealed::Sealed + Copy + Send + Sync {
    const ZERO: Self;
}

impl sealed::Sealed for super::resources::PackedSearchSlot {}
impl ZeroedElement for super::resources::PackedSearchSlot {
    const ZERO: Self = ([0; 3], [0; 8], 0, [0; 3], [0; 3]);
}

impl sealed::Sealed for [u8; 3] {}
impl ZeroedElement for [u8; 3] {
    const ZERO: Self = [0; 3];
}

enum Backing<T: ZeroedElement> {
    Vec(Vec<T>),
    Mapping { bytes: usize },
}

/// An owned, zero-filled slice backed by a fallible Vec or an anonymous mapping.
pub(super) struct ZeroedBuffer<T: ZeroedElement> {
    // This common pointer keeps every slice access independent of the backing kind.
    ptr: NonNull<T>,
    len: usize,
    backing: Backing<T>,
}

impl<T: ZeroedElement> ZeroedBuffer<T> {
    pub(super) fn empty() -> Self {
        let mut values = Vec::new();
        let ptr = vec_ptr(&mut values);
        Self {
            ptr,
            len: 0,
            backing: Backing::Vec(values),
        }
    }

    pub(super) fn try_new(len: usize) -> Result<Self, SearchCursorError> {
        if len == 0 {
            return Err(SearchCursorError::Allocation);
        }
        let payload_bytes = len
            .checked_mul(size_of::<T>())
            .ok_or(SearchCursorError::Allocation)?;
        if payload_bytes < MAPPED_THRESHOLD {
            let mut values = Vec::new();
            values
                .try_reserve_exact(len)
                .map_err(|_| SearchCursorError::Allocation)?;
            values.resize(len, T::ZERO);
            let ptr = vec_ptr(&mut values);
            return Ok(Self {
                ptr,
                len,
                backing: Backing::Vec(values),
            });
        }

        let (ptr, bytes) = map_anonymous::<T>(len)?;
        Ok(Self {
            ptr,
            len,
            backing: Backing::Mapping { bytes },
        })
    }

    pub(super) fn try_grow(
        &mut self,
        new_len: usize,
        initialized_prefix: usize,
    ) -> Result<(), SearchCursorError> {
        let old_len = self.len;
        if initialized_prefix > old_len || old_len > new_len {
            return Err(SearchCursorError::Allocation);
        }
        let new_payload_bytes = new_len
            .checked_mul(size_of::<T>())
            .ok_or(SearchCursorError::Allocation)?;

        if self.is_mapped() || new_payload_bytes >= MAPPED_THRESHOLD {
            let mut replacement = Self::try_new(new_len)?;
            replacement[..initialized_prefix].copy_from_slice(&self[..initialized_prefix]);
            std::mem::swap(self, &mut replacement);
            return Ok(());
        }

        let ptr = {
            let Backing::Vec(values) = &mut self.backing else {
                return Err(SearchCursorError::Allocation);
            };
            values
                .try_reserve_exact(new_len - old_len)
                .map_err(|_| SearchCursorError::Allocation)?;
            values.resize(new_len, T::ZERO);
            values[initialized_prefix..old_len].fill(T::ZERO);
            vec_ptr(values)
        };
        self.ptr = ptr;
        self.len = new_len;
        Ok(())
    }

    fn is_mapped(&self) -> bool {
        matches!(&self.backing, Backing::Mapping { .. })
    }
}

impl<T: ZeroedElement> Deref for ZeroedBuffer<T> {
    type Target = [T];

    fn deref(&self) -> &Self::Target {
        // SAFETY: `ptr` identifies `len` live elements in the owned Vec or mapping. The Vec
        // pointer is refreshed after any growth that can reallocate. The mapping starts at zero,
        // and the sealed ZeroedElement implementations are all-zero-valid. Shared access is read-only.
        unsafe { slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }
}

impl<T: ZeroedElement> DerefMut for ZeroedBuffer<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: `ptr` identifies `len` live elements in the exclusively borrowed Vec or mapping.
        // The Vec pointer is refreshed after any growth that can reallocate. The mapping starts at
        // zero, and the sealed ZeroedElement implementations are all-zero-valid.
        unsafe { slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }
}

// SAFETY: ZeroedBuffer owns its allocation, and moving the owner preserves the allocation address.
// ZeroedElement requires Send, and safe access cannot outlive or alias the owner's mutable borrow.
unsafe impl<T: ZeroedElement> Send for ZeroedBuffer<T> {}

// SAFETY: ZeroedBuffer owns its allocation. ZeroedElement requires Sync, and shared access exposes
// only shared references; mutable access requires an exclusive borrow of the owner.
unsafe impl<T: ZeroedElement> Sync for ZeroedBuffer<T> {}

impl<T: ZeroedElement> Drop for ZeroedBuffer<T> {
    fn drop(&mut self) {
        if let Backing::Mapping { bytes } = &self.backing {
            let _ = unmap_owned(self.ptr, *bytes);
        }
    }
}

fn vec_ptr<T>(values: &mut [T]) -> NonNull<T> {
    NonNull::from(values).cast()
}

fn map_anonymous<T: ZeroedElement>(len: usize) -> Result<(NonNull<T>, usize), SearchCursorError> {
    let page_size = system_page_size::<T>()?;
    let mapped_bytes = mapping_length::<T>(len, page_size).ok_or(SearchCursorError::Allocation)?;

    #[cfg(test)]
    if MAPPING_FAILURE.with(|failure| failure.get()) {
        return Err(SearchCursorError::Allocation);
    }

    #[cfg(test)]
    MMAP_CALLS.with(|calls| calls.set(calls.get().saturating_add(1)));

    // SAFETY: libc supplies the host ABI and constants. The flags request
    // a private anonymous read/write mapping, and mapping_length checked a nonzero valid extent.
    let raw = unsafe {
        mmap(
            std::ptr::null_mut(),
            mapped_bytes,
            PROT_READ | PROT_WRITE,
            MAP_PRIVATE | MAP_ANON,
            -1,
            0,
        )
    };
    if raw == libc::MAP_FAILED {
        return Err(SearchCursorError::Allocation);
    }
    let Some(ptr) = NonNull::new(raw.cast::<T>()) else {
        // SAFETY: A null return that is not MAP_FAILED is still a successful
        // mapping. It cannot back a Rust slice, so release its exact extent.
        let _ = unsafe { munmap(raw, mapped_bytes) };
        return Err(SearchCursorError::Allocation);
    };
    if (ptr.as_ptr() as usize) & (align_of::<T>() - 1) != 0 {
        let _ = unmap_owned(ptr, mapped_bytes);
        return Err(SearchCursorError::Allocation);
    }
    Ok((ptr, mapped_bytes))
}

fn unmap_owned<T>(ptr: NonNull<T>, bytes: usize) -> std::os::raw::c_int {
    #[cfg(test)]
    MUNMAP_CALLS.with(|calls| calls.set(calls.get().saturating_add(1)));

    // SAFETY: Callers provide the non-null pointer and exact byte extent of a successful mmap.
    // The owner invokes this once, either while rejecting an invalid alignment or on Drop.
    let result = unsafe { munmap(ptr.as_ptr().cast::<c_void>(), bytes) };

    #[cfg(test)]
    if result == 0 {
        MUNMAP_SUCCESSES.with(|successes| successes.set(successes.get().saturating_add(1)));
    }
    result
}

fn system_page_size<T: ZeroedElement>() -> Result<usize, SearchCursorError> {
    // SAFETY: sysconf takes the fixed page-size selector and no pointer.
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    let page_size = usize::try_from(page_size).map_err(|_| SearchCursorError::Allocation)?;
    if valid_page_size::<T>(page_size) {
        Ok(page_size)
    } else {
        Err(SearchCursorError::Allocation)
    }
}

fn valid_page_size<T: ZeroedElement>(page_size: usize) -> bool {
    page_size != 0
        && page_size <= ADMISSION_PAGE_SIZE
        && page_size.is_power_of_two()
        && page_size >= align_of::<T>()
}

fn mapping_length<T: ZeroedElement>(len: usize, page_size: usize) -> Option<usize> {
    if len == 0 || !valid_page_size::<T>(page_size) {
        return None;
    }
    let payload_bytes = len.checked_mul(size_of::<T>())?;
    if payload_bytes == 0 || payload_bytes > isize::MAX as usize {
        return None;
    }
    let mapped_bytes = round_up(payload_bytes, page_size)?;
    (mapped_bytes <= isize::MAX as usize).then_some(mapped_bytes)
}

fn round_up(value: usize, alignment: usize) -> Option<usize> {
    if value == 0 || alignment == 0 || !alignment.is_power_of_two() {
        return None;
    }
    value
        .checked_add(alignment - 1)
        .map(|rounded| rounded & !(alignment - 1))
}

pub(super) fn storage_bound<T: ZeroedElement>(len: usize) -> Option<usize> {
    let payload_bytes = len.checked_mul(size_of::<T>())?;
    if payload_bytes < MAPPED_THRESHOLD {
        Some(payload_bytes)
    } else {
        round_up(payload_bytes, ADMISSION_PAGE_SIZE)
    }
}





#[cfg(all(target_os = "macos"))]
const TASK_VM_INFO_FLAVOR: std::os::raw::c_int = 22;
#[cfg(all(target_os = "macos"))]
const TASK_VM_INFO_REV1_COUNT: u32 = 38;

#[cfg(all(target_os = "macos"))]
pub(super) fn current_phys_footprint() -> u64 {
    let mut info = [0u64; 19];
    let mut count = TASK_VM_INFO_REV1_COUNT;

    // SAFETY: MACH_TASK_SELF is the current task port. task_info writes REV1's 38 integer_t
    // cells into the aligned 19-u64 buffer, and count gives the exact capacity in integer_t cells.
    let result = unsafe {
        task_info(
            MACH_TASK_SELF,
            TASK_VM_INFO_FLAVOR,
            info.as_mut_ptr().cast::<std::os::raw::c_int>(),
            &mut count,
        )
    };
    assert_eq!(result, 0, "task_info(TASK_VM_INFO) failed");
    assert_eq!(count, TASK_VM_INFO_REV1_COUNT);
    info[18]
}

#[cfg(all(target_os = "macos"))]
// SAFETY: These declarations match the Darwin task_info ABI. The caller
// supplies the current task port and a valid REV1 output buffer.
#[link(name = "System")]
unsafe extern "C" {
    #[link_name = "mach_task_self_"]
    static MACH_TASK_SELF: u32;
    fn task_info(
        target_task: u32,
        flavor: std::os::raw::c_int,
        task_info_out: *mut std::os::raw::c_int,
        task_info_out_count: *mut u32,
    ) -> std::os::raw::c_int;
}

