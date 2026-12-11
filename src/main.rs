#![forbid(unsafe_code)]
use sigmaos_tsort::topo_sort;
use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "--version") {
        println!("Usage: tsort [OPTION]... [FILE]\n\nWrite a totally ordered list consistent with the partial ordering\nin FILE.  With no FILE, or when FILE is -, read standard input.\n\n  --help        display this help and exit\n  --version     output version information and exit");
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--version") {
        println!("tsort (SigmaOS) 0.1.0");
        return ExitCode::SUCCESS;
    }
    let reader: Box<dyn BufRead> = if args.is_empty() || args[0] == "-" {
        Box::new(BufReader::new(io::stdin()))
    } else {
        match File::open(&args[0]) {
            Ok(f) => Box::new(BufReader::new(f)),
            Err(e) => {
                eprintln!("tsort: {}: {}", args[0], e);
                return ExitCode::from(1);
            }
        }
    };
    let mut pairs = Vec::new();
    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        let toks: Vec<&str> = line.split_whitespace().collect();
        // tsort format: pairs of tokens; odd tokens form a chain? GNU tsort reads pairs
        for chunk in toks.chunks(2) {
            if chunk.len() == 2 {
                pairs.push((chunk[0].to_string(), chunk[1].to_string()));
            }
        }
    }
    match topo_sort(&pairs) {
        Ok(order) => {
            for n in order {
                println!("{n}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("tsort: {e}");
            ExitCode::from(1)
        }
    }
}
