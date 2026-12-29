use std::borrow::Cow;

use aho_corasick::{AhoCorasick, MatchKind};

const P: u64 = 0x100000001b3;
const FNV0: u64 = 0xcbf29ce484222325;
/// One rejection answer for every kernel, matching the Blood twin's sentinel.
const REJECTED: u64 = 0xdead_beef_dead_beef;

fn mix(h: u64, v: u64) -> u64 {
    (h ^ v).wrapping_mul(P)
}

fn fold_bytes(h0: u64, bytes: &[u8]) -> u64 {
    let mut h = h0;
    for &b in bytes {
        h = (h ^ b as u64).wrapping_mul(P);
    }
    h
}

fn fold_digest(d: &[u8; 32]) -> u64 {
    let mut h = FNV0;
    for (i, &b) in d.iter().enumerate() {
        h = (h ^ b as u64).wrapping_mul(mix(P, i as u64));
    }
    h
}

pub fn drive(data: &[u8], seed: u32, iters: u32, one: fn(&[u8]) -> u64) -> u64 {
    let mut h = 0u64;
    for i in 0..iters as u64 {
        h = h.wrapping_mul(P) ^ (one(data) ^ seed as u64 ^ i);
    }
    h
}

// ── CSV: concrete RFC 4180 walk (zero impl Trait, zero index_in_hot_loop) ─────────────────────

struct SpanFold {
    hash: u64,
    rows: u64,
    fields: u64,
    bad: u64,
}

impl SpanFold {
    fn on_field(&mut self, start: u64, end: u64, kind: u64) {
        self.hash = mix(mix(self.hash, end - start), kind);
        self.fields += 1;
    }

    fn on_row(&mut self, n_fields: u64) {
        self.rows += 1;
        self.hash = mix(self.hash, n_fields);
        if n_fields != 5 {
            self.bad += 1;
        }
    }
}

const MAX_CSV_FIELDS_PER_ROW: u64 = 65_536;
const MAX_CSV_FIELD_BYTES: u64 = 16_777_216;

/// Scans one CSV field (quoted or plain) starting at `*pos`, enforcing `MAX_CSV_FIELD_BYTES`,
/// rejecting unterminated quotes, and matching Blood's lenient trailing-text-after-quote rule.
fn scan_csv_field(data: &[u8], pos: &mut usize, sink: &mut Option<&mut SpanFold>) -> bool {
    let n = data.len();
    let mut i = *pos;
    let start = i as u64;
    if data.get(i) == Some(&b'"') {
        i += 1;
        let inner = i as u64;
        let mut end = n as u64;
        let mut escaped = false;
        let mut closed = false;
        while let Some(&c) = data.get(i) {
            if c == b'"' {
                if data.get(i + 1) == Some(&b'"') {
                    escaped = true;
                    i += 2;
                    continue;
                }
                end = i as u64;
                i += 1;
                closed = true;
                break;
            }
            i += 1;
        }
        if !closed {
            return false;
        }
        let has_trailing = matches!(
            data.get(i),
            Some(&c) if c != b',' && c != b'\n' && c != b'\r'
        );
        if has_trailing {
            while let Some(&c) = data.get(i) {
                if c == b',' || c == b'\n' || c == b'\r' {
                    break;
                }
                i += 1;
            }
            if (i as u64) - start > MAX_CSV_FIELD_BYTES {
                return false;
            }
            if let Some(s) = sink.as_deref_mut() {
                s.on_field(start, i as u64, 0);
            }
        } else {
            if end - inner > MAX_CSV_FIELD_BYTES {
                return false;
            }
            if let Some(s) = sink.as_deref_mut() {
                s.on_field(inner, end, if escaped { 2 } else { 1 });
            }
        }
    } else {
        while let Some(&c) = data.get(i) {
            if c == b',' || c == b'\n' || c == b'\r' {
                break;
            }
            i += 1;
        }
        if (i as u64) - start > MAX_CSV_FIELD_BYTES {
            return false;
        }
        if let Some(s) = sink.as_deref_mut() {
            s.on_field(start, i as u64, 0);
        }
    }
    *pos = i;
    true
}

/// Concrete specialized RFC 4180 walker (zero `impl Trait`, zero `[]` bounds indexing).
/// Tracks pending trailing empty fields after commas, enforces Blood's 65,536 fields/row and
/// 16 MiB field limits, rejects unterminated quoted fields, and matches Blood's lenient trailing
/// text after a closing quote (turning the entire field including outer quotes into Plain).
fn csv_walk_concrete(data: &[u8], mut sink: Option<&mut SpanFold>) -> Option<(u64, u64)> {
    let n = data.len();
    let mut i = 0usize;
    let mut rows = 0u64;
    let mut fields = 0u64;
    let mut row_fields = 0u64;
    let mut after_comma = false;
    while let Some(&b) = data.get(i) {
        if !after_comma && (b == b'\n' || b == b'\r') {
            if b == b'\r' && data.get(i + 1) == Some(&b'\n') {
                i += 1;
            }
            i += 1;
            rows += 1;
            fields += row_fields;
            if let Some(s) = sink.as_deref_mut() {
                s.on_row(row_fields);
            }
            row_fields = 0;
            continue;
        }
        after_comma = false;
        if row_fields >= MAX_CSV_FIELDS_PER_ROW {
            return None;
        }
        if !scan_csv_field(data, &mut i, &mut sink) {
            return None;
        }
        row_fields += 1;
        if data.get(i) == Some(&b',') {
            i += 1;
            after_comma = true;
            continue;
        }
        if data.get(i) == Some(&b'\r') {
            i += 1;
            if data.get(i) == Some(&b'\n') {
                i += 1;
            }
        } else if data.get(i) == Some(&b'\n') {
            i += 1;
        }
        rows += 1;
        fields += row_fields;
        if let Some(s) = sink.as_deref_mut() {
            s.on_row(row_fields);
        }
        row_fields = 0;
    }
    if after_comma {
        if row_fields >= MAX_CSV_FIELDS_PER_ROW {
            return None;
        }
        if let Some(s) = sink.as_deref_mut() {
            s.on_field(n as u64, n as u64, 0);
        }
        row_fields += 1;
    }
    if row_fields > 0 {
        rows += 1;
        fields += row_fields;
        if let Some(s) = sink.as_deref_mut() {
            s.on_row(row_fields);
        }
    }
    Some((rows, fields))
}

pub fn one_csv_parse(data: &[u8]) -> u64 {
    let mut sink = SpanFold {
        hash: FNV0,
        rows: 0,
        fields: 0,
        bad: 0,
    };
    if csv_walk_concrete(data, Some(&mut sink)).is_none() {
        return REJECTED;
    }
    mix(mix(mix(sink.hash, sink.rows), sink.fields), sink.bad)
}

pub fn one_csv_count(data: &[u8]) -> u64 {
    let Some((rows, fields)) = csv_walk_concrete(data, None) else {
        return REJECTED;
    };
    mix(rows * 1_000_003 + fields, rows)
}

// ── 3. regex_teddy: aho-corasick, leftmost-longest, non-overlapping ───────────────────────────

const NEEDLES: [&str; 16] = [
    "GET /api/v1/users",
    "POST /api/v1/orders",
    "401 Unauthorized",
    "500 Internal Server Error",
    "timeout after",
    "connection reset",
    "cache miss",
    "TLS handshake",
    "rate limit",
    "permission denied",
    "not found",
    "invalid token",
    "cold start",
    "queue depth",
    "heap grow",
    "checksum mismatch",
];

pub fn one_regex_teddy(data: &[u8]) -> u64 {
    let ac = match AhoCorasick::builder()
        .match_kind(MatchKind::LeftmostLongest)
        .build(NEEDLES)
    {
        Ok(ac) => ac,
        Err(_) => return REJECTED,
    };
    let mut h = FNV0;
    let mut count = 0u64;
    for m in ac.find_iter(data) {
        h = mix(
            mix(mix(h, m.start() as u64), (m.end() - m.start()) as u64),
            m.pattern().as_usize() as u64,
        );
        count += 1;
    }
    mix(mix(h, count), data.len() as u64)
}

// ── 4. json_ndjson: general RFC 8259 parser (arbitrary key order, full escapes, zero serde) ──

struct Rec<'a> {
    id: u64,
    ts: u64,
    level: Cow<'a, [u8]>,
    msg: Cow<'a, [u8]>,
    lat: u64,
}

fn level_code(s: &[u8]) -> u64 {
    match s {
        b"info" => 1,
        b"warn" => 2,
        b"error" => 3,
        b"debug" => 4,
        _ => 5,
    }
}

fn json_fold(h0: u64, rec: &Rec<'_>) -> u64 {
    mix(
        fold_bytes(mix(h0, rec.id), &rec.msg),
        mix(rec.ts, rec.lat),
    )
}

fn skip_ws(mut s: &[u8]) -> &[u8] {
    while let Some((&b, rest)) = s.split_first() {
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            s = rest;
        } else {
            break;
        }
    }
    s
}

fn parse_hex4(s: &[u8]) -> Option<(u16, &[u8])> {
    let (head, rest) = s.split_at_checked(4)?;
    let mut val = 0u16;
    for &b in head {
        let d = match b {
            b'0'..=b'9' => (b - b'0') as u16,
            b'a'..=b'f' => (b - b'a' + 10) as u16,
            b'A'..=b'F' => (b - b'A' + 10) as u16,
            _ => return None,
        };
        val = (val << 4) | d;
    }
    Some((val, rest))
}

/// Slow path for RFC 8259 JSON strings containing `\` escapes (including `\uXXXX` surrogates).
fn parse_json_str_escaped<'a>(prefix: &[u8], mut s: &'a [u8]) -> Option<(Cow<'a, [u8]>, &'a [u8])> {
    let mut out = Vec::with_capacity(prefix.len() + 16);
    out.extend_from_slice(prefix);
    let mut utf8_buf = [0u8; 4];
    loop {
        let (&b, rest) = s.split_first()?;
        if b == b'"' {
            std::str::from_utf8(&out).ok()?;
            return Some((Cow::Owned(out), rest));
        }
        if b < 0x20 {
            return None;
        }
        if b != b'\\' {
            out.push(b);
            s = rest;
            continue;
        }
        let (&esc, after_esc) = rest.split_first()?;
        match esc {
            b'"' | b'\\' | b'/' => {
                out.push(esc);
                s = after_esc;
            }
            b'b' => {
                out.push(0x08);
                s = after_esc;
            }
            b'f' => {
                out.push(0x0c);
                s = after_esc;
            }
            b'n' => {
                out.push(b'\n');
                s = after_esc;
            }
            b'r' => {
                out.push(b'\r');
                s = after_esc;
            }
            b't' => {
                out.push(b'\t');
                s = after_esc;
            }
            b'u' => {
                let (u1, after_u1) = parse_hex4(after_esc)?;
                if (0xD800..=0xDBFF).contains(&u1) {
                    let after_slash = after_u1.strip_prefix(b"\\u")?;
                    let (u2, after_u2) = parse_hex4(after_slash)?;
                    if !(0xDC00..=0xDFFF).contains(&u2) {
                        return None;
                    }
                    let cp = 0x10000 + (((u1 as u32 - 0xD800) << 10) | (u2 as u32 - 0xDC00));
                    let ch = char::from_u32(cp)?;
                    out.extend_from_slice(ch.encode_utf8(&mut utf8_buf).as_bytes());
                    s = after_u2;
                } else {
                    let ch = char::from_u32(u1 as u32)?;
                    out.extend_from_slice(ch.encode_utf8(&mut utf8_buf).as_bytes());
                    s = after_u1;
                }
            }
            _ => return None,
        }
    }
}

/// General RFC 8259 string parser: zero-copy `Cow::Borrowed` via 8-byte SWAR when unescaped,
/// falling cleanly to `parse_json_str_escaped` on `\` and validating UTF-8 on non-ASCII bytes.
fn parse_json_str(s: &[u8]) -> Option<(Cow<'_, [u8]>, &[u8])> {
    const LO: u64 = 0x0101_0101_0101_0101;
    const HI: u64 = 0x8080_8080_8080_8080;
    const QUOTE: u64 = 0x2222_2222_2222_2222;
    const BSL: u64 = 0x5c5c_5c5c_5c5c_5c5c;
    const CTRL_SUB: u64 = 0x2020_2020_2020_2020;

    let rest = s.strip_prefix(b"\"")?;
    let mut non_ascii = 0u64;
    let (chunks, rem) = rest.as_chunks::<8>();
    for (ci, chunk) in chunks.iter().enumerate() {
        let w = u64::from_le_bytes(*chunk);
        non_ascii |= w & HI;
        let q = w ^ QUOTE;
        let b = w ^ BSL;
        let hit = ((q.wrapping_sub(LO) & !q)
            | (b.wrapping_sub(LO) & !b)
            | (w.wrapping_sub(CTRL_SUB) & !w))
            & HI;
        if hit != 0 {
            let lane = (hit.trailing_zeros() >> 3) as usize;
            let byte = (w >> (lane << 3)) as u8;
            let pos = ci * 8 + lane;
            let (val, after) = rest.split_at(pos);
            if byte == b'"' {
                if non_ascii != 0 {
                    std::str::from_utf8(val).ok()?;
                }
                return Some((Cow::Borrowed(val), after.get(1..)?));
            }
            if byte == b'\\' {
                return parse_json_str_escaped(val, after);
            }
            return None;
        }
    }
    let base = chunks.len() * 8;
    for (i, &b) in rem.iter().enumerate() {
        non_ascii |= (b & 0x80) as u64;
        if b == b'"' {
            let (val, after) = rest.split_at(base + i);
            if non_ascii != 0 {
                std::str::from_utf8(val).ok()?;
            }
            return Some((Cow::Borrowed(val), after.get(1..)?));
        }
        if b == b'\\' {
            let (val, after) = rest.split_at(base + i);
            return parse_json_str_escaped(val, after);
        }
        if b < 0x20 {
            return None;
        }
    }
    None
}

fn parse_json_u64(s: &[u8]) -> Option<(u64, &[u8])> {
    let (&first, mut tail) = s.split_first()?;
    if !first.is_ascii_digit() {
        return None;
    }
    let mut val = (first - b'0') as u64;
    if val == 0 {
        if let Some(&next) = tail.first() {
            if next.is_ascii_digit() {
                return None;
            }
        }
        return Some((0, tail));
    }
    while let Some((&b, rest)) = tail.split_first() {
        let d = b.wrapping_sub(b'0');
        if d > 9 {
            break;
        }
        val = val.checked_mul(10)?.checked_add(d as u64)?;
        tail = rest;
    }
    Some((val, tail))
}

const MAX_JSON_DEPTH: usize = 128;

/// Zero-alloc RFC 8259 string validator/skipper for unknown JSON fields.
fn skip_json_str(s: &[u8]) -> Option<&[u8]> {
    let mut cur = s.strip_prefix(b"\"")?;
    loop {
        let mut raw_end = 0usize;
        let mut non_ascii = false;
        while let Some(&b) = cur.get(raw_end) {
            if b == b'"' || b == b'\\' {
                break;
            }
            if b < 0x20 {
                return None;
            }
            if b >= 0x80 {
                non_ascii = true;
            }
            raw_end += 1;
        }
        let (raw, rest) = cur.split_at_checked(raw_end)?;
        if non_ascii {
            std::str::from_utf8(raw).ok()?;
        }
        let (&term, after) = rest.split_first()?;
        if term == b'"' {
            return Some(after);
        }
        let (&esc, after_esc) = after.split_first()?;
        match esc {
            b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {
                cur = after_esc;
            }
            b'u' => {
                let (u1, after_u1) = parse_hex4(after_esc)?;
                if (0xD800..=0xDBFF).contains(&u1) {
                    let after_slash = after_u1.strip_prefix(b"\\u")?;
                    let (u2, after_u2) = parse_hex4(after_slash)?;
                    if !(0xDC00..=0xDFFF).contains(&u2) {
                        return None;
                    }
                    cur = after_u2;
                } else {
                    char::from_u32(u1 as u32)?;
                    cur = after_u1;
                }
            }
            _ => return None,
        }
    }
}

/// Zero-alloc RFC 8259 number validator/skipper for unknown JSON fields.
fn skip_json_number(mut s: &[u8]) -> Option<&[u8]> {
    if let Some(rest) = s.strip_prefix(b"-") {
        s = rest;
    }
    let (&first, mut tail) = s.split_first()?;
    if first == b'0' {
        if let Some(&next) = tail.first() {
            if next.is_ascii_digit() {
                return None;
            }
        }
    } else if first.is_ascii_digit() {
        while let Some((&b, rest)) = tail.split_first() {
            if !b.is_ascii_digit() {
                break;
            }
            tail = rest;
        }
    } else {
        return None;
    }
    if let Some(after_dot) = tail.strip_prefix(b".") {
        let (&d, mut rest) = after_dot.split_first()?;
        if !d.is_ascii_digit() {
            return None;
        }
        while let Some((&b, next)) = rest.split_first() {
            if !b.is_ascii_digit() {
                break;
            }
            rest = next;
        }
        tail = rest;
    }
    if let Some((&e, after_e)) = tail.split_first() {
        if e == b'e' || e == b'E' {
            let after_sign = match after_e.first() {
                Some(&b'+') | Some(&b'-') => after_e.get(1..).unwrap_or(&[]),
                _ => after_e,
            };
            let (&d, mut rest) = after_sign.split_first()?;
            if !d.is_ascii_digit() {
                return None;
            }
            while let Some((&b, next)) = rest.split_first() {
                if !b.is_ascii_digit() {
                    break;
                }
                rest = next;
            }
            tail = rest;
        }
    }
    Some(tail)
}

/// Zero-alloc RFC 8259 value validator/skipper for unknown JSON fields.
fn skip_json_value(s: &[u8], depth: usize) -> Option<&[u8]> {
    let s = skip_ws(s);
    let &first = s.first()?;
    match first {
        b'"' => skip_json_str(s),
        b't' => s.strip_prefix(b"true"),
        b'f' => s.strip_prefix(b"false"),
        b'n' => s.strip_prefix(b"null"),
        b'-' | b'0'..=b'9' => skip_json_number(s),
        b'[' => {
            if depth >= MAX_JSON_DEPTH {
                return None;
            }
            let mut cur = skip_ws(s.get(1..)?);
            if let Some(after) = cur.strip_prefix(b"]") {
                return Some(after);
            }
            loop {
                cur = skip_json_value(cur, depth + 1)?;
                cur = skip_ws(cur);
                if let Some(after) = cur.strip_prefix(b"]") {
                    return Some(after);
                }
                cur = skip_ws(cur.strip_prefix(b",")?);
            }
        }
        b'{' => {
            if depth >= MAX_JSON_DEPTH {
                return None;
            }
            let mut cur = skip_ws(s.get(1..)?);
            if let Some(after) = cur.strip_prefix(b"}") {
                return Some(after);
            }
            loop {
                cur = skip_json_str(cur)?;
                cur = skip_ws(skip_ws(cur).strip_prefix(b":")?);
                cur = skip_json_value(cur, depth + 1)?;
                cur = skip_ws(cur);
                if let Some(after) = cur.strip_prefix(b"}") {
                    return Some(after);
                }
                cur = skip_ws(cur.strip_prefix(b",")?);
            }
        }
        _ => None,
    }
}

/// General RFC 8259 object decoder for `Rec`: accepts any field order, whitespace, escapes,
/// and arbitrary valid unknown fields, while rejecting duplicate known keys.
fn parse_rec_rfc8259(s: &[u8]) -> Option<(Rec<'_>, &[u8])> {
    let mut s = skip_ws(s).strip_prefix(b"{")?;
    let mut id: Option<u64> = None;
    let mut ts: Option<u64> = None;
    let mut level: Option<Cow<'_, [u8]>> = None;
    let mut msg: Option<Cow<'_, [u8]>> = None;
    let mut lat: Option<u64> = None;

    let mut first = true;
    let trailing = loop {
        s = skip_ws(s);
        if let Some(after) = s.strip_prefix(b"}") {
            break after;
        }
        if !first {
            s = skip_ws(s.strip_prefix(b",")?);
        }
        first = false;
        let (key, after_key) = parse_json_str(s)?;
        s = skip_ws(skip_ws(after_key).strip_prefix(b":")?);
        match key.as_ref() {
            b"id" => {
                if id.is_some() {
                    return None;
                }
                let (v, r) = parse_json_u64(s)?;
                id = Some(v);
                s = r;
            }
            b"ts" => {
                if ts.is_some() {
                    return None;
                }
                let (v, r) = parse_json_u64(s)?;
                ts = Some(v);
                s = r;
            }
            b"lat" => {
                if lat.is_some() {
                    return None;
                }
                let (v, r) = parse_json_u64(s)?;
                lat = Some(v);
                s = r;
            }
            b"level" => {
                if level.is_some() {
                    return None;
                }
                let (v, r) = parse_json_str(s)?;
                level = Some(v);
                s = r;
            }
            b"msg" => {
                if msg.is_some() {
                    return None;
                }
                let (v, r) = parse_json_str(s)?;
                msg = Some(v);
                s = r;
            }
            _ => {
                s = skip_json_value(s, 0)?;
            }
        }
    };

    Some((
        Rec {
            id: id?,
            ts: ts?,
            level: level?,
            msg: msg?,
            lat: lat?,
        },
        trailing,
    ))
}

pub fn one_json_ndjson(data: &[u8]) -> u64 {
    let mut h = FNV0;
    let mut records = 0u64;
    let mut sum_id = 0u64;
    let mut sum_lat = 0u64;
    let mut levels = 0u64;

    for line in data.split(|&b| b == b'\n') {
        if line.is_empty() {
            continue;
        }
        let Some((rec, after)) = parse_rec_rfc8259(line) else {
            return REJECTED;
        };
        if !skip_ws(after).is_empty() {
            return REJECTED;
        }
        h = json_fold(h, &rec);
        records += 1;
        sum_id = sum_id.wrapping_add(rec.id);
        sum_lat = sum_lat.wrapping_add(rec.lat);
        levels += level_code(&rec.level);
    }
    mix(mix(mix(mix(h, records), sum_id), sum_lat), levels)
}

// ── 5 & 6. blake3 / sha256 over the same 4 MiB ────────────────────────────────────────────────

pub fn one_blake3(data: &[u8]) -> u64 {
    let d = blake3::hash(data);
    fold_digest(d.as_bytes())
}

pub fn one_sha256(data: &[u8]) -> u64 {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(data);
    let out = hasher.finalize();
    let mut d = [0u8; 32];
    d.copy_from_slice(&out);
    fold_digest(&d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn csv_trailing_empty_fields_and_unterminated_quotes() {
        // P0 #14: trailing empty fields after comma must count as 2 fields (matching Blood csv_tests.blood).
        assert_eq!(csv_walk_concrete(b"a,\n", None), Some((1, 2)));
        assert_eq!(csv_walk_concrete(b"a,", None), Some((1, 2)));
        assert_eq!(csv_walk_concrete(b",\n", None), Some((1, 2)));
        assert_eq!(csv_walk_concrete(b",,\n", None), Some((1, 3)));
        assert_eq!(csv_walk_concrete(b"a,\r\nb,\r\n", None), Some((2, 4)));
        assert_eq!(
            csv_walk_concrete(b",\n,a\na,\n,,\n\"\"\n\na,b,c,d", None),
            Some((7, 14))
        );
        // Unterminated quotes must return REJECTED in both csv_parse and csv_count.
        assert_eq!(one_csv_parse(b"\"unterminated"), REJECTED);
        assert_eq!(one_csv_count(b"\"unterminated"), REJECTED);
        assert_eq!(one_csv_parse(b"a,\"unterminated\n"), REJECTED);
        assert_eq!(one_csv_count(b"a,\"unterminated\n"), REJECTED);
        assert_eq!(one_csv_parse(b"\"escaped\"\"still_open"), REJECTED);
        assert_eq!(one_csv_count(b"\"escaped\"\"still_open"), REJECTED);
    }

    #[test]
    fn csv_loose_quotes_trailing_text_and_65536_field_limit() {
        // P0 #14: Blood csv_tests.blood:484-491 turns quoted fields with trailing text
        // into Plain spans covering the outer quotes too (`"ab"cd` => len 6, kind 0; `x"y` => len 3, kind 0).
        let loose = b"\"ab\"cd,x\"y\n";
        assert_eq!(csv_walk_concrete(loose, None), Some((1, 2)));
        let mut expected_loose = SpanFold {
            hash: FNV0,
            rows: 0,
            fields: 0,
            bad: 0,
        };
        expected_loose.on_field(0, 6, 0);
        expected_loose.on_field(7, 10, 0);
        expected_loose.on_row(2);
        let want_loose = mix(
            mix(
                mix(expected_loose.hash, expected_loose.rows),
                expected_loose.fields,
            ),
            expected_loose.bad,
        );
        assert_eq!(one_csv_parse(loose), want_loose);

        // Multi-line quoted field with trailing text also becomes Plain covering the full span.
        let multi = b"\"line1\nline2\"after,ok\nrow2,val\n";
        assert_eq!(csv_walk_concrete(multi, None), Some((2, 4)));
        let mut expected_multi = SpanFold {
            hash: FNV0,
            rows: 0,
            fields: 0,
            bad: 0,
        };
        expected_multi.on_field(0, 18, 0);
        expected_multi.on_field(19, 21, 0);
        expected_multi.on_row(2);
        expected_multi.on_field(22, 26, 0);
        expected_multi.on_field(27, 30, 0);
        expected_multi.on_row(2);
        let want_multi = mix(
            mix(
                mix(expected_multi.hash, expected_multi.rows),
                expected_multi.fields,
            ),
            expected_multi.bad,
        );
        assert_eq!(one_csv_parse(multi), want_multi);

        // P0 #14: Blood Options::rfc4180() caps rows at 65,536 fields (65,535 commas OK; 65,536 commas REJECTED).
        let exact_max = vec![b','; (MAX_CSV_FIELDS_PER_ROW - 1) as usize];
        assert_eq!(csv_walk_concrete(&exact_max, None), Some((1, MAX_CSV_FIELDS_PER_ROW)));
        assert_ne!(one_csv_parse(&exact_max), REJECTED);
        assert_ne!(one_csv_count(&exact_max), REJECTED);

        let over_max_trailing = vec![b','; MAX_CSV_FIELDS_PER_ROW as usize];
        assert_eq!(csv_walk_concrete(&over_max_trailing, None), None);
        assert_eq!(one_csv_parse(&over_max_trailing), REJECTED);
        assert_eq!(one_csv_count(&over_max_trailing), REJECTED);

        let mut over_max_with_val = over_max_trailing;
        over_max_with_val.push(b'x');
        over_max_with_val.push(b'\n');
        assert_eq!(csv_walk_concrete(&over_max_with_val, None), None);
        assert_eq!(one_csv_parse(&over_max_with_val), REJECTED);
        assert_eq!(one_csv_count(&over_max_with_val), REJECTED);
    }

    #[test]
    fn json_handles_reordered_keys_whitespace_and_rfc8259_escapes() {
        let a = br#"{"id":7,"ts":100,"level":"warn","msg":"hi \"world\"\n\u0041\uD83D\uDE00","lat":42}"#;
        let b = br#" { "lat" : 42 , "msg" : "hi \"world\"\n\u0041\uD83D\uDE00" , "level" : "warn" , "ts" : 100 , "id" : 7 } "#;
        let (ra, _) = parse_rec_rfc8259(a).expect("canonical");
        let (rb, _) = parse_rec_rfc8259(b).expect("reordered");
        assert_eq!(ra.id, rb.id);
        assert_eq!(ra.ts, rb.ts);
        assert_eq!(ra.lat, rb.lat);
        assert_eq!(ra.level, rb.level);
        assert_eq!(ra.msg.as_ref(), "hi \"world\"\nA\u{1F600}".as_bytes());
        assert_eq!(one_json_ndjson(a), one_json_ndjson(b));
        assert_eq!(one_json_ndjson(br#"{"id":01,"ts":1,"level":"info","msg":"x","lat":1}"#), REJECTED);
        assert_eq!(one_json_ndjson(br#"{"id":1,"ts":1,"level":"info","msg":"bad\q","lat":1}"#), REJECTED);
        // Lone high and lone low surrogates must be rejected.
        assert_eq!(one_json_ndjson(br#"{"id":1,"ts":1,"level":"info","msg":"\uD83D","lat":1}"#), REJECTED);
        assert_eq!(one_json_ndjson(br#"{"id":1,"ts":1,"level":"info","msg":"\uDE00","lat":1}"#), REJECTED);
    }

    #[test]
    fn json_schema_parity_duplicates_unknowns_and_ndjson_framing() {
        let base = br#"{"id":7,"ts":100,"level":"warn","msg":"ok","lat":42}"#;
        let base_h = one_json_ndjson(base);
        assert_ne!(base_h, REJECTED);

        // P1 #21: unknown valid RFC 8259 fields are cleanly skipped with identical checksum.
        let with_unknowns = br#"{"extra_num":-12.34e+5,"id":7,"extra_arr":[true,false,null,{"nested":"hi \"\\\uD83D\uDE00"}],"ts":100,"level":"warn","empty_obj":{},"empty_arr":[],"msg":"ok","lat":42}"#;
        assert_eq!(one_json_ndjson(with_unknowns), base_h);

        // CRLF NDJSON framing works for valid records, while blank CRLF and whitespace-only
        // lines are rejected identically to upstream Rust (`serde_json::from_slice` on `\r`).
        let crlf = b"{\"id\":7,\"ts\":100,\"level\":\"warn\",\"msg\":\"ok\",\"lat\":42}\r\n";
        assert_eq!(one_json_ndjson(crlf), base_h);
        assert_eq!(one_json_ndjson(b"\r\n"), REJECTED);
        assert_eq!(
            one_json_ndjson(b"{\"id\":7,\"ts\":100,\"level\":\"warn\",\"msg\":\"ok\",\"lat\":42}\r\n\r\n"),
            REJECTED
        );
        assert_eq!(one_json_ndjson(b"   \n"), REJECTED);

        // Duplicate known keys must be rejected.
        assert_eq!(one_json_ndjson(br#"{"id":1,"id":7,"ts":100,"level":"warn","msg":"ok","lat":42}"#), REJECTED);
        assert_eq!(one_json_ndjson(br#"{"id":7,"ts":1,"ts":100,"level":"warn","msg":"ok","lat":42}"#), REJECTED);
        assert_eq!(one_json_ndjson(br#"{"id":7,"ts":100,"level":"info","level":"warn","msg":"ok","lat":42}"#), REJECTED);
        assert_eq!(one_json_ndjson(br#"{"id":7,"ts":100,"level":"warn","msg":"a","msg":"ok","lat":42}"#), REJECTED);
        assert_eq!(one_json_ndjson(br#"{"id":7,"ts":100,"level":"warn","msg":"ok","lat":1,"lat":42}"#), REJECTED);

        // Invalid JSON inside unknown values must still be rejected.
        assert_eq!(one_json_ndjson(br#"{"x":01,"id":7,"ts":100,"level":"warn","msg":"ok","lat":42}"#), REJECTED);
        assert_eq!(one_json_ndjson(br#"{"x":[1,],"id":7,"ts":100,"level":"warn","msg":"ok","lat":42}"#), REJECTED);
        assert_eq!(one_json_ndjson(br#"{"x":{"a":1,},"id":7,"ts":100,"level":"warn","msg":"ok","lat":42}"#), REJECTED);
        assert_eq!(one_json_ndjson(br#"{"x":"\uD83D","id":7,"ts":100,"level":"warn","msg":"ok","lat":42}"#), REJECTED);
        assert_eq!(one_json_ndjson(br#"{"x":tru,"id":7,"ts":100,"level":"warn","msg":"ok","lat":42}"#), REJECTED);
        assert_eq!(one_json_ndjson(br#"{"x":1.,"id":7,"ts":100,"level":"warn","msg":"ok","lat":42}"#), REJECTED);
        assert_eq!(one_json_ndjson(br#"{"x":1e,"id":7,"ts":100,"level":"warn","msg":"ok","lat":42}"#), REJECTED);

        // Two objects on one line must be rejected.
        let two_on_one = br#"{"id":7,"ts":100,"level":"warn","msg":"ok","lat":42} {"id":8,"ts":101,"level":"info","msg":"ok","lat":43}"#;
        assert_eq!(one_json_ndjson(two_on_one), REJECTED);
        let two_adjacent = br#"{"id":7,"ts":100,"level":"warn","msg":"ok","lat":42}{"id":8,"ts":101,"level":"info","msg":"ok","lat":43}"#;
        assert_eq!(one_json_ndjson(two_adjacent), REJECTED);

        // Single object split across two lines must be rejected.
        let multiline = b"{\"id\":7,\n\"ts\":100,\"level\":\"warn\",\"msg\":\"ok\",\"lat\":42}\n";
        assert_eq!(one_json_ndjson(multiline), REJECTED);
    }

    #[test]
    fn drive_folds_seed_and_iter_identically_to_upstream() {
        let data = b"hello";
        let payload = one_blake3(data);
        let seed = 42u32;
        let iters = 7u32;
        let mut expected = 0u64;
        for i in 0..iters as u64 {
            expected = expected.wrapping_mul(P) ^ (payload ^ seed as u64 ^ i);
        }
        assert_eq!(drive(data, seed, iters, one_blake3), expected);
    }

    proptest! {
        #[test]
        fn prop_json_roundtrip_arbitrary_order(id in 0u64..100_000, ts in 0u64..10_000_000, lat in 0u64..10_000) {
            let line1 = format!("{{\"id\":{id},\"ts\":{ts},\"level\":\"info\",\"msg\":\"ok\",\"lat\":{lat}}}");
            let line2 = format!("{{\"lat\":{lat},\"msg\":\"ok\",\"level\":\"info\",\"ts\":{ts},\"id\":{id}}}");
            prop_assert_eq!(one_json_ndjson(line1.as_bytes()), one_json_ndjson(line2.as_bytes()));
        }

        #[test]
        fn prop_csv_count_fields(n_rows in 1usize..32) {
            let mut buf = Vec::new();
            for i in 0..n_rows {
                buf.extend_from_slice(format!("{i},\"a,b\",\"c\"\"d\",e,f\r\n").as_bytes());
            }
            let (rows, fields) = csv_walk_concrete(&buf, None).expect("valid csv");
            prop_assert_eq!(rows, n_rows as u64);
            prop_assert_eq!(fields, (n_rows * 5) as u64);
        }
    }
}
