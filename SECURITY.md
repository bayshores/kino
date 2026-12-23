# Security Policy

kino is a local, open-source motion design engine. It runs on `127.0.0.1` with no user accounts, cloud backend, login, or billing.

## Supported Versions

| Version | Supported |
| --- | --- |
| 0.2.x | Yes (alpha) |
| < 0.2.0 | No |

## Reporting a Vulnerability

Please do not open a public GitHub issue with exploit details or proof-of-concept payloads.

Report security issues privately through GitHub Security Advisories:
https://github.com/bayshores/kino/security/advisories/new

If private advisory reporting is not available, open a minimal GitHub issue asking for a private reporting channel without posting vulnerability details.

Include:
- Affected version or commit hash.
- Clear steps to reproduce the issue.
- Impact and affected component (engine, local server, Mac app, MCP/CLI, or Swift helper).
- A suggested fix, if you have one.

## Response Expectations

kino is maintained on a best-effort open-source basis.
- Initial acknowledgment: within 5 business days.
- Triage update or remediation plan: within 14 days.
- Coordinated disclosure: after a fix is released (default 90-day disclosure window if unresolved).

## Scope

In scope:
- Command injection or arbitrary code execution via untrusted project, SVG, media, or API inputs.
- Path traversal or unauthorized file read/write outside the active project or kino data directory.
- Sandbox escapes from script layers (`kino-script-host`) or from a web page kino films (`kino-browser`).
- App updates that install without a valid signature or without the person's consent.
- An agent getting past an approval, a stop, or the limits on what it may read.
- Local server owner-token, `Origin`, or revocable capability share-link bypasses.

Out of scope:
- Vulnerabilities in third-party coding agents or optional user-installed external tools (such as `yt-dlp`).
- Attacks that already require arbitrary local shell execution as the same OS user without escalating beyond what that user can run directly.
