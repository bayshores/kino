#!/usr/bin/env bash
set -euo pipefail

# Build or verify the pinned macOS arm64 static media tools (ffmpeg, ffprobe, gifski) and
# first-party Swift helpers inside .local/macos-tools/ without Node.js.
# Default (no args): print the pinned build plan only (no network or build work).

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
CONFIG_PATH="${SCRIPT_DIR}/macos-tools.json"

if [[ ! -f "${CONFIG_PATH}" ]]; then
  echo "error: missing config file: ${CONFIG_PATH}" >&2
  exit 1
fi

if ! command -v python3 >/dev/null 2>&1; then
  echo "error: python3 is required to read scripts/macos-tools.json" >&2
  exit 1
fi

exec python3 - "${REPO_ROOT}" "${CONFIG_PATH}" "$@" <<'PY'
import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path
from urllib.parse import urlparse

REPO_ROOT = Path(sys.argv[1]).resolve()
CONFIG_PATH = Path(sys.argv[2]).resolve()
ARGS = sys.argv[3:]

PRIVATE_ROOT = REPO_ROOT / ".local" / "macos-tools"
ARCHIVE_CACHE = PRIVATE_ROOT / "cache" / "archives"
OUTPUT_PATH = PRIVATE_ROOT / "dist"
SWIFT_DIR = REPO_ROOT / "crates" / "kino-platform" / "swift"

SWIFT_HELPERS = [
    ("kino-voice", "13.0", []),
    ("kino-cutout", "13.0", []),
    ("kino-measure", "13.0", []),
    ("kino-recorder", "13.0", []),
    ("kino-frames", "13.0", []),
    ("kino-browser", "14.0", []),
    ("kino-apps", "14.0", []),
    ("kino-script-host", "14.0", ["-framework", "AppKit", "-framework", "WebKit", "-framework", "CoreGraphics", "-framework", "Foundation"]),
]

BINARIES = ["ffmpeg", "ffprobe", "gifski"] + [name for name, _, _ in SWIFT_HELPERS]
MANIFEST_SCHEMA = 9
MAX_ARCHIVE_BYTES = 32 * 1024 * 1024
MAX_KEY_BYTES = 1024 * 1024

ARCHIVE_HOSTS = {
    "ffmpeg.org",
    "code.videolan.org",
    "github.com",
    "codeload.github.com",
    "ftp.osuosl.org",
    "distfiles.ariadne.space",
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
}

ALLOWED_DYLIB_PREFIXES = (
    "/usr/lib/",
    "/System/Library/",
    "/System/Cryptexes/App/usr/lib/",
    "/System/Volumes/Preboot/Cryptexes/OS/usr/lib/",
)

INHERITED_BUILD_RE = re.compile(
    r"^(?:CC|CXX|CPP|CFLAGS|CXXFLAGS|CPPFLAGS|LDFLAGS|LIBS|AR|ARFLAGS|RANLIB|NM|LD|AS|"
    r"PKG_CONFIG(?:_.*)?|RUSTC|RUSTDOC|RUSTFLAGS|RUSTDOCFLAGS|CARGO_ENCODED_RUSTFLAGS|"
    r"CARGO_TARGET_.*_LINKER|RUSTC_WRAPPER|RUSTC_WORKSPACE_WRAPPER|MAKEFLAGS|MFLAGS|GNUMAKEFLAGS)$",
    re.IGNORECASE,
)

CONFIG = json.loads(CONFIG_PATH.read_text(encoding="utf-8"))
JOBS = int(CONFIG.get("target", {}).get("jobs", 2))
SIGNING_FINGERPRINT = CONFIG["tools"]["ffmpeg"]["signingKeyFingerprint"]


def fail(msg: str) -> None:
    print(f"error: {msg}", file=sys.stderr)
    sys.exit(1)


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        while True:
            chunk = f.read(1024 * 1024)
            if not chunk:
                break
            h.update(chunk)
    return h.hexdigest()


def run(cmd: list[str], cwd: Path | None = None, env: dict[str, str] | None = None, capture: bool = False) -> str:
    res = subprocess.run(
        cmd,
        cwd=str(cwd) if cwd else None,
        env=env,
        stdout=subprocess.PIPE if capture else None,
        stderr=subprocess.PIPE if capture else None,
        text=True,
        check=False,
    )
    if res.returncode != 0:
        err = (res.stderr or "").strip() if capture else ""
        detail = f"\n{err}" if err else ""
        fail(f"{os.path.basename(cmd[0])} failed ({res.returncode}).{detail}")
    return res.stdout if capture else ""


def print_plan() -> None:
    t = CONFIG["tools"]
    target = CONFIG["target"]
    print("Pinned kino macOS arm64 media-tool build (plan only; no network or build work).")
    print(f"Target: macOS {target['minimumMacOS']}+ {target['architecture']}; build jobs capped at {JOBS}.")
    print(
        f"FFmpeg {t['ffmpeg']['version']}, x264 {t['x264']['version']}, "
        f"libvpx {t['libvpx']['version']}, Opus {t['opus']['version']}, Gifski {t['gifski']['version']}."
    )
    for name, min_os, _ in SWIFT_HELPERS:
        print(f"{name}: compiled from crates/kino-platform/swift/{name}.swift (macOS {min_os}+).")
    print(f"Output: {OUTPUT_PATH}")
    print("Run with --build to download hash-pinned upstream sources, verify FFmpeg's signature, and build only inside .local/macos-tools.")
    print("Run with --verify to check a previously built bundle without changing it.")


def source_archive_names() -> dict[str, str]:
    t = CONFIG["tools"]
    return {
        "ffmpeg": f"ffmpeg-{t['ffmpeg']['version']}.tar.xz",
        "x264": f"x264-{t['x264']['commit']}.tar.gz",
        "libvpx": f"libvpx-{t['libvpx']['version']}.tar.gz",
        "opus": f"opus-{t['opus']['version']}.tar.gz",
        "pkgconf": f"pkgconf-{t['pkgconf']['version']}.tar.xz",
        "gifski": f"gifski-{t['gifski']['version']}.tar.gz",
    }


def clean_build_env(overrides: dict[str, str]) -> dict[str, str]:
    env = {k: v for k, v in os.environ.items() if not INHERITED_BUILD_RE.match(k)}
    for k in (
        "CFLAGS", "CXXFLAGS", "CPPFLAGS", "LDFLAGS", "LIBS", "PKG_CONFIG_PATH",
        "MAKEFLAGS", "MFLAGS", "GNUMAKEFLAGS", "RUSTFLAGS", "RUSTDOCFLAGS", "CARGO_ENCODED_RUSTFLAGS",
    ):
        env[k] = ""
    env.update(overrides)
    return env


def replace_template(value: str, subs: dict[str, str]) -> str:
    def repl(match: re.Match[str]) -> str:
        key = match.group(1)
        if key not in subs:
            fail(f"Unknown build recipe placeholder: {key}")
        return subs[key]

    return re.sub(r"\{([A-Za-z][A-Za-z0-9]*)\}", repl, value)


def verify_system_only_dylibs(binary: Path) -> list[str]:
    out = run(["xcrun", "otool", "-L", str(binary)], capture=True)
    deps: list[str] = []
    for line in out.splitlines()[1:]:
        dep = line.strip().split(" (", 1)[0].strip()
        if dep:
            deps.append(dep)
    bad = [d for d in deps if not any(d.startswith(p) for p in ALLOWED_DYLIB_PREFIXES)]
    if bad:
        fail(f"{binary.name} depends on non-system libraries:\n" + "\n".join(bad))
    return deps


def parse_ffmpeg_codecs(output: str) -> list[str]:
    codecs: set[str] = set()
    for line in output.splitlines():
        m = re.match(r"^\s*[A-Z.]{6}\s+([A-Za-z0-9_.+-]+)\s+", line)
        if m:
            codecs.add(m.group(1))
    return sorted(codecs)


def assert_required_codecs(ffmpeg_bin: Path) -> dict[str, list[str]]:
    enc = parse_ffmpeg_codecs(run([str(ffmpeg_bin), "-hide_banner", "-encoders"], capture=True))
    dec = parse_ffmpeg_codecs(run([str(ffmpeg_bin), "-hide_banner", "-decoders"], capture=True))
    detected = {"encoders": enc, "decoders": dec}
    for kind in ("encoders", "decoders"):
        have = set(detected[kind])
        missing = [c for c in CONFIG["requiredCodecs"][kind] if c not in have]
        if missing:
            fail(f"{ffmpeg_bin.name} is missing required FFmpeg {kind}: {', '.join(missing)}.")
    return detected


def require_system_zlib(deps: list[str]) -> str:
    for d in deps:
        if re.match(r"^/usr/lib/libz(?:\.\d+)?\.dylib$", d):
            return d
    fail("FFmpeg is missing the expected macOS system zlib dependency (libz.1.dylib).")
    raise AssertionError("unreachable")


def download_verified(url: str, dst: Path, expected_sha: str | None, allowed_hosts: set[str], max_bytes: int) -> Path:
    if expected_sha and dst.is_file():
        actual = sha256_file(dst)
        if actual != expected_sha:
            fail(f"Cached source hash mismatch: {dst.name}.")
        return dst

    parsed = urlparse(url)
    if parsed.scheme != "https":
        fail(f"Refusing non-HTTPS URL: {url}")

    tmp_dir = Path(tempfile.mkdtemp(prefix=".download-", dir=str(dst.parent)))
    tmp_file = tmp_dir / dst.name
    try:
        final_url = run(
            [
                "/usr/bin/curl",
                "--disable", "--fail", "--silent", "--show-error", "--location",
                "--max-redirs", "5", "--proto", "=https", "--proto-redir", "=https",
                "--max-filesize", str(max_bytes),
                "--output", str(tmp_file),
                "--write-out", "%{url_effective}",
                url,
            ],
            capture=True,
        ).strip()
        final_host = urlparse(final_url).hostname or ""
        if final_host not in allowed_hosts:
            fail(f"Refusing unexpected redirect host: {final_host}")
        if tmp_file.stat().st_size > max_bytes:
            fail(f"Download exceeds size limit ({max_bytes} bytes): {url}")
        if expected_sha:
            actual = sha256_file(tmp_file)
            if actual != expected_sha:
                fail(f"SHA-256 mismatch for {dst.name}: expected {expected_sha}, got {actual}.")
        os.replace(tmp_file, dst)
        return dst
    finally:
        shutil.rmtree(tmp_dir, ignore_errors=True)


def verify_ffmpeg_signature(archive: Path, signature: Path, key: Path) -> None:
    gpg_home = Path(tempfile.mkdtemp(prefix="kino-gpg-"))
    os.chmod(gpg_home, 0o700)
    env = dict(os.environ, GNUPGHOME=str(gpg_home))
    try:
        out = run(["gpg", "--batch", "--no-options", "--with-colons", "--show-keys", "--fingerprint", str(key)], env=env, capture=True)
        in_pub = False
        primary_fprs: list[str] = []
        for line in out.splitlines():
            fields = line.split(":")
            if fields[0] == "pub":
                in_pub = True
            elif fields[0] == "sub":
                in_pub = False
            elif fields[0] == "fpr" and in_pub and len(fields) > 9:
                primary_fprs.append(fields[9])
                in_pub = False
        if SIGNING_FINGERPRINT not in primary_fprs:
            fail("FFmpeg release primary-key fingerprint did not match the pinned official key.")
        run(["gpg", "--batch", "--no-options", "--import", str(key)], env=env)
        ver = run(["gpg", "--batch", "--no-options", "--status-fd", "1", "--verify", str(signature), str(archive)], env=env, capture=True)
        valid = False
        for m in re.finditer(r"^\[GNUPG:\] VALIDSIG (.+)$", ver, re.MULTILINE):
            parts = m.group(1).strip().split()
            signing_fpr = parts[0] if len(parts) > 0 else ""
            primary_fpr = parts[9] if len(parts) > 9 else ""
            if signing_fpr == SIGNING_FINGERPRINT or primary_fpr == SIGNING_FINGERPRINT:
                valid = True
                break
        if not valid:
            fail("FFmpeg release signature did not validate with the pinned official primary signing key.")
    finally:
        subprocess.run(["gpgconf", "--kill", "gpg-agent"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        shutil.rmtree(gpg_home, ignore_errors=True)


def extract_archive(archive: Path, dst: Path) -> Path:
    dst.mkdir(parents=True, exist_ok=True)
    listing = run(["tar", "-tf", str(archive)], capture=True).splitlines()
    roots: set[str] = set()
    for entry in listing:
        norm = entry.lstrip("./")
        if not norm:
            continue
        if norm.startswith("/") or ".." in Path(norm).parts:
            fail(f"Unsafe path in source archive: {archive.name}")
        roots.add(norm.split("/", 1)[0])
    if len(roots) != 1:
        fail(f"Expected one root folder in {archive.name}; found {len(roots)}.")
    run(["tar", "-xf", str(archive), "-C", str(dst)])
    return dst / next(iter(roots))


def assert_host() -> None:
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        fail(f"This source build is pinned for macOS arm64; current host is {platform.system()}/{platform.machine()}.")
    for cmd in (
        ["xcrun", "--find", "clang"],
        ["xcrun", "--show-sdk-path"],
        ["xcrun", "--find", "otool"],
        ["xcrun", "--find", "lipo"],
        ["xcrun", "--find", "swiftc"],
        ["make", "--version"],
        ["tar", "--version"],
        ["gpg", "--version"],
        ["cargo", "--version"],
        ["rustc", "--version"],
    ):
        run(cmd, capture=True)


def build_bundle() -> None:
    assert_host()
    if OUTPUT_PATH.exists():
        fail(f"Build output already exists at {OUTPUT_PATH}; review it before removing it.")

    ARCHIVE_CACHE.mkdir(parents=True, exist_ok=True)
    work = Path(tempfile.mkdtemp(prefix=".work-", dir=str(PRIVATE_ROOT)))
    try:
        compilers = {
            key: run(["xcrun", "--find", tool], capture=True).strip()
            for key, tool in (("CC", "clang"), ("CXX", "clang++"), ("AR", "ar"), ("RANLIB", "ranlib"), ("NM", "nm"))
        }
        sdk_root = run(["xcrun", "--show-sdk-path"], capture=True).strip()
        min_macos = CONFIG["target"]["minimumMacOS"]
        cargo_home = work / "cargo-home"
        stage = work / "stage"
        pkgconf_prefix = work / "pkgconf"
        out = work / "dist"
        stage.mkdir(parents=True, exist_ok=True)

        env_base = clean_build_env({
            **compilers,
            "LD": compilers["CC"],
            "CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER": compilers["CC"],
            "MACOSX_DEPLOYMENT_TARGET": min_macos,
            "SDKROOT": sdk_root,
            "CARGO_HOME": str(cargo_home),
            "CARGO_BUILD_JOBS": str(JOBS),
            "CARGO_TARGET_AARCH64_APPLE_DARWIN_MACOSX_DEPLOYMENT_TARGET": min_macos,
        })

        archive_names = source_archive_names()
        archives: dict[str, Path] = {}
        for name in ("ffmpeg", "x264", "libvpx", "opus", "pkgconf", "gifski"):
            tool = CONFIG["tools"][name]
            archives[name] = download_verified(tool["url"], ARCHIVE_CACHE / archive_names[name], tool["sha256"], ARCHIVE_HOSTS, MAX_ARCHIVE_BYTES)

        signing_key = download_verified(CONFIG["tools"]["ffmpeg"]["signingKeyUrl"], work / "ffmpeg-devel.asc", None, {"ffmpeg.org"}, MAX_KEY_BYTES)
        signature = download_verified(
            CONFIG["tools"]["ffmpeg"]["signatureUrl"],
            work / f"ffmpeg-{CONFIG['tools']['ffmpeg']['version']}.tar.xz.asc",
            None,
            {"ffmpeg.org"},
            MAX_KEY_BYTES,
        )
        verify_ffmpeg_signature(archives["ffmpeg"], signature, signing_key)

        sources = {name: extract_archive(path, work / "src" / name) for name, path in archives.items()}

        pkgconf_args = [replace_template(a, {"pkgconfPrefix": str(pkgconf_prefix)}) for a in CONFIG["tools"]["pkgconf"]["configureArgs"]]
        run(["./configure", *pkgconf_args], cwd=sources["pkgconf"], env=env_base)
        run(["make", "-j", str(JOBS)], cwd=sources["pkgconf"], env=env_base)
        run(["make", "install"], cwd=sources["pkgconf"], env=env_base)
        pkg_config = str(pkgconf_prefix / "bin" / "pkgconf")

        env_pkg = dict(env_base, PKG_CONFIG=pkg_config, PKG_CONFIG_LIBDIR=str(stage / "lib" / "pkgconfig"), PKG_CONFIG_PATH="")

        for name in ("x264", "libvpx", "opus"):
            subs = {"stage": str(stage), "libvpxTarget": CONFIG["target"]["libvpxTarget"]}
            cfg_args = [replace_template(a, subs) for a in CONFIG["tools"][name]["configureArgs"]]
            src = sources[name]
            if name == "libvpx":
                bdir = work / "build" / "libvpx"
                bdir.mkdir(parents=True, exist_ok=True)
                run([str(src / "configure"), *cfg_args], cwd=bdir, env=env_pkg)
                run(["make", "-j", str(JOBS)], cwd=bdir, env=env_pkg)
                run(["make", "install"], cwd=bdir, env=env_pkg)
            else:
                run(["./configure", *cfg_args], cwd=src, env=env_pkg)
                run(["make", "-j", str(JOBS)], cwd=src, env=env_pkg)
                run(["make", "install"], cwd=src, env=env_pkg)

        ffmpeg_args = [replace_template(a, {"stage": str(stage), "pkgConfig": pkg_config}) for a in CONFIG["tools"]["ffmpeg"]["configureArgs"]]
        run(["./configure", *ffmpeg_args], cwd=sources["ffmpeg"], env=env_pkg)
        run(["make", "-j", str(JOBS)], cwd=sources["ffmpeg"], env=env_pkg)
        run(["make", "install"], cwd=sources["ffmpeg"], env=env_pkg)

        gifski_src = sources["gifski"]
        lock_path = gifski_src / "Cargo.lock"
        lock_hash = sha256_file(lock_path)
        if lock_hash != CONFIG["tools"]["gifski"]["cargoLockSha256"]:
            fail(f"Gifski Cargo.lock hash mismatch: expected {CONFIG['tools']['gifski']['cargoLockSha256']}, got {lock_hash}.")
        vendor_cfg = run(["cargo", "vendor", "--locked", "--versioned-dirs", "vendor"], cwd=gifski_src, env=env_base, capture=True)
        (gifski_src / ".cargo").mkdir(parents=True, exist_ok=True)
        (gifski_src / ".cargo" / "config.toml").write_text(vendor_cfg, encoding="utf-8")
        run(["cargo", "build", *CONFIG["tools"]["gifski"]["cargoArgs"]], cwd=gifski_src, env=env_base)

        bin_dir = out / "bin"
        licenses_dir = out / "licenses"
        sources_dir = out / "sources"
        (sources_dir / "archives").mkdir(parents=True, exist_ok=True)
        bin_dir.mkdir(parents=True, exist_ok=True)
        licenses_dir.mkdir(parents=True, exist_ok=True)

        for name, src_bin in (
            ("ffmpeg", sources["ffmpeg"] / "ffmpeg"),
            ("ffprobe", sources["ffmpeg"] / "ffprobe"),
            ("gifski", gifski_src / "target" / "aarch64-apple-darwin" / "release" / "gifski"),
        ):
            dst = bin_dir / name
            shutil.copy2(src_bin, dst)
            os.chmod(dst, 0o755)

        for helper_name, helper_min_os, extra_flags in SWIFT_HELPERS:
            src_swift = SWIFT_DIR / f"{helper_name}.swift"
            if not src_swift.is_file():
                fail(f"Missing Swift helper source: {src_swift}")
            dst = bin_dir / helper_name
            run(["xcrun", "swiftc", "-O", "-target", f"arm64-apple-macos{helper_min_os}", *extra_flags, "-o", str(dst), str(src_swift)], env=env_base)
            os.chmod(dst, 0o755)

        detected_codecs = assert_required_codecs(bin_dir / "ffmpeg")

        for src_lic, lic_name in (
            (sources["ffmpeg"] / "COPYING.GPLv2", "FFmpeg-COPYING.GPLv2"),
            (sources["ffmpeg"] / "COPYING.LGPLv2.1", "FFmpeg-COPYING.LGPLv2.1"),
            (sources["x264"] / "COPYING", "x264-COPYING"),
            (sources["libvpx"] / "LICENSE", "libvpx-LICENSE"),
            (sources["opus"] / "COPYING", "opus-COPYING"),
            (sources["pkgconf"] / "COPYING", "pkgconf-COPYING"),
            (sources["gifski"] / "LICENSE", "gifski-LICENSE"),
        ):
            shutil.copy2(src_lic, licenses_dir / lic_name)

        for arch in archives.values():
            shutil.copy2(arch, sources_dir / "archives" / arch.name)
        shutil.copy2(signature, sources_dir / "archives" / signature.name)
        shutil.copy2(signing_key, sources_dir / "archives" / signing_key.name)
        shutil.copy2(lock_path, sources_dir / f"gifski-{CONFIG['tools']['gifski']['version']}-Cargo.lock")

        gifski_out = sources_dir / f"gifski-{CONFIG['tools']['gifski']['version']}"
        shutil.copytree(gifski_src, gifski_out, ignore=shutil.ignore_patterns("target"))

        rebuild_root = sources_dir / "rebuild"
        (rebuild_root / "scripts").mkdir(parents=True, exist_ok=True)
        (rebuild_root / "crates" / "kino-platform" / "swift").mkdir(parents=True, exist_ok=True)
        shutil.copy2(REPO_ROOT / "scripts" / "build-macos-tools.sh", rebuild_root / "scripts" / "build-macos-tools.sh")
        shutil.copy2(CONFIG_PATH, rebuild_root / "scripts" / "macos-tools.json")
        for helper_name, _, _ in SWIFT_HELPERS:
            shutil.copy2(SWIFT_DIR / f"{helper_name}.swift", rebuild_root / "crates" / "kino-platform" / "swift" / f"{helper_name}.swift")

        dep_map = {name: verify_system_only_dylibs(bin_dir / name) for name in BINARIES}
        zlib = require_system_zlib(dep_map["ffmpeg"])
        bin_hashes = {name: sha256_file(bin_dir / name) for name in BINARIES}

        manifest = {
            "schemaVersion": MANIFEST_SCHEMA,
            "target": CONFIG["target"],
            "sourceVersions": {k: v["version"] for k, v in CONFIG["tools"].items()},
            "sourceHashes": {k: v["sha256"] for k, v in CONFIG["tools"].items()},
            "gifskiCargoLockSha256": lock_hash,
            "requiredCodecs": CONFIG["requiredCodecs"],
            "detectedCodecCapabilities": detected_codecs,
            "binaryHashes": bin_hashes,
            "dynamicDependencies": dep_map,
            "systemZlib": zlib,
        }
        (out / "build-manifest.json").write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")

        PRIVATE_ROOT.mkdir(parents=True, exist_ok=True)
        os.replace(out, OUTPUT_PATH)
        print(f"Built media tools and corresponding source bundle: {OUTPUT_PATH}")
    finally:
        shutil.rmtree(work, ignore_errors=True)


def verify_bundle() -> None:
    if not OUTPUT_PATH.is_dir():
        fail(f"Bundled media tools missing at {OUTPUT_PATH}. Run scripts/build-macos-tools.sh --build.")
    manifest_path = OUTPUT_PATH / "build-manifest.json"
    if not manifest_path.is_file():
        fail(f"Missing build manifest at {manifest_path}. Run scripts/build-macos-tools.sh --build.")
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))

    expected_versions = {k: v["version"] for k, v in CONFIG["tools"].items()}
    expected_hashes = {k: v["sha256"] for k, v in CONFIG["tools"].items()}
    if manifest.get("sourceVersions") != expected_versions or manifest.get("sourceHashes") != expected_hashes:
        fail("Build manifest source versions or hashes do not match scripts/macos-tools.json.")
    if manifest.get("gifskiCargoLockSha256") != CONFIG["tools"]["gifski"]["cargoLockSha256"]:
        fail("Build manifest Gifski Cargo.lock pin does not match scripts/macos-tools.json.")

    schema_version = int(manifest.get("schemaVersion") or 0)
    expected_binaries = [
        "ffmpeg", "ffprobe", "gifski",
        "kino-voice", "kino-cutout", "kino-measure", "kino-recorder", "kino-frames",
    ]
    if schema_version >= 7:
        expected_binaries.append("kino-script-host")
    if schema_version >= 8:
        expected_binaries.append("kino-browser")
    if schema_version >= 9:
        expected_binaries.append("kino-apps")

    bin_dir = OUTPUT_PATH / "bin"
    dep_map: dict[str, list[str]] = {}
    for name in expected_binaries:
        binary = bin_dir / name
        if not binary.is_file():
            fail(f"Missing binary in bundle: {binary}")
        expected_hash = (manifest.get("binaryHashes") or {}).get(name, "")
        if not re.match(r"^[a-f0-9]{64}$", expected_hash) or sha256_file(binary) != expected_hash:
            fail(f"{name} binary SHA-256 mismatch against build-manifest.json.")
        arch_out = run(["xcrun", "lipo", "-info", str(binary)], capture=True)
        if "arm64" not in arch_out:
            fail(f"{name} is not an arm64 binary.")
        dep_map[name] = verify_system_only_dylibs(binary)

    require_system_zlib(dep_map["ffmpeg"])
    assert_required_codecs(bin_dir / "ffmpeg")

    licenses_dir = OUTPUT_PATH / "licenses"
    if not licenses_dir.is_dir():
        fail(f"Missing licenses directory: {licenses_dir}")
    for lic_name in (
        "FFmpeg-COPYING.GPLv2",
        "FFmpeg-COPYING.LGPLv2.1",
        "x264-COPYING",
        "libvpx-LICENSE",
        "opus-COPYING",
        "pkgconf-COPYING",
        "gifski-LICENSE",
    ):
        if not (licenses_dir / lic_name).is_file():
            fail(f"Missing required license file: {licenses_dir / lic_name}")

    sources_dir = OUTPUT_PATH / "sources"
    archive_dir = sources_dir / "archives"
    if not archive_dir.is_dir():
        fail(f"Missing corresponding-source archives directory: {archive_dir}")
    for tool_name, archive_name in source_archive_names().items():
        archive_path = archive_dir / archive_name
        if not archive_path.is_file():
            fail(f"Missing {tool_name} source archive: {archive_path}")
        if sha256_file(archive_path) != CONFIG["tools"][tool_name]["sha256"]:
            fail(f"{tool_name} source archive SHA-256 mismatch: {archive_path}")
    for sig_name in (f"ffmpeg-{CONFIG['tools']['ffmpeg']['version']}.tar.xz.asc", "ffmpeg-devel.asc"):
        if not (archive_dir / sig_name).is_file():
            fail(f"Missing FFmpeg signature file: {archive_dir / sig_name}")

    gifski_ver = CONFIG["tools"]["gifski"]["version"]
    gifski_src_dir = sources_dir / f"gifski-{gifski_ver}"
    gifski_lock = gifski_src_dir / "Cargo.lock"
    if not gifski_lock.is_file() or sha256_file(gifski_lock) != CONFIG["tools"]["gifski"]["cargoLockSha256"]:
        fail(f"Missing or mismatched Gifski corresponding-source Cargo.lock: {gifski_lock}")
    if not (gifski_src_dir / ".cargo" / "config.toml").is_file():
        fail(f"Missing vendored Cargo configuration in {gifski_src_dir}")
    vendor_dir = gifski_src_dir / "vendor"
    if not vendor_dir.is_dir() or not any(vendor_dir.iterdir()):
        fail(f"Missing or empty vendored Gifski crate sources in {vendor_dir}")

    rebuild_dir = sources_dir / "rebuild"
    bundled_cfg_path = rebuild_dir / "scripts" / "macos-tools.json"
    if not bundled_cfg_path.is_file():
        fail(f"Missing rebuild config: {bundled_cfg_path}")
    if json.loads(bundled_cfg_path.read_text(encoding="utf-8")) != CONFIG:
        fail("Bundled rebuild scripts/macos-tools.json differs from workspace config.")
    if schema_version >= 7:
        if not (rebuild_dir / "scripts" / "build-macos-tools.sh").is_file():
            fail(f"Missing rebuild script: {rebuild_dir / 'scripts' / 'build-macos-tools.sh'}")
        for helper_name in (name for name, _, _ in SWIFT_HELPERS if name in expected_binaries):
            helper_copy = rebuild_dir / "crates" / "kino-platform" / "swift" / f"{helper_name}.swift"
            if not helper_copy.is_file():
                fail(f"Missing rebuild Swift helper source: {helper_copy}")

    print(f"Verified pinned macOS media-tool bundle at {OUTPUT_PATH}")


if not ARGS or ARGS == ["-h"] or ARGS == ["--help"]:
    print_plan()
elif ARGS == ["--build"]:
    build_bundle()
elif ARGS == ["--verify"]:
    verify_bundle()
else:
    fail("Usage: scripts/build-macos-tools.sh [--build|--verify]")
PY
