use crate::{DISSOLVE, ParamKind, binding, compile, still_code};

#[test]
fn a_paint_program_compiles_with_its_settings() {
    let program = compile(
        "//! param amount 0..1 = 0.5\n//! param tint color = #ff5500\nfn paint(uv: vec2f) -> vec4f {\n  let p = uv + (noise(uv * 6.0 + time) - 0.5) * amount;\n  return vec4f(mix(layer(p).rgb, tint.rgb, hit), layer(p).a);\n}",
    )
    .unwrap();
    assert_eq!(program.header.params.len(), 2);
    assert_eq!(
        program.header.params[0].kind,
        ParamKind::Number {
            min: 0.0,
            max: 1.0,
            default: 0.5
        }
    );
    assert!(
        program.header.hears_sound
            && !program.header.hears_beat
            && program.draw_reads & (1 << crate::binding::BEHIND) == 0
    );
}

#[test]
fn only_a_real_use_of_the_music_counts_as_hearing_it() {
    let hears = |code: &str| {
        let header = compile(code).unwrap().header;
        (header.hears_sound, header.hears_beat)
    };
    let own = "fn wave(band: f32) -> f32 { return band * 2.0; }\nfn paint(uv: vec2f) -> vec4f { let bar = rect(uv, vec2f(0.1), 0.0); var beat = fract(time); return vec4f(bar, beat, wave(uv.x), 1.0); }";
    assert_eq!(hears(own), (false, false), "names of its own");
    let deep = "fn pump() -> f32 { return bar + band(2); }\nfn paint(uv: vec2f) -> vec4f { return layer(uv) * pump(); }";
    assert_eq!(hears(deep), (true, true), "read inside a function");
}

#[test]
fn every_library_function_and_form_compiles() {
    compile(
        "//! input other\n//! steps 4\n//! spill\nfn step(uv: vec2f) -> vec4f { return max(was(uv) * 0.98, vec4f(layer(uv).a) + step(0.5, uv.x) * 0.0); }\n\
         fn step2(uv: vec2f) -> vec4f { return state(uv) + was2(uv) * 0.5; }\n\
         fn paint(uv: vec2f) -> vec4f {\n\
           let a = curl(uv) + rot(1.0) * hash2(uv) + cells(uv).xy + cell;\n\
           let b = palette(a.x, vec3f(0.5), vec3f(0.5), vec3f(1.0), vec3f(0.0)) + hsv(a.y, 1.0, 1.0) + oklch(0.7, 0.1, 2.0) + hash3(uv);\n\
           let c = edge(uv) + depth(uv) + band(3) + fbm(uv) + fbm3(vec3f(uv, 1.0)) + noise3(vec3f(uv, time)) + hash(uv) + hash1(1.0);\n\
           let d = smin(circle(uv, 0.2), rect(uv, vec2f(0.1), 0.02), 0.1) + line(uv, vec2f(0.0), vec2f(1.0)) + spring(1.0) + remap(c, 0.0, 1.0, 0.0, 2.0) + ease_in(1.0) + ease_out(1.0) + ease_both(1.0);\n\
           let e = over(before(0.1, uv) + after(0.1, uv), behind(uv)) + soft(uv, 9.0) + soft_behind(uv, 9.0) + state2(uv) + layer_mirror(uv) + other_mirror(uv) + other_fit_mirror(uv) + layer_wrap(uv) + layer_hold(uv) + layer_wide(uv, dpdx(uv), dpdy(uv)) + other_wide(uv, uv, uv) + other_fit_wide(uv, uv, uv) + other(uv) + other_fit(uv);\n\
           return vec4f(lit(b, normal, vec3f(0.0, -1.0, 1.0)) * d + TAU * PI, lum(e.rgb));\n\
         }",
    )
    .unwrap();
    compile("//! input goal\n//! dots 90000 ink\n//! blend add\nfn scatter(dot: Dot) -> Dot { var d = dot; d.pos = mix(d.pos, flat_at(goal_spot(d.id)), progress); d.turn = turn(d.pick, d.pick) * TAU; return d; }").unwrap();
    compile("//! copies 12\n//! grid 64\nfn bend(uv: vec2f) -> vec3f { let a = uv.x * TAU + time; return vec3f(cos(a) * 300.0, (uv.y - 0.5) * size.y + copy * 40.0, sin(a) * 300.0); }\nfn paint(uv: vec2f) -> vec4f { let c = layer(uv); return vec4f(lit(c.rgb, normal, vec3f(1.0)), select(c.a * 0.3, c.a, front)); }").unwrap();
}

#[test]
fn only_the_pictures_whose_motion_is_read_are_measured() {
    let program = compile(
        "//! input clip\n//! input other\nfn step(uv: vec2f) -> vec4f { return was(uv - other_flow(uv)); }\n\
         fn paint(uv: vec2f) -> vec4f { return state(uv - flow(uv) - clip_fit_flow(uv)); }",
    )
    .unwrap();
    assert_eq!((program.step_moves, program.draw_moves), (0b100, 0b011));
    let still = compile("fn paint(uv: vec2f) -> vec4f { return layer(uv); }").unwrap();
    assert_eq!((still.step_moves, still.draw_moves), (0, 0));
}

#[test]
fn only_the_pictures_read_elsewhere_are_drawn_past_the_canvas() {
    let roams = |text: &str| compile(&format!("//! input clip\n{text}")).unwrap().roams;
    let paint = |body: &str| {
        roams(&format!(
            "fn paint(uv: vec2f) -> vec4f {{ return {body}; }}"
        ))
    };
    assert_eq!(
        paint("layer( uv ) + clip(uv) + soft(uv, 4.0)"),
        0,
        "in place"
    );
    assert_eq!(paint("layer(uv * 0.9) + clip(uv)"), 0b01);
    assert_eq!(paint("clip_fit(uv) + layer(uv)"), 0b10);
    assert_eq!(paint("layer_mirror(uv) + clip_mirror(uv)"), 0b11);
    assert_eq!(paint("from_shot(uv + 0.1) + to_shot(uv)"), 1 << 9);
    let helper = "fn at(uv: vec2f) -> vec4f { return layer(uv); }\nfn paint(uv: vec2f) -> vec4f { return at(uv * 2.0); }";
    assert_eq!(roams(helper), 1, "`uv` of a function of its own");
    assert_eq!(roams("fn scatter(d: Dot) -> Dot { return d; }"), 1);
}

#[test]
fn only_the_pictures_read_at_other_moments_are_kept() {
    let paint = |head: &str, body: &str| {
        compile(&format!(
            "//! input clip\n//! input other\n//! history {head}\nfn paint(uv: vec2f) -> vec4f {{ return {body}; }}"
        ))
    };
    let program = paint(
        "24 every 0.2 sharp",
        "before(1.0, uv) + other_after(0.5, uv)",
    )
    .unwrap();
    let (header, times) = (&program.header, &program.times);
    assert!(header.sharp && header.every == 0.2 && !header.shots);
    assert_eq!((times.back, times.ahead), (0b1, 0b100));
    let rings = times.rings(24);
    assert_eq!(
        (times.kept(24), rings[0].slots, rings[2].first),
        (48, 24, 24)
    );
    // Both ways and every named form read.
    let every = "after(0.1, uv) + clip_before(0.1, uv) + clip_after(0.1, uv) + clip_fit_before(0.1, uv) + clip_fit_after(0.1, uv)";
    assert!(paint("48", every).is_ok());
    let refused = paint(
        "48",
        &format!("{every} + before(0.1, uv) + other_before(0.1, uv)"),
    );
    let says = refused.unwrap_err().to_string();
    assert!(
        says.contains("240 frames (at most 192)") && says.contains("history 38"),
        "{says}"
    );
    assert_eq!(paint("24 evry 0.2", "layer(uv)").unwrap_err().line, Some(3));
    let stepped = compile("fn step(uv: vec2f) -> vec4f { return after(0.1, uv); }").unwrap_err();
    assert!(
        stepped.message.contains("`after` works in paint"),
        "{stepped}"
    );
}

#[test]
fn a_liquid_needs_only_its_push() {
    let program = compile("//! swirl 0.6\n//! drag 1\nfn force(uv: vec2f) -> vec2f { return curl(uv * 3.0) * 900.0; }").unwrap();
    assert!(program.has_force && program.has_step && !program.has_step2);
    compile("fn force(uv: vec2f) -> vec2f { return stream(uv) * -0.1; }\nfn wall(uv: vec2f) -> f32 { return layer(uv).a; }\nfn step(uv: vec2f) -> vec4f { return max(carried(uv) * 0.99, layer(uv)); }\nfn paint(uv: vec2f) -> vec4f { return state(uv); }").unwrap();
    compile("fn force(uv: vec2f) -> vec2f { return uv; }\nfn step(uv: vec2f) -> vec4f { return was(uv); }\nfn step2(uv: vec2f) -> vec4f { return was2(uv); }").unwrap_err();
}

#[test]
fn text_dots_know_their_word_line_and_copy() {
    let code = "//! dots letters\n//! copies 9\nfn scatter(d0: Dot) -> Dot { var d = d0; d.pos.z -= copy * 6.0 + d.word + d.line + d.index / d.total * d.wide.x; d.fade = 1.0 - copy / copies; return d; }";
    let program = compile(code).unwrap();
    assert_eq!(program.header.units, Some(crate::Units::Letters));
    // The letters' own atlas is no picture of the layer or its neighbors.
    assert_eq!(program.draw_reads & (1 << crate::binding::BEHIND), 0);
    assert_eq!(
        compile("//! dots sentences\nfn scatter(d: Dot) -> Dot { return d; }")
            .unwrap_err()
            .line,
        Some(1)
    );
    let flat = "//! dots words\nfn paint(uv: vec2f) -> vec4f { return layer(uv); }";
    assert!(compile(flat).unwrap_err().message.contains("scatter"));
}

#[test]
fn a_program_may_bring_its_own_helpers() {
    compile("const PI = 3.0;\nfn noise(p: vec2f) -> f32 { return fract(p.x); }\nfn paint(uv: vec2f) -> vec4f { return vec4f(fbm(uv) * PI + noise(uv)); }").unwrap();
}

#[test]
fn a_mistake_names_its_own_line() {
    let line = |code: &str| compile(code).unwrap_err().line;
    assert_eq!(
        line("fn paint(uv: vec2f) -> vec4f {\n  let a = nothing(uv);\n  return vec4f(a);\n}"),
        Some(2)
    );
    assert_eq!(
        line("//! param amount 0..1 = 4\nfn paint(uv: vec2f) -> vec4f { return vec4f(amount); }"),
        Some(1)
    );
    assert_eq!(
        line(
            "fn paint(uv: vec2f) -> vec4f { return vec4f(1.0); }\n@group(0) @binding(0) var a: sampler;"
        ),
        Some(2)
    );
    assert_eq!(
        line("fn paint(uv: vec2f) -> vec4f {\n  return vec4f(1.0) + vec3f(1.0);\n}"),
        Some(2)
    );
    let said = |code: &str| compile(code).unwrap_err().to_string();
    let other = said("//! input note\nfn paint(uv: vec2f) -> vec4f { return clip(uv); }");
    assert!(
        other.contains("read by its own name: `note(uv)`"),
        "{other}"
    );
    let call = said("fn paint(uv: vec2f) -> vec4f { return vec4f(over(0.2, 0.6, uv.x)); }");
    assert!(
        call.contains("kino's own: `over(top: vec4f, bottom: vec4f) -> vec4f`"),
        "{call}"
    );
    for (wrong, right) in [("hash", "hash31"), ("hash3", "hash33"), ("noise", "noise3")] {
        let call = said(&format!(
            "fn paint(uv: vec2f) -> vec4f {{ return vec4f(vec3f({wrong}(vec3f(uv, 1.0))), 1.0); }}"
        ));
        let hint = format!("for a vec3f: `{right}(p: vec3f)");
        assert!(call.contains(&hint), "{call}");
    }
    let shape = compile("fn paint(uv: vec3f) -> vec4f { return vec4f(1.0); }").unwrap_err();
    assert!(shape.message.contains("wrong shape"), "{shape}");
    assert!(
        compile("fn draw() {}")
            .unwrap_err()
            .message
            .contains("needs fn paint")
    );
}

#[test]
fn a_program_that_names_a_shot_is_a_transition() {
    for code in [
        "fn paint(uv: vec2f) -> vec4f {\n  return mix(from_shot(uv), to_shot(uv), progress);\n}",
        "//! dots 900\nfn scatter(d0: Dot) -> Dot { var d = d0; d.shot = progress; return d; }",
        "//! copies 2\n//! transition\nfn bend(uv: vec2f) -> vec3f { return flat_at(uv); }",
        "fn bend(uv: vec2f) -> vec3f { return flat_at(uv) + soft_to(uv, 4.0).rgb; }",
        "fn bend(uv: vec2f) -> vec3f { return flat_at(uv); }\nfn paint(uv: vec2f) -> vec4f { if (uv.x > progress) { discard; } return to_shot(uv); }",
        "fn step(uv: vec2f) -> vec4f { return was(uv) + from_shot(uv); }",
        "fn paint(uv: vec2f) -> vec4f { return from_shot_before(0.2, uv) + from_shot_after(0.2, uv) + to_shot_before(0.2, uv) + to_shot_after(0.2, uv); }",
    ] {
        let program = compile(code).unwrap_or_else(|e| panic!("{e}\n{code}"));
        assert!(program.header.shots, "{code}");
    }
    let plain = "// not from_shot\nfn paint(uv: vec2f) -> vec4f { return layer(uv); }";
    assert!(!compile(plain).unwrap().header.shots);
    let taken = "\nfn to_shot(uv: vec2f) -> vec4f { return vec4f(1.0); }\nfn paint(uv: vec2f) -> vec4f { return to_shot(uv); }";
    assert!(!compile(taken).unwrap().header.shots);
    let wrong =
        "fn paint(uv: vec2f) -> vec4f {\n  let a = from_shot(uv);\n  return a + to_shot(1.0);\n}";
    assert_eq!(compile(wrong).unwrap_err().line, Some(3));
}

#[test]
fn a_program_says_whether_what_is_under_it_can_show() {
    for (code, wanted) in [
        (
            "fn far(uv: vec2f) -> vec4f { return soft_behind(uv, 4.0); }\nfn paint(uv: vec2f) -> vec4f { return far(uv); }",
            true,
        ),
        (
            "fn paint(uv: vec2f) -> vec4f { return mix(from_shot(uv), to_shot(uv), progress); }",
            true,
        ),
        ("fn scatter(d: Dot) -> Dot { return d; }", true),
        (
            "//! keep layer\nfn scatter(d: Dot) -> Dot { return d; }",
            false,
        ),
        (
            "// not behind(uv)\nfn paint(uv: vec2f) -> vec4f { return vec4f(uv, 0.0, 1.0); }",
            false,
        ),
    ] {
        assert_eq!(compile(code).unwrap().header.see_through, wanted, "{code}");
    }
}

#[test]
fn an_endless_loop_is_given_an_end() {
    let program = compile("fn paint(uv: vec2f) -> vec4f { var a = 0.0; loop { a += 1.0; if (a < 0.0) { break; } } while (true) { a += 1.0; } return vec4f(a); }").unwrap();
    let counters = program
        .module
        .global_variables
        .iter()
        .filter(|(_, v)| v.name.as_deref() == Some("k_spent"))
        .count();
    assert_eq!(counters, 1);
}

#[test]
fn a_program_names_its_things_as_it_likes() {
    let own = "//! param from 0..1 = 0.5
//! param time 0..9 = 2
//! param round 0..9 = 3
//! param soft 0..9 = 3
//! input dot
//! input filter
//! data beat
struct Box { size: f32, from: vec2f }
struct Crowd { mod: f32 }
const move = 2.0; // move stays in a comment
const dt = 0.1;
var<private> K_ADD: f32;
fn front(a: f32) -> f32 { return a; }
fn mix(a: f32, b: f32) -> f32 { return a + b; }
fn hash3(p: vec3f) -> vec3f { return p; }
fn k_get(uv: vec2f) -> vec4f { return dot(uv) + filter(uv) + beat(0); }
fn paint(uv: vec2f) -> vec4f {
  let target = Box(from, uv);
  let c = Crowd(move);
  K_ADD += round(time) + round;
  return k_get(uv) * front(mix(target.size, c.mod)) + vec4f(hash3(vec3f(size, dt)), soft + K_ADD);
}";
    let program = compile(own).unwrap();
    let names: Vec<&str> = program.header.settings().map(|(_, name)| name).collect();
    assert_eq!(
        names,
        ["from", "time", "round", "soft", "dot", "filter", "beat"]
    );
    // Its own list is no beat of the music.
    assert!(!program.header.hears());
    for form in ["scatter", "fly"] {
        compile(&format!("struct Spot {{ dt: f32 }}\nconst dt = 1.0;\nfn {form}(d0: Dot) -> Dot {{ var d = d0; let set = Spot(dt); d.size = d.size * set.dt; return d; }}")).unwrap();
    }
    compile("fn surface(uv: vec2f) -> f32 { return uv.x; }\nfn block(a: f32) -> f32 { return a; }\nfn solid(p: vec3f) -> f32 { return block(surface(p.xy)); }").unwrap();

    // A message says the names as they are written, and what is meant where one was kino's.
    let said = |code: &str| compile(code).unwrap_err().to_string();
    let wrong = said(
        "const front = 2.0;\nfn paint(uv: vec2f) -> vec4f {\n  let from = select(1.0, 0.0, front);\n  return vec4f(from);\n}",
    );
    assert!(
        wrong.starts_with("line 3: ")
            && wrong.contains("`front` is this program's own here")
            && !wrong.contains("__"),
        "{wrong}"
    );
    // What cannot be told apart comes in one answer.
    let all = said(
        "//! param wet 0..1 = 0\n//! input to_shot_2\n//! data wet\nstruct Dot { a: f32 }\nfn scatter(d: Dot) -> Dot { return d; }",
    );
    for words in [
        "`to_shot_2`",
        "`wet` is the setting and the list",
        "`Dot` (line 4)",
    ] {
        assert!(all.contains(words), "{all}");
    }
}

#[test]
fn every_program_in_the_guide_compiles() {
    let guide = concat!(
        include_str!("../../../skills/kino/references/programs-more.md"),
        include_str!("../../../skills/kino/references/programs-3d.md"),
        include_str!("../../../skills/kino/references/programs-examples.md"),
        include_str!("../../../skills/kino/references/data-lists.md"),
        include_str!("../../../skills/kino/references/inside-a-shot.md"),
        include_str!("../../../skills/kino/references/drawn-places.md"),
        include_str!("../../../skills/kino/references/loops.md"),
        include_str!("../../../skills/kino/references/models.md")
    );
    let codes: Vec<&str> = guide
        .split("```wgsl\n")
        .skip(1)
        .filter_map(|rest| rest.split("```").next())
        .collect();
    assert!(!codes.is_empty());
    for code in codes {
        if let Err(e) = compile(code) {
            panic!("{e}\n{code}");
        }
    }
}

#[test]
fn work_that_would_hang_the_gpu_is_refused() {
    let mut doubling = String::from("fn a0(x: f32) -> f32 { return sin(x); }\n");
    for i in 1..30 {
        let p = i - 1;
        doubling += &format!("fn a{i}(x: f32) -> f32 {{ return a{p}(x) + a{p}(x + 1.0); }}\n");
    }
    doubling += "fn paint(uv: vec2f) -> vec4f { return vec4f(a29(uv.x)); }";
    let paint = "fn paint(uv: vec2f) -> vec4f { return layer(uv); }";
    for (code, says) in [
        (doubling, "operations"),
        (
            "//! grid 512\n//! copies 2000\nfn bend(uv: vec2f) -> vec3f { return flat_at(uv); }"
                .into(),
            "corners",
        ),
        (
            format!("//! steps 32\n//! rate 120\n{paint}"),
            "times a second",
        ),
        (format!("override k: f32;\n{paint}"), "override"),
    ] {
        let refused = compile(&code).expect_err(says).to_string();
        assert!(refused.contains(says), "{refused}");
    }
}

#[test]
fn dots_that_remember_compile_in_every_form_and_say_what_they_cannot_do() {
    let fly = "//! dots 500 ink\n//! copies 3\n//! solid 0.9\n//! walls -200 200\nfn fly(d0: Dot) -> Dot {\n  var d = d0;\n  if (d.age == 0.0) { d.vel = (d.pick - 0.5) * 90.0; d.spin.z = 2.0; }\n  let near = crowd(d, 40.0);\n  d.vel += near.push * 40.0 * dt + (near.pos - d.pos) * near.count + near.vel * was(uv_of(d.pos)).x;\n  d.mem.x += dt;\n  return d;\n}";
    let program = compile(fly).unwrap();
    assert!(program.has_fly && program.has_scatter && program.crowds && !program.has_step);
    let bumps = program.header.bumps;
    assert_eq!(bumps.floor, crate::Edge::Scene, "solid dots have a floor");
    assert_eq!(bumps.walls, crate::Edge::At([-200.0, 200.0]));
    let past = 1 << crate::binding::LAYER;
    assert_ne!(program.step_reads & past, 0, "a new dot reads its color");
    // A liquid carries text dots, and `scatter` decides how they look.
    let carried = compile("//! dots letters\nfn force(uv: vec2f) -> vec2f { return uv; }\nfn fly(d0: Dot) -> Dot { var d = d0; d.vel = vec3f(stream(uv_of(d.pos)), 0.0); return d; }\nfn scatter(d0: Dot) -> Dot { var d = d0; d.fade = 1.0 - d.age; return d; }").unwrap();
    assert!(carried.has_force && carried.has_fly && !carried.crowds);
    let rock =
        "//! dots letters\n//! solid on rock\n//! input rock\nfn fly(d: Dot) -> Dot { return d; }";
    let bumps = compile(rock).unwrap().header.bumps;
    assert_eq!((bumps.on, bumps.solid), (Some(0), 1.0));
    let still = "fn scatter(d0: Dot) -> Dot { var d = d0; let dt = 2.0; d.size *= dt; return d; }";
    assert!(!compile(still).unwrap().has_fly);

    let fall = "fn fly(d: Dot) -> Dot { return d; }";
    let look = "fn fly(d: Dot) -> Dot { let c = crowd(d, 9.0); return d; }";
    for (code, says) in [
        (
            "//! floor 90\nfn scatter(d: Dot) -> Dot { return d; }".to_string(),
            "fn fly",
        ),
        (format!("//! dots 200001\n{fall}"), "200000"),
        (format!("//! dots 60001\n//! solid 1\n{fall}"), "60000"),
        (format!("//! dots 60001\n{look}"), "60000"),
        (
            rock.replace("on rock", "on hill"),
            "line 2: `solid on` names an input",
        ),
        (
            rock.replace("solid on", "solid 0 on"),
            "are solid themselves",
        ),
        (
            rock.replace("dots letters", "dots 90"),
            "`//! dots letters`",
        ),
        (format!("//! walls 5 -5\n{fall}"), "left one first"),
        (
            format!("{fall}\nfn paint(uv: vec2f) -> vec4f {{ return layer(uv); }}"),
            "d.color",
        ),
        (
            format!(
                "{fall}\nfn scatter(d0: Dot) -> Dot {{ var d = d0; d.size += crowd(d, 9.0).count; return d; }}"
            ),
            "d.mem",
        ),
        (
            "fn fly(d: Dot) -> Dot { return Dot(before(0.1, d.home)); }".to_string(),
            "",
        ),
        (
            "fn scatter(d0: Dot) -> Dot { var d = d0; d.vel.x = 1.0; return d; }".to_string(),
            "fn fly",
        ),
    ] {
        let message = compile(&code).unwrap_err().message;
        assert!(message.contains(says), "{code}: {message}");
    }
}

#[test]
fn reduced_motion_runs_only_the_still_and_never_the_music() {
    let code = "fn step(uv: vec2f) -> vec4f { return was(uv) + bass; }\nfn still(uv: vec2f) -> vec4f { return layer(uv); }";
    let whole = compile(code).unwrap();
    assert!(whole.has_step && whole.header.hears_sound && whole.header.draws_still);
    let held = compile(&still_code(code)).unwrap();
    assert!(!held.has_step && !held.header.hears());
    assert_eq!(held.draw_reads & binding::STATES, 0);
    compile(DISSOLVE).unwrap();
    let pile = "//! solid 0.9\n//! sun 1 0 1\n//! shutter 180\nfn fly(d0: Dot) -> Dot { var d = d0; d.vel += crowd(d, 9.0).push * dt; return d; }\nfn still(uv: vec2f) -> vec4f { return layer(uv); }";
    let held = compile(&still_code(pile)).unwrap();
    assert!(!held.has_fly && !held.crowds && !held.header.bumps.any());
    let half = "//! still 0.25\nfn paint(uv: vec2f) -> vec4f { return layer(uv) * beat; }";
    assert_eq!(compile(half).unwrap().header.still, Some(0.25));
    assert!(!compile(&still_code(half)).unwrap().header.hears());
    for (code, says) in [
        (
            "fn step(uv: vec2f) -> vec4f { return was(uv); }\nfn still(uv: vec2f) -> vec4f { return state(uv); }",
            "no `step` runs",
        ),
        (
            "fn paint(uv: vec2f) -> vec4f { return layer(uv); }\nfn still(x: f32) -> f32 { return x; }",
            "fn still(uv: vec2f)",
        ),
        (
            "//! still 0.5\nfn paint(uv: vec2f) -> vec4f { return from_shot(uv); }",
            "stop halfway",
        ),
        (
            "//! still 2\nfn paint(uv: vec2f) -> vec4f { return layer(uv); }",
            "still",
        ),
    ] {
        let refused = compile(code).expect_err(says).to_string();
        assert!(refused.contains(says), "{refused}");
    }
}

#[test]
fn light_focus_and_shutter_lines_fit_every_kind_of_3d_program() {
    let dots = "fn scatter(dot: Dot) -> Dot { var d = dot; d.color = vec4f(shade(d.color.rgb, vec3f(0.0, 0.0, 1.0), 0.5), 1.0); return d; }";
    let kinds = [
        ("", dots),
        ("//! dots letters\n", dots),
        (
            "",
            "fn fly(dot: Dot) -> Dot { var d = dot; d.vel.y += 9.0 * dt; return d; }",
        ),
        (
            "//! dots words\n",
            "fn fly(dot: Dot) -> Dot { return dot; }",
        ),
        ("", "fn bend(uv: vec2f) -> vec3f { return flat_at(uv); }"),
        (
            "",
            "fn bend(uv: vec2f) -> vec3f { return flat_at(uv); }\nfn paint(uv: vec2f) -> vec4f { return vec4f(shade(layer(uv).rgb, normal, 0.2), 1.0); }",
        ),
    ];
    let lines = [
        "//! sun 1 -1 1\n",
        "//! shadow 0.6 0.2\n",
        "//! focus 0 0.5\n",
        "//! shutter 180\n",
        "//! shadow 0.5\n//! focus 40 1\n//! shutter 360\n//! blend add\n",
    ];
    for (head, body) in kinds {
        for line in lines {
            compile(&format!("{line}{head}{body}"))
                .unwrap_or_else(|e| panic!("{line}{head}{body}\n{e}"));
        }
    }
    let ball = compile(&format!("//! ball\n//! shadow 0.7\n//! focus 0 1\n{dots}")).unwrap();
    assert_eq!(ball.header.light.ball, Some(0.4));

    let refused = |code: &str| compile(code).unwrap_err().to_string();
    assert!(refused(&format!("//! sun 0 -1 0\n{dots}")).contains("in front"));
    assert!(refused(&format!("//! focus 0\n{dots}")).contains("focus"));
    assert!(refused(&format!("//! ball\n//! dots letters\n{dots}")).contains("stay flat"));
    let flat = "//! shadow 0.5\nfn paint(uv: vec2f) -> vec4f { return layer(uv); }";
    assert!(refused(flat).contains("dots, surfaces"));
}

#[test]
fn a_painted_picture_opens_its_shutter_and_a_simulation_does_not() {
    let paint = "var<private> glow = 0.5;\nvar<private> path: array<vec2f, 3>;\nfn paint(uv: vec2f) -> vec4f { glow += time; path[1] += uv; return vec4f(path[1], glow, progress); }";
    let open = |line: &str, rest: &str| compile(&format!("//! shutter {line}\n{rest}"));
    let half = open("0.5", paint).unwrap().header;
    assert_eq!((half.open, half.light.looks), (180.0, 12));
    let degrees = open("90 24", paint).unwrap().header;
    assert_eq!((degrees.open, degrees.light.looks), (90.0, 24));
    // The dots of a 3D program are blurred where they are drawn, as before.
    let dots = open("0.5", "fn scatter(d: Dot) -> Dot { return d; }")
        .unwrap()
        .header;
    assert_eq!((dots.open, dots.light.shutter), (0.0, 180.0));
    let step = "fn step(uv: vec2f) -> vec4f { return was(uv) + time; }";
    open(
        "0.5",
        &format!("{step}\nfn paint(uv: vec2f) -> vec4f {{ return state(uv); }}"),
    )
    .unwrap();
    let refused = open("0.5", step).unwrap_err();
    assert!(
        refused.message.contains("write a `paint` too"),
        "{}",
        refused.message
    );
    assert!(open("0.5 40", paint).is_err());
    let still = open("0.5", &format!("//! still 0.5\n{paint}")).unwrap();
    assert_eq!(still.header.open, 180.0);
}

#[test]
fn a_program_asks_for_the_boxes_of_words_and_letters() {
    use crate::Units::{Letters, Lines, Words};
    let paint = |body: &str| {
        compile(&format!(
            "//! input note\n//! data bites\nfn paint(uv: vec2f) -> vec4f {{ {body} }}"
        ))
    };
    let both = paint(
        "var on = bites(0); for (var i = 0; i < note_words(); i++) { let b = note_word(i); on += vec4f(b.mid, b.half) * b.shown; } return on + layer_letter(0).line + f32(note_lines());",
    )
    .unwrap();
    let boxes = [(None, Letters), (Some(0), Words), (Some(0), Lines)];
    assert_eq!(both.header.boxes, boxes);
    assert_ne!(both.draw_reads & (1 << binding::ROWS), 0);
    // Reading words alone needs no picture of the text.
    assert_eq!(both.draw_reads & (1 << binding::input(0)), 0);
    assert!(paint("return note(uv);").unwrap().header.boxes.is_empty());
    // A function or a `Box` of the program's own stays its own.
    let own = "struct Box { a: f32 }\nfn layer_word(i: i32) -> f32 { return 1.0; }\nfn paint(uv: vec2f) -> vec4f { return vec4f(layer_word(0)); }";
    assert!(compile(own).unwrap().header.boxes.is_empty());
    let clash = own
        .replace("fn layer_word", "fn other")
        .replace("(0));", "(0).mid.x);");
    compile(&clash).unwrap();
}

#[test]
fn a_program_reads_a_list_by_row_and_by_time() {
    let code = "//! data bites\nfn paint(uv: vec2f) -> vec4f {\n  var sum = vec4f(0.0);\n  for (var i = 0; i < bites_len(); i++) { sum += bites(i) * f32(i); }\n  return sum + bites_at(AT + time);\n}";
    let program = compile(code).unwrap();
    assert_eq!(program.header.data, ["bites"]);
    assert_ne!(program.draw_reads & (1 << binding::ROWS), 0);
    // A simulation and dots read one too.
    compile("//! data path\nfn step(uv: vec2f) -> vec4f { return was(uv) + path_at(time); }")
        .unwrap();
    compile("//! data path\nfn fly(d0: Dot) -> Dot { var d = d0; d.pos.x = path(i32(d.index)).x; return d; }").unwrap();
    // The second it starts at is there with or without a list, and a name of the program's own wins.
    compile("fn paint(uv: vec2f) -> vec4f { return vec4f(sin(AT + time)); }").unwrap();
    compile("const AT = 2.0;\nfn paint(uv: vec2f) -> vec4f { return vec4f(AT); }").unwrap();
    let clash = format!("{code}\nfn bites_len2() {{}}\nconst bites = 1.0;");
    assert!(compile(&clash).unwrap_err().message.contains("`bites`"));
    let many = "//! data a\n//! data b\n//! data c\n//! data d\n//! data e\n";
    assert!(
        compile(&format!("{many}{code}"))
            .unwrap_err()
            .message
            .contains("at most 4")
    );
}

#[test]
fn a_program_reads_a_3d_object_in_every_form() {
    let place = compile("//! model bust\n//! model skull\nfn solid(p: vec3f) -> f32 { let q = p - vec3f(960.0, 540.0, 900.0); return mix(bust_solid(q, 700.0), skull_solid(q, bust_half(700.0).y), progress); }\nfn skin(p: vec3f, n: vec3f) -> vec4f { return vec4f(bust_color(p, 700.0), 0.5); }").unwrap();
    assert_eq!(place.header.models, ["bust", "skull"]);
    let all = (1 << binding::MODEL_FAR) | (1 << binding::MODEL_COLOR) | (1 << binding::MODEL_ROWS);
    assert_eq!(place.draw_reads & all, all);
    let dots = "var d = dot; d.pos = bust_spot(d.id, 700.0) + bust_spot_normal(d.id); d.color = vec4f(bust_spot_color(d.id), 1.0); return d; }";
    for code in [
        format!("fn scatter(dot: Dot) -> Dot {{ {dots}"),
        format!("fn fly(dot: Dot) -> Dot {{ {dots}"),
        "fn bend(uv: vec2f) -> vec3f { return bust_spot(uv.x, 700.0); }".into(),
        "fn paint(uv: vec2f) -> vec4f { return vec4f(bust_color(vec3f(uv, 0.0), 1.0), bust_solid(vec3f(uv, 0.0), 1.0)); }".into(),
        "fn step(uv: vec2f) -> vec4f { return was(uv) + bust_solid(vec3f(uv, 0.0), 1.0); }".into(),
    ] {
        compile(&format!("//! model bust\n{code}")).unwrap();
    }
    let refused = |code: &str| compile(code).unwrap_err().message;
    let paint = "fn paint(uv: vec2f) -> vec4f { return vec4f(bust_shape(uv)); }";
    assert!(refused(&format!("//! model bust\n{paint}")).contains("_solid(p, tall)"));
    assert!(
        refused(&format!("//! model bust\n//! input bust\n{paint}"))
            .contains("`bust` is the input and the model")
    );
    let many = "//! model a\n//! model b\n//! model c\n//! model d\n//! model e\n";
    assert!(refused(&format!("{many}{paint}")).contains("at most 4"));
}

#[test]
fn a_place_with_depth_needs_only_solid() {
    let bare = compile(
        "fn solid(p: vec3f) -> f32 { return ball(p - vec3f(960.0, 540.0, 400.0), 200.0); }",
    )
    .unwrap();
    assert!(bare.header.world && bare.header.see_through && !bare.has_bend);
    let edge = 1 << binding::EDGE;
    assert_eq!(
        bare.draw_reads & edge,
        0,
        "nothing reads the layer's outline"
    );

    let all = compile(
        "//! sun -1 -0.4 1 #ffd2a0\n//! shadow 0.8 0.5\n//! far 9000\n//! haze 4000\n//! stride 0.6\n//! param tall 10..400 = 90\n\
         fn solid(p: vec3f) -> f32 {\n\
           let q = every(p, vec3f(300.0, 0.0, 300.0)) + cell_of(p, vec3f(300.0, 0.0, 300.0)).x * 0.0;\n\
           let a = smin(block(q, vec3f(40.0, tall, 40.0), 4.0), post(q, 30.0, tall), 12.0);\n\
           return min(min(a, ring(q, 90.0, 9.0)), min(rod(p, vec3f(0.0), vec3f(1.0), 3.0), min(letters(p, 80.0), 900.0 - p.y)));\n\
         }\n\
         fn skin(p: vec3f, n: vec3f) -> vec4f { return vec4f(palette(p.x, n, n, n, n), 0.5); }\n\
         fn sky(dir: vec3f) -> vec4f { return vec4f(0.4, 0.6, 0.9 + dir.y, 1.0); }\n\
         fn air(p: vec3f) -> vec4f { return vec4f(1.0, 0.9, 0.7, 0.05 * sunlit(p)); }\n\
         fn sun() -> vec3f { return vec3f(cos(time), -1.0, 0.2); }\n\
         fn look(s: Spot) -> vec4f { return mix(daylight(s), vec4f(0.0, 0.0, 0.0, 1.0), outline(6.0) * sees(s.pos, to_sun())); }",
    )
    .unwrap();
    assert_ne!(all.draw_reads & edge, 0);
    let far = all.header.far.unwrap();
    assert_eq!((far.end, far.haze, far.stride), (9_000.0, 4_000.0, 0.6));
    // Its own state can shape the ground.
    compile("fn step(uv: vec2f) -> vec4f { return was(uv) * 0.9; }\nfn solid(p: vec3f) -> f32 { return 800.0 - state(p.xz / 4000.0).x * 90.0 - p.y; }").unwrap();

    let solid = "fn solid(p: vec3f) -> f32 { return p.y; }";
    let refused = |code: &str| compile(code).unwrap_err().to_string();
    assert!(refused(&format!("//! ball 0.5\n{solid}")).contains("dots and surfaces"));
    assert!(
        refused("//! haze 90\nfn paint(uv: vec2f) -> vec4f { return layer(uv); }")
            .contains("fn solid")
    );
    assert!(refused("fn solid(p: vec2f) -> f32 { return p.y; }").contains("fn sky(dir: vec3f)"));
    // Beside `paint` it is a function of the program's own.
    let own = compile("fn solid(a: f32) -> f32 { return a; }\nfn paint(uv: vec2f) -> vec4f { return layer(uv) * solid(0.5); }").unwrap();
    assert!(!own.header.world);
}
