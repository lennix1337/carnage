//! Pure-Rust kernels (zero unsafe) + wasm32-only FFI exports (`allow_ffi = ["ffi"]`).

#[cfg(target_arch = "wasm32")]
pub mod ffi;
#[forbid(unsafe_code)]
pub mod kernels;

pub use kernels::{
    drive, one_blake3, one_csv_count, one_csv_parse, one_json_ndjson, one_regex_teddy, one_sha256,
};
