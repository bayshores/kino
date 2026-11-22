// The import queue: after an import, the background work that check, look and compose would
// otherwise do on first use (the check proxy, check-proxy.mjs; the footage measure and the song
// reading compose {footage} reads, agent/service.mjs prepareImported). One job at a time; each
// heavy step inside a job waits until renders and calls pause and runs at low priority
// (render-activity.mjs backgroundStep). A file already queued is not queued again, and each step
// reads what is saved beside the file first, so nothing measured is measured again.
let queue = Promise.resolve();
const queued = new Set();

/**
 * Queues `work` (an async function) under `key` once: while that key waits or runs, queuing it
 * again does nothing. Resolves when it has run (a failure is dropped: first use measures again).
 */
export function queueImportWork(key, work) {
  if (queued.has(key)) return queue;
  queued.add(key);
  queue = queue.then(() => work()).catch(() => {}).finally(() => queued.delete(key));
  return queue;
}
