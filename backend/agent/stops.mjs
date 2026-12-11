// Deep Stops module: owns the complete stop lifecycle in one place (rules, steady clock,
// per-project FIFO serialization, persistence, waiter wakeups, dashboard publish, and refusal
// recovery). Pure state transitions live in stops-steps.mjs and stops-board.mjs; all public
// pure helpers and constants are re-exported here so existing callers and tests keep working.
import { uptime } from "node:os";
import { settleBoard } from "./board.mjs";
import { knownAgent } from "./live.mjs";
import { addRejected } from "./style.mjs";
import {
  ANSWER_GAP_MS,
  CRITIQUE_STOP,
  DEFAULT_STOP_RULES,
  FRESH,
  READ_AS,
  SKIP_FIELDS,
  STOP_KINDS,
  STOP_LABELS,
  SWITCHABLE,
  StopError,
  answerStep,
  askText,
  checkpointStep,
  critiqueAsk,
  dashboardAnswerStep,
  finalRefusal,
  keepAsking as keepAskingStep,
  openStops,
  openWords,
  reopenStep,
  reviseWaitingBoard as reviseWaitingBoardStep,
  settleWaiting,
  statusLines,
  statusMove,
  stopPlan,
  stopRules,
  stopWaitReply,
  stopsSummary,
  topRules,
  waitingData,
  waitingStop,
  waivedLine,
  workPrint,
} from "./stops-steps.mjs";

export {
  ANSWER_GAP_MS,
  CRITIQUE_STOP,
  DEFAULT_STOP_RULES,
  FRESH,
  READ_AS,
  SKIP_FIELDS,
  STOP_KINDS,
  STOP_LABELS,
  SWITCHABLE,
  StopError,
  answerStep,
  askText,
  checkpointStep,
  critiqueAsk,
  dashboardAnswerStep,
  finalRefusal,
  keepAskingStep as keepAsking,
  openStops,
  openWords,
  reopenStep,
  reviseWaitingBoardStep as reviseWaitingBoard,
  settleWaiting,
  statusLines,
  statusMove,
  stopPlan,
  stopRules,
  stopWaitReply,
  stopsSummary,
  topRules,
  waitingData,
  waitingStop,
  waivedLine,
  workPrint,
};

const BOOT_TOLERANCE_MS = 120_000;

/**
 * Thrown when an agent write reaches its save after a stop was asked on the same project.
 * The service turns it into a normal waiting refusal so nothing reaches the project.
 */
export class StopWaits extends Error {
  constructor(waiting) {
    super(waitingData(waiting.round).next);
    this.name = "StopWaits";
    this.waiting = waiting;
  }
}

const roundOf = (draft, id) => draft.stops?.find((round) => round.id.toLowerCase() === String(id ?? "").trim().toLowerCase());

/**
 * Creates the stateful Stops controller for one kino workspace.
 *
 * Dependencies:
 * - store: { getProject(id), listProjects() }
 * - agentState: { read(id), update(id, mutator) }
 * - getRules(): normalized stop rules (from engine/settings.js stopRules)
 * - readProjectFacts(record, { mode, kind }): coarse adapter returning { video, board, ... }
 * - serialize(projectId, fn): optional shared per-project FIFO queue (defaults to an internal one)
 * - publish({ type: "stops", projectId, stops }): optional dashboard event publisher
 * - look: optional { save(projectId, kind, png) } for storyboard style frames
 * - onAfterDashboardStop(projectId): optional callback after a dashboard stop mutation
 * - onBeforeCheckOpen(record): optional hook before open-stop checks (e.g. settleBoardNow)
 * - now / steadyNow: optional clocks for tests (wall clock jumps never affect steady timing)
 * - liveBoot: optional server boot id recorded on rounds asked by a known live agent
 */
export function createStops(deps) {
  const {
    store,
    agentState,
    getRules = () => DEFAULT_STOP_RULES,
    readProjectFacts = async () => ({ video: {}, board: null }),
    publish = null,
    look = null,
    onAfterDashboardStop = null,
    onBeforeCheckOpen = null,
    liveBoot = null,
  } = deps;

  const now = deps.now ?? Date.now;
  // too_fast and afterSeconds measure time since an ask on the steady clock, saved on the round as
  // { at, boot }: wall-clock jumps cannot refuse a real answer or pass an instant one. After a
  // reboot (boot moved beyond BOOT_TOLERANCE_MS) askedAt is used instead.
  const steadyNow = deps.steadyNow ?? deps.now ?? (() => Number(process.hrtime.bigint() / 1_000_000n));
  const bootedAt = deps.steadyNow || deps.now ? 0 : Date.now() - uptime() * 1000;
  const sameBoot = (boot) => Number.isFinite(boot) && Math.abs(boot - bootedAt) < BOOT_TOLERANCE_MS;

  // Per-project FIFO queue when used standalone; service.mjs shares its own save/stop queue here.
  const queues = new Map();
  const serialize = deps.serialize ?? ((projectId, run) => {
    const result = (queues.get(projectId) ?? Promise.resolve()).then(run);
    const ended = result.catch(() => {});
    queues.set(projectId, ended);
    ended.then(() => { if (queues.get(projectId) === ended) queues.delete(projectId); });
    return result;
  });

  // Waiters registered by notes { action: "ask", id: "C..." }; woken after any stop change.
  const waiters = new Map();
  const wake = (projectId) => {
    for (const notify of waiters.get(projectId) ?? []) notify();
  };

  const defaultCommit = async (projectId, change) => {
    await agentState.update(projectId, (draft) => { change(draft); });
    return null;
  };

  const rules = () => getRules();

  /**
   * Returns the waiting stop on `record`, or null. Closes and saves a waiting stop that no longer
   * stands (work changed, video no longer has this stop, or settings allow it) and wakes waiters.
   */
  async function live(record) {
    const projectId = record.document.id;
    if (!waitingStop(await agentState.read(projectId))) return null;
    const facts = await readProjectFacts(record, { mode: "light" });
    const step = {
      video: facts.video ?? {},
      rules: getRules(),
      rev: record.revision,
      work: workPrint(record.document),
      now: now(),
      board: facts.board ?? null,
    };
    const still = await agentState.update(projectId, (draft) => {
      settleWaiting(draft, step);
      return structuredClone(waitingStop(draft));
    });
    if (!still) wake(projectId);
    return still;
  }

  /**
   * Waits up to `ms` for stop `id` on `recordOrId` to leave "waiting". Settles stale stops first,
   * wakes immediately on any mutation, and never polls the state file.
   */
  async function wait(recordOrId, id, ms = 0) {
    const record = typeof recordOrId === "string" ? await store.getProject(recordOrId).catch(() => null) : recordOrId;
    const projectId = typeof recordOrId === "string" ? recordOrId : record.document.id;
    const wanted = String(id ?? "").trim().toLowerCase();
    if (record && !record.trashedAt) await live(record);
    const read = async () => {
      const state = await agentState.read(projectId);
      return {
        round: state.stops?.find((entry) => entry.id.toLowerCase() === wanted) ?? null,
        known: (state.stops ?? []).map(({ id: each, kind }) => ({ id: each, kind })),
      };
    };
    let found = await read();
    let over = false;
    let notify = () => {};
    const timer = setTimeout(() => { over = true; notify(); }, ms);
    timer.unref?.();
    try {
      while (found.round?.status === "waiting" && ms > 0 && !over) {
        const woken = new Promise((resolve) => { notify = resolve; });
        const mine = notify;
        let set = waiters.get(projectId);
        if (!set) { set = new Set(); waiters.set(projectId, set); }
        set.add(mine);
        try {
          await woken;
        } finally {
          set.delete(mine);
          if (!set.size) waiters.delete(projectId);
        }
        found = await read();
      }
    } finally {
      clearTimeout(timer);
    }
    return found;
  }

  /**
   * Closes a project's waiting stop if it no longer stands (caller already holds `serialize`).
   * Returns the new stopsSummary when a stop closed, else null.
   */
  async function settleUnlocked(projectId, { publish: shouldPublish = false } = {}) {
    if (!waitingStop(await agentState.read(projectId))) return null;
    const known = await store.getProject(projectId).catch(() => null);
    if (!known || known.trashedAt || await live(known)) return null;
    const summary = stopsSummary(await agentState.read(projectId));
    if (shouldPublish) await publish?.({ type: "stops", projectId, stops: summary });
    return summary;
  }

  /** Serialized settle for one project; returns the new stopsSummary when a stop closed, else null. */
  function settle(projectId, options = {}) {
    return serialize(projectId, () => settleUnlocked(projectId, options));
  }

  /**
   * Re-checks waiting stops across all projects when dashboard stop rules change, publishing a
   * `{ type: "stops" }` update for each project whose waiting stop closed.
   */
  async function settleIfRulesChanged(beforeSettings, afterSettings) {
    const before = stopRules(beforeSettings?.approvals, beforeSettings?.limits);
    const after = stopRules(afterSettings?.approvals, afterSettings?.limits);
    if (JSON.stringify(before) === JSON.stringify(after)) return [];
    const settled = [];
    for (const project of await store.listProjects()) {
      const summary = await settle(project.id, { publish: true });
      if (summary) settled.push({ projectId: project.id, stops: summary });
    }
    return settled;
  }

  /** Map of `{ [projectId]: waitingStop }` for snapshot `waitingStops` across active projects. */
  async function waitingMap(projects, ids) {
    const known = [...new Set(ids)].filter((id) => id && projects.some((project) => project.id === id));
    const found = await Promise.all(known.map(async (id) => [id, stopsSummary(await agentState.read(id)).waiting]));
    return Object.fromEntries(found.filter(([, waiting]) => waiting));
  }

  /** Open stops for `record` in order, using light project facts unless `video` is supplied. */
  async function open(record, { video = null } = {}) {
    const facts = video ? { video } : await readProjectFacts(record, { mode: "light" });
    return openStops(await agentState.read(record.document.id), facts.video ?? {}, getRules());
  }

  /** Final-render stop gate: settles stale stops and board approvals, then returns refusal or null. */
  async function finalGate(record, { byYou = false } = {}) {
    await live(record);
    await onBeforeCheckOpen?.(record);
    const list = await open(record);
    return list.length ? finalRefusal(list, { byYou }) : null;
  }

  /**
   * Refreshes the waiting board stop after a revised storyboard saved (called inside saveDocument's
   * active serialization, or standalone).
   */
  async function reviseWaitingBoard(projectId, saved) {
    const document = saved.document;
    const facts = await readProjectFacts(saved, { mode: "revise", kind: "board" });
    const steady = { at: steadyNow(), boot: bootedAt };
    const answer = await agentState.update(projectId, (draft) => {
      const revised = reviseWaitingBoardStep(draft, {
        facts: facts.board ?? null,
        rev: saved.revision,
        work: workPrint(document),
        now: now(),
        soundFiles: facts.soundFiles ?? false,
        soundSearch: facts.soundSearch ?? false,
        video: facts.video ?? {},
        styleFrame: facts.styled?.facts ?? null,
      });
      // The person reads the new ask: an answer under 5 s after it is too fast again.
      if (revised) waitingStop(draft).steady = steady;
      return revised;
    });
    if (!answer?.data?.styleFrame || !facts.styled || !look) return answer;
    return { ...answer, styleFile: await look.save(projectId, "style", facts.styled.png), stylePng: facts.styled.png };
  }

  // Runs a dashboard stop step atomically under per-project serialization. Any StopError is
  // thrown after saving (keeping settled state), waking waiters, and publishing details.stops.
  async function runDashboardStep(projectId, prepare) {
    let result;
    try {
      result = await serialize(projectId, async () => {
        const step = await prepare();
        return agentState.update(projectId, (draft) => {
          try {
            return { stops: step(draft) };
          } catch (error) {
            if (error instanceof StopError) return { refused: error };
            throw error;
          }
        });
      });
    } finally {
      wake(projectId);
    }
    if (result.refused) {
      if (result.refused.details?.stops) await publish?.({ type: "stops", projectId, stops: result.refused.details.stops });
      throw result.refused;
    }
    await publish?.({ type: "stops", projectId, stops: result.stops });
    await onAfterDashboardStop?.(projectId);
    return result.stops;
  }

  /** Dashboard answer to a waiting stop (approve, approve with notes, redo). */
  function answerFromDashboard(projectId, input = {}) {
    return runDashboardStep(projectId, async () => {
      const steady = steadyNow();
      const record = await store.getProject(projectId);
      if (!record || record.trashedAt) throw new StopError("not_found", "This project could not be found.");
      const facts = await readProjectFacts(record, { mode: "light" });
      const step = {
        input,
        video: facts.video ?? {},
        rules: getRules(),
        rev: record.revision,
        work: workPrint(record.document),
        now: now(),
        board: facts.board ?? null,
      };
      return (draft) => {
        const asked = roundOf(draft, input.id)?.steady;
        return dashboardAnswerStep(draft, { ...step, waited: asked && sameBoot(asked.boot) ? steady - asked.at : null });
      };
    });
  }

  /** Dashboard reopen of the latest answered stop of a kind. */
  function reopen(projectId, input = {}) {
    return runDashboardStep(projectId, () => (draft) => reopenStep(draft, { input, now: now() }));
  }

  /** Dashboard undo of "stop asking" for this project (serialized, wakes waiters, publishes). */
  function keepAsking(projectId) {
    return runDashboardStep(projectId, () => (draft) => keepAskingStep(draft, { now: now() }));
  }

  /**
   * Agent checkpoint ask (`notes { action: "checkpoint", id }`), serialized per project and
   * committed in one atomic state update (using optional `commit` so service turn accounting stays
   * in the same write).
   */
  async function checkpoint(projectId, input = {}, meta = {}, { commit = null, formatError = null } = {}) {
    try {
      return await serialize(projectId, async () => {
        const steady = steadyNow();
        const record = await store.getProject(projectId);
        if (!record || record.trashedAt) throw new StopError("not_found", "This project could not be found.");
        const kind = String(input.id ?? "").trim().toLowerCase();
        const facts = await readProjectFacts(record, { mode: "checkpoint", kind });
        const video = { ...(facts.video ?? {}) };
        const activeRules = getRules();
        const board = facts.board ?? null;
        const step = { rev: record.revision, work: workPrint(record.document), now: now(), client: meta.client ?? null, board };
        let answer;
        let refused;
        const finished = await (commit ?? defaultCommit)(projectId, (draft) => {
          try {
            if (board) settleBoard(draft, { ...board, rev: step.rev, now: step.now });
            if (draft.checked?.rev === step.rev && draft.checked.cropLine) video.cropLine = draft.checked.cropLine;
            if (draft.checked?.rev === step.rev && draft.checked.askLine) video.askLine = draft.checked.askLine;
            answer = checkpointStep(draft, {
              ...step,
              kind: input.id,
              video,
              rules: activeRules,
              all: input.all === true,
              words: input.words,
              soundFiles: facts.soundFiles ?? false,
              soundSearch: facts.soundSearch ?? false,
              songSearch: facts.songSearch ?? facts.soundSearch ?? false,
              fresh: input.fresh,
              critique: facts.critique ?? null,
              styleFrame: facts.styled?.facts ?? null,
            });
            const asked = answer.data.status === "waiting_for_you" ? roundOf(draft, answer.data.id) : null;
            if (asked && !asked.steady) asked.steady = { at: steady, boot: bootedAt };
            if (asked && knownAgent(meta.live?.agent) && !meta.live.replay && !asked.agentId) {
              asked.agentId = meta.live.agent.id;
              asked.agentBoot = liveBoot ?? null;
            }
          } catch (error) {
            if (!(error instanceof StopError)) throw error;
            refused = error;
          }
        });
        if (facts.styled && !refused && answer?.data?.status === "waiting_for_you" && answer.data.styleFrame && look) {
          const file = await look.save(projectId, "style", facts.styled.png);
          answer = {
            ...answer,
            text: `${answer.text}\nimage ${file}`,
            images: [{ path: file, mime: "image/png", data: input.inline === false ? undefined : facts.styled.png.toString("base64") }],
          };
        }
        if (refused) {
          if (formatError) return { ...(finished ?? {}), ...formatError(refused) };
          throw refused;
        }
        return finished ? { ...finished, ...answer } : answer;
      });
    } finally {
      wake(projectId);
    }
  }

  /**
   * Agent recording a chat reply (`notes { action: "answer", id, rev, words, read_as }`),
   * serialized per project and committed in one atomic state update.
   */
  async function answerFromChat(projectId, input = {}, meta = {}, { commit = null, formatError = null } = {}) {
    try {
      return await serialize(projectId, async () => {
        const steady = steadyNow();
        const record = await store.getProject(projectId);
        if (!record || record.trashedAt) throw new StopError("not_found", "This project could not be found.");
        const facts = await readProjectFacts(record, { mode: "answer" });
        const video = { ...(facts.video ?? {}) };
        const activeRules = getRules();
        const board = facts.board ?? null;
        const step = { rev: record.revision, work: workPrint(record.document), now: now(), client: meta.client ?? null, board };
        let answer;
        let refused;
        const finished = await (commit ?? defaultCommit)(projectId, (draft) => {
          try {
            if (board) settleBoard(draft, { ...board, rev: step.rev, now: step.now });
            const asked = roundOf(draft, input.id)?.steady;
            // Text the person turned down in this reply joins the never list; validate on a scratch
            // brief first so a bad list refuses the whole answer cleanly.
            if (input.rejected != null) {
              try { addRejected({}, input.rejected); } catch (error) { throw new StopError("bad_input", error.message); }
            }
            answer = answerStep(draft, { ...step, input, video, rules: activeRules, waited: asked && sameBoot(asked.boot) ? steady - asked.at : null });
            const dropped = input.rejected != null ? addRejected(draft, input.rejected) : [];
            if (dropped.length && answer?.data) answer.data.rejectedDropped = `style.rejected keeps the newest 12; dropped: ${dropped.map((text) => `"${text}"`).join(", ")}`;
          } catch (error) {
            if (!(error instanceof StopError)) throw error;
            refused = error;
          }
        });
        if (refused) {
          if (formatError) return { ...(finished ?? {}), ...formatError(refused) };
          throw refused;
        }
        return finished ? { ...finished, ...answer } : answer;
      });
    } finally {
      wake(projectId);
    }
  }

  return {
    rules,
    live,
    wait,
    wake,
    open,
    finalGate,
    waitingMap,
    reviseWaitingBoard,
    settle,
    settleUnlocked,
    settleIfRulesChanged,
    checkpoint,
    answerFromChat,
    answerFromDashboard,
    reopen,
    keepAsking,
  };
}
