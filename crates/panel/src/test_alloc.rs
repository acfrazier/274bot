//! The panel test binary's allocator: the shared counting global allocator,
//! which counts allocation calls (alloc, alloc_zeroed, realloc) made on each
//! thread. A test reads its own thread's count around the frames it draws, so
//! a frame that allocates and frees the same bytes still counts.

use api::test_support::CountingAllocator;

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;
