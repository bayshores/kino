// The render queue's reports to open dashboards (backend/index.mjs): what a check of the render
// jobs sends, and when the next check is. While a render runs the jobs are read 4 times a second
// and each new frame count is sent, so a dashboard's bars fill close behind the render
// (frontend/dashboard/renderFill.js); with none running, once a second, as before.

export const RENDER_WATCH_MS = { running: 250, idle: 1000 };
const ENDED = new Set(["done", "failed", "canceled", "error", "gone"]);

/**
 * The reports for one check of `jobs` (agentService.renderJobs): [{job, keep}], and whether one
 * runs. `states` (a Map kept by the caller, by job id) holds what was sent last; jobs no longer
 * listed are dropped from it. `keep` is false for a report that only moves the frame count: it
 * is sent to open streams but not kept for a reconnecting one, since the next report replaces it
 * (a long render would otherwise fill the 1,000 kept events).
 */
export function renderReports(states, jobs) {
  const reports = [];
  let running = false;
  for (const job of jobs) {
    if (!ENDED.has(job.status)) running = true;
    const kind = JSON.stringify([job.status, job.stage ?? null, job.queuePosition ?? null, job.path ?? null]);
    const progress = job.progress ?? null;
    const last = states.get(job.id);
    if (last && last.kind === kind && last.progress === progress) continue;
    states.set(job.id, { kind, progress });
    reports.push({ job, keep: !last || last.kind !== kind });
  }
  if (states.size > jobs.length) {
    const listed = new Set(jobs.map((job) => job.id));
    for (const id of states.keys()) if (!listed.has(id)) states.delete(id);
  }
  return { reports, running };
}
