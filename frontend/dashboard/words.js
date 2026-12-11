// The words the dashboard shows. The choices and limits themselves come from the settings schema
// (engine/settings.js), which the server checks with too; frontend/dashboardSettings.test.js
// checks every word list here still matches it.
import {
  APPROVAL_KINDS as APPROVAL_DESCRIPTIONS, DEFAULT_STOP_RULES, STOP_NAMES,
} from "../../engine/settings.js";

export { DRAFT_WIDTHS, EXPORT_FORMATS, EXPORT_FPS, FRAMES_AT_ONCE_CHOICES, STOP_KINDS, STOP_SKIP_FIELDS } from "../../engine/settings.js";

// The words for each approval kind (decision D3), worded as the person's action.
export const APPROVAL_WORDS = {
  "final-render": "final render over the frame limit",
  "delete-scene": "delete a scene",
  "delete-project": "archive a project",
  "overwrite-export": "overwrite an export file",
  "large-import": "import over the size limit",
  "share-link": "create a share link",
  "crew-budget": "let an agent go past its budget",
};

export const APPROVAL_KINDS = Object.keys(APPROVAL_DESCRIPTIONS);

// The brief's lines, in the order the agent saves and the panel shows them (the server's
// BRIEF_FIELDS in backend/agent/brief.mjs), and the words for each.
export const BRIEF_LABELS = {
  message: "message",
  plays_on: "plays on",
  made_from: "made from",
  look_sound: "look and sound",
  never: "never",
  key_moment: "key moment",
  idea: "idea",
};

// The rendering settings' words (engine/settings.js VIDEO_ENCODERS and VIDEO_QUALITIES). "auto"
// comes first in each select, named after what it picks on this computer.
export const VIDEO_ENCODER_WORDS = {
  software: "Software (libx264)",
  videotoolbox: "VideoToolbox (Apple)",
  nvenc: "NVENC (NVIDIA)",
  amf: "AMF (AMD)",
  qsv: "Quick Sync (Intel)",
  vaapi: "VA-API (Linux)",
};
export const VIDEO_QUALITY_WORDS = { small: "Smaller file", standard: "Standard", high: "High" };

// The stops (direction plan §6), in the order a video meets them, by their names. The settings
// save each as approvals["checkpoint-<kind>"] (ask or allow) and limits[<skip field>] (whole seconds).
export const STOP_WORDS = STOP_NAMES;
export const STOP_DEFAULT_SKIP = DEFAULT_STOP_RULES.skipUnder;
// How an answer to a stop reads on the dashboard (its read_as).
export const READ_WORDS = { approve: "approved", "approve with notes": "approved with notes", redo: "redo", "stop asking": "stop asking" };
