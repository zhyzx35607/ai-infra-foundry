pub mod api {
    // SAFETY: caller must ensure pointer is valid for one element.
    pub unsafe fn read_one(ptr: *const u32) -> u32 {
        unsafe { *ptr }
    }

    pub fn wrapper(ptr: *const u32) -> u32 {
        unsafe { *ptr }
    }

    fn internal(ptr: *const u32) -> u32 {
        unsafe { *ptr }
    }
}

unsafe trait Marker {}
struct Thing;
unsafe impl Marker for Thing {}

macro_rules! make_unsafe {
    () => { unsafe { 1 } };
}
