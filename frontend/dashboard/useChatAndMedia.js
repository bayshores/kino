// Chat prompt dispatch, First-Open format/FPS updates, staged media uploads, and window drag-drop.
import { useCallback, useEffect, useRef, useState } from "react";
import { boxChat, firstOpenMode, formatStagedMediaPrompt } from "./agentView.js";

/** Coordinates prompt chat messages, video spec updates, and drag-and-drop media uploads. */
export function useChatAndMedia({ session, data, setData, projectId, scene, follow, setFollow, load, setScreen, sendNote, say, fail }) {
  const [dragging, setDragging] = useState(false);
  const dragDepthRef = useRef(0);
  const [stagedMedia, setStagedMedia] = useState([]);
  const sentChat = useRef(null);

  const sendChat = useCallback(async (text, app, media = stagedMedia, spec = null) => {
    const seen = boxChat(data)?.id;
    const readyMedia = (media ?? []).filter((item) => item && item.src && !item.uploading && !item.error);
    const promptText = formatStagedMediaPrompt(text, readyMedia);
    const mediaIds = readyMedia.map((item) => item.id).filter(Boolean);
    const { chat } = await session.actions.sendChat({
      text: promptText,
      ...(projectId ? { project: projectId } : seen ? { chat: seen } : {}),
      ...(app ? { app } : {}),
      ...(mediaIds.length ? { mediaIds } : {}),
      ...(spec ? { spec } : {}),
    });
    sentChat.current = chat.id;
    if (readyMedia.length) setStagedMedia([]);
    if (!follow) setFollow(true);
    setData((state) => (state ? { ...state, [chat.projectId && chat.projectId === state.projectId ? "chat" : "chatNew"]: chat } : state));
  }, [session, data, projectId, follow, stagedMedia, setData, setFollow]);

  // Updates First-Open format/FPS silently in settings and updates an empty project live.
  const changeVideoSpec = useCallback((next) => {
    if (!next || typeof next !== "object") return;
    const nextExports = {};
    if (next.aspect) nextExports.aspect = next.aspect;
    if (next.resolution) nextExports.resolution = next.resolution;
    if (next.fps) nextExports.fps = next.fps;
    const isEmptyOpen = Boolean(projectId && data && firstOpenMode(data));
    const targetScene = scene ?? data?.record?.document?.scenes?.[0] ?? null;
    setData((state) => {
      if (!state) return state;
      const updatedSettings = state.settings ? { ...state.settings, exports: { ...state.settings.exports, ...nextExports } } : state.settings;
      let updatedRecord = state.record;
      if (isEmptyOpen && state.record?.document?.scenes?.length) {
        const sceneId = targetScene?.id ?? state.record.document.scenes[0]?.id;
        const nextScenes = state.record.document.scenes.map((entry) => (
          entry.id === sceneId && next.width && next.height ? { ...entry, width: next.width, height: next.height } : entry
        ));
        updatedRecord = { ...state.record, document: { ...state.record.document, ...(next.fps ? { fps: next.fps } : {}), scenes: nextScenes } };
      }
      return { ...state, settings: updatedSettings, record: updatedRecord };
    });
    if (Object.keys(nextExports).length) session.actions.saveSettings({ exports: nextExports }).catch(fail);
    if (isEmptyOpen && targetScene) {
      const ops = [];
      if (next.width && next.height && (targetScene.width !== next.width || targetScene.height !== next.height))
        ops.push({ op: "update_scene", scene: targetScene.id, properties: { width: next.width, height: next.height } });
      if (next.fps) ops.push({ op: "update_project", properties: { fps: next.fps } });
      if (ops.length) session.actions.editDocument(projectId, ops).then((reply) => { if (reply?.isError) fail(new Error(reply.text || "Could not update video format.")); }).catch(fail);
    }
  }, [session, data, projectId, scene, setData, fail]);

  const removeStagedMedia = useCallback((id) => setStagedMedia((list) => list.filter((item) => item.id !== id)), []);
  const stopChat = useCallback(() => { session.actions.stopChat(projectId ? { project: projectId } : { chat: boxChat(data)?.id }).catch(fail); }, [session, data, projectId, fail]);

  // Open the project created by an empty-stage chat automatically.
  const chatWent = data?.chatNew?.projectId ?? null;
  useEffect(() => {
    if (!chatWent || chatWent === projectId || (projectId && data.chatNew.id !== sentChat.current)) return;
    load(chatWent);
    setScreen({ name: "main" });
  }, [chatWent]); // eslint-disable-line react-hooks/exhaustive-deps

  const dropFiles = useCallback(async (files) => {
    const inFirstOpen = firstOpenMode(data);
    for (const file of files) {
      if (inFirstOpen) {
        const tempId = `up-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
        setStagedMedia((list) => [...list, { id: tempId, name: file.name, mime: file.type || "", src: "", uploading: true, error: "" }]);
        try {
          const media = await session.actions.uploadMedia(file, projectId);
          setStagedMedia((list) => list.map((item) => (item.id === tempId ? {
            id: media.id || tempId, src: media.src, name: media.name || file.name, mime: media.mime || file.type || "",
            width: media.width, height: media.height, duration: media.duration, uploading: false, error: "",
          } : item)));
        } catch (cause) {
          setStagedMedia((list) => list.map((item) => (item.id === tempId ? { ...item, uploading: false, error: cause?.message ?? "Upload failed" } : item)));
          fail(cause);
        }
        continue;
      }
      try {
        const media = await session.actions.uploadMedia(file, projectId);
        const size = media.width && media.height ? ` ${media.width}×${media.height}` : "";
        say(`Added ${media.name} to the media library.`);
        if (projectId) await sendNote(`I added media "${media.name}" (${media.mime}${size}): src ${media.src}. Use it if it fits.`);
      } catch (cause) { fail(cause); }
    }
  }, [session, data, projectId, sendNote, say, fail]);

  const dragHandlers = {
    onDragEnter(event) {
      if (!event.dataTransfer?.types?.includes("Files")) return;
      event.preventDefault();
      dragDepthRef.current += 1;
      setDragging(true);
    },
    onDragOver(event) {
      if (!event.dataTransfer?.types?.includes("Files")) return;
      event.preventDefault();
    },
    onDragLeave(event) {
      if (!event.dataTransfer?.types?.includes("Files")) return;
      dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
      if (dragDepthRef.current === 0) setDragging(false);
    },
    onDrop(event) {
      dragDepthRef.current = 0;
      setDragging(false);
      if (!event.dataTransfer?.files?.length) return;
      event.preventDefault();
      dropFiles([...event.dataTransfer.files]);
    },
  };

  return { stagedMedia, dragging, dragHandlers, sendChat, stopChat, changeVideoSpec, removeStagedMedia, dropFiles };
}
