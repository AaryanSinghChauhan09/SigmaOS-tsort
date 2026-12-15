// SPDX-License-Identifier: GPL-3.0-or-later
#![forbid(unsafe_code)]
//! CLI for the SigmaOS `tsort` port — faithful to GNU coreutils tsort:
//! `parse_gnu_standard_options_only` (--help/--version with unique
//! abbreviations), at most one FILE operand (`-` or none = stdin),
//! and GNU-identical diagnostics.

use sigmaos_tsort::{
    os_error_text_pub, quote_locale, quotef as quotef_bytes, tsort_stream, TsortError,
};
use std::env;
use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufReader, Write};
use std::os::unix::ffi::OsStrExt;
use std::process::ExitCode;

const VERSION: &str = "tsort (GNU coreutils) 9.4\n\
Copyright (C) 2023 Free Software Foundation, Inc.\n\
License GPLv3+: GNU GPL version 3 or later <https://gnu.org/licenses/gpl.html>.\n\
This is free software: you are free to change and redistribute it.\n\
There is NO WARRANTY, to the extent permitted by law.\n\
\n\
Written by Mark Kettenis.\n";

const HELP_TEMPLATE: &str = r#"Usage: {prog} [OPTION] [FILE]
Write totally ordered list consistent with the partial ordering in FILE.

With no FILE, or when FILE is -, read standard input.

      --help        display this help and exit
      --version     output version information and exit

GNU coreutils online help: <https://www.gnu.org/software/coreutils/>
Full documentation <https://www.gnu.org/software/coreutils/tsort>
or available locally via: info '(coreutils) tsort invocation'
"#;

fn help_text() -> String {
    with_translation_line(&HELP_TEMPLATE.replace("{prog}", &prog()))
}

fn prog() -> String {
    env::args_os()
        .next()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "tsort".into())
}

fn try_help() -> ! {
    eprintln!("Try '{} --help' for more information.", prog());
    std::process::exit(1);
}

fn getopt_error(msg: String) -> ! {
    eprintln!("{}: {}", prog(), msg);
    try_help();
}

/// quotef()/quote() rendered as UTF-8 (quotearg output is always
/// valid UTF-8: unsafe bytes become $'\ooo' escapes).
fn quotef(name: &[u8]) -> String {
    String::from_utf8_lossy(&quotef_bytes(name)).into_owned()
}

fn lquote(name: &[u8]) -> String {
    String::from_utf8_lossy(&quote_locale(name)).into_owned()
}

/// Whether the resolved LC_MESSAGES locale name starts with "en_", which
/// suppresses the translation-bugs line in GNU --help output
/// (coreutils emit_ancillary_info). LC_ALL > LC_MESSAGES > LANG; an
/// "en_*" locale that is not installed resolves to "C" instead.
fn lc_messages_is_en() -> bool {
    let candidate = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(std::env::var_os)
        .find(|v| !v.is_empty())
        .map(|v| v.to_string_lossy().into_owned())
        .unwrap_or_else(|| "C".to_string());
    candidate.starts_with("en_") && locale_installed(&candidate)
}

fn locale_installed(name: &str) -> bool {
    use std::sync::OnceLock;
    static LIST: OnceLock<Vec<String>> = OnceLock::new();
    let list = LIST.get_or_init(|| {
        std::process::Command::new("locale")
            .arg("-a")
            .output()
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    });
    let want = split_locale(name);
    list.iter()
        .map(|e| split_locale(e.trim()))
        .any(|(l, c)| l == want.0 && c == want.1)
}

fn split_locale(name: &str) -> (String, String) {
    match name.split_once('.') {
        Some((l, c)) => (l.to_string(), normalize_codeset(c)),
        None => (name.to_string(), String::new()),
    }
}

fn normalize_codeset(codeset: &str) -> String {
    codeset
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Insert the translation-bugs line after the online-help footer when
/// the locale calls for it, mirroring coreutils emit_ancillary_info().
fn with_translation_line(help: &str) -> String {
    if lc_messages_is_en() {
        return help.to_string();
    }
    const ANCHOR: &str = "GNU coreutils online help: <https://www.gnu.org/software/coreutils/>\n";
    help.replacen(
        ANCHOR,
        &format!("{ANCHOR}Report any translation bugs to <https://translationproject.org/team/>\n"),
        1,
    )
}

fn main() -> ExitCode {
    let args: Vec<OsString> = env::args_os().collect();
    let mut files: Vec<Vec<u8>> = Vec::new();

    // parse_gnu_standard_options_only: only --help/--version long
    // options (unique-prefix abbreviation allowed); every other
    // option-looking arg is an error. Permuting like getopt_long.
    let raw: Vec<&[u8]> = args.iter().map(|a| a.as_bytes()).collect();
    let mut i = 1usize;
    let mut end_opts = false;
    while i < raw.len() {
        let a = raw[i];
        if !end_opts && a.len() > 1 && a[0] == b'-' {
            if a == b"--" {
                end_opts = true;
                i += 1;
                continue;
            }
            if a.starts_with(b"--") {
                let body = &a[2..];
                let eq = body.iter().position(|&b| b == b'=');
                let (name, has_inline) = match eq {
                    Some(p) => (&body[..p], true),
                    None => (body, false),
                };
                let n = String::from_utf8_lossy(name);
                let matches: Vec<&str> = ["help", "version"]
                    .iter()
                    .copied()
                    .filter(|l| l.starts_with(n.as_ref()))
                    .collect();
                match matches.len() {
                    0 => getopt_error(format!(
                        "unrecognized option '--{}'",
                        String::from_utf8_lossy(body)
                    )),
                    1 => {
                        // case_GETOPT_HELP_CHAR / VERSION: exit
                        // immediately, later args are never parsed.
                        if has_inline {
                            getopt_error(format!("option '--{}' doesn't allow an argument", n));
                        }
                        if matches[0] == "help" {
                            print!("{}", help_text());
                        } else {
                            print!("{}", VERSION);
                        }
                        return ExitCode::SUCCESS;
                    }
                    _ => getopt_error(format!("option '--{}' is ambiguous", n)),
                }
            } else {
                // Any short option is invalid (tsort has none).
                getopt_error(format!("invalid option -- '{}'", a[1] as char));
            }
            // Every option path above diverges (help/version return,
            // everything else is a getopt error); "--" continues
            // earlier. Only operands reach here.
        }
        files.push(a.to_vec());
        i += 1;
    }

    if files.len() > 1 {
        eprintln!("{}: extra operand {}", prog(), lquote(&files[1]));
        try_help();
    }

    // Open input: no operand or "-" → stdin; else freopen-equivalent.
    let file_arg = files.first().cloned().unwrap_or_else(|| b"-".to_vec());
    let is_stdin = file_arg == b"-";
    let display = quotef(&file_arg);

    let mut out = io::stdout().lock();
    let mut err = io::stderr().lock();
    let mut code = 0u8;

    let result = if is_stdin {
        let stdin = io::stdin();
        tsort_stream(
            BufReader::new(stdin.lock()),
            &prog(),
            &display,
            &mut out,
            &mut err,
        )
    } else {
        match File::open(std::ffi::OsStr::from_bytes(&file_arg)) {
            Ok(f) => tsort_stream(BufReader::new(f), &prog(), &display, &mut out, &mut err),
            Err(e) => {
                let _ = writeln!(err, "{}: {}: {}", prog(), display, os_error_text_pub(&e));
                code = 1;
                Ok(true) // unreachable-ish; keep types simple
            }
        }
    };
    let _ = out.flush();

    match result {
        Ok(true) => {}
        Ok(false) => code = 1, // loop was found and broken
        Err(TsortError::ReadError { msg }) => {
            let _ = writeln!(err, "{}: {}: read error: {}", prog(), display, msg);
            code = 1;
        }
        Err(TsortError::OddTokens) => {
            let _ = writeln!(
                err,
                "{}: {}: input contains an odd number of tokens",
                prog(),
                display
            );
            code = 1;
        }
        Err(TsortError::Write) => {
            let _ = writeln!(err, "{}: write error", prog());
            code = 1;
        }
    }

    // fclose(stdin) check happens after sorting in C; stdin read
    // errors were already reported via ReadError. fclose failures on
    // regular files are not observable in practice.
    ExitCode::from(code)
}
