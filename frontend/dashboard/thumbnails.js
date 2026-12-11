// The stage's picture comes first. The timeline's shot thumbnails are frames from the same
// export renderer as the stage's picture, so on a slow computer (drawing on the CPU) a lane of
// them could keep the stage waiting. They load only once the stage has shown its first frame,
// and only while it is not waiting for a new frame and not playing, a few at a time, at the
// browser's low priority; the server draws them only while it draws no other frame (low=1, see
// GET /api/dashboard/frame). Plain code, tested in frontend/dashboardLanes.test.js; StagePane
// (panes.jsx) tells the queue about the stage, TimelineLanes (lanes.jsx) asks for the thumbnails.
//
// An edit that splits or trims a clip moves the tiles and changes every frame's still key, so
// each tile needs a new thumbnail. Until it loads, near() finds a loaded thumbnail of the same
// video file at about the same file time (lanes.js tileFootage), and the lane shows that real
// picture instead of a gray box. It costs no drawing: only thumbnails already loaded are used.

// Thumbnails loading at once, at most.
export const MOST_LOADING = 2;
// Loaded addresses remembered, at most (each names what it shows, its still key or a revision, so they never go stale).
const MOST_REMEMBERED = 2000;

/**
 * A queue of thumbnail addresses. `load(url)` loads one (a promise). The stage's state:
 * stage({ready, waiting, playing}); the thumbnails wanted now, in order: want(urls, footage),
 * where footage[i] is what urls[i] shows ({src, at, reach}, lanes.js tileFootage) or null.
 * has(url) says whether one has loaded; near(footage) a loaded one of the same file within reach;
 * subscribe(listener) hears each one that finishes.
 */
export function createThumbnailQueue({ load, most = MOST_LOADING }) {
  // hidden: the window is hidden (document.hidden). Nobody sees the thumbnails, so none load and
  // the server draws none; the newest revision's load once the window shows again.
  const stage = { ready: false, waiting: false, playing: false, hidden: false };
  const loaded = new Set();
  const failed = new Set();
  const active = new Set();
  const listeners = new Set();
  let wanted = [];
  // What each wanted or loaded footage thumbnail shows (url → {src, at, reach}), and the loaded
  // ones by file (src → Map(url → {at, reach})). Both forget a thumbnail when `loaded` does, so
  // neither holds more than MOST_REMEMBERED loaded ones (plus the ones wanted now).
  const footageOf = new Map();
  const byFile = new Map();
  const forget = (url) => {
    const shows = footageOf.get(url);
    footageOf.delete(url);
    const file = shows ? byFile.get(shows.src) : null;
    file?.delete(url);
    if (file && !file.size) byFile.delete(shows.src);
  };
  const remember = (url) => {
    const shows = loaded.has(url) ? footageOf.get(url) : null;
    if (!shows) return;
    if (!byFile.has(shows.src)) byFile.set(shows.src, new Map());
    byFile.get(shows.src).set(url, { at: shows.at, reach: shows.reach });
  };
  const free = () => stage.ready && !stage.waiting && !stage.playing && !stage.hidden;
  const finish = (url, done) => {
    active.delete(url);
    done.add(url);
    remember(url);
    if (done.size > MOST_REMEMBERED) {
      const oldest = done.values().next().value;
      done.delete(oldest);
      if (done === loaded) forget(oldest);
    }
    for (const listener of listeners) listener();
    pump();
  };
  function pump() {
    while (free() && active.size < most) {
      const url = wanted.find((entry) => !loaded.has(entry) && !failed.has(entry) && !active.has(entry));
      if (!url) return;
      active.add(url);
      Promise.resolve().then(() => load(url)).then(() => finish(url, loaded), () => finish(url, failed));
    }
  }
  return {
    stage(change) { Object.assign(stage, change); pump(); },
    want(urls, footage = []) {
      wanted = [...urls];
      urls.forEach((url, index) => { if (footage[index] && !footageOf.has(url)) { footageOf.set(url, footage[index]); remember(url); } });
      // Thumbnails asked for once and never loaded (an older revision's) are forgotten.
      if (footageOf.size > MOST_REMEMBERED * 2) {
        const keep = new Set(wanted);
        for (const url of [...footageOf.keys()]) if (!loaded.has(url) && !active.has(url) && !keep.has(url)) footageOf.delete(url);
      }
      pump();
    },
    has: (url) => loaded.has(url),
    /**
     * A loaded thumbnail of the same file as `footage` at the nearest file time, when the two
     * tiles' stretches meet (no farther apart than the longer reach), else null. Tiles side by
     * side are a whole tile apart, so a tile never stands in for its neighbor.
     */
    near(footage) {
      const file = footage ? byFile.get(footage.src) : null;
      let best = null;
      let gap = Infinity;
      for (const [url, shown] of file ?? []) {
        const distance = Math.abs(shown.at - footage.at);
        if (distance < gap && distance <= Math.max(shown.reach, footage.reach)) { best = url; gap = distance; }
      }
      return best;
    },
    subscribe(listener) { listeners.add(listener); return () => listeners.delete(listener); },
    status: () => ({ ...stage, loading: active.size }),
  };
}

/** Loads one image at the browser's low priority; resolves once it is decoded. */
function loadImage(url) {
  return new Promise((resolve, reject) => {
    const image = new Image();
    image.fetchPriority = "low";
    image.decoding = "async";
    image.onload = () => resolve();
    image.onerror = () => reject(new Error("The thumbnail could not be drawn."));
    image.src = url;
  });
}

/** The dashboard's one queue. */
export const thumbnails = createThumbnailQueue({ load: loadImage });
if (typeof document !== "undefined") {
  const seen = () => thumbnails.stage({ hidden: Boolean(document.hidden) });
  document.addEventListener("visibilitychange", seen);
  seen();
}
