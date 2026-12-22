use std::collections::BTreeSet;

use super::{Form, Grown, Wish, breed, grow, mutate};
use crate::compile;

fn good(grown: &Grown) -> crate::Program {
    match compile(&grown.code) {
        Ok(program) => program,
        Err(e) => panic!("{e}\n{}", grown.code),
    }
}

#[test]
fn two_hundred_seeds_compile_and_say_what_they_do() {
    let some = |from: u64| {
        (from..200).step_by(8).map(|seed| {
            let grown = grow(seed, &Wish::default());
            let settings = good(&grown).header.params.len();
            assert!((3..=6).contains(&settings), "{settings}\n{}", grown.code);
            assert!(!grown.code.contains("[[") && !grown.code.contains("$parts"));
            grown
        })
    };
    let all: Vec<Grown> = std::thread::scope(|threads| {
        let parts: Vec<_> = (0..8)
            .map(|from| threads.spawn(move || some(from).collect::<Vec<_>>()))
            .collect();
        parts.into_iter().flat_map(|p| p.join().unwrap()).collect()
    });
    assert_eq!(all.len(), 200);
    // Numbers aside, so two programs that only differ in numbers count as one.
    let bare = |code: &str| code.replace(|c: char| c.is_ascii_digit() || c == '.' || c == '-', "");
    let stories: BTreeSet<&str> = all.iter().map(|g| g.story.as_str()).collect();
    let skeletons: BTreeSet<String> = all.iter().map(|g| bare(&g.code)).collect();
    assert!(stories.len() >= 199, "{} stories", stories.len());
    assert!(skeletons.len() >= 199, "{} skeletons", skeletons.len());
}

#[test]
fn a_wish_is_kept() {
    let red = [1.0, 0.0, 0.0, 1.0];
    for (i, form) in [Form::Paint, Form::Step, Form::Scatter, Form::Bend]
        .into_iter()
        .enumerate()
    {
        for seed in 0..6 {
            let wish = Wish {
                form: Some(form),
                colors: vec![red],
                input: true,
                music: true,
                ..Wish::default()
            };
            let grown = grow(seed * 7 + i as u64, &wish);
            let program = good(&grown);
            let made = [
                !(program.has_step || program.has_scatter || program.has_bend),
                program.has_step,
                program.has_scatter,
                program.has_bend,
            ];
            assert!(made[i], "{}", grown.code);
            assert!(program.header.hears(), "{}", grown.code);
            assert_eq!(program.header.inputs.len(), 1, "{}", grown.code);
            assert!(grown.code.contains("#ff0000"), "{}", grown.code);
        }
    }
    let wish = |energy| Wish {
        energy,
        readable: true,
        ..Wish::default()
    };
    assert_eq!(grow(5, &wish(0.2)), grow(5, &wish(0.2)));
    let (calm, wild) = (grow(5, &wish(0.1)), grow(5, &wish(0.9)));
    assert_eq!(calm.story, wild.story, "energy keeps the idea");
    assert_ne!(calm.code, wild.code);
}

#[test]
fn programs_cross_and_change_even_after_an_edit() {
    let wish = Wish::default();
    let mut crossed = 0;
    for seed in 0..30 {
        let a = grow(seed, &wish);
        // What an agent does to a program: another setting value, another function body.
        let edited = a.code.replace("0.5", "0.45");
        let b = grow(seed + 100, &wish);
        if let Some(child) = breed(&edited, &b.code, seed) {
            good(&child);
            assert_ne!(child.code, edited);
            assert_eq!(breed(&edited, &b.code, seed).as_ref(), Some(&child));
            crossed += 1;
        }
        let changed = mutate(&edited, seed).expect("a grown program has parts to change");
        good(&changed);
        assert_ne!(changed.code, edited);
    }
    assert!(crossed >= 28, "{crossed} of 30 crossed");
    let plain = "fn paint(uv: vec2f) -> vec4f { return layer(uv); }";
    assert_eq!(breed(plain, plain, 1), None);
    assert_eq!(mutate(plain, 1), None);
}
