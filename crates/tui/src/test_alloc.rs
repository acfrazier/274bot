//! The lib tests' global allocator: the shared counting allocator, which
//! counts the allocation events and requested bytes of the calling thread, so
//! a test can measure what one frame allocates without other test threads
//! disturbing the count.

use api::test_support::CountingAllocator;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

pub use api::test_support::Allocs;
