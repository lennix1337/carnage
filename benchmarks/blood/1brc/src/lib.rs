#![forbid(unsafe_code)]

use std::cmp::Ordering;

pub const TABLE_BITS: usize = 14;
pub const TABLE_SIZE: usize = 1 << TABLE_BITS;
pub const TABLE_MASK: usize = TABLE_SIZE - 1;
pub const SEGMENT_BYTES: usize = 4 << 20;
pub const OVERLAP_BYTES: usize = 256;
pub const MAX_STATION_LEN: usize = 1 << 20;
pub const MAX_LINE_BYTES: usize = MAX_STATION_LEN + 16;
const NAME_SPACE_MAX: usize = u32::MAX as usize;

#[repr(C, align(64))]
#[derive(Clone, Copy)]
pub struct Entry {
    pub w0: u64,
    pub w1: u64,
    pub sum: i64,
    pub count: u64,
    pub key_off: u32,
    pub key_len: u32,
    pub min: i32,
    pub max: i32,
    pub tail_word: u64,
    pub pad: u64,
}

impl Entry {
    pub const fn empty() -> Self {
        Self {
            w0: 0,
            w1: 0,
            sum: 0,
            count: 0,
            key_off: 0,
            key_len: 0,
            min: 9999,
            max: -9999,
            tail_word: 0,
            pad: 0,
        }
    }
}

pub struct WorkerTable {
    pub slots: Box<[Entry; TABLE_SIZE]>,
    pub names: Vec<u8>,
    pub used: Vec<u32>,
}

impl WorkerTable {
    pub fn new() -> Self {
        let vec = vec![Entry::empty(); TABLE_SIZE];
        let slots: Box<[Entry; TABLE_SIZE]> = vec
            .into_boxed_slice()
            .try_into()
            .unwrap_or_else(|_| unreachable!());
        Self {
            slots,
            names: Vec::with_capacity(65536),
            used: Vec::with_capacity(512),
        }
    }
}

#[derive(Clone, Copy)]
struct StationRow {
    name_off: u32,
    name_len: u32,
    min: i32,
    max: i32,
    sum: i64,
    count: u64,
}

fn load_u64_le(data: &[u8], at: usize) -> u64 {
    match data.get(at..at + 8).and_then(|s| <[u8; 8]>::try_from(s).ok()) {
        Some(bytes) => u64::from_le_bytes(bytes),
        None => 0,
    }
}

fn hash_words(w0: u64, w1: u64, name_len: usize) -> usize {
    let h = w0.wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ w1.wrapping_mul(0xbf58_476d_1ce4_e5b9)
        ^ (name_len as u64);
    ((h ^ (h >> 29) ^ (h >> 15)) as usize) & TABLE_MASK
}

fn load_prefix_fast(data: &[u8], row_start: usize, name_len: usize) -> (u64, u64) {
    let n = name_len.min(8);
    let tail = name_len.saturating_sub(8);
    let off = tail.min(8);
    let mask = u64::MAX >> (((8 - n) << 3) & 63);
    let w0 = load_u64_le(data, row_start) & mask;
    let w1 = load_u64_le(data, row_start + off) & mask;
    (w0, w1)
}

fn load_prefix_tail(data: &[u8], row_start: usize, name_len: usize) -> (u64, u64) {
    let n = name_len.min(8);
    let tail = name_len.saturating_sub(8);
    let off = tail.min(8);
    let mut w0 = 0u64;
    let mut w1 = 0u64;
    if let Some(s0) = data.get(row_start..row_start + n) {
        for (i, &b) in s0.iter().enumerate() {
            w0 |= (b as u64) << (i << 3);
        }
    }
    if let Some(s1) = data.get(row_start + off..row_start + off + n) {
        for (i, &b) in s1.iter().enumerate() {
            w1 |= (b as u64) << (i << 3);
        }
    }
    (w0, w1)
}

/// Validating branchless SWAR parser for `[-]D[D].D\n` packed in 8 bytes.
/// Returns `None` on malformed temperatures (matching Blood's strict 1BRC row validator).
pub fn parse_temp_fast_checked(nw: u64) -> Option<(i32, usize)> {
    let b0 = (nw & 0xff) as u8;
    let (neg, mut w, base_adv) = if b0 == b'-' {
        (true, nw >> 8, 3usize)
    } else {
        (false, nw, 2usize)
    };
    let d0 = (w & 0xff) as u8;
    let d1 = ((w >> 8) & 0xff) as u8;
    let d2 = ((w >> 16) & 0xff) as u8;
    let d3 = ((w >> 24) & 0xff) as u8;
    let (abs_val, tail_adv, nl) = if d1 == b'.' {
        if !d0.is_ascii_digit() || !d2.is_ascii_digit() {
            return None;
        }
        (
            (d0 - b'0') as i32 * 10 + (d2 - b'0') as i32,
            base_adv + 3,
            d3,
        )
    } else if d2 == b'.' {
        let d4 = ((w >> 32) & 0xff) as u8;
        if !d0.is_ascii_digit() || !d1.is_ascii_digit() || !d3.is_ascii_digit() {
            return None;
        }
        w = 0;
        let _ = w;
        (
            (d0 - b'0') as i32 * 100 + (d1 - b'0') as i32 * 10 + (d3 - b'0') as i32,
            base_adv + 4,
            d4,
        )
    } else {
        return None;
    };
    if nl != b'\n' {
        return None;
    }
    Some((if neg { -abs_val } else { abs_val }, tail_adv))
}

pub fn parse_temp_tail_checked(slice: &[u8]) -> Option<(i32, usize)> {
    let (neg, mut idx) = match slice.first() {
        Some(&b'-') => (true, 1usize),
        Some(_) => (false, 0usize),
        None => return None,
    };
    let d0 = *slice.get(idx)?;
    if !d0.is_ascii_digit() {
        return None;
    }
    idx += 1;
    let next = *slice.get(idx)?;
    let (whole, dot_idx) = if next == b'.' {
        ((d0 - b'0') as i32, idx)
    } else if next.is_ascii_digit() && slice.get(idx + 1) == Some(&b'.') {
        ((d0 - b'0') as i32 * 10 + (next - b'0') as i32, idx + 1)
    } else {
        return None;
    };
    let frac = *slice.get(dot_idx + 1)?;
    if !frac.is_ascii_digit() {
        return None;
    }
    let after = dot_idx + 2;
    let consumed = match slice.get(after) {
        Some(&b'\n') => after + 1,
        None => after,
        Some(_) => return None,
    };
    let val = whole * 10 + (frac - b'0') as i32;
    Some((if neg { -val } else { val }, consumed))
}

fn name_offset_fits(names_len: usize, name_len: usize) -> bool {
    names_len <= NAME_SPACE_MAX && name_len <= NAME_SPACE_MAX - names_len
}

/// Portable 64-bit SWAR scanner for `;` or `\n` (zero unsafe, zero vendor intrinsics).
/// Rejects `\n` before `;` so malformed rows cannot span across a newline.
fn find_semi_before_nl(slice: &[u8]) -> Result<usize, &'static str> {
    const SEMI_MASK: u64 = 0x3b3b_3b3b_3b3b_3b3b;
    const NL_MASK: u64 = 0x0a0a_0a0a_0a0a_0a0a;
    const LO: u64 = 0x0101_0101_0101_0101;
    const HI: u64 = 0x8080_8080_8080_8080;

    let (chunks, rem) = slice.as_chunks::<8>();
    for (ci, chunk) in chunks.iter().enumerate() {
        let w = u64::from_le_bytes(*chunk);
        let eq_semi = w ^ SEMI_MASK;
        let eq_nl = w ^ NL_MASK;
        let hit_semi = eq_semi.wrapping_sub(LO) & !eq_semi & HI;
        let hit_nl = eq_nl.wrapping_sub(LO) & !eq_nl & HI;
        let hit = hit_semi | hit_nl;
        if hit != 0 {
            let lane = hit.trailing_zeros() as usize >> 3;
            let byte = (w >> (lane << 3)) as u8;
            if byte == b';' {
                return Ok(ci * 8 + lane);
            }
            return Err("newline before semicolon in row");
        }
    }
    let base = chunks.len() * 8;
    for (i, &b) in rem.iter().enumerate() {
        if b == b';' {
            return Ok(base + i);
        }
        if b == b'\n' {
            return Err("newline before semicolon in row");
        }
    }
    Err("missing semicolon in row")
}

fn find_nl(slice: &[u8]) -> Option<usize> {
    slice.iter().position(|&b| b == b'\n')
}

/// Sans-IO positioned byte reader for chunk boundary scanning.
pub trait ByteSource {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, &'static str>;
}

fn read_full_at(src: &dyn ByteSource, mut off: u64, mut dst: &mut [u8]) -> Result<(), &'static str> {
    while !dst.is_empty() {
        let n = src.read_at(off, dst)?;
        if n == 0 {
            return Err("premature EOF while reading segment");
        }
        off = off.checked_add(n as u64).ok_or("file offset overflow")?;
        dst = dst.get_mut(n..).ok_or("short read slice out of bounds")?;
    }
    Ok(())
}

/// Reads segment `seg` and extends past `segment_bytes` up to the next `\n` or EOF
/// (bounded by `MAX_LINE_BYTES`), returning the exact `[lo_rel..hi_rel)` subslice in `buf`.
pub fn read_segment_chunk(
    src: &dyn ByteSource,
    file_len: usize,
    seg: u64,
    segment_bytes: usize,
    buf: &mut Vec<u8>,
) -> Result<Option<(usize, usize)>, &'static str> {
    if segment_bytes == 0 || file_len == 0 {
        return Ok(None);
    }
    let nom_lo = (seg as usize).saturating_mul(segment_bytes);
    if nom_lo >= file_len {
        return Ok(None);
    }
    let nom_hi = nom_lo.saturating_add(segment_bytes).min(file_len);
    let core_len = nom_hi - nom_lo;
    let init_end = nom_hi.saturating_add(OVERLAP_BYTES).min(file_len);
    let init_len = init_end - nom_lo;

    buf.resize(init_len, 0);
    let init_dst = buf.get_mut(..init_len).ok_or("segment buffer resize failed")?;
    read_full_at(src, nom_lo as u64, init_dst)?;

    let lo_rel = if nom_lo == 0 {
        0
    } else {
        match buf.get(..core_len).and_then(find_nl) {
            Some(p) => p + 1,
            None => return Ok(None),
        }
    };

    let hi_rel = if nom_hi >= file_len {
        init_len
    } else if let Some(p) = buf.get(core_len..init_len).and_then(find_nl) {
        core_len + p + 1
    } else if nom_lo + init_len == file_len {
        init_len
    } else {
        const EXT_STEP: usize = 65_536;
        let mut total = init_len;
        let mut found_hi = None;
        while nom_lo + total < file_len {
            let extra_so_far = total - core_len;
            if extra_so_far >= MAX_LINE_BYTES {
                return Err("line exceeds maximum length across segment boundary");
            }
            let remaining_file = file_len - (nom_lo + total);
            let remaining_cap = MAX_LINE_BYTES - extra_so_far;
            let step = remaining_file.min(remaining_cap).min(EXT_STEP);
            let prev = total;
            buf.resize(prev + step, 0);
            let ext_dst = buf
                .get_mut(prev..prev + step)
                .ok_or("segment buffer extend failed")?;
            read_full_at(src, (nom_lo + prev) as u64, ext_dst)?;
            total += step;
            if let Some(p) = buf.get(prev..total).and_then(find_nl) {
                found_hi = Some(prev + p + 1);
                break;
            }
        }
        match found_hi {
            Some(h) => h,
            None => {
                if nom_lo + total == file_len {
                    total
                } else {
                    return Err("line exceeds maximum length across segment boundary");
                }
            }
        }
    };

    if lo_rel >= hi_rel {
        Ok(None)
    } else {
        Ok(Some((lo_rel, hi_rel)))
    }
}

fn record_slow(
    wt: &mut WorkerTable,
    data: &[u8],
    row_start: usize,
    semi_pos: usize,
    name_len: usize,
    w0: u64,
    w1: u64,
    start_idx: usize,
    temp: i32,
) -> Result<(), &'static str> {
    if name_len == 0 || name_len > MAX_STATION_LEN {
        return Err("invalid station name length");
    }
    let tail_word = if name_len > 16 {
        load_u64_le(data, semi_pos - 8)
    } else {
        0
    };
    let len32 = name_len as u32;
    let mut idx = start_idx & TABLE_MASK;
    for _ in 0..TABLE_SIZE {
        if let Some(e) = wt.slots.get_mut(idx) {
            if e.key_len == len32 && e.w0 == w0 && e.w1 == w1 {
                let tail_match = if name_len <= 16 {
                    true
                } else if e.tail_word != tail_word {
                    false
                } else if name_len <= 24 {
                    true
                } else {
                    let a = wt
                        .names
                        .get(e.key_off as usize + 16..e.key_off as usize + name_len - 8);
                    let b = data.get(row_start + 16..row_start + name_len - 8);
                    a == b
                };
                if tail_match {
                    if temp < e.min {
                        e.min = temp;
                    }
                    if temp > e.max {
                        e.max = temp;
                    }
                    e.sum += temp as i64;
                    e.count += 1;
                    return Ok(());
                }
            } else if e.key_len == 0 {
                if !name_offset_fits(wt.names.len(), name_len) {
                    return Err("station name table overflow");
                }
                let off32 = wt.names.len() as u32;
                let name = data
                    .get(row_start..row_start + name_len)
                    .ok_or("station name slice out of bounds")?;
                wt.names.extend_from_slice(name);
                wt.used.push(idx as u32);
                *e = Entry {
                    w0,
                    w1,
                    sum: temp as i64,
                    count: 1,
                    key_off: off32,
                    key_len: len32,
                    min: temp,
                    max: temp,
                    tail_word,
                    pad: 0,
                };
                return Ok(());
            }
        }
        idx = (idx + 1) & TABLE_MASK;
    }
    Err("station table full")
}

pub fn scan_chunk(wt: &mut WorkerTable, data: &[u8]) -> Result<(), &'static str> {
    let mut row_start = 0usize;
    let len = data.len();
    let fast_limit = len.saturating_sub(24);

    while row_start < fast_limit {
        let Some(rest) = data.get(row_start..) else {
            break;
        };
        let name_len = find_semi_before_nl(rest)?;
        if name_len == 0 {
            return Err("empty station name");
        }
        if name_len > MAX_STATION_LEN {
            return Err("station name exceeds 1 MiB limit");
        }
        let semi_pos = row_start + name_len;
        if semi_pos + 9 > len {
            break;
        }
        let (w0, w1) = load_prefix_fast(data, row_start, name_len);
        let (temp, adv) = parse_temp_fast_checked(load_u64_le(data, semi_pos + 1))
            .ok_or("invalid temperature in row")?;
        let idx = hash_words(w0, w1, name_len);
        if let Some(e) = wt.slots.get_mut(idx) {
            if name_len <= 16 && e.key_len == name_len as u32 && e.w0 == w0 && e.w1 == w1 {
                if temp < e.min {
                    e.min = temp;
                }
                if temp > e.max {
                    e.max = temp;
                }
                e.sum += temp as i64;
                e.count += 1;
            } else {
                record_slow(wt, data, row_start, semi_pos, name_len, w0, w1, idx, temp)?;
            }
        }
        row_start = semi_pos + adv;
    }

    while row_start < len {
        let Some(rest) = data.get(row_start..len) else {
            break;
        };
        let name_len = find_semi_before_nl(rest)?;
        if name_len == 0 {
            return Err("empty station name in tail row");
        }
        if name_len > MAX_STATION_LEN {
            return Err("station name exceeds 1 MiB limit");
        }
        let semi_pos = row_start + name_len;
        let (w0, w1) = if row_start + 16 <= len {
            load_prefix_fast(data, row_start, name_len)
        } else {
            load_prefix_tail(data, row_start, name_len)
        };
        let (temp, next_row) = if semi_pos + 9 <= len {
            let (t, adv) = parse_temp_fast_checked(load_u64_le(data, semi_pos + 1))
                .ok_or("invalid temperature in tail row")?;
            (t, semi_pos + adv)
        } else {
            let tail_slice = data.get(semi_pos + 1..len).unwrap_or(&[]);
            let (t, used) =
                parse_temp_tail_checked(tail_slice).ok_or("invalid temperature at EOF")?;
            (t, semi_pos + 1 + used)
        };
        let idx = hash_words(w0, w1, name_len);
        record_slow(wt, data, row_start, semi_pos, name_len, w0, w1, idx, temp)?;
        row_start = next_row;
    }
    Ok(())
}

pub fn merge_into(dst: &mut WorkerTable, src_e: Entry, src_names: &[u8]) -> Result<(), &'static str> {
    let name_len = src_e.key_len as usize;
    let src_off = src_e.key_off as usize;
    if name_len == 0 || name_len > MAX_STATION_LEN {
        return Err("invalid station name length in merge");
    }
    if src_off > src_names.len() || name_len > src_names.len() - src_off {
        return Err("station name out of bounds in merge");
    }
    let mut idx = hash_words(src_e.w0, src_e.w1, name_len);
    for _ in 0..TABLE_SIZE {
        if let Some(e) = dst.slots.get_mut(idx) {
            if e.key_len == src_e.key_len && e.w0 == src_e.w0 && e.w1 == src_e.w1 {
                let tail_match = if name_len <= 16 {
                    true
                } else if e.tail_word != src_e.tail_word {
                    false
                } else if name_len <= 24 {
                    true
                } else {
                    let a = dst
                        .names
                        .get(e.key_off as usize + 16..e.key_off as usize + name_len - 8);
                    let b = src_names.get(src_off + 16..src_off + name_len - 8);
                    a == b
                };
                if tail_match {
                    if src_e.min < e.min {
                        e.min = src_e.min;
                    }
                    if src_e.max > e.max {
                        e.max = src_e.max;
                    }
                    e.sum += src_e.sum;
                    e.count += src_e.count;
                    return Ok(());
                }
            } else if e.key_len == 0 {
                if !name_offset_fits(dst.names.len(), name_len) {
                    return Err("station name table overflow");
                }
                let off32 = dst.names.len() as u32;
                let name = src_names
                    .get(src_off..src_off + name_len)
                    .ok_or("station name out of bounds in merge")?;
                dst.names.extend_from_slice(name);
                dst.used.push(idx as u32);
                *e = Entry {
                    key_off: off32,
                    ..src_e
                };
                return Ok(());
            }
        }
        idx = (idx + 1) & TABLE_MASK;
    }
    Err("station table full")
}

/// Exact integer tenths rounding (round half toward positive infinity), matching Blood's 1BRC.
pub fn round_mean_tenths(sum: i64, count: u64) -> i64 {
    let s = sum as i128;
    let c = count as i128;
    if c <= 0 {
        return 0;
    }
    (2 * s + c).div_euclid(2 * c) as i64
}

fn push_tenths(out: &mut Vec<u8>, tenths: i64) {
    if tenths < 0 {
        out.push(b'-');
    }
    let abs = tenths.unsigned_abs();
    let whole = abs / 10;
    let frac = (abs % 10) as u8;
    if whole >= 100 {
        out.push(b'0' + (whole / 100) as u8);
        out.push(b'0' + ((whole / 10) % 10) as u8);
        out.push(b'0' + (whole % 10) as u8);
    } else if whole >= 10 {
        out.push(b'0' + (whole / 10) as u8);
        out.push(b'0' + (whole % 10) as u8);
    } else {
        out.push(b'0' + whole as u8);
    }
    out.push(b'.');
    out.push(b'0' + frac);
}

pub fn format_table(acc: &WorkerTable) -> Vec<u8> {
    let mut rows: Vec<StationRow> = acc
        .used
        .iter()
        .filter_map(|&idx| acc.slots.get(idx as usize).copied())
        .map(|e| StationRow {
            name_off: e.key_off,
            name_len: e.key_len,
            min: e.min,
            max: e.max,
            sum: e.sum,
            count: e.count,
        })
        .collect();

    rows.sort_unstable_by(|a, b| -> Ordering {
        let sa = acc
            .names
            .get(a.name_off as usize..(a.name_off + a.name_len) as usize)
            .unwrap_or(&[]);
        let sb = acc
            .names
            .get(b.name_off as usize..(b.name_off + b.name_len) as usize)
            .unwrap_or(&[]);
        sa.cmp(sb)
    });

    let mut out = Vec::with_capacity(rows.len() * 48 + 16);
    out.push(b'{');
    for (i, r) in rows.iter().enumerate() {
        if i > 0 {
            out.extend_from_slice(b", ");
        }
        if let Some(name) = acc
            .names
            .get(r.name_off as usize..(r.name_off + r.name_len) as usize)
        {
            out.extend_from_slice(name);
        }
        out.push(b'=');
        push_tenths(&mut out, r.min as i64);
        out.push(b'/');
        let mean_tenths = round_mean_tenths(r.sum, r.count);
        push_tenths(&mut out, mean_tenths);
        out.push(b'/');
        push_tenths(&mut out, r.max as i64);
    }
    out.extend_from_slice(b"}\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::collections::BTreeMap;

    struct SliceSource<'a>(&'a [u8]);

    impl ByteSource for SliceSource<'_> {
        fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, &'static str> {
            let off = offset as usize;
            if off >= self.0.len() {
                return Ok(0);
            }
            let avail = (self.0.len() - off).min(buf.len());
            buf[..avail].copy_from_slice(&self.0[off..off + avail]);
            Ok(avail)
        }
    }

    fn naive_reference_format(input: &[u8]) -> String {
        let mut map: BTreeMap<Vec<u8>, (i32, i64, u64, i32)> = BTreeMap::new();
        for line in input.split(|&b| b == b'\n') {
            if line.is_empty() {
                continue;
            }
            let semi = line.iter().position(|&b| b == b';').expect("valid semicolon");
            let name = line[..semi].to_vec();
            let temp_str = std::str::from_utf8(&line[semi + 1..]).expect("utf8 temp");
            let neg = temp_str.starts_with('-');
            let body = if neg { &temp_str[1..] } else { temp_str };
            let (whole, frac) = body.split_once('.').expect("dot");
            let abs = whole.parse::<i32>().unwrap() * 10 + frac.parse::<i32>().unwrap();
            let t = if neg { -abs } else { abs };
            let entry = map.entry(name).or_insert((t, 0, 0, t));
            entry.0 = entry.0.min(t);
            entry.1 += t as i64;
            entry.2 += 1;
            entry.3 = entry.3.max(t);
        }
        let fmt_t = |v: i64| -> String {
            let sign = if v < 0 { "-" } else { "" };
            let a = v.unsigned_abs();
            format!("{sign}{}.{}", a / 10, a % 10)
        };
        let mut out = String::from("{");
        for (i, (name, (mn, sum, cnt, mx))) in map.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            out.push_str(std::str::from_utf8(name).unwrap());
            out.push('=');
            out.push_str(&fmt_t(*mn as i64));
            out.push('/');
            let mean = (2 * (*sum as i128) + (*cnt as i128)).div_euclid(2 * (*cnt as i128)) as i64;
            out.push_str(&fmt_t(mean));
            out.push('/');
            out.push_str(&fmt_t(*mx as i64));
        }
        out.push_str("}\n");
        out
    }

    fn scan_segmented(data: &[u8], segment_bytes: usize) -> Result<WorkerTable, &'static str> {
        let src = SliceSource(data);
        let file_len = data.len();
        if file_len == 0 {
            return Ok(WorkerTable::new());
        }
        let num_segs = ((file_len - 1) / segment_bytes + 1) as u64;
        let mut acc = WorkerTable::new();
        let mut buf = Vec::new();
        for seg in 0..num_segs {
            let mut wt = WorkerTable::new();
            if let Some((lo, hi)) = read_segment_chunk(&src, file_len, seg, segment_bytes, &mut buf)? {
                scan_chunk(&mut wt, &buf[lo..hi])?;
            }
            for &sidx in &wt.used {
                merge_into(&mut acc, wt.slots[sidx as usize], &wt.names)?;
            }
        }
        Ok(acc)
    }

    /// Exhaustive proof over every legal 1BRC temperature `-99.9..=99.9` (1,999 cases).
    #[test]
    fn exhaustive_parse_temp_parity() {
        for t in -999i32..=999i32 {
            let neg = if t < 0 { "-" } else { "" };
            let abs = t.abs();
            let s = format!("{neg}{}.{}\nXXXXXXXX", abs / 10, abs % 10);
            let b = s.as_bytes();
            let nw = u64::from_le_bytes(b[0..8].try_into().unwrap());
            let (fast_val, fast_adv) = parse_temp_fast_checked(nw).expect("valid fast temp");
            let (tail_val, tail_adv) = parse_temp_tail_checked(b).expect("valid tail temp");
            assert_eq!(fast_val, t, "fast value mismatch for {s:?}");
            assert_eq!(tail_val, t, "tail value mismatch for {s:?}");
            assert_eq!(fast_adv, tail_adv + 1, "advance mismatch for {s:?}");
        }
    }

    #[test]
    fn rejects_malformed_rows_and_newline_crossing() {
        let mut wt = WorkerTable::new();
        assert!(scan_chunk(&mut wt, b";12.3\n").is_err());
        assert!(scan_chunk(&mut wt, b"NoSemicolon\n").is_err());
        assert!(scan_chunk(&mut wt, b"City;12.34\n").is_err());
        assert!(scan_chunk(&mut wt, b"City;abc\n").is_err());
        assert!(scan_chunk(&mut wt, b"City;12.3;extra\n").is_err());
        // P0 #12: semicolon scanner must never cross a newline.
        assert!(scan_chunk(&mut wt, b"bad\nA;1.0\n").is_err());
        assert!(scan_chunk(&mut wt, b"01234567890123456789012345\nA;1.0\n").is_err());
        // Station name > 1 MiB must be rejected.
        let mut too_long = vec![b'x'; MAX_STATION_LEN + 1];
        too_long.extend_from_slice(b";1.0\n");
        assert!(scan_chunk(&mut wt, &too_long).is_err());
        // Exact 1 MiB station name is accepted.
        let mut exact_max = vec![b'y'; MAX_STATION_LEN];
        exact_max.extend_from_slice(b";1.0\n");
        let mut wt_ok = WorkerTable::new();
        assert!(scan_chunk(&mut wt_ok, &exact_max).is_ok());
    }

    #[test]
    fn exact_integer_mean_rounding_matches_blood() {
        // P0 #11 counterexamples: exact ties that f64 gets wrong.
        let sample = b"Pos;0.0\nPos;0.0\nPos;0.0\nPos;0.1\nPos;0.1\nPos;0.1\n\
Neg;-0.3\nNeg;-0.3\nNeg;-0.3\nNeg;-0.4\nNeg;-0.4\nNeg;-0.4\n\
Zero;0.0\nZero;-0.1\n";
        let mut wt = WorkerTable::new();
        scan_chunk(&mut wt, sample).expect("valid sample");
        let out = String::from_utf8(format_table(&wt)).unwrap();
        assert_eq!(
            out,
            "{Neg=-0.4/-0.3/-0.3, Pos=0.0/0.1/0.1, Zero=-0.1/0.0/0.0}\n"
        );
        // -0.0 must never be formatted as "-0.0".
        let mut neg_zero = WorkerTable::new();
        scan_chunk(&mut neg_zero, b"Z;-0.0\n").expect("valid -0.0");
        assert_eq!(
            String::from_utf8(format_table(&neg_zero)).unwrap(),
            "{Z=0.0/0.0/0.0}\n"
        );
    }

    #[test]
    fn table_overflow_returns_err_instead_of_hanging() {
        // P0 #10: inserting 16,385 distinct station names must return Err("station table full").
        let mut wt = WorkerTable::new();
        let mut input = Vec::with_capacity(16_384 * 12);
        for i in 0..TABLE_SIZE {
            input.extend_from_slice(format!("s{i:05};1.0\n").as_bytes());
        }
        scan_chunk(&mut wt, &input).expect("16,384 distinct stations fit");
        assert_eq!(wt.used.len(), TABLE_SIZE);

        let err = scan_chunk(&mut wt, b"overflow_station;1.0\n")
            .expect_err("16,385th distinct station must fail");
        assert_eq!(err, "station table full");

        // Also test merge_into table overflow.
        let mut extra = WorkerTable::new();
        scan_chunk(&mut extra, b"merge_overflow;2.0\n").expect("single station");
        let e = extra.slots[extra.used[0] as usize];
        let merge_err = merge_into(&mut wt, e, &extra.names)
            .expect_err("merge_into on full table must fail");
        assert_eq!(merge_err, "station table full");
    }

    #[test]
    fn long_station_at_4mib_chunk_boundary_succeeds() {
        // P0 #13 counterexample: 524,288 copies of "abc;1.0\n" (exact 4 MiB) + 300-byte station.
        let unit = b"abc;1.0\n";
        let copies = SEGMENT_BYTES / unit.len();
        assert_eq!(copies * unit.len(), SEGMENT_BYTES);
        let long_name = vec![b'Z'; 300];
        let mut data = Vec::with_capacity(SEGMENT_BYTES + 320);
        for _ in 0..copies {
            data.extend_from_slice(unit);
        }
        data.extend_from_slice(&long_name);
        data.extend_from_slice(b";-2.5\n");
        data.extend_from_slice(b"tail;3.5\n");

        let wt = scan_segmented(&data, SEGMENT_BYTES).expect("long station at 4 MiB must succeed");
        let out = String::from_utf8(format_table(&wt)).unwrap();
        let expected_long = std::str::from_utf8(&long_name).unwrap();
        assert_eq!(
            out,
            format!("{{{expected_long}=-2.5/-2.5/-2.5, abc=1.0/1.0/1.0, tail=3.5/3.5/3.5}}\n")
        );
    }

    #[test]
    fn premature_eof_after_metadata_length_is_rejected() {
        let actual = b"A;1.0\nB;2.0\n";
        let src = SliceSource(actual);
        let mut buf = Vec::new();
        let err = read_segment_chunk(&src, actual.len() + 64, 0, SEGMENT_BYTES, &mut buf)
            .expect_err("premature EOF must return Err");
        assert_eq!(err, "premature EOF while reading segment");
    }

    proptest! {
        #[test]
        fn prop_scan_matches_naive(
            stations in proptest::collection::vec((0u8..32u8, 1usize..36usize, -999i32..=999i32), 1..64),
            seg_size in 24usize..160usize,
        ) {
            let mut input = Vec::new();
            for (tag, len, t) in &stations {
                let ch = (b'A' + (*tag % 26)) as char;
                let mut name = String::with_capacity(*len);
                name.push(ch);
                for k in 1..*len {
                    name.push((b'a' + ((*tag as usize + k) % 26) as u8) as char);
                }
                let neg = if *t < 0 { "-" } else { "" };
                let abs = t.abs();
                input.extend_from_slice(format!("{name};{neg}{}.{}\n", abs / 10, abs % 10).as_bytes());
            }
            let expected = naive_reference_format(&input);

            // Single-chunk scan
            let mut wt_single = WorkerTable::new();
            scan_chunk(&mut wt_single, &input).expect("valid generated rows");
            let out_single = String::from_utf8(format_table(&wt_single)).unwrap();
            prop_assert_eq!(&out_single, &expected);

            // Multi-chunk segmented scan + merge_into
            let wt_merged = scan_segmented(&input, seg_size).expect("segmented scan + merge");
            let out_merged = String::from_utf8(format_table(&wt_merged)).unwrap();
            prop_assert_eq!(&out_merged, &expected);
        }
    }

    #[test]
    fn scan_and_merge_parity_for_short_and_long_names() {
        let part1 = b"A;-12.3\nVeryLongStationNameOver24BytesHere;9.9\n";
        let part2 = b"ShortName;45.6\nVeryLongStationNameOver24BytesHere;-9.9\n";
        let mut wt1 = WorkerTable::new();
        let mut wt2 = WorkerTable::new();
        scan_chunk(&mut wt1, part1).expect("part1");
        scan_chunk(&mut wt2, part2).expect("part2");
        for &sidx in &wt2.used {
            merge_into(&mut wt1, wt2.slots[sidx as usize], &wt2.names).expect("merge");
        }
        let out = String::from_utf8(format_table(&wt1)).unwrap();
        assert_eq!(
            out,
            "{A=-12.3/-12.3/-12.3, ShortName=45.6/45.6/45.6, VeryLongStationNameOver24BytesHere=-9.9/0.0/9.9}\n"
        );
    }
}
