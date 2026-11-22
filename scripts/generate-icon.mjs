// Builds kino's app icon: the rendered art (assets/kino-icon-art.png, made by scripts/icon-art.py
// in Blender) on the dark macOS icon shape. Writes assets/kino-icon.png (1024 px) and the Mac
// assets/kino-icon.icns. Smaller sizes are scaled down from the 1024 px picture with sips, whose
// filter keeps the chrome clean at 16 and 32 px. Needs macOS (sips, iconutil).
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { spawn } from "node:child_process";
import { Resvg } from "@resvg/resvg-js";

const root = fileURLToPath(new URL("../", import.meta.url));
if (process.platform !== "darwin") throw new Error("Generating the Mac .icns file requires macOS sips and iconutil.");

function run(command, args) {
  return new Promise((resolve, reject) => {
    const child = spawn(command, args, { stdio: ["ignore", "ignore", "inherit"] });
    child.once("error", reject);
    child.once("close", (code) => code === 0 ? resolve() : reject(new Error(`${command} exited with ${code}.`)));
  });
}

// The macOS icon shape: an 824 px superellipse centered on the 1024 px canvas (Apple's grid).
function squircle(x = 100, y = 100, size = 824, exponent = 5, steps = 360) {
  const half = size / 2, round = (n) => Math.round(n * 100) / 100;
  let d = "";
  for (let i = 0; i < steps; i++) {
    const t = (i / steps) * Math.PI * 2, c = Math.cos(t), s = Math.sin(t);
    const px = x + half + half * Math.sign(c) * Math.abs(c) ** (2 / exponent);
    const py = y + half + half * Math.sign(s) * Math.abs(s) ** (2 / exponent);
    d += `${i ? "L" : "M"}${round(px)} ${round(py)}`;
  }
  return `${d}Z`;
}

// The shape: a soft drop shadow, a near-black gradient, a faint light from the top, fine grain
// (it keeps the gradient from banding) and a hairline highlight on the top edge.
function iconSvg(artBase64) {
  const shape = squircle();
  return `<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="1024" height="1024" viewBox="0 0 1024 1024">
<defs>
  <filter id="shadow" x="-20%" y="-20%" width="140%" height="140%"><feGaussianBlur stdDeviation="14"/></filter>
  <filter id="grain" x="0" y="0" width="100%" height="100%">
    <feTurbulence type="fractalNoise" baseFrequency="0.85" numOctaves="2" seed="7"/>
    <feColorMatrix values="0 0 0 0 0.5  0 0 0 0 0.5  0 0 0 0 0.5  0 0 0 0.9 -0.2"/>
  </filter>
  <linearGradient id="fill" x1="0" y1="100" x2="0" y2="924" gradientUnits="userSpaceOnUse">
    <stop stop-color="#232321"/><stop offset="1" stop-color="#0a0a09"/>
  </linearGradient>
  <radialGradient id="light" cx="512" cy="140" r="640" gradientUnits="userSpaceOnUse">
    <stop stop-color="#fff" stop-opacity="0.07"/><stop offset="1" stop-color="#fff" stop-opacity="0"/>
  </radialGradient>
  <linearGradient id="edge" x1="0" y1="100" x2="0" y2="924" gradientUnits="userSpaceOnUse">
    <stop stop-color="#fff" stop-opacity="0.18"/><stop offset="0.3" stop-color="#fff" stop-opacity="0"/>
    <stop offset="1" stop-color="#fff" stop-opacity="0.05"/>
  </linearGradient>
  <clipPath id="shape"><path d="${shape}"/></clipPath>
</defs>
<path d="${shape}" fill="#000" opacity="0.3" transform="translate(0 12)" filter="url(#shadow)"/>
<path d="${shape}" fill="url(#fill)"/>
<g clip-path="url(#shape)">
  <rect x="100" y="100" width="824" height="824" fill="url(#light)"/>
  <rect x="100" y="100" width="824" height="824" filter="url(#grain)" opacity="0.05"/>
  <image x="0" y="0" width="1024" height="1024" xlink:href="data:image/png;base64,${artBase64}"/>
</g>
<path d="${shape}" fill="none" stroke="url(#edge)" stroke-width="3"/>
</svg>`;
}

const art = await readFile(path.join(root, "assets/kino-icon-art.png"));
const master = path.join(root, "assets/kino-icon.png");
await writeFile(master, new Resvg(iconSvg(art.toString("base64"))).render().asPng());

const temporary = await mkdtemp(path.join(os.tmpdir(), "kino-icon-"));
try {
  const iconset = path.join(temporary, "kino.iconset");
  await mkdir(iconset);
  for (const size of [16, 32, 128, 256, 512]) {
    for (const density of [1, 2]) {
      const pixels = String(size * density);
      const file = path.join(iconset, `icon_${size}x${size}${density === 2 ? "@2x" : ""}.png`);
      await run("/usr/bin/sips", ["-z", pixels, pixels, master, "--out", file]);
    }
  }
  const destination = path.join(root, "assets/kino-icon.icns");
  await run("/usr/bin/iconutil", ["-c", "icns", iconset, "-o", destination]);
  console.log(`Generated ${path.relative(root, master)} and ${path.relative(root, destination)} from assets/kino-icon-art.png.`);
} finally {
  await rm(temporary, { recursive: true, force: true });
}
