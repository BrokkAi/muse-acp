# Security Policy

## Supported versions

Use the latest published release. Security fixes are developed on `master`
and delivered in new releases.

## Reporting a vulnerability

Do not disclose vulnerabilities, credentials, private repository contents, or
working exploits in a public issue.

Use GitHub's **Report a vulnerability** action
on the repository's Security page. If that action is unavailable, contact a
repository maintainer through a private channel listed on their GitHub profile
and ask them to open a draft security advisory for follow-up.

Include the affected version or commit, impact, reproduction steps, and any
suggested mitigation. Remove credentials and unrelated personal data from logs.

Security-sensitive areas include permission decisions, command presentation,
workspace path confinement, Muse process invocation, and Zed settings edits.

## Known limitations

These boundaries the adapter cannot close by itself are documented so that
deployments can decide how much they trust their workspace and local users.

### Editor path confinement is check-then-use

The editor bridge resolves each tool path, rejects anything whose canonical
target is outside the session roots, and refuses dangling symlinks before it
sends a path-based `fs/*` or `terminal/*` request to the editor. ACP carries
paths rather than file handles, so the editor opens the file after that check.
A local process that can mutate symlinks inside a workspace root can race the
window between the check and the editor's open. Closing that window requires
the editor to use `openat`-style resolution or to accept a handle.

Treat workspace roots as trusted. Do not give untrusted local processes write
access to them, and prefer editor or OS sandboxing where that assumption does
not hold.

### The editor bridge token may appear in Muse session logs

Each ACP session gets a random, loopback-only bearer token. Muse receives it in
the session MCP configuration, so a Muse session log may contain it. The token
only names that session's editor tools; writes and commands still pass through
the host's approvals. The adapter drops the token when the ACP session closes
or is deleted, so a later resume mints a fresh one, but a log written while the
session was open still contains the old value.

Treat Muse session logs as sensitive, and redact them before sharing.
