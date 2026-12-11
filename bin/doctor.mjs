// `kino doctor`: checks every prerequisite kino needs (Node.js 22+, FFmpeg 5.1+ with scdet and
// signalstats filters, ffprobe, optional Gifski, installed agent apps and their sign-in status,
// skill copy freshness, and whether kino is running). Read-only: changes nothing and reads no
// agent credential or token files.
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { createReady } from "../backend/agent/ready.mjs";
import { staleSkillNote } from "../backend/agent/skill-copy.mjs";

const MIN_NODE_MAJOR = 22;

function nodeMajor(version) {
  const major = Number(String(version ?? "").replace(/^v/, "").split(".")[0]);
  return Number.isFinite(major) ? major : 0;
}

/** Runs every prerequisite check and returns a structured report. Options are injectable for tests. */
export async function runDoctorChecks({
  nodeVersion = process.versions.node,
  env = process.env,
  ready: injectedReady = null,
  staleNote = null,
} = {}) {
  let tempDir = null;
  let ready = injectedReady;
  try {
    if (!ready) {
      tempDir = await mkdtemp(path.join(tmpdir(), "kino-doctor-"));
      ready = createReady({ directory: tempDir, env });
    }
    const [agents, tools] = await Promise.all([
      ready.all({ fresh: true }),
      ready.tools({ fresh: true }),
    ]);

    const major = nodeMajor(nodeVersion);
    const node = {
      ok: major >= MIN_NODE_MAJOR,
      version: String(nodeVersion).replace(/^v/, ""),
      required: `${MIN_NODE_MAJOR}+`,
    };

    const installed = agents.filter((entry) => entry.state !== "missing");
    const readyAgents = installed.filter((entry) => entry.state === "ready" || entry.state === "unknown");
    const signedOutAgents = installed.filter((entry) => entry.state === "signed-out");
    const agentSummary = {
      ok: readyAgents.length > 0,
      installed: installed.length,
      ready: readyAgents.length,
      signedOut: signedOutAgents.length,
      apps: agents.map(({ kind, label, state, version, signIn, installUrl }) => ({
        kind, label, state, version, signIn, installUrl,
      })),
    };

    const skillWarning = staleNote !== null ? staleNote : staleSkillNote({ home: env.HOME });
    const ffmpegOk = Boolean(tools?.ffmpeg?.ok);
    const ffprobeOk = Boolean(tools?.ffprobe?.ok);
    const ok = node.ok && ffmpegOk && ffprobeOk && agentSummary.ok;

    return {
      ok,
      node,
      agents: agentSummary,
      tools,
      skill: { ok: !skillWarning, warning: skillWarning || "" },
    };
  } finally {
    if (tempDir) await rm(tempDir, { recursive: true, force: true }).catch(() => {});
  }
}

/** Formats a doctor report into plain, beginner-friendly terminal lines. */
export function formatDoctorReport(report) {
  const lines = [];
  const platform = report.tools?.platform || process.platform;
  const mac = platform === "darwin";

  lines.push("kino doctor: checking your setup");
  lines.push("");

  // 1. Node.js
  if (report.node.ok) {
    lines.push(`  ✓ Node.js ${report.node.version}`);
  } else {
    lines.push(`  ✗ Node.js ${report.node.version} (kino needs Node.js ${report.node.required})`);
  }

  // 2. FFmpeg & FFprobe
  const ff = report.tools?.ffmpeg;
  if (ff?.ok) {
    lines.push(`  ✓ FFmpeg ${ff.version || ""}`.trimEnd());
  } else if (ff?.installed) {
    const fix = mac ? "brew upgrade ffmpeg" : "upgrade to FFmpeg 5.1+";
    lines.push(`  ✗ FFmpeg ${ff.version || ""} needs an update (${(ff.missingFilters ?? []).join(", ") || "5.1+"}) -> run: ${fix}`);
  } else {
    const fix = mac ? "brew install ffmpeg" : "install FFmpeg 5.1+";
    lines.push(`  ✗ FFmpeg is missing (needed for video import and export) -> run: ${fix}`);
  }

  const probe = report.tools?.ffprobe;
  if (probe?.ok) {
    lines.push(`  ✓ ffprobe ${probe.version || ""}`.trimEnd());
  } else {
    lines.push(`  ✗ ffprobe is missing (included with FFmpeg)`);
  }

  // 3. Gifski (optional)
  const gifski = report.tools?.gifski;
  if (gifski?.ok) {
    lines.push(`  ✓ Gifski ${gifski.version || ""}`.trimEnd());
  } else {
    const hint = mac ? "run: brew install gifski" : "install gifski";
    lines.push(`  ! Gifski is not installed (optional, needed for GIF export; ${hint})`);
  }

  // 4. Agent apps
  lines.push("");
  lines.push("Agent apps:");
  for (const app of report.agents.apps) {
    if (app.state === "ready") {
      lines.push(`  ✓ ${app.label}${app.version ? ` ${app.version}` : ""} (signed in)`);
    } else if (app.state === "signed-out") {
      lines.push(`  ✗ ${app.label}${app.version ? ` ${app.version}` : ""} is signed out -> run: ${app.signIn}`);
    } else if (app.state === "unknown") {
      lines.push(`  ✓ ${app.label}${app.version ? ` ${app.version}` : ""} (installed; sign-in status could not be verified)`);
    } else {
      lines.push(`  - ${app.label} not installed (${app.installUrl})`);
    }
  }

  if (report.skill?.warning) {
    lines.push("");
    lines.push(`  ! ${report.skill.warning}`);
  }

  lines.push("");
  if (report.ok) {
    lines.push("Everything required is ready. Open kino and describe your video.");
  } else {
    const nextSteps = [];
    if (!report.node.ok) nextSteps.push(`install Node.js ${report.node.required}`);
    if (!ff?.ok) nextSteps.push(mac ? (ff?.installed ? "run brew upgrade ffmpeg" : "run brew install ffmpeg") : "install FFmpeg 5.1+");
    if (!report.agents.ok) {
      if (report.agents.signedOut > 0) {
        const target = report.agents.apps.find((app) => app.state === "signed-out");
        nextSteps.push(`sign in to ${target.label} with: ${target.signIn}`);
      } else {
        nextSteps.push("install Claude Code, Codex, or Antigravity (or connect an MCP agent in Settings)");
      }
    }
    lines.push(`Action needed: ${nextSteps.join("; ")}.`);
  }

  return lines.join("\n");
}

export async function runDoctor(argv = []) {
  const json = argv.includes("--json");
  const report = await runDoctorChecks();
  if (json) console.log(JSON.stringify(report, null, 2));
  else console.log(formatDoctorReport(report));
  if (!report.ok) process.exitCode = 1;
}
