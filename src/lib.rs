// SPDX-License-Identifier: GPL-3.0-or-later
//! tsort — topological sort of a partial ordering.
//!
//! Faithful port of GNU coreutils `tsort.c` (Knuth Algorithm T,
//! "Topological sort", TAOCP vol. 1): relations are read as
//! whitespace-separated token pairs (`" \t\n"` delimiters only — `\r`
//! and other bytes are part of tokens), self-relations are ignored,
//! an odd token count is fatal, and loops are detected and broken one
//! edge at a time with the items reported on stderr.
//!
//! The C code keeps items in an AVL tree walked in-order; since
//! in-order traversal always yields strcmp order regardless of shape,
//! a `BTreeMap` with strcmp-equivalent keys reproduces the observable
//! order exactly. `qlink` is shared between the zeros queue and the
//! loop-detection chain, quirks included.
#![forbid(unsafe_code)]

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::io::{self, Read, Write};

/// C `strcmp` semantics: bytes compare as unsigned, comparison stops
/// at the first NUL (or end of either string).
fn strcmp(a: &[u8], b: &[u8]) -> Ordering {
    let mut i = 0usize;
    loop {
        let ca = a.get(i).copied().unwrap_or(0);
        let cb = b.get(i).copied().unwrap_or(0);
        if ca != cb {
            return ca.cmp(&cb);
        }
        if ca == 0 {
            return Ordering::Equal;
        }
        i += 1;
    }
}

/// Map key with strcmp ordering (so "a\0x" and "a\0y" are the same
/// item, like C strings).
#[derive(Clone, PartialEq, Eq)]
struct Key(Vec<u8>);

impl Ord for Key {
    fn cmp(&self, other: &Self) -> Ordering {
        strcmp(&self.0, &other.0)
    }
}
impl PartialOrd for Key {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// One tree node (`struct item` in tsort.c).
struct Item {
    /// Full token bytes; output and comparisons stop at the first
    /// NUL like C strings do.
    name: Vec<u8>,
    printed: bool,
    /// Number of unprocessed predecessors (can go negative).
    count: i64,
    /// Shared link: zeros-queue next AND loop-detection chain link.
    qlink: Option<usize>,
    /// Successor item indices in insertion order; the C list is
    /// prepended, so logical iteration is `.iter().rev()`.
    top: Vec<usize>,
}

/// Errors reported by [`tsort_stream`]; the caller formats them with
/// the program name and exits 1.
#[derive(Debug)]
pub enum TsortError {
    /// `error(EXIT_FAILURE, errno, "%s: read error", quotef(file))`.
    ReadError { msg: String },
    /// `error(EXIT_FAILURE, 0, "%s: input contains an odd number of
    /// tokens", quotef(file))`.
    OddTokens,
    /// Write failure on stdout.
    Write,
}

/// Token delimiters: exactly space, tab, newline (like DELIM).
fn is_delim(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n')
}

/// Read one token: skip delimiters, collect until next delimiter or
/// EOF. Returns `Ok(None)` at EOF with no token.
fn read_token(input: &mut impl Read, buf: &mut Vec<u8>) -> io::Result<Option<()>> {
    buf.clear();
    let mut byte = [0u8; 1];
    // Skip delimiters.
    loop {
        match input.read(&mut byte)? {
            0 => return Ok(None),
            _ if is_delim(byte[0]) => continue,
            _ => {
                buf.push(byte[0]);
                break;
            }
        }
    }
    // Collect until delimiter or EOF.
    loop {
        match input.read(&mut byte)? {
            0 => return Ok(Some(())),
            _ if is_delim(byte[0]) => return Ok(Some(())),
            _ => buf.push(byte[0]),
        }
    }
}

/// C `puts(str)`: bytes up to the first NUL, then '\n'.
fn puts_bytes(out: &mut dyn Write, name: &[u8]) -> io::Result<()> {
    let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
    out.write_all(&name[..end])?;
    out.write_all(b"\n")
}

/// Topological sort of `input`. `prog` is used in diagnostics;
/// `display` is the already-quoted file name for the loop header.
/// Loop item lines and the loop header are written to `err` in GNU
/// order (`tsort: <item>` per line). Returns Err on fatal errors.
pub fn tsort_stream<R: Read>(
    mut input: R,
    prog: &str,
    display: &str,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<bool, TsortError> {
    let mut items: Vec<Item> = Vec::new();
    let mut map: BTreeMap<Key, usize> = BTreeMap::new();

    // ---- T2/T3: read relations ----
    let mut tok = Vec::new();
    let mut j: Option<usize> = None;
    let mut k: Option<usize> = None;
    loop {
        match read_token(&mut input, &mut tok) {
            Err(e) => {
                return Err(TsortError::ReadError {
                    msg: crate::os_error_text_pub(&e),
                })
            }
            Ok(None) => break,
            Ok(Some(())) => {}
        }
        // search_item: find or insert.
        let key = Key(tok.clone());
        let idx = match map.get(&key) {
            Some(&i) => i,
            None => {
                let i = items.len();
                items.push(Item {
                    name: tok.clone(),
                    printed: false,
                    count: 0,
                    qlink: None,
                    top: Vec::new(),
                });
                map.insert(key, i);
                i
            }
        };
        k = Some(idx);
        if let Some(ji) = j {
            // record_relation(j, k)
            if ji != idx {
                items[idx].count += 1;
                items[ji].top.push(idx);
            }
            k = None;
        }
        j = k;
    }
    if k.is_some() {
        return Err(TsortError::OddTokens);
    }

    let order: Vec<usize> = map.values().copied().collect();
    let mut n_strings = items.len();

    // ---- T4..T8 ----
    let mut head: Option<usize>;
    let mut zeros: Option<usize> = None;
    let mut loop_head: Option<usize> = None;
    let mut ok = true;

    macro_rules! werr {
        ($($arg:tt)*) => {{
            let _ = writeln!(err, $($arg)*);
        }};
    }

    while n_strings > 0 {
        // T4. Scan for zeros (in-order). `zeros` persists across
        // iterations like the C global; `head` is already null after
        // the previous drain.
        head = None;
        for &i in &order {
            if items[i].count == 0 && !items[i].printed {
                if head.is_none() {
                    head = Some(i);
                } else if let Some(z) = zeros {
                    items[z].qlink = Some(i);
                }
                zeros = Some(i);
            }
        }

        // T5-T7. Drain the queue.
        while let Some(h) = head {
            if puts_bytes(out, &items[h].name.clone()).is_err() {
                return Err(TsortError::Write);
            }
            items[h].printed = true;
            n_strings -= 1;
            // T6. Erase relations (successor list: newest first).
            let succs = items[h].top.clone();
            for &s in succs.iter().rev() {
                items[s].count -= 1;
                if items[s].count == 0 {
                    if let Some(z) = zeros {
                        items[z].qlink = Some(s);
                    }
                    zeros = Some(s);
                }
            }
            // T7. Remove from queue.
            head = items[h].qlink;
        }

        // T8. End of process — loop?
        if n_strings > 0 {
            werr!("{}: {}: input contains a loop:", prog, display);
            ok = false;
            // Print the loop and remove a relation to break it:
            // `do walk_tree(detect_loop); while (loop);`
            loop {
                for &i in &order {
                    if detect_loop(&mut items, i, &mut loop_head, prog, err) {
                        break;
                    }
                }
                if loop_head.is_none() {
                    break;
                }
            }
        }
    }

    Ok(ok)
}

/// `detect_loop(k)`: see tsort.c. Returns true when a cycle was found,
/// reported, and one relation removed (walk stops early).
fn detect_loop(
    items: &mut [Item],
    k: usize,
    loop_head: &mut Option<usize>,
    prog: &str,
    err: &mut dyn Write,
) -> bool {
    if items[k].count <= 0 {
        return false;
    }
    let lv = match *loop_head {
        None => {
            *loop_head = Some(k);
            return false;
        }
        Some(l) => l,
    };

    // Scan k's successors (newest first) for an edge to the chain head.
    let top_len = items[k].top.len();
    let mut found_pos = None;
    for pos in (0..top_len).rev() {
        if items[k].top[pos] == lv {
            found_pos = Some(pos);
            break;
        }
    }
    let pos = match found_pos {
        Some(p) => p,
        None => return false,
    };

    if items[k].qlink.is_some() {
        // Cycle found: retrace from the chain head printing items
        // until k is reached again, then remove k's edge to lv.
        let mut cur = *loop_head;
        while let Some(ci) = cur {
            let tmp = items[ci].qlink;
            let name = &items[ci].name;
            let end = name.iter().position(|&b| b == 0).unwrap_or(name.len());
            let _ = err.write_all(prog.as_bytes());
            let _ = err.write_all(b": ");
            let _ = err.write_all(&name[..end]);
            let _ = err.write_all(b"\n");
            if ci == k {
                // Remove the relation k -> lv.
                items[k].top.remove(pos);
                items[lv].count -= 1;
                break;
            }
            items[ci].qlink = None;
            cur = tmp;
        }
        // Tidy: clear qlinks along the remainder of the chain.
        while let Some(ci) = cur {
            let tmp = items[ci].qlink;
            items[ci].qlink = None;
            cur = tmp;
        }
        *loop_head = None;
        return true;
    }

    // Extend the chain: k precedes the current head.
    items[k].qlink = Some(lv);
    *loop_head = Some(k);
    false
}

/// Strip Rust's " (os error N)" suffix (public for main.rs).
pub fn os_error_text_pub(e: &io::Error) -> String {
    let s = e.to_string();
    match s.rfind(" (os error ") {
        Some(p) if s.ends_with(')') => s[..p].to_string(),
        _ => s,
    }
}
