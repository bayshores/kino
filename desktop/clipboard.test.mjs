import assert from "node:assert/strict";
import test from "node:test";
import { allowClipboardPermission, allowDesktopPermission } from "./clipboard.mjs";

const origin = "http://127.0.0.1:51905";

test("allowDesktopPermission permits clipboard-sanitized-write and notifications on the local origin only", () => {
  assert.equal(allowDesktopPermission("clipboard-sanitized-write", `${origin}/?project=demo`, origin), true);
  assert.equal(allowDesktopPermission("clipboard-sanitized-write", origin, origin), true);
  assert.equal(allowDesktopPermission("notifications", `${origin}/?project=demo`, origin), true);
  assert.equal(allowDesktopPermission("notifications", origin, origin), true);

  // Other permissions remain denied even on the local origin.
  for (const permission of ["clipboard-read", "media", "camera", "microphone", "geolocation", "openExternal"]) {
    assert.equal(allowDesktopPermission(permission, `${origin}/`, origin), false, permission);
  }

  // Foreign origins, wrong ports, and empty origins remain denied for both allowed permissions.
  for (const permission of ["clipboard-sanitized-write", "notifications"]) {
    assert.equal(allowDesktopPermission(permission, "http://127.0.0.1:9999/", origin), false);
    assert.equal(allowDesktopPermission(permission, "https://example.com/", origin), false);
    assert.equal(allowDesktopPermission(permission, "file:///tmp/boot.html", origin), false);
    assert.equal(allowDesktopPermission(permission, `${origin}/`, ""), false);
    assert.equal(allowDesktopPermission(permission, "", origin), false);
  }
});

test("allowClipboardPermission stays scoped to clipboard-sanitized-write on the local origin", () => {
  assert.equal(allowClipboardPermission("clipboard-sanitized-write", `${origin}/`, origin), true);
  assert.equal(allowClipboardPermission("notifications", `${origin}/`, origin), false);
});
