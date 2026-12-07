// Unified boot screen shared by frontend/main.jsx and Dashboard.jsx so cold start,
// chunk loading, and initial snapshot never flash or jump layouts, matching desktop/boot.html.
import React from "react";
import kinoIconUrl from "./kino-icon.png";

export function BootScreen({ status = "Starting kino", error = "", onRetry = null }) {
  return (
    <main className="boot-screen" aria-live="polite">
      <div className="boot-drag" aria-hidden="true" />
      <div className="boot-center">
        <img className="boot-mark" src={kinoIconUrl} width={40} height={40} alt="" draggable={false} />
        <strong className="boot-word">kino</strong>
        <p className={`boot-status${error ? " is-error" : ""}`} role={error ? "alert" : undefined}>
          {error || status}
        </p>
        {!error ? (
          <span className="boot-rail" aria-hidden="true">
            <span className="boot-rail-bar" />
          </span>
        ) : onRetry ? (
          <button type="button" className="boot-retry" onClick={onRetry}>Retry</button>
        ) : null}
      </div>
    </main>
  );
}
