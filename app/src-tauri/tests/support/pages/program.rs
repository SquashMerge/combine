//! A test program of its own, for views that need the main thread. It takes the arguments of a
//! usual one: names to pick tests by, `--exact`, `--skip` and `--list`.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::Instant;

pub struct Asked {
    names: Vec<String>,
    skip: Vec<String>,
    exact: bool,
    pub list: bool,
    ignored: bool,
}

pub fn asked() -> Asked {
    let mut asked = Asked {
        names: Vec::new(),
        skip: Vec::new(),
        exact: false,
        list: false,
        ignored: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--exact" => asked.exact = true,
            "--list" => asked.list = true,
            "--ignored" => asked.ignored = true,
            "--skip" => asked.skip.extend(args.next()),
            "--test-threads" | "--format" | "--color" | "-Z" | "--logfile" => {
                args.next();
            }
            flag if flag.starts_with('-') => {}
            name => asked.names.push(name.to_owned()),
        }
    }
    asked
}

impl Asked {
    pub fn takes(&self, name: &str) -> bool {
        let is = |other: &String| {
            if self.exact {
                name == other
            } else {
                name.contains(other.as_str())
            }
        };
        !self.ignored
            && (self.names.is_empty() || self.names.iter().any(is))
            && !self.skip.iter().any(is)
    }
}

/// Runs each of `names`, says how it went, and gives how many failed.
pub fn run(names: &[&str], filtered: usize, mut case: impl FnMut(&str)) -> usize {
    println!("\nrunning {} tests", names.len());
    let mut failed = Vec::new();
    for name in names {
        let started = Instant::now();
        let passed = catch_unwind(AssertUnwindSafe(|| case(name)));
        let word = if passed.is_ok() { "ok" } else { "FAILED" };
        println!("test {name} ... {word} ({:.1?})", started.elapsed());
        if passed.is_err() {
            failed.push(*name);
        }
    }
    for name in &failed {
        println!("failed: {name}");
    }
    print_result(names.len() - failed.len(), failed.len(), 0, filtered);
    failed.len()
}

pub fn print_result(passed: usize, failed: usize, ignored: usize, filtered: usize) {
    let word = if failed == 0 { "ok" } else { "FAILED" };
    println!(
        "\ntest result: {word}. {passed} passed; {failed} failed; {ignored} ignored; \
         0 measured; {filtered} filtered out\n"
    );
}
