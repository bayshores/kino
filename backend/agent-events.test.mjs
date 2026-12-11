// The dashboard's event list survives a restart: a new store (a restarted server) that records
// an event before anything read the list still returns the saved older events, so the
// dashboard can say which agent made an older turn.
import assert from "node:assert/strict";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { createAgentStateStore } from "./agent/state.mjs";

test("events recorded before a restart are still listed after one, before and after a new event", async () => {
  const dataRoot = await mkdtemp(path.join(tmpdir(), "kino-events-"));
  try {
    const first = createAgentStateStore(dataRoot);
    await first.record("p1", { verb: "edit", agent: { id: "a1", name: "Nova" }, turn: "T1" });
    await first.record("p1", { verb: "look", agent: { id: "a1", name: "Nova" }, turn: "T1" });

    const restarted = createAgentStateStore(dataRoot);
    await restarted.record("p1", { verb: "edit", agent: { id: "a1", name: "Juno" }, turn: "T2" });
    const list = await restarted.events("p1");
    assert.deepEqual(list.map((event) => `${event.turn} ${event.verb} ${event.agent.name}`), ["T1 edit Nova", "T1 look Nova", "T2 edit Juno"]);
  } finally {
    await rm(dataRoot, { recursive: true, force: true });
  }
});

test("an event log over 4,000 lines is cut to its newest 2,000 when it is first read", async () => {
  const dataRoot = await mkdtemp(path.join(tmpdir(), "kino-events-"));
  try {
    const file = path.join(dataRoot, "agent", "projects", "p1.events.jsonl");
    await mkdir(path.dirname(file), { recursive: true });
    await writeFile(file, Array.from({ length: 4001 }, (_, index) => `${JSON.stringify({ verb: "edit", n: index })}\n`).join(""));
    const store = createAgentStateStore(dataRoot);
    await store.record("p1", { verb: "look", n: 4001 });
    const lines = (await readFile(file, "utf8")).trim().split("\n").map((line) => JSON.parse(line).n);
    assert.equal(lines.length, 2001);
    assert.deepEqual([lines[0], lines.at(-1)], [2001, 4001]);
    assert.equal((await store.events("p1", { limit: 1 }))[0].n, 4001);
  } finally {
    await rm(dataRoot, { recursive: true, force: true });
  }
});

test("events.jsonl rotates live while running so disk usage stays bounded", async () => {
  const dataRoot = await mkdtemp(path.join(tmpdir(), "kino-events-live-"));
  try {
    const store = createAgentStateStore(dataRoot, { maxEventLines: 20 });
    for (let index = 0; index < 35; index += 1) await store.record("p1", { verb: "edit", n: index });
    const file = path.join(dataRoot, "agent", "projects", "p1.events.jsonl");
    const lines = (await readFile(file, "utf8")).trim().split("\n").map((line) => JSON.parse(line).n);
    assert.ok(lines.length <= 20, `expected <= 20 lines on disk, got ${lines.length}`);
    assert.equal(lines.at(-1), 34, "newest event is preserved after live rotation");
  } finally {
    await rm(dataRoot, { recursive: true, force: true });
  }
});

test("recentDecks uses a bounded recent-decks.json index, seeds lazily if missing, and updates on write and remove", async () => {
  const dataRoot = await mkdtemp(path.join(tmpdir(), "kino-recent-decks-"));
  try {
    // Seed lazily from pre-existing project files when recent-decks.json does not exist yet.
    const projectsDir = path.join(dataRoot, "agent", "projects");
    await mkdir(projectsDir, { recursive: true });
    await writeFile(path.join(projectsDir, "old.json"), JSON.stringify({
      deck: { dealtAt: "2026-01-01T00:00:00.000Z", cards: [{ tag: "cut-a" }], used: ["cut-a"] },
    }));
    const store = createAgentStateStore(dataRoot);
    const seeded = await store.recentDecks("other", 5);
    assert.equal(seeded.length, 1);
    assert.equal(seeded[0].projectId, "old");

    // Writing 20 decks keeps recent-decks.json bounded to 16 newest entries.
    for (let index = 1; index <= 20; index += 1) {
      const id = `p${index}`;
      const dealtAt = `2026-02-${String(index).padStart(2, "0")}T00:00:00.000Z`;
      await store.update(id, (state) => {
        state.deck = { dealtAt, cards: [{ tag: `card-${index}` }], used: [] };
      });
    }
    const index = JSON.parse(await readFile(path.join(dataRoot, "agent", "recent-decks.json"), "utf8"));
    assert.equal(index.decks.length, 16, "recent-decks.json is capped at 16 entries");
    assert.equal(index.decks[0].projectId, "p20");

    const top3 = await store.recentDecks("p20", 3);
    assert.deepEqual(top3.map((entry) => entry.projectId), ["p19", "p18", "p17"]);

    await store.remove("p19");
    const afterRemove = await store.recentDecks("p20", 3);
    assert.deepEqual(afterRemove.map((entry) => entry.projectId), ["p18", "p17", "p16"]);
  } finally {
    await rm(dataRoot, { recursive: true, force: true });
  }
});
