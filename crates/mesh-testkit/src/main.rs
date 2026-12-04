//! WP-M08 — verification harness (`mesh-verify`).
//!
//! Boots N in-process nodes against fake OpenCode servers and loopback peer
//! servers, asserts the convergence/delivery/HTTP invariants, and prints one
//! PASS/FAIL line per invariant. Exits nonzero on any failure. See
//! `docs/impl/WP-M08-verify.md`.

mod fakes;
mod nodes;
mod scenarios;
mod tempdir;

use std::time::Instant;

/// One named invariant check.
#[derive(Debug)]
pub struct Check {
    pub name: String,
    pub pass: bool,
    pub detail: Option<String>,
}

impl Check {
    pub fn new(name: &str, pass: bool, detail: Option<String>) -> Self {
        Self {
            name: name.to_owned(),
            pass,
            detail,
        }
    }
}

#[tokio::main]
async fn main() {
    let start = Instant::now();

    let mut checks = Vec::new();
    checks.append(&mut scenarios::convergence::run().await);
    checks.append(&mut scenarios::delivery::run().await);
    checks.append(&mut scenarios::http::run().await);

    let mut failed = 0usize;
    for c in &checks {
        let tag = if c.pass { "PASS" } else { "FAIL" };
        println!("[{tag}] {}", c.name);
        if !c.pass {
            failed += 1;
        }
        if let Some(d) = &c.detail {
            println!("        {d}");
        }
    }

    let elapsed = start.elapsed().as_secs_f64();
    println!(
        "\n{} checks, {} failed ({elapsed:.2}s)",
        checks.len(),
        failed
    );
    std::process::exit(if failed == 0 { 0 } else { 1 });
}
