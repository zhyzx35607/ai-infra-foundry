use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::ptr;

struct AllocationState {
    live_bytes: usize,
    high_water_bytes: usize,
}

thread_local! {
    static ACTIVE_STATE: Cell<*mut AllocationState> = const { Cell::new(ptr::null_mut()) };
}

struct ScratchTrackingAllocator;

#[global_allocator]
static GLOBAL_ALLOCATOR: ScratchTrackingAllocator = ScratchTrackingAllocator;

unsafe impl GlobalAlloc for ScratchTrackingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            record_allocation(layout.size());
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        record_deallocation(layout.size());
        unsafe { System.dealloc(pointer, layout) };
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_pointer = unsafe { System.realloc(pointer, layout, new_size) };
        if !new_pointer.is_null() {
            record_reallocation(layout.size(), new_size);
        }
        new_pointer
    }
}

struct MeasurementGuard {
    previous: *mut AllocationState,
}

impl Drop for MeasurementGuard {
    fn drop(&mut self) {
        let _ = ACTIVE_STATE.try_with(|active| active.set(self.previous));
    }
}

fn update_state(update: impl FnOnce(&mut AllocationState)) {
    let _ = ACTIVE_STATE.try_with(|active| {
        let state = active.get();
        if !state.is_null() {
            // The pointer refers to the live stack state installed by the current
            // thread's measurement guard.
            unsafe { update(&mut *state) };
        }
    });
}

fn record_allocation(bytes: usize) {
    update_state(|state| {
        state.live_bytes = state.live_bytes.saturating_add(bytes);
        state.high_water_bytes = state.high_water_bytes.max(state.live_bytes);
    });
}

fn record_deallocation(bytes: usize) {
    update_state(|state| {
        state.live_bytes = state.live_bytes.saturating_sub(bytes);
    });
}

fn record_reallocation(old_bytes: usize, new_bytes: usize) {
    update_state(|state| {
        state.live_bytes = state
            .live_bytes
            .saturating_sub(old_bytes)
            .saturating_add(new_bytes);
        state.high_water_bytes = state.high_water_bytes.max(state.live_bytes);
    });
}

/// Runs an operation while recording the peak live allocation size on this thread.
/// Callers use this around a kernel scope whose temporary allocations are created
/// and dropped within the operation.
pub(crate) fn measure_scratch_allocations<T>(operation: impl FnOnce() -> T) -> usize {
    let mut state = AllocationState {
        live_bytes: 0,
        high_water_bytes: 0,
    };
    let previous = ACTIVE_STATE.with(|active| active.replace(&mut state));
    let guard = MeasurementGuard { previous };

    let _result = operation();
    let high_water_bytes = state.high_water_bytes;
    drop(guard);
    high_water_bytes
}

#[cfg(test)]
mod tests {
    use super::measure_scratch_allocations;
    use std::hint::black_box;

    #[test]
    fn measures_peak_live_temporary_bytes_only() {
        let input_storage = vec![0_u8; 1024];
        black_box(&input_storage);

        let high_water = measure_scratch_allocations(|| {
            let first = Vec::<u8>::with_capacity(40);
            let second = Vec::<u8>::with_capacity(100);
            black_box(&first);
            drop(first);
            let third = Vec::<u8>::with_capacity(60);
            black_box((&second, &third));
        });

        assert_eq!(high_water, 160);
    }
}
