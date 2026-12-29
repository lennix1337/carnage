use crate::kernels::{
    drive, one_blake3, one_csv_count, one_csv_parse, one_json_ndjson, one_regex_teddy, one_sha256,
};
use std::alloc::{alloc, dealloc, Layout};

#[unsafe(no_mangle)]
pub extern "C" fn bench_alloc(len: u32) -> u32 {
    let layout = match Layout::from_size_align(len.max(1) as usize, 16) {
        Ok(layout) => layout,
        Err(_) => return 0,
    };
    // SAFETY: `layout` has non-zero size and power-of-two alignment; on wasm32 pointers are 32-bit.
    unsafe { alloc(layout) as u32 }
}

/// Frees a buffer previously allocated by [`bench_alloc`].
///
/// # Safety
/// - `ptr` must be `0` or a pointer returned by `bench_alloc(len)` that has not yet been freed.
/// - `len` must match the length passed to `bench_alloc`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bench_free(ptr: u32, len: u32) {
    if ptr == 0 {
        return;
    }
    let layout = match Layout::from_size_align(len.max(1) as usize, 16) {
        Ok(layout) => layout,
        Err(_) => return,
    };
    // SAFETY: caller guarantees `ptr` came from `bench_alloc(len)` and is freed once.
    unsafe { dealloc(ptr as *mut u8, layout) }
}

/// Converts a wasm32 linear-memory `(ptr, len)` pair into a shared byte slice.
///
/// # Safety
/// - If `len > 0`, `ptr` must be valid for reads of `len` bytes in wasm32 linear memory for `'a`.
/// - The memory must not be mutated during `'a`.
unsafe fn slice<'a>(ptr: u32, len: u32) -> &'a [u8] {
    if len == 0 {
        return &[];
    }
    // SAFETY: caller upholds the linear-memory validity and immutability contract.
    unsafe { std::slice::from_raw_parts(ptr as *const u8, len as usize) }
}

/// Runs the CSV span-fold kernel `iters` times over wasm32 linear memory `[ptr..ptr + len)`.
///
/// # Safety
/// `ptr` and `len` must satisfy the safety contract of [`slice`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn b_bench_csv_parse(ptr: u32, len: u32, seed: u32, iters: u32) -> u64 {
    // SAFETY: caller guarantees `(ptr, len)` refers to a valid immutable byte slice.
    let data = unsafe { slice(ptr, len) };
    drive(data, seed, iters, one_csv_parse)
}

/// Runs the CSV row/field counter kernel `iters` times over wasm32 linear memory `[ptr..ptr + len)`.
///
/// # Safety
/// `ptr` and `len` must satisfy the safety contract of [`slice`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn b_bench_csv_count(ptr: u32, len: u32, seed: u32, iters: u32) -> u64 {
    // SAFETY: caller guarantees `(ptr, len)` refers to a valid immutable byte slice.
    let data = unsafe { slice(ptr, len) };
    drive(data, seed, iters, one_csv_count)
}

/// Runs the multi-literal search kernel `iters` times over wasm32 linear memory `[ptr..ptr + len)`.
///
/// # Safety
/// `ptr` and `len` must satisfy the safety contract of [`slice`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn b_bench_regex_teddy(ptr: u32, len: u32, seed: u32, iters: u32) -> u64 {
    // SAFETY: caller guarantees `(ptr, len)` refers to a valid immutable byte slice.
    let data = unsafe { slice(ptr, len) };
    drive(data, seed, iters, one_regex_teddy)
}

/// Runs the NDJSON parser kernel `iters` times over wasm32 linear memory `[ptr..ptr + len)`.
///
/// # Safety
/// `ptr` and `len` must satisfy the safety contract of [`slice`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn b_bench_json_ndjson(ptr: u32, len: u32, seed: u32, iters: u32) -> u64 {
    // SAFETY: caller guarantees `(ptr, len)` refers to a valid immutable byte slice.
    let data = unsafe { slice(ptr, len) };
    drive(data, seed, iters, one_json_ndjson)
}

/// Runs the BLAKE3 kernel `iters` times over wasm32 linear memory `[ptr..ptr + len)`.
///
/// # Safety
/// `ptr` and `len` must satisfy the safety contract of [`slice`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn b_bench_blake3(ptr: u32, len: u32, seed: u32, iters: u32) -> u64 {
    // SAFETY: caller guarantees `(ptr, len)` refers to a valid immutable byte slice.
    let data = unsafe { slice(ptr, len) };
    drive(data, seed, iters, one_blake3)
}

/// Runs the SHA-256 kernel `iters` times over wasm32 linear memory `[ptr..ptr + len)`.
///
/// # Safety
/// `ptr` and `len` must satisfy the safety contract of [`slice`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn b_bench_sha256(ptr: u32, len: u32, seed: u32, iters: u32) -> u64 {
    // SAFETY: caller guarantees `(ptr, len)` refers to a valid immutable byte slice.
    let data = unsafe { slice(ptr, len) };
    drive(data, seed, iters, one_sha256)
}

#[unsafe(no_mangle)]
pub extern "C" fn b_bench_root(flag: u32) -> u32 {
    let one = [0u8];
    if flag == 0x424c_4431 {
        let ptr = one.as_ptr() as u32;
        // SAFETY: on wasm32 pointers are 32-bit, and `one` is a valid 1-byte slice for each call.
        unsafe {
            let _ = b_bench_csv_parse(ptr, 1, 0, 1);
            let _ = b_bench_csv_count(ptr, 1, 0, 1);
            let _ = b_bench_regex_teddy(ptr, 1, 0, 1);
            let _ = b_bench_json_ndjson(ptr, 1, 0, 1);
            let _ = b_bench_blake3(ptr, 1, 0, 1);
            let _ = b_bench_sha256(ptr, 1, 0, 1);
        }
    }
    0x424c_4431
}
