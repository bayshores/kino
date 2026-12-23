//! Compiles many grown, crossed and changed programs under every wish. Hand-run after changing the
//! grammar: `cargo run --release -p kino-program --example grow_stress -- 2000`

use std::process::ExitCode;
use std::time::Instant;

use kino_program::{Form, Wish, breed, compile, grow, mutate};

fn main() -> ExitCode {
    let count: u64 = std::env::args()
        .nth(1)
        .and_then(|n| n.parse().ok())
        .unwrap_or(1000);
    let forms = [
        None,
        Some(Form::Paint),
        Some(Form::Step),
        Some(Form::Scatter),
        Some(Form::Bend),
    ];
    let red = [0.9, 0.2, 0.1, 1.0];
    let ink = [0.1, 0.1, 0.2, 1.0];
    let started = Instant::now();
    let (mut bad, mut few, mut crossed, mut changed) = (0, 0, 0, 0);
    let mut before: Option<String> = None;
    for seed in 0..count {
        let bit = |n: u64| seed >> n & 1 == 1;
        let wish = Wish {
            form: forms[(seed / 32 % 5) as usize],
            energy: (seed % 11) as f64 / 10.0,
            readable: bit(0),
            colors: [vec![], vec![red], vec![red, ink]][(seed % 3) as usize].clone(),
            input: bit(1),
            music: bit(2),
        };
        let grown = grow(seed, &wish);
        match compile(&grown.code) {
            Ok(program) if program.header.params.len() < 3 => few += 1,
            Ok(_) => {}
            Err(e) => {
                bad += 1;
                println!("{seed}: {e}\n{}", grown.code);
            }
        }
        if let Some(other) = &before {
            let children = [breed(&grown.code, other, seed), mutate(&grown.code, seed)];
            crossed += u64::from(children[0].is_some());
            changed += u64::from(children[1].is_some());
            bad += children
                .iter()
                .flatten()
                .filter(|c| compile(&c.code).is_err())
                .count();
        }
        before = Some(grown.code);
    }
    println!(
        "{count} grown in {:.1?}: {bad} do not compile, {few} have under 3 settings, {crossed} crossed, {changed} changed",
        started.elapsed()
    );
    if bad == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
