// The screen follows the agent (Dashboard.jsx, while "Follow agent" is on): a thing that needs
// the person or that the agent works on now comes forward by itself, and the stage comes back
// when it is over. Plain data, no React.

/**
 * Whether Follow agent starts on: the page's `?follow=off` starts it off (a recording that wants
 * the view still), anything else on. `search` is the page's query string.
 */
export function followAtStart(search) {
  try { return new URLSearchParams(search ?? "").get("follow") !== "off"; } catch { return true; }
}

/**
 * The agent's change to go to, or null to stay. Only a change not seen before moves the view, and
 * only while follow is on: turning follow on never moves it, the agent's next change does.
 * `change` is any value that is new for each change (null for none); `memory` is {seen}, kept by
 * the caller and changed here.
 */
export function followChange(memory, change, follow) {
  if (change == null || change === memory.seen) return null;
  memory.seen = change;
  return follow ? change : null;
}

/**
 * What an agent's call does to the project shown: "load" opens the project it called in, "drop"
 * lets go of a followed load that is still on its way, null nothing. `current` is the project of
 * the call, `shown` the project on screen, `loading` the project a followed load is on its way
 * for (null for none). The drop: the agent called in another project and came back to the one
 * shown before that project arrived; landing it then would leave the view in the project the
 * agent left, until its next call.
 */
export function followProject({ current, shown, loading }) {
  if (current !== shown) return "load";
  return loading && loading !== current ? "drop" : null;
}

/**
 * Where the app moves for one such thing, or null to stay. `waiting` is the thing's key while it
 * is on (a sketch round waiting for a pick, a reference being read), else null. From the stage
 * ("main"), while follow is on, it opens `away`; the stage comes back when the thing that opened
 * it is over. A place the person opened or left by hand is left alone, and a thing is acted on
 * once. `memory` is {seen, opened}, kept by the caller and changed here.
 */
export function followOpen(memory, { waiting, follow, screen }, away) {
  if (waiting === memory.seen) return null;
  memory.seen = waiting;
  if (waiting) {
    if (follow && screen === "main") { memory.opened = waiting; return away; }
    memory.opened = memory.opened && screen === away ? waiting : null;
    return null;
  }
  const back = memory.opened && screen === away ? "main" : null;
  memory.opened = null;
  return back;
}
