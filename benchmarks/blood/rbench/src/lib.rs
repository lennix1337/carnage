#![forbid(unsafe_code)]

pub fn lcg_step(x: u64) -> u64 {
    (x.wrapping_mul(1664525).wrapping_add(1013904223)) & 0xffff
}

pub fn lcg_n(seed: u64, n: u64) -> u64 {
    let mut v = seed & 0xffff;
    for _ in 0..n {
        v = lcg_step(v);
    }
    v
}

pub fn tri(n: u64) -> u64 {
    (n * (n + 1)) / 2
}

pub fn mix2(a: u64, b: u64) -> u64 {
    (a * 31 + b * 17) & 0xffff
}

pub fn fold_sum(seed: u64) -> u64 {
    mix2(lcg_n(seed, 64), tri(seed + 10))
}

#[cfg(test)]
mod tests {
    include!("cases.rs");
}
