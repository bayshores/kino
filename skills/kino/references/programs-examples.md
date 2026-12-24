# GPU programs: whole examples

Read [programs](programs.md) first. Take a technique from these, not the look: write what this film is about.
One program that is a whole film, and starts again without a jump: [loops](loops.md).

Datamosh, the last shot dragged in blocks by this one's motion (`inputs:{"old":"L2"}`):

```wgsl
//! input old
//! scale 1
//! rate 30
fn step(uv: vec2f) -> vec4f {
  if (time < 0.02) { return old(uv); }
  let block = (floor(uv * size / 24.0) + 0.5) * 24.0 / size;
  return was(uv - flow(block));
}
```

Glass that bends what is behind the letters:

```wgsl
fn paint(uv: vec2f) -> vec4f {
  let e = 6.0 / size;
  let n = vec2f(edge(uv + vec2f(e.x, 0.0)) - edge(uv - vec2f(e.x, 0.0)), edge(uv + vec2f(0.0, e.y)) - edge(uv - vec2f(0.0, e.y))) / 12.0;
  let rim = smoothstep(-40.0, 0.0, edge(uv));
  let push = n * rim * 60.0 / size;
  let c = vec3f(behind(uv - push).r, behind(uv - push * 1.15).g, behind(uv - push * 1.3).b);
  return vec4f(c + rim * rim * 0.25, layer(uv).a);
}
```

A word turning into another layer's shape, dot by dot (`inputs:{"next":"L4"}`):

```wgsl
//! input next
//! dots 30000 ink
fn scatter(d0: Dot) -> Dot {
  var d = d0;
  let t = ease_both(progress * 1.6 - d.pick.x * 0.6);
  let goal = vec3f((next_spot(d.id) - 0.5) * size, 0.0);
  let mid = vec3f(curl(d.home * 3.0 + time * 0.2) * 260.0, (d.pick.y - 0.5) * 900.0);
  d.pos = mix(d.pos, goal, t) + mid * sin(t * PI);
  return d;
}
```

Something that grows, read back as light and height:

```wgsl
//! spill
//! steps 6
//! param feed 0.02..0.06 = 0.037
fn step(uv: vec2f) -> vec4f {
  let s = was(uv);
  let x = vec2f(cell.x, 0.0);
  let y = vec2f(0.0, cell.y);
  let around = (was(uv + x) + was(uv - x) + was(uv + y) + was(uv - y)) * 0.25 - s;
  let a = 1.0 - s.x;
  let eat = a * s.y * s.y;
  let seeded = layer(uv).a * step(0.8, hash(floor(uv * size / 14.0))) * (1.0 - s.a);
  return vec4f(s.x + 0.8 * around.x + eat - feed * s.x, clamp(s.y + 0.4 * around.y + eat - (feed + 0.06) * s.y + seeded, 0.0, 1.0), 0.0, 1.0);
}
fn paint(uv: vec2f) -> vec4f { return vec4f(vec3f(state(uv).y * 3.0), 1.0); }
```

## Music

A receipt that says a program "hears nothing" means the scene has no sound; "no beat to follow" means
run `detect_beats` on the song or set the project's rhythm.

A word that hangs heavier where the song is heavy, and tears into strips on a hit:

```wgsl
//! spill
fn paint(uv: vec2f) -> vec4f {
  let x = clamp(uv.x, 0.0, 0.999) * 7.0;
  let weight = mix(band(i32(x)), band(i32(x) + 1), ease_both(fract(x)));
  let p = vec2f(uv.x, uv.y / (1.0 + weight * 0.8 + bass * 0.3 * sin(uv.x * PI)));
  let strip = hash(vec2f(floor(p.y * 9.0), beats)) - 0.5;
  return layer(p + vec2f(strip * hit * 0.12, 0.0));
}
```
