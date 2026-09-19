//! Fixed-block allocator over an already-mapped PSRAM (or other external memory) region.
//!
//! Covers Etapes 1, 3, 4, and 5 from `specs/psram_allocator.md` (`esp32-playground`) section 19
//! (the base engine): a fixed size-class arena with generation-checked handles
//! ([`PsramArena::acquire`]/[`release`]), a per-class "warm" cache with a configurable quota and
//! explicit reclamation ([`PsramArena::reclaim`]), cross-core/interrupt sharing via
//! [`super::SharedPsramArena`], and contiguous multi-block runs
//! ([`PsramArena::acquire_contiguous`]). Every higher-level allocator from section 17 is built on
//! top of this base:
//! - [`super::typed`] — `TypedPool<T>` (Etape 2; also covers section 17.4's `NumberPool`, since
//!   it works for any `T`, not just numbers).
//! - [`super::string`] — `StringPool` (section 17.1, "mode contigu").
//! - [`super::segmented_string`] — [`super::SegmentedString`] (section 17.1, "mode segmente").
//! - [`super::vector`] — [`super::ContiguousVector`] (section 17.2).
//! - [`super::segmented_vector`] — [`super::SegmentedVector`] (section 17.2, chunked variant).
//! - [`super::map`] — [`super::MapPool`] (section 17.3, open-addressing with SRAM buckets).
//! - [`super::object`] — [`super::ObjectPool`] (section 17.5, heterogeneous types via `TypeId`).
//!
//! `MapPool` rehashing is explicit because its replacement bucket table must be supplied in SRAM
//! by the firmware; entries themselves remain in their existing PSRAM blocks.

use super::contiguous::ContiguousBlocks;
use super::error::PoolError;
use super::handle::BlockHandle;
use super::handle::PoolId;
use super::size_class::SizeClass;

pub(super) const CLASS_COUNT: usize = SizeClass::ALL.len();

#[derive(Clone, Copy, PartialEq, Eq)]
enum BlockState {
    Free,
    Cached,
    InUse,
}

/// SRAM-resident metadata for one block. Firmwares declare storage for these (e.g. a `static mut`
/// array) and pass it to [`PsramArena::new`]; the arena owns every field from then on.
#[derive(Clone, Copy)]
pub struct BlockMeta {
    payload: *mut u8,
    state: BlockState,
    generation: u32,
    owner: PoolId,
    // Links this block into whichever list its current `state` belongs to (the free list or the
    // cached list); unused while `InUse`.
    next: Option<u32>,
}

impl BlockMeta {
    /// Placeholder value for reserving storage before [`PsramArena::new`] initializes it.
    pub const EMPTY: Self = Self {
        payload: core::ptr::null_mut(),
        state: BlockState::Free,
        generation: 0,
        owner: 0,
        next: None,
    };
}

#[derive(Clone, Copy)]
struct ClassRuntime {
    class: SizeClass,
    first_index: u32,
    count: u32,
    free_head: Option<u32>,
    free_count: u32,
    cached_head: Option<u32>,
    cached_count: u32,
    cache_limit: u32,
}

/// How many blocks of a given class an arena should reserve, and how many of them may be kept
/// "warm" (released but not yet returned to the plain free list) at once.
#[derive(Clone, Copy, Debug)]
pub struct ClassSpec {
    /// Which class this reserves blocks for.
    pub class: SizeClass,
    /// How many blocks of that class to reserve.
    pub block_count: u32,
    /// How many released blocks of this class [`PsramArena::release`] may keep cached (instead of
    /// returning them to the free list) before [`PsramArena::reclaim`] is needed to make room
    /// again. `0` disables caching for this class. The spec (section 10) suggests 4 as a starting
    /// point.
    pub cache_limit: u32,
}

/// Point-in-time block counts for one class, returned by [`PsramArena::stats`].
#[derive(Clone, Copy, Debug)]
pub struct ClassStats {
    /// The class these counts describe.
    pub class: SizeClass,
    /// Total blocks reserved for this class.
    pub total: u32,
    /// Blocks currently free (available to [`PsramArena::acquire`]).
    pub free: u32,
    /// Blocks currently cached (also available to [`PsramArena::acquire`], preferentially, and to
    /// [`PsramArena::reclaim`]).
    pub cached: u32,
    /// Length of the longest run of physically adjacent free blocks. Lower than `free` means
    /// external fragmentation: enough free blocks exist in total, but not enough adjacent ones
    /// for a [`PsramArena::acquire_contiguous`] request that size.
    pub largest_free_run: u32,
}

/// Fixed-block allocator over a single contiguous, already-mapped external memory region.
///
/// All metadata (free lists, block state, generations) lives in the `blocks` slice the caller
/// provides, which must be SRAM-resident: this crate's memory rules require allocator and
/// synchronization state to never live in PSRAM. Only block payloads live in the mapped region.
/// This type only ever writes plain bytes into that region — it has no way to place an atomic
/// there.
///
/// Not `Sync`: guard concurrent access (e.g. from both cores) with your own critical
/// section/mutex, matching every other stateful type in this crate.
pub struct PsramArena<'a> {
    blocks: &'a mut [BlockMeta],
    classes: [ClassRuntime; CLASS_COUNT],
}

// SAFETY: every field reachable from `PsramArena` (block metadata, the payload pointers computed
// from the caller-provided memory in `new()`) is only ever touched through its own methods, and
// `payload`'s pointee is the externally-provided memory region itself — equally valid to access
// from any core. This is what lets `SharedPsramArena` place a whole arena behind a lock shared
// across cores/interrupts.
unsafe impl<'a> Send for PsramArena<'a> {}

impl<'a> PsramArena<'a> {
    /// Partitions `memory` into fixed-size blocks as described by `specs`, using `blocks` as
    /// SRAM-resident metadata storage (its length must equal the total block count requested
    /// across `specs`).
    ///
    /// Classes are laid out largest-to-smallest ([`SizeClass::ALL`] order) regardless of `specs`'
    /// order, so every class's region starts already aligned to its own payload size —
    /// `memory`'s start only needs to be aligned to the *largest* requested class's payload size.
    ///
    /// `memory` is typically the PSRAM region from `esp_hal::psram::Psram::raw_parts()`, turned
    /// into a slice with `unsafe { core::slice::from_raw_parts_mut(start, size) }` — only after
    /// confirming plain access is safe on this board (see [`crate::psram::probe`]). That one
    /// unsafe conversion, done once by the caller, is what lets every method here (including this
    /// one) stay safe: a `&mut [u8]` already guarantees the memory is valid and exclusively ours.
    pub fn new(
        memory: &'a mut [u8],
        blocks: &'a mut [BlockMeta],
        specs: &[ClassSpec],
    ) -> Result<Self, PoolError> {
        let start = memory.as_mut_ptr();
        let size = memory.len();

        let mut counts = [0u32; CLASS_COUNT];
        let mut cache_limits = [0u32; CLASS_COUNT];
        for spec in specs {
            let slot = SizeClass::ALL
                .iter()
                .position(|class| *class == spec.class)
                .expect("SizeClass::ALL covers every SizeClass variant");
            counts[slot] += spec.block_count;
            cache_limits[slot] += spec.cache_limit;
        }

        let total_blocks: u32 = counts.iter().sum();
        if blocks.len() != total_blocks as usize {
            return Err(PoolError::MetadataLenMismatch);
        }

        let total_bytes: usize = SizeClass::ALL
            .iter()
            .zip(counts.iter())
            .map(|(class, count)| class.payload_len() * *count as usize)
            .sum();
        if total_bytes > size {
            return Err(PoolError::InvalidArena);
        }

        if let Some((largest, _)) = SizeClass::ALL
            .iter()
            .zip(counts.iter())
            .find(|(_, count)| **count > 0)
            && !(start as usize).is_multiple_of(largest.payload_len())
        {
            return Err(PoolError::InvalidAlignment);
        }

        let mut classes = [ClassRuntime {
            class: SizeClass::Class1024,
            first_index: 0,
            count: 0,
            free_head: None,
            free_count: 0,
            cached_head: None,
            cached_count: 0,
            cache_limit: 0,
        }; CLASS_COUNT];

        let mut cursor: usize = 0;
        let mut block_index: u32 = 0;
        for (slot, class) in SizeClass::ALL.into_iter().enumerate() {
            let count = counts[slot];
            let first_index = block_index;
            let mut free_head = None;
            for offset_in_class in 0..count {
                let index = block_index + offset_in_class;
                // SAFETY: `cursor` stays within `[0, total_bytes) <= [0, size)`, checked above.
                let payload = unsafe { start.add(cursor) };
                blocks[index as usize] = BlockMeta {
                    payload,
                    state: BlockState::Free,
                    generation: 0,
                    owner: 0,
                    next: free_head,
                };
                free_head = Some(index);
                cursor += class.payload_len();
            }
            classes[slot] = ClassRuntime {
                class,
                first_index,
                count,
                free_head,
                free_count: count,
                cached_head: None,
                cached_count: 0,
                cache_limit: cache_limits[slot],
            };
            block_index += count;
        }

        Ok(Self { blocks, classes })
    }

    /// Reserves and returns one block of `class`: a cached one if any is available (see
    /// [`ClassSpec::cache_limit`]), otherwise a plain free one.
    pub fn acquire(&mut self, class: SizeClass) -> Result<BlockHandle, PoolError> {
        self.acquire_for(class, 0)
    }

    pub(super) fn acquire_for(
        &mut self,
        class: SizeClass,
        owner: PoolId,
    ) -> Result<BlockHandle, PoolError> {
        let slot = Self::slot_of(class);
        let mut cached_previous = None;
        let mut cached = self.classes[slot].cached_head;
        while let Some(index) = cached {
            if self.blocks[index as usize].owner == owner {
                break;
            }
            cached_previous = Some(index);
            cached = self.blocks[index as usize].next;
        }
        let index = if let Some(index) = cached {
            let next = self.blocks[index as usize].next;
            match cached_previous {
                Some(previous) => self.blocks[previous as usize].next = next,
                None => self.classes[slot].cached_head = next,
            }
            self.classes[slot].cached_count -= 1;
            index
        } else {
            let index = self.classes[slot].free_head.ok_or(PoolError::OutOfMemory)?;
            self.classes[slot].free_head = self.blocks[index as usize].next;
            self.classes[slot].free_count -= 1;
            index
        };

        let block = &mut self.blocks[index as usize];
        block.state = BlockState::InUse;
        block.owner = owner;
        block.next = None;
        Ok(BlockHandle {
            index,
            generation: block.generation,
            class,
            owner,
        })
    }

    /// Releases `handle`'s block and bumps its generation, so any other outstanding handle for it
    /// becomes permanently invalid.
    ///
    /// The block becomes cached (not immediately reusable by [`Self::reclaim`], but preferred by
    /// the next [`Self::acquire`] of the same class) while its class is under its
    /// [`ClassSpec::cache_limit`], and falls back to the plain free list once that quota is full.
    pub fn release(&mut self, handle: BlockHandle) -> Result<(), PoolError> {
        let cache_limit = self.classes[Self::slot_of(handle.class)].cache_limit;
        self.release_for(handle, handle.owner, cache_limit)
    }

    pub(super) fn release_for(
        &mut self,
        handle: BlockHandle,
        owner: PoolId,
        cache_limit: u32,
    ) -> Result<(), PoolError> {
        if handle.owner != owner {
            return Err(PoolError::InvalidHandle);
        }
        let index = handle.index as usize;
        let block = self.blocks.get_mut(index).ok_or(PoolError::InvalidHandle)?;
        // Once a block is free or cached, its generation no longer identifies a specific lease:
        // any release of one is a logic error, regardless of the handle's exact generation.
        if block.state != BlockState::InUse {
            return Err(PoolError::DoubleFree);
        }
        if block.generation != handle.generation {
            return Err(PoolError::InvalidHandle);
        }
        if block.owner != owner {
            return Err(PoolError::InvalidHandle);
        }
        block.generation = block.generation.wrapping_add(1);

        let slot = Self::slot_of(handle.class);
        let cached_for_owner = self.cached_count_for(slot, owner);
        if cached_for_owner < cache_limit {
            let block = &mut self.blocks[index];
            block.state = BlockState::Cached;
            block.owner = owner;
            block.next = self.classes[slot].cached_head;
            self.classes[slot].cached_head = Some(index as u32);
            self.classes[slot].cached_count += 1;
        } else {
            let block = &mut self.blocks[index];
            block.state = BlockState::Free;
            block.owner = 0;
            block.next = self.classes[slot].free_head;
            self.classes[slot].free_head = Some(index as u32);
            self.classes[slot].free_count += 1;
        }
        Ok(())
    }

    /// Moves up to `budget` cached blocks of `class` back to the plain free list, so a different
    /// class (or nothing, freeing pressure) can eventually reuse that memory once the whole arena
    /// supports cross-class reuse. Returns how many were actually reclaimed (fewer than `budget`
    /// if the cache held less). Never touches a block that is currently `InUse`.
    pub fn reclaim(&mut self, class: SizeClass, budget: u32) -> u32 {
        let slot = Self::slot_of(class);
        let mut reclaimed = 0;
        while reclaimed < budget {
            let Some(index) = self.classes[slot].cached_head else {
                break;
            };
            self.classes[slot].cached_head = self.blocks[index as usize].next;
            self.classes[slot].cached_count -= 1;

            let block = &mut self.blocks[index as usize];
            block.state = BlockState::Free;
            block.next = self.classes[slot].free_head;
            self.classes[slot].free_head = Some(index);
            self.classes[slot].free_count += 1;
            reclaimed += 1;
        }
        reclaimed
    }

    /// Copies `data` into `handle`'s payload at `offset`.
    pub fn write(
        &mut self,
        handle: &BlockHandle,
        offset: usize,
        data: &[u8],
    ) -> Result<(), PoolError> {
        let payload = self.payload_ptr_checked(handle, offset, data.len())?;
        // SAFETY: `payload_ptr_checked` validated the handle and bounds-checked
        // `offset + data.len()` against this block's payload.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), payload.add(offset), data.len()) };
        Ok(())
    }

    /// Copies `handle`'s payload at `offset` into `output`.
    pub fn read(
        &self,
        handle: &BlockHandle,
        offset: usize,
        output: &mut [u8],
    ) -> Result<(), PoolError> {
        let payload = self.payload_ptr_checked(handle, offset, output.len())?;
        // SAFETY: same as `write`, in the opposite direction.
        unsafe {
            core::ptr::copy_nonoverlapping(payload.add(offset), output.as_mut_ptr(), output.len())
        };
        Ok(())
    }

    /// Per-class block counts.
    pub fn stats(&self) -> [ClassStats; CLASS_COUNT] {
        core::array::from_fn(|i| ClassStats {
            class: self.classes[i].class,
            total: self.classes[i].count,
            free: self.classes[i].free_count,
            cached: self.classes[i].cached_count,
            largest_free_run: self.largest_free_run(i),
        })
    }

    /// Writes per-class block counts and the largest-free-run fragmentation indicator as
    /// Prometheus-style gauges, satisfying the spec's "expose statistics in logs or metrics"
    /// (section 19, Etape 5). Doesn't depend on any metrics feature being enabled: it only needs
    /// `core::fmt::Write`.
    pub fn write_metrics(&self, output: &mut impl core::fmt::Write) {
        let all_stats = self.stats();
        let _ = writeln!(
            output,
            "# HELP psram_arena_blocks Blocks in a PSRAM allocator size class, by state\n\
             # TYPE psram_arena_blocks gauge"
        );
        for stats in &all_stats {
            let len = stats.class.payload_len();
            let _ = writeln!(
                output,
                "psram_arena_blocks{{class=\"{len}\",state=\"total\"}} {}\n\
                 psram_arena_blocks{{class=\"{len}\",state=\"free\"}} {}\n\
                 psram_arena_blocks{{class=\"{len}\",state=\"cached\"}} {}",
                stats.total, stats.free, stats.cached,
            );
        }
        let _ = writeln!(
            output,
            "# HELP psram_arena_largest_free_run Longest run of adjacent free blocks in a PSRAM allocator size class\n\
             # TYPE psram_arena_largest_free_run gauge"
        );
        for stats in &all_stats {
            let _ = writeln!(
                output,
                "psram_arena_largest_free_run{{class=\"{}\"}} {}",
                stats.class.payload_len(),
                stats.largest_free_run,
            );
        }
    }

    fn largest_free_run(&self, slot: usize) -> u32 {
        let runtime = self.classes[slot];
        let mut best = 0u32;
        let mut current = 0u32;
        for i in runtime.first_index..runtime.first_index + runtime.count {
            if self.blocks[i as usize].state == BlockState::Free {
                current += 1;
                best = best.max(current);
            } else {
                current = 0;
            }
        }
        best
    }

    fn cached_count_for(&self, slot: usize, owner: PoolId) -> u32 {
        let mut count = 0;
        let mut current = self.classes[slot].cached_head;
        while let Some(index) = current {
            if self.blocks[index as usize].owner == owner {
                count += 1;
            }
            current = self.blocks[index as usize].next;
        }
        count
    }

    /// Reserves `count` physically contiguous blocks of `class` as one run, for a slice/array/DMA
    /// buffer that needs contiguous memory (see [`ContiguousBlocks`]'s own docs for what it
    /// doesn't protect against). Only draws from currently free blocks, never cached ones.
    ///
    /// Fails with [`PoolError::NoContiguousRun`] if no run of `count` adjacent free blocks exists
    /// — even if enough free blocks exist in total (external fragmentation; see
    /// [`ClassStats::largest_free_run`]).
    pub fn acquire_contiguous(
        &mut self,
        class: SizeClass,
        count: u32,
    ) -> Result<ContiguousBlocks, PoolError> {
        self.acquire_contiguous_for(class, count, 0)
    }

    pub(super) fn acquire_contiguous_for(
        &mut self,
        class: SizeClass,
        count: u32,
        owner: PoolId,
    ) -> Result<ContiguousBlocks, PoolError> {
        if count == 0 {
            return Err(PoolError::NoContiguousRun);
        }
        let slot = Self::slot_of(class);
        let runtime = self.classes[slot];
        if count > runtime.count {
            return Err(PoolError::NoContiguousRun);
        }

        let end = runtime.first_index + runtime.count;
        let mut run_start = None;
        let mut run_len = 0u32;
        let mut found = None;
        for i in runtime.first_index..end {
            if self.blocks[i as usize].state == BlockState::Free {
                run_start.get_or_insert(i);
                run_len += 1;
                if run_len == count {
                    found = run_start;
                    break;
                }
            } else {
                run_start = None;
                run_len = 0;
            }
        }
        let first = found.ok_or(PoolError::NoContiguousRun)?;

        // Unlink every block in the run from the free list in one pass.
        let mut cursor = self.classes[slot].free_head;
        let mut previous = None;
        while let Some(index) = cursor {
            let next = self.blocks[index as usize].next;
            if index >= first && index < first + count {
                match previous {
                    Some(p) => self.blocks[p as usize].next = next,
                    None => self.classes[slot].free_head = next,
                }
                self.classes[slot].free_count -= 1;
            } else {
                previous = Some(index);
            }
            cursor = next;
        }

        let generation = self.blocks[first as usize].generation.wrapping_add(1);
        for i in first..first + count {
            let block = &mut self.blocks[i as usize];
            block.state = BlockState::InUse;
            block.generation = generation;
            block.owner = owner;
            block.next = None;
        }

        Ok(ContiguousBlocks {
            first_index: first,
            count,
            class,
            generation,
            owner,
        })
    }

    /// Releases every block in `run` back to the plain free list (contiguous runs are never
    /// cached).
    pub fn release_contiguous(&mut self, run: ContiguousBlocks) -> Result<(), PoolError> {
        for i in run.first_index..run.first_index + run.count {
            let block = self
                .blocks
                .get(i as usize)
                .ok_or(PoolError::InvalidHandle)?;
            if block.state != BlockState::InUse || block.generation != run.generation {
                return Err(PoolError::InvalidHandle);
            }
            if block.owner != run.owner {
                return Err(PoolError::InvalidHandle);
            }
        }

        let slot = Self::slot_of(run.class);
        for i in run.first_index..run.first_index + run.count {
            let block = &mut self.blocks[i as usize];
            block.state = BlockState::Free;
            block.generation = block.generation.wrapping_add(1);
            block.owner = 0;
            block.next = self.classes[slot].free_head;
            self.classes[slot].free_head = Some(i);
            self.classes[slot].free_count += 1;
        }
        Ok(())
    }

    /// Copies `data` into `run`'s flat payload at `offset`.
    pub fn write_contiguous(
        &mut self,
        run: &ContiguousBlocks,
        offset: usize,
        data: &[u8],
    ) -> Result<(), PoolError> {
        let payload = self.contiguous_payload_ptr_checked(run, offset, data.len())?;
        // SAFETY: `contiguous_payload_ptr_checked` confirmed the run is still allocated and
        // bounds-checked `offset + data.len()` against its total length.
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), payload.add(offset), data.len()) };
        Ok(())
    }

    /// Copies `run`'s flat payload at `offset` into `output`.
    pub fn read_contiguous(
        &self,
        run: &ContiguousBlocks,
        offset: usize,
        output: &mut [u8],
    ) -> Result<(), PoolError> {
        let payload = self.contiguous_payload_ptr_checked(run, offset, output.len())?;
        // SAFETY: same as `write_contiguous`, in the opposite direction.
        unsafe {
            core::ptr::copy_nonoverlapping(payload.add(offset), output.as_mut_ptr(), output.len())
        };
        Ok(())
    }

    fn contiguous_payload_ptr_checked(
        &self,
        run: &ContiguousBlocks,
        offset: usize,
        len: usize,
    ) -> Result<*mut u8, PoolError> {
        let end = offset.checked_add(len).ok_or(PoolError::OutOfBounds)?;
        if end > run.len() {
            return Err(PoolError::OutOfBounds);
        }
        self.contiguous_payload_ptr(run)
    }

    /// Raw payload pointer for `run`'s block, after validating it's still allocated. Not exposed
    /// outside this module: [`super::StringPool`] uses it for zero-copy `&str`/`&[u8]` views.
    pub(super) fn contiguous_payload_ptr(
        &self,
        run: &ContiguousBlocks,
    ) -> Result<*mut u8, PoolError> {
        for index in run.first_index..run.first_index + run.count {
            let block = self
                .blocks
                .get(index as usize)
                .ok_or(PoolError::InvalidHandle)?;
            if block.state != BlockState::InUse
                || block.generation != run.generation
                || block.owner != run.owner
            {
                return Err(PoolError::InvalidHandle);
            }
        }
        Ok(self.blocks[run.first_index as usize].payload)
    }

    fn validate(&self, handle: &BlockHandle) -> Result<usize, PoolError> {
        let index = handle.index as usize;
        let block = self.blocks.get(index).ok_or(PoolError::InvalidHandle)?;
        if block.state != BlockState::InUse || block.generation != handle.generation {
            return Err(PoolError::InvalidHandle);
        }
        Ok(index)
    }

    /// Raw payload pointer for `handle`'s block, after the same validation as [`Self::read`]/
    /// [`Self::write`]. Not exposed outside this module: [`super::TypedPool`] is the only reason
    /// to bypass the bounds-checked byte-copy API.
    pub(super) fn payload_ptr(&self, handle: &BlockHandle) -> Result<*mut u8, PoolError> {
        let index = self.validate(handle)?;
        Ok(self.blocks[index].payload)
    }

    /// Like [`Self::payload_ptr`], plus bounds-checking `offset + len` against the block's class.
    /// Used by [`Self::read`]/[`Self::write`] and by [`super::SharedPsramArena`], which only
    /// needs this part done under its lock before copying bytes unlocked.
    pub(super) fn payload_ptr_checked(
        &self,
        handle: &BlockHandle,
        offset: usize,
        len: usize,
    ) -> Result<*mut u8, PoolError> {
        let index = self.validate(handle)?;
        Self::check_bounds(handle.class, offset, len)?;
        Ok(self.blocks[index].payload)
    }

    fn check_bounds(class: SizeClass, offset: usize, len: usize) -> Result<(), PoolError> {
        let end = offset.checked_add(len).ok_or(PoolError::OutOfBounds)?;
        if end > class.payload_len() {
            return Err(PoolError::OutOfBounds);
        }
        Ok(())
    }

    fn slot_of(class: SizeClass) -> usize {
        SizeClass::ALL
            .iter()
            .position(|candidate| *candidate == class)
            .expect("SizeClass::ALL covers every SizeClass variant")
    }
}
