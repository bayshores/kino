(() => {
  "use strict";

  const pathMatch = /^\/s\/([^/?#]+)/.exec(window.location.pathname);
  const shareToken = pathMatch ? decodeURIComponent(pathMatch[1]) : "";

  const els = {
    title: document.getElementById("project-title"),
    sceneSelect: document.getElementById("scene-select"),
    presenceDots: document.getElementById("presence-dots"),
    presenceCount: document.getElementById("presence-count"),
    roleChip: document.getElementById("role-chip"),
    themeToggle: document.getElementById("theme-toggle"),
    errorBanner: document.getElementById("error-banner"),
    stageFrame: document.getElementById("stage-frame"),
    previewImg: document.getElementById("preview-img"),
    previewVideo: document.getElementById("preview-video"),
    stageLoading: document.getElementById("stage-loading"),
    playBtn: document.getElementById("play-btn"),
    scrubber: document.getElementById("scrubber"),
    timecode: document.getElementById("timecode"),
    commentCount: document.getElementById("comment-count"),
    commentList: document.getElementById("comment-list"),
    commentForm: document.getElementById("comment-form"),
    authorInput: document.getElementById("author-input"),
    commentInput: document.getElementById("comment-input"),
    commentSubmit: document.getElementById("comment-submit"),
    formTimeChip: document.getElementById("form-time-chip"),
    readonlyNote: document.getElementById("readonly-note"),
  };

  const state = {
    projectId: null,
    scenes: [],
    sceneId: null,
    duration: 5,
    fps: 30,
    time: 0,
    playing: false,
    playTimer: null,
    access: null,
    comments: [],
    ws: null,
    pingTimer: null,
    frameAbort: null,
    objectUrl: null,
  };

  function getCommentKey() {
    const storageKey = "kino_share_comment_key";
    let key = localStorage.getItem(storageKey);
    if (!key || key.length < 32) {
      const buf = new Uint8Array(24);
      window.crypto.getRandomValues(buf);
      key = Array.from(buf, (b) => b.toString(16).padStart(2, "0")).join("");
      localStorage.setItem(storageKey, key);
    }
    return key;
  }

  function formatTime(sec) {
    const clamped = Math.max(0, Number.isFinite(sec) ? sec : 0);
    const mins = Math.floor(clamped / 60);
    const rem = clamped - mins * 60;
    return `${String(mins).padStart(2, "0")}:${rem.toFixed(1).padStart(4, "0")}`;
  }

  function showError(msg) {
    els.errorBanner.textContent = msg;
    els.errorBanner.hidden = false;
  }

  function clearError() {
    els.errorBanner.hidden = true;
    els.errorBanner.textContent = "";
  }

  function updateTimeDisplay() {
    const label = `${formatTime(state.time)} / ${formatTime(state.duration)}`;
    els.timecode.textContent = label;
    els.formTimeChip.textContent = formatTime(state.time);
    els.scrubber.value = String(state.time);
  }

  function shareHeaders(extra) {
    return Object.assign({ "x-kino-share": shareToken }, extra || {});
  }

  async function loadFrame(time) {
    if (!shareToken || !state.sceneId) return;
    if (state.frameAbort) state.frameAbort.abort();
    const controller = new AbortController();
    state.frameAbort = controller;

    const params = new URLSearchParams({
      time: time.toFixed(3),
      scene: state.sceneId,
      width: "960",
    });

    try {
      const res = await fetch(
        `/api/share/${encodeURIComponent(shareToken)}/frame?${params.toString()}`,
        { headers: shareHeaders(), signal: controller.signal }
      );
      if (!res.ok) return;
      const blob = await res.blob();
      if (controller.signal.aborted) return;
      const nextUrl = URL.createObjectURL(blob);
      const prevUrl = state.objectUrl;
      state.objectUrl = nextUrl;
      els.previewImg.src = nextUrl;
      els.stageLoading.hidden = true;
      if (prevUrl) URL.revokeObjectURL(prevUrl);
    } catch (err) {
      if (err && err.name !== "AbortError") {
        els.stageLoading.hidden = true;
      }
    }
  }

  function sendPlayhead() {
    if (!state.ws || state.ws.readyState !== WebSocket.OPEN) return;
    state.ws.send(
      JSON.stringify({
        type: "playhead",
        sceneId: state.sceneId,
        time: state.time,
        playing: state.playing,
      })
    );
  }

  function seekTo(sec) {
    state.time = Math.min(state.duration, Math.max(0, sec));
    updateTimeDisplay();
    loadFrame(state.time);
    sendPlayhead();
  }

  function setPlaying(next) {
    state.playing = next;
    els.playBtn.textContent = next ? "Pause" : "Play";
    if (state.playTimer) {
      clearInterval(state.playTimer);
      state.playTimer = null;
    }
    if (next) {
      const step = 0.1;
      state.playTimer = setInterval(() => {
        let nextTime = state.time + step;
        if (nextTime >= state.duration) nextTime = 0;
        state.time = nextTime;
        updateTimeDisplay();
        loadFrame(state.time);
      }, 125);
    }
    sendPlayhead();
  }

  function renderPresence(people) {
    els.presenceDots.innerHTML = "";
    const list = Array.isArray(people) ? people : [];
    for (const person of list.slice(0, 8)) {
      const dot = document.createElement("span");
      dot.className = "presence-dot";
      dot.style.background = person.color || "#475569";
      const name = String(person.name || "Guest").trim();
      dot.title = name;
      dot.textContent = name.slice(0, 1).toUpperCase() || "G";
      els.presenceDots.appendChild(dot);
    }
    els.presenceCount.textContent = list.length > 0 ? `${list.length} watching` : "";
  }

  function renderComments() {
    els.commentList.innerHTML = "";
    els.commentCount.textContent = String(state.comments.length);
    if (state.comments.length === 0) {
      const empty = document.createElement("li");
      empty.className = "comment-empty";
      empty.textContent = "No comments yet.";
      els.commentList.appendChild(empty);
      return;
    }
    for (const item of state.comments) {
      const li = document.createElement("li");
      li.className = "comment-item";

      const meta = document.createElement("div");
      meta.className = "comment-meta";

      const author = document.createElement("span");
      author.className = "comment-author";
      author.textContent = item.author || "Guest";
      meta.appendChild(author);

      if (typeof item.time === "number" && Number.isFinite(item.time)) {
        const timeBtn = document.createElement("button");
        timeBtn.type = "button";
        timeBtn.className = "comment-time-btn";
        timeBtn.textContent = formatTime(item.time);
        timeBtn.addEventListener("click", () => {
          setPlaying(false);
          seekTo(item.time);
        });
        meta.appendChild(timeBtn);
      }

      const body = document.createElement("p");
      body.className = "comment-body";
      body.textContent = item.text || "";

      li.appendChild(meta);
      li.appendChild(body);
      els.commentList.appendChild(li);
    }
  }

  function connectWebSocket() {
    if (!state.projectId || !shareToken) return;
    const proto = window.location.protocol === "https:" ? "wss:" : "ws:";
    const wsUrl = `${proto}//${window.location.host}/collaboration?share=${encodeURIComponent(shareToken)}`;
    const ws = new WebSocket(wsUrl);
    state.ws = ws;

    ws.addEventListener("open", () => {
      const savedName = localStorage.getItem("kino_share_author") || "Guest";
      ws.send(
        JSON.stringify({
          type: "join",
          projectId: state.projectId,
          name: savedName,
        })
      );
      state.pingTimer = setInterval(() => {
        if (ws.readyState === WebSocket.OPEN) {
          ws.send(JSON.stringify({ type: "ping" }));
        }
      }, 20000);
    });

    ws.addEventListener("message", (event) => {
      try {
        const msg = JSON.parse(event.data);
        if (msg.type === "presence") {
          renderPresence(msg.people);
        } else if (msg.type === "comments" && Array.isArray(msg.comments)) {
          state.comments = msg.comments;
          renderComments();
        }
      } catch {
        // Ignore malformed server frames.
      }
    });

    ws.addEventListener("close", () => {
      if (state.pingTimer) {
        clearInterval(state.pingTimer);
        state.pingTimer = null;
      }
    });
  }

  function applyScene(sceneId) {
    const scene = state.scenes.find((s) => s.id === sceneId) || state.scenes[0];
    if (!scene) return;
    state.sceneId = scene.id;
    state.duration = Math.max(0.1, Number(scene.duration) || 5);
    if (scene.width && scene.height) {
      els.stageFrame.style.aspectRatio = `${scene.width} / ${scene.height}`;
    }
    els.scrubber.max = String(state.duration);
    state.time = 0;
    updateTimeDisplay();
    loadFrame(0);
  }

  async function init() {
    const savedTheme = localStorage.getItem("kino_share_theme");
    if (savedTheme === "light" || savedTheme === "dark") {
      document.documentElement.dataset.theme = savedTheme;
      els.themeToggle.textContent = savedTheme === "dark" ? "Light" : "Dark";
    }
    const savedAuthor = localStorage.getItem("kino_share_author");
    if (savedAuthor) els.authorInput.value = savedAuthor;

    els.themeToggle.addEventListener("click", () => {
      const next = document.documentElement.dataset.theme === "dark" ? "light" : "dark";
      document.documentElement.dataset.theme = next;
      localStorage.setItem("kino_share_theme", next);
      els.themeToggle.textContent = next === "dark" ? "Light" : "Dark";
    });

    els.playBtn.addEventListener("click", () => setPlaying(!state.playing));
    els.scrubber.addEventListener("input", () => {
      setPlaying(false);
      seekTo(Number(els.scrubber.value) || 0);
    });

    els.sceneSelect.addEventListener("change", () => {
      setPlaying(false);
      applyScene(els.sceneSelect.value);
    });

    document.addEventListener("keydown", (ev) => {
      const tag = ev.target && ev.target.tagName ? ev.target.tagName.toLowerCase() : "";
      if (tag === "input" || tag === "textarea" || tag === "select") return;
      if (ev.code === "Space") {
        ev.preventDefault();
        setPlaying(!state.playing);
      } else if (ev.code === "ArrowRight") {
        ev.preventDefault();
        setPlaying(false);
        seekTo(state.time + 0.25);
      } else if (ev.code === "ArrowLeft") {
        ev.preventDefault();
        setPlaying(false);
        seekTo(state.time - 0.25);
      }
    });

    els.commentForm.addEventListener("submit", async (ev) => {
      ev.preventDefault();
      const text = els.commentInput.value.trim();
      if (!text) return;
      const author = els.authorInput.value.trim() || "Guest";
      localStorage.setItem("kino_share_author", author);
      els.commentSubmit.disabled = true;
      try {
        const res = await fetch(`/api/share/${encodeURIComponent(shareToken)}/comments`, {
          method: "POST",
          headers: shareHeaders({
            "content-type": "application/json",
            "x-kino-comment-key": getCommentKey(),
          }),
          body: JSON.stringify({
            text,
            author,
            sceneId: state.sceneId,
            time: Number(state.time.toFixed(3)),
          }),
        });
        if (!res.ok) {
          const errBody = await res.json().catch(() => ({}));
          showError(errBody.error || "Could not post comment.");
          return;
        }
        clearError();
        els.commentInput.value = "";
        const refreshed = await fetch(`/api/share/${encodeURIComponent(shareToken)}/comments`, {
          headers: shareHeaders(),
        });
        if (refreshed.ok) {
          const data = await refreshed.json();
          if (Array.isArray(data.comments)) {
            state.comments = data.comments;
            renderComments();
          }
        }
      } finally {
        els.commentSubmit.disabled = false;
      }
    });

    if (!shareToken) {
      showError("This sharing link is missing its access token.");
      els.title.textContent = "Unavailable";
      els.stageLoading.hidden = true;
      return;
    }

    try {
      const res = await fetch(`/api/share/${encodeURIComponent(shareToken)}`, {
        headers: shareHeaders(),
      });
      if (!res.ok) {
        const errBody = await res.json().catch(() => ({}));
        showError(errBody.error || "This sharing link was revoked or is invalid.");
        els.title.textContent = "Unavailable";
        els.stageLoading.hidden = true;
        els.playBtn.disabled = true;
        return;
      }
      const payload = await res.json();
      state.projectId = payload.projectId;
      state.scenes = Array.isArray(payload.scenes) ? payload.scenes : [];
      state.fps = Number(payload.fps) || 30;
      state.access = payload.access || {};
      state.comments = Array.isArray(payload.comments) ? payload.comments : [];

      els.title.textContent = payload.name || "Untitled";
      document.title = `${payload.name || "Shared project"} - kino`;

      if (state.access.role) {
        els.roleChip.textContent = state.access.role;
        els.roleChip.hidden = false;
      }
      if (state.access.canComment) {
        els.commentForm.hidden = false;
        els.readonlyNote.hidden = true;
      } else {
        els.commentForm.hidden = true;
        els.readonlyNote.hidden = false;
      }

      if (state.scenes.length > 1) {
        els.sceneSelect.innerHTML = "";
        for (const s of state.scenes) {
          const opt = document.createElement("option");
          opt.value = s.id;
          opt.textContent = s.name || s.id;
          els.sceneSelect.appendChild(opt);
        }
        els.sceneSelect.hidden = false;
      }

      renderComments();
      if (state.scenes.length > 0) {
        applyScene(state.scenes[0].id);
      } else {
        els.stageLoading.hidden = true;
      }
      connectWebSocket();
    } catch {
      showError("Could not reach the kino server.");
      els.stageLoading.hidden = true;
    }
  }

  init();
})();
