extern crate std;

use super::{
    BlockMeta, ClassSpec, ContiguousVector, MapPool, ObjectPool, PoolError, PsramArena,
    SegmentedString, SegmentedVector, SharedPsramArena, SizeClass, Slot, StringPool, TypedPool,
};

#[repr(align(1024))]
struct AlignedMemory<const N: usize>([u8; N]);

const SPECS: [ClassSpec; 6] = [
    ClassSpec {
        class: SizeClass::Class32,
        block_count: 32,
        cache_limit: 2,
    },
    ClassSpec {
        class: SizeClass::Class64,
        block_count: 16,
        cache_limit: 2,
    },
    ClassSpec {
        class: SizeClass::Class128,
        block_count: 8,
        cache_limit: 2,
    },
    ClassSpec {
        class: SizeClass::Class256,
        block_count: 4,
        cache_limit: 2,
    },
    ClassSpec {
        class: SizeClass::Class512,
        block_count: 2,
        cache_limit: 2,
    },
    ClassSpec {
        class: SizeClass::Class1024,
        block_count: 1,
        cache_limit: 2,
    },
];

fn with_arena<R>(f: impl FnOnce(&mut PsramArena<'_>) -> R) -> R {
    let mut memory = AlignedMemory([0; 65_536]);
    let mut metadata = [BlockMeta::EMPTY; 63];
    let mut arena = PsramArena::new(&mut memory.0, &mut metadata, &SPECS).unwrap();
    f(&mut arena)
}

#[test]
fn size_classes_select_smallest_fitting_class() {
    assert_eq!(SizeClass::Class32.payload_len(), 32);
    assert_eq!(SizeClass::fit(1), Some(SizeClass::Class32));
    assert_eq!(SizeClass::fit(32), Some(SizeClass::Class32));
    assert_eq!(SizeClass::fit(33), Some(SizeClass::Class64));
    assert_eq!(SizeClass::fit(1024), Some(SizeClass::Class1024));
    assert_eq!(SizeClass::fit(1025), None);
}

#[test]
fn arena_rejects_invalid_metadata_memory_and_alignment() {
    let mut memory = AlignedMemory([0; 512]);
    let mut metadata = [BlockMeta::EMPTY; 1];
    assert!(matches!(
        PsramArena::new(
            &mut memory.0,
            &mut metadata,
            &[ClassSpec {
                class: SizeClass::Class32,
                block_count: 2,
                cache_limit: 0
            }]
        ),
        Err(PoolError::MetadataLenMismatch)
    ));

    let mut metadata = [BlockMeta::EMPTY; 1];
    assert!(matches!(
        PsramArena::new(
            &mut memory.0,
            &mut metadata,
            &[ClassSpec {
                class: SizeClass::Class1024,
                block_count: 1,
                cache_limit: 0
            }]
        ),
        Err(PoolError::InvalidArena)
    ));

    let mut large = AlignedMemory([0; 2048]);
    let mut metadata = [BlockMeta::EMPTY; 1];
    assert!(matches!(
        PsramArena::new(
            &mut large.0[1..],
            &mut metadata,
            &[ClassSpec {
                class: SizeClass::Class32,
                block_count: 1,
                cache_limit: 0
            }]
        ),
        Err(PoolError::InvalidAlignment)
    ));
}

#[test]
fn byte_blocks_support_io_reuse_stale_handles_and_reclaim() {
    with_arena(|arena| {
        let handle = arena.acquire(SizeClass::Class32).unwrap();
        assert_eq!(handle.class(), SizeClass::Class32);
        arena.write(&handle, 4, b"abc").unwrap();
        let mut output = [0; 3];
        arena.read(&handle, 4, &mut output).unwrap();
        assert_eq!(&output, b"abc");
        assert!(matches!(
            arena.write(&handle, 31, b"xx"),
            Err(PoolError::OutOfBounds)
        ));

        arena.release(handle).unwrap();
        assert!(matches!(arena.release(handle), Err(PoolError::DoubleFree)));
        let replacement = arena.acquire(SizeClass::Class32).unwrap();
        assert!(matches!(
            arena.read(&handle, 0, &mut []),
            Err(PoolError::InvalidHandle)
        ));
        arena.release(replacement).unwrap();
        assert_eq!(arena.reclaim(SizeClass::Class32, 10), 1);
        assert_eq!(arena.stats()[0].cached, 0);
    });
}

#[test]
fn metrics_and_contiguous_runs_report_and_validate_state() {
    with_arena(|arena| {
        let run = arena.acquire_contiguous(SizeClass::Class32, 3).unwrap();
        assert_eq!(run.class(), SizeClass::Class32);
        assert_eq!(run.block_count(), 3);
        assert_eq!(run.len(), 96);
        assert!(!run.is_empty());
        arena.write_contiguous(&run, 10, b"hello").unwrap();
        let mut output = [0; 5];
        arena.read_contiguous(&run, 10, &mut output).unwrap();
        assert_eq!(&output, b"hello");
        assert!(matches!(
            arena.read_contiguous(&run, 95, &mut [0; 2]),
            Err(PoolError::OutOfBounds)
        ));
        arena.release_contiguous(run).unwrap();
        assert!(matches!(
            arena.release_contiguous(run),
            Err(PoolError::InvalidHandle)
        ));

        let mut metrics = std::string::String::new();
        arena.write_metrics(&mut metrics);
        assert!(metrics.contains("psram_arena_blocks"));
        assert!(metrics.contains("psram_arena_largest_free_run"));
    });
}

#[test]
fn typed_pool_checks_owner_and_drops_values() {
    with_arena(|arena| {
        let first = TypedPool::<u32>::new().unwrap().with_cache_limit(0);
        let second = TypedPool::<u32>::new().unwrap();
        let handle = first.allocate(arena, 7).unwrap();
        assert_eq!(*first.get(arena, &handle).unwrap(), 7);
        *first.get_mut(arena, &handle).unwrap() = 9;
        assert_eq!(first.take(arena, handle).unwrap(), 9);
        assert!(matches!(
            first.get(arena, &handle),
            Err(PoolError::InvalidHandle)
        ));

        let other = second.allocate(arena, 11).unwrap();
        assert!(matches!(
            first.get(arena, &other),
            Err(PoolError::InvalidHandle)
        ));
        second.free(arena, other).unwrap();
    });
}

#[test]
fn string_pools_support_contiguous_and_segmented_text_errors() {
    with_arena(|arena| {
        let strings = StringPool::new();
        let mut handle = strings.allocate(arena, 8).unwrap();
        assert_eq!(handle.len(), 0);
        assert!(handle.is_empty());
        assert_eq!(handle.capacity(), 32);
        strings.push_str(arena, &mut handle, "hello").unwrap();
        assert_eq!(strings.as_str(arena, &handle).unwrap(), "hello");
        let too_long = "x".repeat(28);
        assert!(matches!(
            strings.push_str(arena, &mut handle, &too_long),
            Err(PoolError::OutOfBounds)
        ));
        strings.clear(&mut handle).unwrap();
        strings.free(arena, handle).unwrap();

        let mut segmented = SegmentedString::<2>::new(SizeClass::Class32);
        let long_text = "x".repeat(65);
        assert!(matches!(
            segmented.push_str(arena, &long_text),
            Err(PoolError::OutOfMemory)
        ));
        segmented.push_str(arena, "hello ").unwrap();
        segmented.push_str(arena, "world").unwrap();
        let mut chunks = 0;
        segmented.for_each_chunk(arena, |_| chunks += 1).unwrap();
        assert_eq!(chunks, 1);
        let mut output = [0; 11];
        assert_eq!(segmented.copy_to(arena, &mut output).unwrap(), 11);
        assert_eq!(&output, b"hello world");
        segmented.free(arena).unwrap();
    });
}

#[test]
fn contiguous_vector_grows_and_reports_bounds() {
    with_arena(|arena| {
        let mut vector = ContiguousVector::<u32>::new(arena, 1).unwrap();
        assert!(vector.is_empty());
        vector.reserve(arena, 3).unwrap();
        let reserved_capacity = vector.capacity();
        vector.grow(arena, reserved_capacity + 1).unwrap();
        vector.push(arena, 1).unwrap();
        vector.push(arena, 2).unwrap();
        assert!(vector.capacity() >= 2);
        *vector.get_mut(arena, 1).unwrap() = 3;
        assert_eq!(*vector.get(arena, 1).unwrap(), 3);
        assert!(matches!(vector.get(arena, 2), Err(PoolError::OutOfBounds)));
        assert_eq!(vector.pop(arena).unwrap(), Some(3));
        assert_eq!(vector.pop(arena).unwrap(), Some(1));
        assert_eq!(vector.pop(arena).unwrap(), None);
        vector.free(arena).unwrap();
    });
}

#[test]
fn segmented_vector_grows_by_chunks_and_limits_capacity() {
    with_arena(|arena| {
        let mut vector = SegmentedVector::<u32, 2>::new(2).unwrap();
        assert!(vector.is_empty());
        assert_eq!(vector.capacity(), 4);
        vector.push(arena, 1).unwrap();
        vector.push(arena, 2).unwrap();
        vector.push(arena, 3).unwrap();
        assert_eq!(*vector.get(arena, 2).unwrap(), 3);
        assert!(matches!(vector.push(arena, 4), Ok(())));
        assert!(matches!(vector.push(arena, 5), Err(PoolError::OutOfMemory)));
        assert_eq!(vector.pop(arena).unwrap(), Some(4));
        vector.free(arena).unwrap();
    });
}

#[test]
fn map_pool_inserts_updates_rehashes_and_removes() {
    with_arena(|arena| {
        let mut buckets = [Slot::empty(), Slot::empty()];
        let mut map = MapPool::new(&mut buckets).unwrap();
        let mut empty: [Slot<u32, u32>; 0] = [];
        assert!(matches!(
            MapPool::new(&mut empty),
            Err(PoolError::InvalidArena)
        ));
        let mut larger: [Slot<u32, u32>; 4] = core::array::from_fn(|_| Slot::empty());
        map.insert(arena, 1, 10).unwrap();
        map.insert(arena, 2, 20).unwrap();
        assert_eq!(map.insert(arena, 1, 11).unwrap(), Some(10));
        map.insert_growing(arena, 3, 30, &mut larger).unwrap();
        assert_eq!(*map.get(arena, &3).unwrap().unwrap(), 30);
        *map.get_mut(arena, &2).unwrap().unwrap() = 21;
        assert_eq!(map.remove(arena, &2).unwrap(), Some((2, 21)));
        assert_eq!(map.get(arena, &2).unwrap(), None);
    });
}

#[test]
fn object_pool_checks_types_and_destroys_values() {
    with_arena(|arena| {
        let pool = ObjectPool::new();
        let handle = pool.allocate(arena, 42u32).unwrap();
        assert_eq!(*pool.get::<u32>(arena, &handle).unwrap(), 42);
        assert!(matches!(
            pool.get::<u64>(arena, &handle),
            Err(PoolError::InvalidHandle)
        ));
        *pool.get_mut::<u32>(arena, &handle).unwrap() = 43;
        pool.free(arena, handle).unwrap();
    });
}

#[test]
fn shared_arena_covers_direct_and_callback_operations() {
    let mut memory = AlignedMemory([0; 65_536]);
    let mut metadata = [BlockMeta::EMPTY; 63];
    let arena = PsramArena::new(&mut memory.0, &mut metadata, &SPECS).unwrap();
    let shared = SharedPsramArena::new(arena);
    let handle = shared.acquire(SizeClass::Class32).unwrap();
    shared.write(&handle, 0, b"ok").unwrap();
    let mut output = [0; 2];
    shared.read(&handle, 0, &mut output).unwrap();
    assert_eq!(&output, b"ok");
    assert_eq!(
        shared.with(|arena| {
            arena
                .stats()
                .iter()
                .find(|stats| stats.class == SizeClass::Class32)
                .map(|stats| stats.total)
        }),
        Some(32)
    );
    shared.release(handle).unwrap();
    assert_eq!(shared.reclaim(SizeClass::Class32, 1), 1);
}
