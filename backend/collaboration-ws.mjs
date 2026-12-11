// WebSocket collaboration hub: live presence, cursor/selection relay, document/lifecycle
// broadcasts, share revocation disconnects, and comment delivery to sessions and agents.
import { WebSocketServer } from "ws";
import { commentInboxLine } from "./comments.mjs";
import { forbidden } from "./http-utils.mjs";
import { createPresenceRegistry, pruneSelection, validateCursor, validateSelection } from "./presence.mjs";

export function createCollaborationHub({
  store, agentState, dashboard, authorize, requireProject, acceptableOrigin, host, port, safeId,
}) {
  const clients = new Map();
  const sessions = createPresenceRegistry({ clients });
  const wsServer = new WebSocketServer({ noServer: true, maxPayload: 64 * 1024 });
  let presenceExpiry = null;

  function selectionMessage(client) {
    return { type: "selection", id: client.id, name: client.name, color: client.color, ...client.selection };
  }

  function presence(projectId) {
    const people = sessions.people(projectId);
    for (const [socket, client] of clients)
      if (client.projectId === projectId && socket.readyState === 1)
        socket.send(JSON.stringify({ type: "presence", people, selfId: client.id }));
  }

  function syncPresenceExpiry() {
    if (clients.size > 0 && !presenceExpiry) {
      presenceExpiry = setInterval(() => {
        const projects = new Set();
        for (const { socket, client } of sessions.expire()) {
          projects.add(client.projectId);
          socket.close(1001, "This session was inactive.");
        }
        for (const id of projects) presence(id);
        if (clients.size === 0) syncPresenceExpiry();
      }, 1000);
      presenceExpiry.unref();
    } else if (clients.size === 0 && presenceExpiry) {
      clearInterval(presenceExpiry);
      presenceExpiry = null;
    }
  }

  function reconcilePresence(projectId, document) {
    let rosterChanged = false;
    for (const client of clients.values()) {
      if (client.projectId !== projectId || !client.selection) continue;
      const selection = pruneSelection(document, client.selection);
      if (JSON.stringify(selection) === JSON.stringify(client.selection)) continue;
      rosterChanged ||= client.sceneId !== selection.sceneId;
      client.sceneId = selection.sceneId;
      client.selection = selection;
      broadcast(projectId, selectionMessage(client));
    }
    if (rosterChanged) presence(projectId);
  }

  function broadcast(projectId, message, options = {}) {
    const except = options && typeof options === "object" && "readyState" in options ? options : options?.except;
    const focus = options && typeof options === "object" && !("readyState" in options) ? options.focus ?? null : null;
    if (message.type === "document") {
      reconcilePresence(projectId, message.document);
      dashboard.publish({ type: "document", projectId, rev: message.revision, actor: message.actor ?? null, focus });
    }
    if (message.type === "project-lifecycle") dashboard.publish({ type: "lifecycle", projectId, state: message.state });
    for (const [socket, client] of clients) {
      if (client.projectId === projectId && socket !== except && socket.readyState === 1)
        socket.send(JSON.stringify(message));
    }
  }

  function documentAuthor(projectId, actor, access) {
    for (const client of clients.values()) {
      if (client.projectId === projectId && client.actorId === actor && (client.grantId || null) === (access?.grantId || null))
        return client.name || "Someone";
    }
    return actor === "mcp" ? "An agent" : "Someone";
  }

  function projectUnavailable(id, state) {
    broadcast(id, { type: "project-lifecycle", projectId: id, state });
    for (const [socket, client] of clients) {
      if (client.projectId !== id) continue;
      client.sceneId = null; client.selection = null;
      if (client.grantId) { sessions.leave(socket); socket.close(1008, "Shared file is unavailable."); }
    }
    syncPresenceExpiry();
    presence(id);
  }

  function revokeGrantSockets(projectId, grantId) {
    for (const { socket } of sessions.revoke(grantId)) socket.close(1008, "Sharing link revoked.");
    syncPresenceExpiry();
    presence(projectId);
  }

  function pointing(projectId) {
    for (const client of clients.values())
      if (client.projectId === projectId && !client.grantId && client.selection?.layerIds?.length) return client.selection;
    return dashboard.pointing(projectId);
  }

  async function commentToAgent(projectId, comment) {
    const { document, comments } = await store.getProject(projectId);
    const text = commentInboxLine(comment, { document, comments });
    await agentState.update(projectId, (state) => { state.inbox.push({ kind: "comment", commentId: comment.id, threadId: comment.parentId ?? comment.id, text }); });
    dashboard.publish({ type: "comment", projectId, comment: { id: comment.id, parentId: comment.parentId, text } });
  }

  async function broadcastComments(projectId) {
    const { comments } = await store.getProject(projectId);
    broadcast(projectId, { type: "comments", comments });
    dashboard.publish({ type: "comments", projectId, comments });
  }

  function attach(server) {
    server.on("upgrade", async (req, socket, head) => {
      if (!acceptableOrigin(req.headers.origin) || !req.url?.startsWith("/collaboration")) {
        socket.destroy();
        return;
      }
      try {
        req.access = await authorize(req, new URL(req.url, `http://${host}:${port}`));
        wsServer.handleUpgrade(req, socket, head, (ws) => wsServer.emit("connection", ws, req));
      } catch { socket.destroy(); }
    });

    wsServer.on("connection", (socket, req) => {
      let joinVersion = 0, joins = [];
      const incoming = { cursor: null, selection: null };
      const running = { cursor: false, selection: false };
      const trailing = { cursor: null, selection: null };
      function clearRelay() {
        clearTimeout(trailing.cursor); clearTimeout(trailing.selection);
        trailing.cursor = trailing.selection = null;
        incoming.cursor = incoming.selection = null;
      }
      function invalid(error) {
        if (error.status === 403) {
          const projectId = clients.get(socket)?.projectId;
          sessions.leave(socket);
          syncPresenceExpiry();
          if (projectId) presence(projectId);
          socket.close(1008, "Access to this shared file is unavailable.");
        } else if (socket.readyState === 1) socket.send(JSON.stringify({ type: "error", error: "Invalid collaboration message." }));
      }
      async function relay(kind) {
        if (running[kind] || !incoming[kind] || socket.readyState !== 1) return;
        const client = clients.get(socket);
        if (!client) { incoming[kind] = null; return; }
        if (incoming[kind].client !== client || incoming[kind].version !== joinVersion) { incoming[kind] = null; return; }
        if (!sessions.allow(socket, kind)) {
          trailing[kind] ??= setTimeout(() => { trailing[kind] = null; relay(kind); }, 100);
          return;
        }
        const { message, version } = incoming[kind]; incoming[kind] = null;
        running[kind] = true;
        try {
          const access = await authorize(req, new URL(req.url, `http://${host}:${port}`));
          requireProject(access, client.projectId);
          const record = await store.getProjectReadonly(client.projectId);
          if (clients.get(socket) !== client || version !== joinVersion || socket.readyState !== 1) return;
          if (record.trashedAt) throw new Error("The file is in Trash.");
          const { type, ...payload } = message;
          const value = kind === "selection" ? validateSelection(record.document, payload) : validateCursor(record.document, payload);
          sessions.touch(socket);
          if (kind === "selection") {
            const changedScene = client.sceneId !== value.sceneId;
            client.selection = value; client.sceneId = value.sceneId;
            if (changedScene) presence(client.projectId);
            broadcast(client.projectId, selectionMessage(client), { except: socket });
          } else {
            broadcast(client.projectId, { type: "cursor", id: client.id, name: client.name, color: client.color, ...value }, { except: socket });
          }
        } catch (error) { invalid(error); }
        finally { running[kind] = false; if (incoming[kind]) relay(kind); }
      }
      socket.on("message", async (bytes) => {
        try {
          const message = JSON.parse(bytes.toString());
          if (!message || typeof message !== "object" || Array.isArray(message)) throw new Error("Expected a message.");
          if (message.type === "ping") {
            if (clients.has(socket)) { sessions.touch(socket); socket.send(JSON.stringify({ type: "pong" })); }
            return;
          }
          if (message.type === "leave") {
            ++joinVersion;
            clearRelay();
            const projectId = clients.get(socket)?.projectId;
            sessions.leave(socket);
            syncPresenceExpiry();
            if (projectId) presence(projectId);
            return;
          }
          if (message.type === "join") {
            if (typeof message.projectId !== "string" || !safeId.test(message.projectId)) throw new Error("Invalid project.");
            joins = joins.filter((at) => Date.now() - at < 1000);
            if (joins.length >= 10) throw new Error("Too many joins.");
            joins.push(Date.now());
            const version = ++joinVersion;
            clearRelay();
            const access = await authorize(req, new URL(req.url, `http://${host}:${port}`));
            requireProject(access, message.projectId);
            await store.getProject(message.projectId);
            if (version !== joinVersion || socket.readyState !== 1) return;
            const currentAccess = await authorize(req, new URL(req.url, `http://${host}:${port}`));
            requireProject(currentAccess, message.projectId);
            if (version !== joinVersion || socket.readyState !== 1) return;
            const previous = clients.get(socket)?.projectId;
            const client = sessions.join(socket, { projectId: message.projectId, name: message.name, grantId: currentAccess.grantId });
            syncPresenceExpiry();
            client.actorId = typeof message.clientId === "string" && safeId.test(message.clientId) ? message.clientId : null;
            req.access = currentAccess;
            if (previous && previous !== message.projectId) presence(previous);
            presence(message.projectId);
            for (const other of clients.values()) if (other !== client && other.projectId === message.projectId && other.selection)
              socket.send(JSON.stringify(selectionMessage(other)));
            const latest = await store.getProject(message.projectId);
            if (version !== joinVersion || clients.get(socket) !== client || socket.readyState !== 1) return;
            if (latest.trashedAt && client.grantId) forbidden("This shared file is unavailable.");
            if (latest.trashedAt) socket.send(JSON.stringify({ type: "project-lifecycle", projectId: message.projectId, state: "trashed" }));
            socket.send(JSON.stringify({ type: "comments", comments: latest.comments }));
            return;
          }
          if (["cursor", "selection"].includes(message.type) && clients.has(socket)) {
            if (message.type === "selection" && (!Array.isArray(message.layerIds) || message.layerIds.length > 200)) throw new Error("Too many selected layers.");
            incoming[message.type] = { message, version: joinVersion, client: clients.get(socket) };
            relay(message.type);
            return;
          }
          throw new Error("Unknown collaboration message.");
        } catch (error) { invalid(error); }
      });
      socket.on("close", () => {
        ++joinVersion;
        clearRelay();
        const id = clients.get(socket)?.projectId;
        sessions.leave(socket);
        syncPresenceExpiry();
        if (id) presence(id);
      });
      socket.on("error", () => {});
    });
  }

  function closeAll() {
    clearInterval(presenceExpiry);
    presenceExpiry = null;
    for (const socket of clients.keys()) socket.close();
  }

  return {
    attach, broadcast, documentAuthor, projectUnavailable, revokeGrantSockets,
    pointing, commentToAgent, broadcastComments, closeAll,
  };
}
