# Security Policy

Reims Studio ships prebuilt launcher binaries and engine bundles that run on a
user's host, plus a guest bridge that exposes a clipboard and file portal inside
the macOS VM. We take reports about all of these seriously.

## Supported versions

| Version | Supported |
|---|---|
| Latest `v1.x` release | Yes |
| Older `v1.x` releases | Fixes are backported only for critical issues, on request |
| Untagged builds, forks and self-modified bundles | No |

Engine bundles are separate artifacts: report a problem in QEMU, `reims-vgpu` or
the guest assets to their own projects first, and tell us as well if the
launcher's packaging makes it worse.

## Reporting a vulnerability

Do **not** open a public issue, pull request or discussion for a vulnerability.

Report it privately through GitHub Security Advisories:

<https://github.com/Fellmonkey/reims-studio/security/advisories/new>

If that channel is unavailable, open a public issue that only asks for a private
contact address and contains no technical detail.

Please include:

- the affected release tag and host OS, plus the engine channel and `engine_id`;
- a description of the impact (what an attacker gains);
- reproduction steps or a proof of concept, minimal and offline if possible;
- whether the issue also affects upstream `reims-vgpu`, QEMU or the guest
  agent;
- any suggested fix, if you have one.

## Our process

1. We acknowledge a report within five working days.
2. We confirm the issue privately, agree on a disclosure date with you, and
   credit you in the advisory unless you ask otherwise.
3. We prepare a fix, a regression check named in `tests/regressions.tsv`, and a
   release with provenance attestations.
4. We publish the advisory and the patched release together. If a report cannot
   be reproduced on a supported release, we close it explaining why.

We do not run a paid bounty program.

## Scope

In scope:

- the launcher (`reims-studio`) and the Vulkan selection layer;
- the guest bridge and its token handling;
- the release pipeline: artifact names, checksums, provenance attestations and
  the engine `index.json` / `manifest.json` contracts;
- the engine bundle contents as packaged by this repository.

Out of scope:

- vulnerabilities that require an already-compromised host or an attacker who
  can write to the portable folder;
- missing hardening without a demonstrated impact (for example "no code
  signing" or "no sandbox around QEMU");
- issues in upstream QEMU, `reims-vgpu`, macOS or GPU drivers that the launcher
  cannot fix — report them upstream, and copy us only if packaging is involved;
- denial of service against your own VM.

## Handling secrets in reports

Never paste a live bridge token, `settings.toml` from a real installation, or
full `stderr` dumps that may contain host paths and user names. Redact them.

## Safe harbor

We will not pursue legal action against researchers who test against their own
installation, avoid damaging data, do not access other users' systems and give
us reasonable time to fix the issue before publishing.
