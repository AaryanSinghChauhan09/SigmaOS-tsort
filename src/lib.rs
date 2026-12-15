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
use std::sync::OnceLock;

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

// ------------------------------------------------------------------
// quotearg: faithful port of gnulib quotearg (quotef/quoteaf/quote_locale)
// ------------------------------------------------------------------
// Locale detection (gnulib gettext_quote / MB_CUR_MAX)
// ------------------------------------------------------------------

/// Whether the locale codeset is UTF-8 (single-byte locales get ''
/// quotes and per-byte isprint checks, like MB_CUR_MAX == 1).
pub fn is_utf8_locale() -> bool {
    static UTF8: OnceLock<bool> = OnceLock::new();
    *UTF8.get_or_init(|| {
        // gnulib resolves the codeset via setlocale(LC_ALL, "") +
        // nl_langinfo(CODESET); locale names like "en_IN" carry no
        // codeset suffix yet resolve to UTF-8 through the locale
        // archive, so ask `locale charmap` when available and fall
        // back to the environment otherwise.
        if let Ok(out) = std::process::Command::new("locale")
            .arg("charmap")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
        {
            if out.status.success() {
                let cs = String::from_utf8_lossy(&out.stdout).to_ascii_uppercase();
                let cs = cs.trim();
                if cs.contains("UTF-8") || cs.contains("UTF8") {
                    return true;
                }
                if !cs.is_empty() {
                    return false;
                }
            }
        }
        for var in ["LC_ALL", "LC_CTYPE", "LANG"] {
            if let Ok(v) = std::env::var(var) {
                if v.is_empty() {
                    continue;
                }
                let u = v.to_ascii_uppercase();
                return u.contains("UTF-8") || u.contains("UTF8");
            }
        }
        false
    })
}

fn unibyte_locale() -> bool {
    !is_utf8_locale()
}

// ------------------------------------------------------------------
// quotearg: faithful port of quotearg_buffer_restyled for the styles
// pathchk needs (shell_escape+colon, shell_escape_always, locale).
// ------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum QStyle {
    /// Resolved shell_always_quoting_style (all shell styles resolve
    /// to this inside quotearg_buffer_restyled).
    ShellAlways,
    /// c_quoting_style (single-quote restyle).
    CQuote,
    /// locale_quoting_style.
    Locale,
}

struct QState {
    out: Vec<u8>,
    elide: bool,
    style: QStyle,
    escaping: bool,
    pending_shell_escape_end: bool,
    encountered_single_quote: bool,
    all_compat: bool,
    unibyte: bool,
    qtt_colon: bool,
}

impl QState {
    #[inline]
    fn store(&mut self, c: u8) {
        self.out.push(c);
    }

    /// START_ESC — Err means C `goto force_outer_quoting_style`.
    fn start_esc(&mut self) -> Result<(), ()> {
        if self.elide {
            return Err(());
        }
        self.escaping = true;
        if self.style == QStyle::ShellAlways && !self.pending_shell_escape_end {
            self.store(b'\'');
            self.store(b'$');
            self.store(b'\'');
            self.pending_shell_escape_end = true;
        }
        self.store(b'\\');
        Ok(())
    }

    /// END_ESC — runs before every store_c.
    fn end_esc(&mut self) {
        if self.pending_shell_escape_end && !self.escaping {
            self.store(b'\'');
            self.store(b'\'');
            self.pending_shell_escape_end = false;
        }
    }
}

/// UTF-8 quote marks for locale_quoting_style (gettext_quote fallback).
fn locale_quotes() -> (&'static [u8], &'static [u8]) {
    if is_utf8_locale() {
        ("\u{2018}".as_bytes(), "\u{2019}".as_bytes())
    } else {
        (b"'", b"'")
    }
}

/// scan one char / multibyte sequence: (length, printable)
fn scan_mb(arg: &[u8], i: usize, unibyte: bool) -> (usize, bool) {
    if unibyte {
        let c = arg[i];
        return (1, (0x20..=0x7e).contains(&c));
    }
    let rest = &arg[i..];
    match std::str::from_utf8(rest) {
        Ok(s) => {
            let ch = s.chars().next().unwrap();
            (ch.len_utf8(), is_c32print(ch))
        }
        Err(e) => {
            let v = e.valid_up_to();
            if v > 0 {
                let ch = std::str::from_utf8(&rest[..v])
                    .unwrap()
                    .chars()
                    .next()
                    .unwrap();
                (ch.len_utf8(), is_c32print(ch))
            } else {
                (1, false)
            }
        }
    }
}

/// gnulib c32isprint on glibc/Linux resolves to the system iswprint(3)
/// under the (already set) locale.
fn is_c32print(ch: char) -> bool {
    !ch.is_control()
}

/// Result of one quotearg_buffer_restyled pass: output bytes plus the
/// state variables that persist across C's `goto process_input`
/// re-run (pending_shell_escape_end, encountered_single_quote,
/// all_c_and_shell_quote_compat are declared before the label in
/// coreutils 9.4's quotearg.c and therefore carry over).
#[derive(Default)]
pub struct QResult {
    out: Vec<u8>,
    pending_end: bool,
    all_compat: bool,
    encountered_sq: bool,
}

/// One pass of quotearg_buffer_restyled.
/// `pending0` seeds pending_shell_escape_end (nonzero only on the
/// C-faithful re-run after the single-quote scan pass).
/// Err(()) == C `goto force_outer_quoting_style`.
fn quotearg_pass(
    arg: &[u8],
    elide: bool,
    style: QStyle,
    qtt_colon: bool,
    pending0: bool,
) -> Result<QResult, ()> {
    let n = arg.len();
    let (left_quote, right_quote) = if style == QStyle::Locale {
        locale_quotes()
    } else {
        (&b"'"[..], &b"'"[..])
    };
    // quote_string: c/shell styles use "'" (shell) or "\"" (c);
    // locale uses right_quote.
    let quote_string: &[u8] = match style {
        QStyle::CQuote => b"\"",
        QStyle::Locale => right_quote,
        _ => b"'",
    };
    // is_shell: C `quoting_style == shell_always_quoting_style` after
    // style resolution — true for both ShellAlways and CQuote? No:
    // CQuote is the literal c_quoting_style, not shell_always.
    let is_shell = style == QStyle::ShellAlways;

    let mut q = QState {
        out: Vec::new(),
        elide,
        style,
        escaping: false,
        pending_shell_escape_end: pending0,
        encountered_single_quote: false,
        all_compat: true,
        unibyte: unibyte_locale(),
        qtt_colon,
    };

    // ---- style-resolution switch ----
    match style {
        QStyle::CQuote => {
            if !elide {
                q.store(b'"');
            }
        }
        QStyle::Locale => {
            if !elide {
                for &b in left_quote {
                    q.store(b);
                }
            }
        }
        QStyle::ShellAlways => {
            if !elide {
                q.store(b'\'');
            }
        }
    }

    let mut i = 0usize;
    while i < n {
        q.escaping = false;
        let mut is_right_quote = false;
        // backslash_escapes && style != shell_always && quote_string_len
        // && memeq(arg+i, quote_string)
        if style != QStyle::ShellAlways
            && !quote_string.is_empty()
            && arg[i..].starts_with(quote_string)
        {
            if elide {
                return Err(());
            }
            is_right_quote = true;
        }

        let c = arg[i];
        let mut compat = false;
        let mut esc: Option<u8> = None;
        let mut mb: Option<(usize, bool)> = None;
        let mut pre: Option<&'static [u8]> = None;

        match c {
            0 => {
                q.start_esc()?;
                if style != QStyle::ShellAlways && i + 1 < n && arg[i + 1].is_ascii_digit() {
                    q.store(b'0');
                    q.store(b'0');
                }
                // c = '0' → store_c stores '0' after the escape prefix
                q.end_esc();
                q.store(b'0');
                if !compat {
                    q.all_compat = false;
                }
                i += 1;
                continue;
            }
            b'?' => {
                // trigraph split only for c_quoting_style with
                // QA_SPLIT_TRIGRAPHS — never set for our callers.
                if is_shell && elide {
                    return Err(());
                }
            }
            0x07 => esc = Some(b'a'),
            0x08 => esc = Some(b'b'),
            0x0c => esc = Some(b'f'),
            b'\n' => {
                if is_shell && elide {
                    return Err(());
                }
                esc = Some(b'n');
            }
            b'\r' => {
                if is_shell && elide {
                    return Err(());
                }
                esc = Some(b'r');
            }
            b'\t' => {
                if is_shell && elide {
                    return Err(());
                }
                esc = Some(b't');
            }
            0x0b => esc = Some(b'v'),
            b'\\' => {
                if is_shell {
                    if elide {
                        return Err(());
                    }
                    // goto store_c: raw backslash
                } else {
                    esc = Some(b'\\');
                }
            }
            b'{' | b'}' => {
                if n == 1 {
                    // isolated → falls into #/~ group → i==0 →
                    // space/special group
                    compat = true;
                    if is_shell && elide {
                        return Err(());
                    }
                }
            }
            b'#' | b'~' => {
                if i == 0 {
                    compat = true;
                    if is_shell && elide {
                        return Err(());
                    }
                }
            }
            b' ' => {
                compat = true;
                if is_shell && elide {
                    return Err(());
                }
            }
            b'!' | b'"' | b'$' | b'&' | b'(' | b')' | b'*' | b';' | b'<' | b'=' | b'>' | b'['
            | b'^' | b'`' | b'|' => {
                if is_shell && elide {
                    return Err(());
                }
            }
            b'\'' => {
                q.encountered_single_quote = true;
                compat = true;
                if is_shell {
                    if elide {
                        return Err(());
                    }
                    pre = Some(b"'\\'");
                    q.pending_shell_escape_end = false;
                }
            }
            b'%'
            | b'+'
            | b','
            | b'-'
            | b'.'
            | b'/'
            | b'0'..=b'9'
            | b'A'..=b'Z'
            | b']'
            | b'_'
            | b'a'..=b'z'
            | b':' => {
                compat = true;
            }
            _ => {
                mb = Some(scan_mb(arg, i, q.unibyte));
            }
        }

        if let Some((m, printable)) = mb {
            compat = printable;
            if 1 < m || (!printable) {
                // multibyte sequence or unprintable unibyte char
                let ilim = i + m;
                let mut j = i;
                let mut cc = arg[j];
                loop {
                    if !printable {
                        q.start_esc()?;
                        q.store(b'0' + (cc >> 6));
                        q.store(b'0' + ((cc >> 3) & 7));
                        cc = b'0' + (cc & 7);
                    } else if is_right_quote {
                        q.store(b'\\');
                        is_right_quote = false;
                    }
                    if ilim <= j + 1 {
                        break;
                    }
                    q.end_esc();
                    q.store(cc);
                    j += 1;
                    cc = arg[j];
                }
                q.end_esc();
                q.store(cc);
                if !compat {
                    q.all_compat = false;
                }
                i = j + 1;
                continue;
            }
        }

        // quote_these_too escape: consulted when
        // ((backslash_escapes && style != shell_always) || elide)
        // && quote_these_too && bit(c).  backslash_escapes and
        // quote_string_len are always true for our styles; only ':'
        // is ever flagged.
        if !is_right_quote && (!is_shell || elide) && q.qtt_colon && c == b':' {
            q.start_esc()?;
            q.end_esc();
            q.store(b':');
            if !compat {
                q.all_compat = false;
            }
            i += 1;
            continue;
        }

        if let Some(p) = pre {
            for &b in p {
                q.store(b);
            }
        }
        if esc.is_some() {
            q.start_esc()?;
        }
        q.end_esc();
        q.store(esc.unwrap_or(c));
        if !compat {
            q.all_compat = false;
        }
        i += 1;
    }

    if q.out.is_empty() && is_shell && elide {
        return Err(());
    }

    // closing quote_string
    if !elide {
        for &b in quote_string {
            q.store(b);
        }
    }
    Ok(QResult {
        out: q.out,
        pending_end: q.pending_shell_escape_end,
        all_compat: q.all_compat,
        encountered_sq: q.encountered_single_quote,
    })
}

/// Non-elide shell_always pass with the C-faithful single-quote
/// handling: a scan pass detects whether every character is compatible
/// with both C and shell quoting; if so the result is restyled to
/// c_quoting_style, otherwise the pass re-runs with
/// pending_shell_escape_end carried over from the scan.
fn quotearg_shell_full(arg: &[u8], qtt_colon: bool) -> Vec<u8> {
    let r = quotearg_pass(arg, false, QStyle::ShellAlways, qtt_colon, false).unwrap_or_default();
    if !r.encountered_sq {
        return r.out;
    }
    if r.all_compat {
        return quotearg_pass(arg, false, QStyle::CQuote, qtt_colon, false)
            .map(|x| x.out)
            .unwrap_or_default();
    }
    quotearg_pass(arg, false, QStyle::ShellAlways, qtt_colon, r.pending_end)
        .map(|x| x.out)
        .unwrap_or_default()
}

/// quotef(): shell-escape quoting with ':' in quote_these_too.
/// Used for file-name diagnostics (coreutils quotef).
pub fn quotef(name: &[u8]) -> Vec<u8> {
    match quotearg_pass(name, true, QStyle::ShellAlways, true, false) {
        Ok(v) => v.out,
        Err(()) => quotearg_shell_full(name, false),
    }
}

/// quoteaf(): shell_escape_always_quoting_style — always '…' quoted,
/// restyled to "…" when a single quote is the only problem.
pub fn quoteaf(name: &[u8]) -> Vec<u8> {
    quotearg_shell_full(name, false)
}

/// quote(): locale_quoting_style — always quoted, C-style escapes.
pub fn quote_locale(name: &[u8]) -> Vec<u8> {
    quotearg_pass(name, false, QStyle::Locale, false, false)
        .map(|x| x.out)
        .unwrap_or_default()
}
