// `npm run desktop:release`: the Mac app as a signed, notarized disk image
// (release/kino-<version>-arm64.dmg) plus the signed zip and latest-mac.yml update feed
// that in-app auto-updates download from GitHub Releases.
//
// Needs, on this Mac's keychain:
// - a "Developer ID Application" certificate (Apple Developer membership);
// - notarization credentials saved once with
//   `xcrun notarytool store-credentials kino --apple-id <Apple ID> --team-id <team>`
//   (another profile name: KINO_NOTARY_PROFILE).
// `--no-notarize` stops after signing, to check the build without sending it to Apple.
//
// Unlike `npm run desktop:pack` (ad-hoc signed, for this Mac only), every program in the app,
// the bundled FFmpeg, Gifski and kino helpers included, is signed with the hardened runtime:
// Apple refuses to notarize an app that holds a program without it.
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFile, readdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { Arch, Platform, build } from "electron-builder";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const notarize = !process.argv.includes("--no-notarize");
const profile = process.env.KINO_NOTARY_PROFILE || "kino";

function run(command, args, { quiet = false } = {}) {
  const result = spawnSync(command, args, { cwd: root, encoding: "utf8", stdio: quiet ? "pipe" : "inherit" });
  if (result.status !== 0) {
    if (quiet) process.stderr.write(`${result.stdout ?? ""}${result.stderr ?? ""}`);
    throw new Error(`${command} ${args.join(" ")} failed (${result.status ?? result.error?.message}).`);
  }
  return result.stdout ?? "";
}

if (process.platform !== "darwin" || process.arch !== "arm64") throw new Error("The release is built on an Apple silicon Mac.");
// The certificate's 40-character hash: electron-builder signs with exactly this one.
const identity = run("security", ["find-identity", "-v", "-p", "codesigning"], { quiet: true }).match(/([0-9A-F]{40}) "Developer ID Application: /)?.[1];
if (!identity) throw new Error('No "Developer ID Application" certificate in the keychain.');
if (notarize) run("xcrun", ["notarytool", "history", "--keychain-profile", profile], { quiet: true });

run(process.execPath, ["scripts/build-macos-tools.mjs", "--verify"]);
run("npm", ["run", "build"]);

const pkg = JSON.parse(await readFile(path.join(root, "package.json"), "utf8"));
if (notarize) process.env.APPLE_KEYCHAIN_PROFILE = profile;
// The packager reads package.json's build section itself and merges this one into it. The update
// feed (publish) stays out of this copy: given twice, the merge writes the list into its own first
// entry and the packager refuses the result.
const { publish: feedOnDisk, ...settings } = pkg.build;
if (!feedOnDisk) throw new Error("package.json build.publish is missing (the update feed).");
await build({
  projectDir: root,
  targets: Platform.MAC.createTarget(["dmg", "zip"], Arch.arm64),
  publish: "never",
  config: {
    ...settings,
    mac: {
      ...pkg.build.mac,
      // package.json's ad-hoc identity and unsigned tools are for desktop:pack; these replace them.
      identity,
      signIgnore: null,
      target: ["dmg", "zip"],
      // The zip's name too (the packager has no zip section): the update feed points at it.
      artifactName: "kino-${version}-${arch}.${ext}",
      hardenedRuntime: true,
      gatekeeperAssess: false,
      entitlements: "desktop/mac/entitlements.plist",
      entitlementsInherit: "desktop/mac/entitlements.plist",
      // electron-builder sends the signed app to Apple and attaches the ticket before the image and zip are made.
      notarize,
    },
    dmg: { sign: true, artifactName: "kino-${version}-${arch}.${ext}" },
  },
});

const release = path.join(root, "release");
const entries = await readdir(release);
const image = path.join(release, entries.find((name) => name === `kino-${pkg.version}-arm64.dmg`) || "");
const zipName = `kino-${pkg.version}-arm64.zip`;
const zipArchive = path.join(release, entries.find((name) => name === zipName) || "");
const updateManifest = path.join(release, entries.find((name) => name === "latest-mac.yml") || "");
const app = path.join(release, "mac-arm64", "kino.app");
const appUpdateConfig = path.join(app, "Contents/Resources/app-update.yml");
if (!entries.includes(`kino-${pkg.version}-arm64.dmg`)) throw new Error(`Missing release/kino-${pkg.version}-arm64.dmg.`);
if (!entries.includes(zipName)) throw new Error(`Missing release/${zipName} (required for macOS auto-updates).`);
if (!entries.includes("latest-mac.yml")) throw new Error("Missing release/latest-mac.yml (required for macOS auto-updates).");
const manifestText = await readFile(updateManifest, "utf8");
if (!manifestText.includes(zipName) || !manifestText.includes("sha512:")) {
  throw new Error(`release/latest-mac.yml does not reference ${zipName} with a sha512 hash.`);
}
await readFile(appUpdateConfig, "utf8").catch(() => {
  throw new Error("Missing Contents/Resources/app-update.yml inside kino.app (check package.json build.publish).");
});
run("codesign", ["--verify", "--deep", "--strict", app]);
if (notarize) {
  // The image is its own download, so it gets its own ticket.
  run("xcrun", ["notarytool", "submit", image, "--keychain-profile", profile, "--wait"]);
  run("xcrun", ["stapler", "staple", image]);
  // Stapling changed the image after the feed was written: state its real size and hash.
  const stapled = await readFile(image);
  const entry = new RegExp(`(url: kino-${pkg.version}-arm64\\.dmg\\n\\s+sha512: )\\S+(\\n\\s+size: )\\d+`);
  if (!entry.test(manifestText)) throw new Error("release/latest-mac.yml does not list the disk image.");
  await writeFile(updateManifest, manifestText.replace(entry, `$1${createHash("sha512").update(stapled).digest("base64")}$2${stapled.length}`));
  run("spctl", ["--assess", "--type", "open", "--context", "context:primary-signature", "--verbose=2", image]);
  run("spctl", ["--assess", "--type", "execute", "--verbose=2", app]);
}
const blockmaps = entries.filter((name) => name === `${zipName}.blockmap` || name === `kino-${pkg.version}-arm64.dmg.blockmap`);
console.log(`${notarize ? "Signed and notarized" : "Signed, not notarized"}: ${image}`);
console.log("Upload these files to the GitHub Release for auto-updates:");
for (const file of [image, zipArchive, updateManifest, ...blockmaps.map((name) => path.join(release, name))]) {
  console.log(`  - ${path.relative(root, file)}`);
}
