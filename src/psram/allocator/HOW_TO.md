# PSRAM allocator — HOW TO

## When to use it

Any firmware that needs many independent objects living in PSRAM — large HTTP buffers, image/GIF
frame buffers, histories, caches, lookup tables — only after [`crate::psram::probe`] and the
specific allocator operations have been validated on that board. The probe is only an isolated
IRAM check and does not qualify ordinary flash-backed/Embassy code. On the ESP32-S3 N16R8 used by
the alarm firmware, `PsramMode::Auto`, direct single-owner `PsramArena` byte read/write, and
`TypedPool<u32>` allocate/get/free have passed on-board after replacing bulk payload copies with
volatile byte accesses. The firmware also writes and reads an 18,432-byte PCM asset and reads a
full PCM frame from its audio task after RTOS startup. An 8-frame (36,864-byte) asset passes the
pre-RTOS write/read checks but does not reliably pass the post-RTOS task check. This is an
unresolved runtime-path constraint, not evidence that the board has only 18 KiB of PSRAM; the
hardware maps 8 MiB, and the rest of that region is not yet qualified for application use. Keep
metadata and synchronization state in SRAM, and increase payload sizes only after the matching
runtime test passes. This covers the full staged design in
`specs/psram_allocator.md` (`esp32-playground`): the base engine (section 19's Etapes 1-5) —
a fixed size-class arena with generation-checked handles and a single global pool
([`PsramArena`]), a per-class cache with explicit reclamation ([`PsramArena::reclaim`]),
cross-core/interrupt sharing ([`SharedPsramArena`]), and contiguous multi-block runs for
arrays/DMA buffers ([`PsramArena::acquire_contiguous`]) — plus every higher-level allocator from
section 17 built on top of it: typed single-type pools ([`TypedPool`], also covering section
17.4's `NumberPool`), contiguous and chunked strings ([`StringPool`], [`SegmentedString`]),
contiguous typed arrays ([`ContiguousVector`], [`SegmentedVector`]), a rehashable hash map
([`MapPool`]), and a heterogeneous object pool ([`ObjectPool`]).


## Why

- **Metadata never touches PSRAM.** [`BlockMeta`] (state, generation, free-list links) lives in a
  slice the firmware allocates in SRAM; only raw payload bytes live in the mapped region. This
  follows this crate's memory rule that allocator/synchronization state must stay in internal
  SRAM, and sidesteps the upstream `HeapRegion`/TLSF/LLFF failure this board's PSRAM hits when
  those allocators write their own metadata into PSRAM (see `docs/troubleshooting-psram.md`).
- **Fixed size classes, not arbitrary sizes.** Six classes (32 to 1024 bytes) keep the arena's
  layout simple: no external fragmentation between classes, and [`SizeClass::fit`] picks the
  smallest one that holds a given payload.
- **Handles, not raw pointers.** [`BlockHandle`] carries an index and a generation; every
  operation checks both against the block's current state, so a handle silently reused after
  [`PsramArena::release`] is always rejected instead of touching memory that has since been
  reused for something else.
- **No chip dependency.** [`PsramArena`] only manages a `[start, start + size)` byte range — it
  never calls into `esp_hal::psram`, so it works with PSRAM on any chip, or any other mapped
  external memory region.
- **Typed pools construct/destroy in place, correctly.** [`TypedPool::allocate`] picks the
  smallest class that fits `T` (by `size_of`/`align_of`) and moves the value directly into the
  block; [`TypedPool::free`] runs `T`'s destructor before releasing the block. This matters for
  any `T` that owns a resource (a buffer, a connection, a counter) — skipping it would leak
  whatever `T` owns every time a block is freed.
- **Releasing and re-acquiring a block doesn't always pay full price.** [`PsramArena::release`]
  keeps up to [`ClassSpec::cache_limit`] released blocks per class "warm" instead of returning
  them straight to the plain free list, and [`PsramArena::acquire`] prefers those warm blocks —
  useful for objects that get freed and reallocated often (a connection pool, a per-request
  buffer). [`PsramArena::reclaim`] explicitly gives warm blocks in one class back to the free list
  under memory pressure. Each pool keeps its own warm-block quota.
- **Sharing across cores/interrupts is opt-in and explicit.** Wrap [`PsramArena`] in
  [`SharedPsramArena`] and use [`SharedPsramArena::with`] when a higher-level pool operation must
  be atomic with its metadata changes. The direct byte `read`/`write` methods keep the lock only
  for validation and copy unlocked, per the spec's concurrency guidance (section 12).
- **Arrays/DMA buffers need physically contiguous memory, not just "enough free blocks".**
  [`PsramArena::acquire_contiguous`] finds a run of adjacent free blocks and hands it back as one
  flat [`ContiguousBlocks`] byte range; [`ClassStats::largest_free_run`] and
  [`PsramArena::write_metrics`] make the difference between "enough total free space" and "enough
  *contiguous* free space" (external fragmentation) observable instead of only discovered when an
  allocation unexpectedly fails.
- **A `&str` needs contiguous bytes too.** [`StringPool`] builds directly on
  [`PsramArena::acquire_contiguous`] so [`StringPool::as_str`] borrows the pushed bytes with no
  copy, instead of forcing every string operation through [`PsramArena::read_contiguous`].
  [`SegmentedString`] trades that no-copy `&str` view away for the opposite benefit: it never
  needs one large contiguous run, so long or growing text isn't subject to external
  fragmentation the way a contiguous run is.
- **Typed arrays reuse the same construct/destroy discipline as `TypedPool`, over contiguous or
  chunked storage.** [`ContiguousVector<T>`] grows by moving live values to a new run, while
  [`SegmentedVector<T>`] adds chunks without requiring one large run. Both pick a class from
  `align_of::<T>()` and never expose an uninitialized slot: `push`/`pop` are the only way in or
  out, so every live index is a constructed `T`.
- **A hash map needs to store variable numbers of entries without one contiguous region per
  entry.** [`MapPool`] keeps its current bucket table in SRAM (firmware-provided) and stores each
  entry as one
  [`TypedPool<(K, V)>`] allocation, so entries don't need to be adjacent to each other.
- **Sometimes different types genuinely need to share one pool.** [`ObjectPool`] accepts any
  `'static` type, remembering each value's destructor and `TypeId` in its handle so
  [`ObjectPool::free`] still runs the right destructor and [`ObjectPool::get`]/[`get_mut`] reject
  a mismatched `T` — at the cost of a runtime check `TypedPool<T>` doesn't need. Prefer
  `TypedPool<T>` whenever every value has the same type.

## How

1. Enable the feature:

   ```toml
   sdk-firmware = { path = "...", features = ["psram-allocator"] }
   ```

2. First, on a new board, confirm plain PSRAM access is safe (see `psram-probe`'s own `HOW_TO.md`).

3. Map PSRAM yourself, reserve SRAM storage for block metadata, and build the arena:

   ```rust
   use sdk_firmware::psram::allocator::{BlockMeta, ClassSpec, PsramArena, SizeClass};

   // SRAM-resident metadata: one entry per reserved block, across every class.
   static mut BLOCKS: [BlockMeta; 40] = [BlockMeta::EMPTY; 40];

   let psram = esp_hal::psram::Psram::new(peripherals.PSRAM, psram_config);
   let (start, size) = psram.raw_parts();
   // SAFETY: `raw_parts()` gives sole ownership of this mapped region; wrapping it in a slice
   // here is the one unsafe step that lets every `PsramArena` call afterward stay safe.
   let memory = unsafe { core::slice::from_raw_parts_mut(start, size) };

   let specs = [
       ClassSpec { class: SizeClass::Class1024, block_count: 8, cache_limit: 0 },
       ClassSpec { class: SizeClass::Class256, block_count: 32, cache_limit: 4 },
   ];
   let mut arena = PsramArena::new(memory, unsafe { &mut *core::ptr::addr_of_mut!(BLOCKS) }, &specs)?;
   ```

4. Acquire a block, read/write its payload, then release it when done:

   ```rust
   let handle = arena.acquire(SizeClass::Class256)?;
   arena.write(&handle, 0, b"hello")?;

   let mut buffer = [0u8; 5];
   arena.read(&handle, 0, &mut buffer)?;

   arena.release(handle)?;
   // Using `handle` again after this point returns `PoolError::InvalidHandle`.
   ```

5. For a Rust type instead of raw bytes, use [`TypedPool`] on the same `arena` — it picks its own
   class from `T` and handles construction/destruction:

   ```rust
   use sdk_firmware::psram::allocator::TypedPool;

   struct Reading { temperature_c: f32, humidity_pct: f32 }

   let readings: TypedPool<Reading> = TypedPool::new()?;

   let handle = readings.allocate(&mut arena, Reading { temperature_c: 21.5, humidity_pct: 40.0 })?;
   readings.get_mut(&mut arena, &handle)?.temperature_c = 22.0;
   let value = readings.get(&arena, &handle)?;

   readings.free(&mut arena, handle)?; // drops the `Reading`, then releases its block
   ```

6. Under memory pressure, give a class's warm blocks back to the free list explicitly:

   ```rust
   let reclaimed = arena.reclaim(SizeClass::Class256, /* budget */ 8);
   ```

7. Shared between cores/interrupts, wrap the arena once and call it through the wrapper instead:

   ```rust
   use sdk_firmware::psram::allocator::SharedPsramArena;

   static ARENA: SharedPsramArena<'static> = SharedPsramArena::new(arena); // built once, e.g. in a `StaticCell`

   // From any core or interrupt:
   let handle = ARENA.acquire(SizeClass::Class256)?;
   ARENA.write(&handle, 0, b"hello")?;
   ARENA.release(handle)?;
   ```

10. For a `&str`, use [`StringPool`] — it reserves a contiguous run sized to fit `capacity` bytes
    (in `SizeClass::Class32`-sized chunks) and hands back plain byte/string slices with no copy:

    ```rust
    use sdk_firmware::psram::allocator::StringPool;

    let strings = StringPool::new();
    let mut greeting = strings.allocate(&mut arena, 64)?;
    strings.push_str(&mut arena, &mut greeting, "hello, ")?;
    strings.push_str(&mut arena, &mut greeting, "world")?;

    assert_eq!(strings.as_str(&arena, &greeting)?, "hello, world");

    strings.free(&mut arena, greeting)?;
    ```

11. For text that shouldn't need one large contiguous run (long logs, growing histories), use
    [`SegmentedString`] instead — it allocates independent chunks as needed, up to a compile-time
    maximum:

    ```rust
    use sdk_firmware::psram::allocator::SegmentedString;

    let mut log: SegmentedString<8> = SegmentedString::new(SizeClass::Class64); // up to 8 chunks
    log.push_str(&mut arena, "connected\n")?;
    log.push_str(&mut arena, "request served\n")?;

    let mut buffer = [0u8; 256];
    let written = log.copy_to(&arena, &mut buffer)?; // one flat copy across every chunk

    log.free(&mut arena)?;
    ```

12. For a growable contiguous array of a Rust type, use [`ContiguousVector<T>`] — `push` grows
  geometrically when needed, while `reserve` and `grow` let the firmware control allocation:

    ```rust
    use sdk_firmware::psram::allocator::ContiguousVector;

    let mut samples = ContiguousVector::<f32>::new(&mut arena, 64)?;
    samples.push(&mut arena, 21.5)?;
    samples.push(&mut arena, 22.0)?;

    let latest = *samples.get(&arena, samples.len() - 1)?;

    samples.free(&mut arena)?;
    ```

    Growth allocates a new contiguous run, moves initialized elements, then releases the old run;
    a failed growth leaves the vector unchanged.

13. For a map that can grow, provide a larger SRAM bucket table and call
  [`MapPool::insert_growing`] when the current table is full:

    ```rust
    use sdk_firmware::psram::allocator::{MapPool, Slot};

    let mut buckets: [Slot<&'static str, u32>; 64] = core::array::from_fn(|_| Slot::empty());
    let mut counters = MapPool::new(&mut buckets)?;

    counters.insert(&mut arena, "requests", 1)?;
    let mut larger_buckets: [Slot<&'static str, u32>; 128] =
      core::array::from_fn(|_| Slot::empty());
    counters.insert_growing(&mut arena, "more-requests", 1, &mut larger_buckets)?;
    if let Some(count) = counters.get_mut(&mut arena, &"requests")? {
        *count += 1;
    }
    let removed = counters.remove(&mut arena, &"requests")?;
    ```

14. For values of different types sharing one pool, use [`ObjectPool`]:

    ```rust
    use sdk_firmware::psram::allocator::ObjectPool;

    let objects = ObjectPool::new();
    let handle = objects.allocate(&mut arena, [1u8, 2, 3, 4])?;

    let value = objects.get::<[u8; 4]>(&arena, &handle)?;
    // `objects.get::<u32>(&arena, &handle)` would fail with `PoolError::InvalidHandle` instead.

    objects.free(&mut arena, handle)?;
    ```

  15. For a growable vector that tolerates fragmentation, use [`SegmentedVector<T, MAX_CHUNKS>`]:

    ```rust
    use sdk_firmware::psram::allocator::SegmentedVector;

    let mut samples = SegmentedVector::<f32, 8>::new(32)?;
    samples.push(&mut arena, 21.5)?;
    samples.push(&mut arena, 22.0)?;
    let latest = *samples.get(&arena, samples.len() - 1)?;
    samples.free(&mut arena)?;
    ```

## Notes

- `PsramArena` on its own is not `Sync` — use [`SharedPsramArena`] for Core 0/Core 1 or interrupt
  sharing. Higher-level pools run inside [`SharedPsramArena::with`]; references returned from the
  callback must not escape its critical section.
- Never write an `Atomic*` value's bytes into a block's payload — this crate's memory rules treat
  atomics in PSRAM as unsafe on this hardware family.
- `PsramArena::new` takes `specs` for every class you want blocks in; `blocks.len()` must equal
  the exact sum of `block_count` across those specs, and `memory`'s start must be aligned to the
  *largest* requested class's payload size (mapped PSRAM is normally page-aligned, so this holds
  in practice).
- There is deliberately no way to get a `&[u8]`/`&mut [u8]` directly into the payload region —
  every access goes through [`PsramArena::write`]/[`PsramArena::read`], which bounds-check against
  the block's class every time.
- `TypedPool<T>` holds no arena and no blocks itself — it is just "which class does `T` use", so
  create one (`TypedPool::new()?`) per type you store and pass `arena` to every call, the same way
  every hardware-facing module in this crate takes its resources as parameters instead of owning
  them.
- A [`TypedHandle<T>`] carries its creating pool's identity; using it with another pool, even for
  the same `T`, returns `PoolError::InvalidHandle`.
- [`StringPool`] always allocates from `SizeClass::Class32` (rounding `capacity` up to a whole
  number of 32-byte blocks) regardless of how large `capacity` is — a very large string still
  works, it just reserves more 32-byte blocks via [`PsramArena::acquire_contiguous`], and is
  subject to the same external-fragmentation limits as any other contiguous run.
- Each typed or specialized pool has its own warm-block quota; direct arena allocations use the
  class quota from [`ClassSpec`]. Use [`TypedPool::with_cache_limit`] to tune a typed pool.
- [`PsramArena::stats`] reports `free` and `cached` separately per class — watch `cached` staying
  pinned at `cache_limit` as a sign that class would benefit from [`PsramArena::reclaim`] or a
  higher `block_count`.
- [`ContiguousBlocks`] carries a generation and owner identity for every block in its run. Reusing
  one after [`PsramArena::release_contiguous`], or releasing it twice, returns
  `PoolError::InvalidHandle`.
- [`PsramArena::acquire_contiguous`] only draws from `Free` blocks, never `Cached` ones — a class
  that's mostly `cached` may fail a contiguous request even with `stats().free` at zero; call
  [`PsramArena::reclaim`] first if that happens.
- [`ContiguousVector<T>`] picks its block class from `align_of::<T>()`, not `size_of::<T>()` — a
  `T` with a large alignment reserves a correspondingly larger class even if `T` itself is small.
  Growth needs a second contiguous run temporarily, so fragmentation can make it fail while the
  old vector remains valid.
- [`SegmentedString<MAX_CHUNKS>`]'s `MAX_CHUNKS` is a compile-time cap; once it's reached,
  `push_str` fails with `PoolError::OutOfMemory` even if the arena has plenty of free blocks —
  raise `MAX_CHUNKS` or `class` (a bigger class means fewer, larger chunks for the same text).
- [`SegmentedVector<T, MAX_CHUNKS>`] allocates one block per chunk and releases an empty tail chunk
  after `pop`; it avoids large contiguous allocations but has the same compile-time chunk limit.
- [`MapPool`] keeps buckets in caller-provided SRAM. [`MapPool::insert_growing`] rehashes into a
  larger, empty bucket slice when the current table is fully occupied; entries stay in their
  existing PSRAM blocks, so their typed handles do not change. Rehashing also removes tombstones.
  The replacement table must be initialized with `Slot::empty()` and must outlive the map.
- [`ObjectPool::get`]/[`get_mut`] check the value's `TypeId` before casting, so calling them with
  the wrong `T` returns `PoolError::InvalidHandle` instead of reinterpreting unrelated bytes.
  `TypeId::of` requires `T: 'static`, so `ObjectPool` cannot store a value borrowing from outside
  the arena.
