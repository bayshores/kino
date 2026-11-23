// The line art side files a preview's traced path layers draw from (trace_image lines:true),
// fetched from the media folder once per page and parsed as the server does (engine/lineArt.js).
// Returns a Map of src → drawings for renderSceneSvg's `lineArt` option; a file still loading is
// left out, so its layer draws nothing until it arrives.

import { useEffect, useMemo, useState } from "react";
import { authorizedMediaUrl } from "./client.js";
import { layersLineArtSources, loadedLineArt } from "../engine/lineArt.js";

// Shared by every preview on the page: src → drawings or { error }, and the loads in progress.
// At most KEPT files, the oldest loaded out first (a file is about 1 MB for 10 s of drawings).
const KEPT = 8;
const loaded = new Map();
const loading = new Map();

function loadLineArt(source) {
  if (!loading.has(source)) {
    loading.set(source, fetch(authorizedMediaUrl(source), { credentials: "same-origin" })
      .then(async (response) => (response.ok ? loadedLineArt(source, await response.text()) : { error: `The line art ${source} is missing.` }))
      .catch(() => ({ error: `The line art ${source} could not be loaded.` }))
      .then((data) => {
        loaded.set(source, data);
        loading.delete(source);
        if (loaded.size > KEPT) loaded.delete(loaded.keys().next().value);
        return data;
      }));
  }
  return loading.get(source);
}

export function useSceneLineArt(layers) {
  // A string key, so the effect below runs only when the list of files changes.
  const key = useMemo(() => [...layersLineArtSources(layers)].sort().join("\n"), [layers]);
  const [version, setVersion] = useState(0);
  useEffect(() => {
    let active = true;
    for (const source of key ? key.split("\n") : []) {
      if (!loaded.has(source)) loadLineArt(source).then(() => { if (active) setVersion((value) => value + 1); });
    }
    return () => { active = false; };
  }, [key]);
  return useMemo(() => (key ? new Map(key.split("\n").filter((source) => loaded.has(source)).map((source) => [source, loaded.get(source)])) : undefined), [key, version]);
}
