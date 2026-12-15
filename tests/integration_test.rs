// SPDX-License-Identifier: GPL-3.0-or-later
//! Integration tests for the SigmaOS `tsort` port (AAA pattern).
//!
//! Unit-level coverage of the token reader, strcmp-key ordering, and
//! the merge/loop engine over in-memory input, plus binary-level
//! differential tests asserting byte-identical stdout/stderr/exit
//! status vs GNU `tsort`.

use sigmaos_tsort::{os_error_text_pub, tsort_stream, TsortError};
use std::io::{Cursor, Write};
use std::process::{Command, Output, Stdio};

fn run_tsort(input: &[u8]) -> (Vec<u8>, Vec<u8>, Result<bool, TsortError>) {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let r = tsort_stream(
        Cursor::new(input.to_vec()),
        "tsort",
        "-",
        &mut out,
        &mut err,
    );
    (out, err, r)
}

// ---------------------------------------------------------------------------
// Unit-level engine tests
// ---------------------------------------------------------------------------

#[test]
fn sorts_simple_dag_in_sorted_zero_order() {
    // Arrange & Act & Assert — relations a->b, c->d; zeros {a,c}
    let (out, err, r) = run_tsort(b"a b\nc d\n");
    assert!(matches!(r, Ok(true)));
    assert_eq!(out, b"a\nc\nb\nd\n");
    assert!(err.is_empty());
}

#[test]
fn token_pairs_are_non_overlapping() {
    // Arrange — "a b c" is relations a->b then odd token c → error
    let (_out, _err, r) = run_tsort(b"a b c\n");
    assert!(matches!(r, Err(TsortError::OddTokens)));
}

#[test]
fn self_relations_are_ignored() {
    // Arrange & Act & Assert
    let (out, _err, r) = run_tsort(b"a a\nb c\n");
    assert!(matches!(r, Ok(true)));
    assert_eq!(out, b"a\nb\nc\n");
}

#[test]
fn only_space_tab_newline_are_delimiters() {
    // Arrange — \r is part of the token
    let (out, _err, r) = run_tsort(b"a\rb\nc\rd\n");
    assert!(matches!(r, Ok(true)));
    assert_eq!(out, b"a\rb\nc\rd\n");
}

#[test]
fn empty_input_produces_no_output() {
    // Arrange & Act & Assert
    let (out, _err, r) = run_tsort(b"");
    assert!(matches!(r, Ok(true)));
    assert_eq!(out, b"");
}

#[test]
fn whitespace_only_input_is_empty() {
    // Arrange & Act & Assert
    let (out, _err, r) = run_tsort(b"  \t\n  ");
    assert!(matches!(r, Ok(true)));
    assert_eq!(out, b"");
}

#[test]
fn loop_is_reported_and_broken() {
    // Arrange — x<->y cycle plus a chain
    let (out, err, r) = run_tsort(b"x y\ny x\nq r\n");
    // Assert — ok=false (exit 1), loop items on stderr, output still
    // produced after breaking the cycle.
    assert!(matches!(r, Ok(false)));
    let err_s = String::from_utf8_lossy(&err);
    assert!(err_s.contains("input contains a loop:"));
    assert!(err_s.contains("tsort: x"));
    assert!(err_s.contains("tsort: y"));
    // all four items eventually print
    let out_s = String::from_utf8_lossy(&out);
    for n in ["q", "r", "x", "y"] {
        assert!(out_s.lines().any(|l| l == n), "missing {n} in {out_s}");
    }
}

#[test]
fn three_cycle_reports_all_members() {
    // Arrange
    let (out, err, r) = run_tsort(b"a b\nb c\nc a\n");
    // Assert
    assert!(matches!(r, Ok(false)));
    let err_s = String::from_utf8_lossy(&err);
    for n in ["a", "b", "c"] {
        assert!(err_s.contains(&format!("tsort: {n}\n")), "missing {n}");
    }
    assert_eq!(out.iter().filter(|&&b| b == b'\n').count(), 3);
}

#[test]
fn diamond_dag_orders_correctly() {
    // Arrange & Act & Assert
    let (out, _err, r) = run_tsort(b"a b\na c\nb d\nc d\n");
    assert!(matches!(r, Ok(true)));
    // zeros: a first; a's successors enqueue newest-first (c,b);
    // then d. Matches GNU's LIFO successor list.
    assert_eq!(out, b"a\nc\nb\nd\n");
}

#[test]
fn os_error_text_strips_rust_suffix() {
    // Arrange
    let e = std::io::Error::from_raw_os_error(2);
    // Act & Assert
    assert!(!os_error_text_pub(&e).contains("os error"));
}

// ---------------------------------------------------------------------------
// Binary-level differential tests vs GNU tsort
// ---------------------------------------------------------------------------

fn tsort_shim_dir(gnu: bool) -> std::path::PathBuf {
    static OURS: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    static GNU: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    let slot = if gnu { &GNU } else { &OURS };
    slot.get_or_init(|| {
        let tag = if gnu { "gnu" } else { "sigmaos" };
        let dir =
            std::env::temp_dir().join(format!("sigmaos-tsort-{tag}-shim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("tsort");
        let _ = std::fs::remove_file(&link);
        let target = if gnu {
            "/usr/bin/tsort"
        } else {
            env!("CARGO_BIN_EXE_tsort")
        };
        std::os::unix::fs::symlink(target, &link).unwrap();
        dir
    })
    .clone()
}

fn run_tsort_bin(
    prog_path: &std::path::Path,
    args: &[&str],
    cwd: &std::path::Path,
    input: &[u8],
) -> Output {
    let mut child = Command::new("tsort")
        .args(args)
        .current_dir(cwd)
        .env("PATH", format!("{}:/usr/bin:/bin", prog_path.display()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    child.wait_with_output().unwrap()
}

fn assert_same(args: &[&str], dir: &std::path::Path, input: &[u8]) {
    let gnu = run_tsort_bin(&tsort_shim_dir(true), args, dir, input);
    let ours = run_tsort_bin(&tsort_shim_dir(false), args, dir, input);
    assert_eq!(
        ours.status.code(),
        gnu.status.code(),
        "exit code differs for {args:?}: ours={:?} gnu={:?}",
        ours.status.code(),
        gnu.status.code()
    );
    assert_eq!(
        ours.stdout,
        gnu.stdout,
        "stdout differs for {args:?}\ngnu: {:?}\nours: {:?}",
        String::from_utf8_lossy(&gnu.stdout),
        String::from_utf8_lossy(&ours.stdout)
    );
    assert_eq!(
        ours.stderr,
        gnu.stderr,
        "stderr differs for {args:?}\ngnu: {:?}\nours: {:?}",
        String::from_utf8_lossy(&gnu.stderr),
        String::from_utf8_lossy(&ours.stderr)
    );
}

#[test]
fn binary_matches_gnu_matrix() {
    // Arrange — fixture files
    let dir = std::env::temp_dir().join(format!("sigmaos-tsort-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("t1"), "a b\nc d\n").unwrap();
    std::fs::write(dir.join("chain"), "a b\nb c\nc d\nd e\n").unwrap();
    std::fs::write(dir.join("diamond"), "a b\na c\nb d\nc d\n").unwrap();
    std::fs::write(dir.join("loop1"), "m n\nn o\no p\np m\nq r\n").unwrap();
    std::fs::write(dir.join("loop2"), "a b\nb a\nc d\nd c\n").unwrap();
    std::fs::write(dir.join("loop3"), "x y\ny z\nz x\na b\n").unwrap();
    std::fs::write(dir.join("case1"), "one two\nTWO three\nthree four\n").unwrap();
    std::fs::write(dir.join("ws"), "a  b\n\tc\td\n\n e   f \n").unwrap();
    std::fs::write(dir.join("crlf"), "a\rb\nc\rd\n").unwrap();
    std::fs::write(dir.join("odd"), "a b c\n").unwrap();
    std::fs::write(dir.join("self"), "a a\nb c\n").unwrap();
    std::fs::write(dir.join("empty"), "").unwrap();
    std::fs::write(dir.join("big"), {
        // 200-node chain plus branches
        let mut s = String::new();
        for i in 0..199 {
            s.push_str(&format!("n{:03} n{:03}\n", i, i + 1));
        }
        s.push_str("n199 n000\n"); // big cycle through the chain
        s
    })
    .unwrap();

    let cases: &[&[&str]] = &[
        &["t1"],
        &["chain"],
        &["diamond"],
        &["loop1"],
        &["loop2"],
        &["loop3"],
        &["case1"],
        &["ws"],
        &["crlf"],
        &["odd"],
        &["self"],
        &["empty"],
        &["big"],
        &["nonexistent"],
        &["t1", "chain"],
        &["-x", "t1"],
        &["--bogus"],
        &["--hel"],
        &["--version=x"],
        &["--", "t1"],
        &["--help"],
        &["--version"],
        &["--help", "--bogus"], // help exits before bogus is parsed
        &["--bogus", "--help"],
    ];
    for args in cases {
        assert_same(args, &dir, b"");
    }

    // stdin cases (no operand and "-")
    for args in [&["-"][..], &[][..], &["--", "-"][..]] {
        assert_same(args, &dir, b"a b\nc d\n");
    }
    assert_same(&[], &dir, b"x y\ny x\n");

    let _ = std::fs::remove_dir_all(&dir);
}
