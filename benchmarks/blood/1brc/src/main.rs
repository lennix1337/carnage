#![forbid(unsafe_code)]

use rust_1brc::{
    format_table, merge_into, read_segment_chunk, scan_chunk, ByteSource, WorkerTable,
    OVERLAP_BYTES, SEGMENT_BYTES,
};
use std::env;
use std::fs::File;
use std::io::{self, Write};
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrd};
use std::thread;

#[repr(align(128))]
struct SharedCursor {
    next_seg: AtomicU64,
}

struct FileSource<'a>(&'a File);

impl ByteSource for FileSource<'_> {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, &'static str> {
        self.0
            .read_at(buf, offset)
            .map_err(|_| "file read_at failed")
    }
}

fn map_scan_err(msg: &'static str) -> io::Error {
    if msg.starts_with("premature EOF") {
        io::Error::new(io::ErrorKind::UnexpectedEof, msg)
    } else {
        io::Error::new(io::ErrorKind::InvalidData, msg)
    }
}

fn process_worker(
    file: &File,
    file_len: usize,
    num_segs: u64,
    cursor: &SharedCursor,
) -> io::Result<WorkerTable> {
    let src = FileSource(file);
    let mut wt = WorkerTable::new();
    let mut buf = Vec::with_capacity(SEGMENT_BYTES + OVERLAP_BYTES);

    loop {
        let seg = cursor.next_seg.fetch_add(1, AtomicOrd::Relaxed);
        if seg >= num_segs {
            break;
        }
        if let Some((lo_rel, hi_rel)) =
            read_segment_chunk(&src, file_len, seg, SEGMENT_BYTES, &mut buf)
                .map_err(map_scan_err)?
        {
            if let Some(chunk) = buf.get(lo_rel..hi_rel) {
                scan_chunk(&mut wt, chunk).map_err(map_scan_err)?;
            }
        }
    }
    Ok(wt)
}

fn main() -> io::Result<()> {
    let path = env::args()
        .nth(1)
        .unwrap_or_else(|| "./measurements.txt".to_string());
    let file = File::open(&path)?;
    let len = file.metadata()?.len() as usize;
    if len == 0 {
        io::stdout().write_all(b"{}\n")?;
        return Ok(());
    }

    let ncpu = thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(64);
    let num_segs = ((len - 1) / SEGMENT_BYTES + 1) as u64;
    let workers = (num_segs as usize).min(ncpu);
    let cursor = SharedCursor {
        next_seg: AtomicU64::new(0),
    };

    let mut tables: Vec<WorkerTable> = thread::scope(|s| -> io::Result<Vec<WorkerTable>> {
        let mut handles = Vec::with_capacity(workers.saturating_sub(1));
        for _ in 1..workers {
            let f = &file;
            let c = &cursor;
            handles.push(s.spawn(move || process_worker(f, len, num_segs, c)));
        }
        let wt0 = process_worker(&file, len, num_segs, &cursor)?;
        let mut out = Vec::with_capacity(workers);
        out.push(wt0);
        for h in handles {
            let wt = h
                .join()
                .map_err(|_| io::Error::other("worker thread panicked"))??;
            out.push(wt);
        }
        Ok(out)
    })?;

    let mut acc = match tables.pop() {
        Some(t) => t,
        None => return Ok(()),
    };
    for wt in tables {
        for &sidx in &wt.used {
            if let Some(&entry) = wt.slots.get(sidx as usize) {
                merge_into(&mut acc, entry, &wt.names).map_err(map_scan_err)?;
            }
        }
    }

    let out = format_table(&acc);
    io::stdout().write_all(&out)?;
    Ok(())
}
