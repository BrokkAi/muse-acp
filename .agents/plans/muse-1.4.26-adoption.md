# Adopt the Muse 1.4.26 surface and compaction instructions

This ExecPlan is a living document. The sections `Progress`, `Surprises & Discoveries`, `Decision Log`, and `Outcomes & Retrospective` must be kept up to date as work proceeds. It is maintained in accordance with `.agents/PLANS.md` at the repository root.

## Purpose / Big Picture

`muse-acp` is an adapter between ACP, the protocol an editor such as Zed or a JetBrains IDE speaks to an agent, and MSP, the JSON-RPC protocol a `muse serve` process speaks. The adapter pins both its ACP library and the Muse protocol surface it has validated. When either moves, the adapter should move with it, and a user should gain the new host behavior without seeing any existing editor workflow change.

This change refreshes the dependency lock, moves the vendored and tested Muse surface from 1.4.25 to the 1.4.26 canary build, and adopts the two pieces of 1.4.26 that have a real editor-facing use. The headline feature is `/compact <instructions>`: on Muse 1.4.26 and later, an editor user can type `/compact Focus on the API changes` and Muse adds that text to the compaction summarizer's instructions. The second is showing the model of each running workflow child in the adapter's `/workflow-child` listing. Everything else 1.4.26 adds is either internal to the host or has no ACP surface, and gets an explicit disposition instead of speculative code.

The ACP SDK is already at its newest published version, so this change does not move it. The dependency refresh is a lock-file change only: `serde_json` moves to 1.0.157 and about thirty transitive packages follow. No ACP source changes are expected.

To see the main feature working, run the fake-host integration test that sends `/compact Focus on the API` to a host reporting Muse 1.4.26 and inspect the fake host's `.input` log: the `session/compact` params contain `"instructions": "Focus on the API"`, no `turn/start` carries the text as a skill or prompt, and the prompt settles normally. Against a 1.4.25 host the same text keeps the old fallback path, and exact `/compact` still compacts without instructions on both hosts.

## Progress

- [x] (2026-12-07 07:20Z) Read the repository, contribution rules, existing Muse adoption plans, and the ACP SDK 5.6.1 adoption plan.
- [x] (2026-12-07 07:24Z) Confirmed `agent-client-protocol` 5.6.1 is the newest published version and that the stable Muse channel still serves `1.4.25-R9361.1`.
- [x] (2026-12-07 07:25Z) Downloaded and checksum-verified the `1.4.26-R9515.1` canary Linux build; exported its stable and experimental schemas and the 1.4.25 build's schemas.
- [x] (2026-12-07 07:27Z) Diffed the surfaces. Stable 1.4.26 adds `WorkflowChild.modelId` and `ResumedPrunedSubagent.endedWorkflowRunId`; experimental 1.4.26 adds `session/compact.instructions`, `session/runningHooksChanged`, rewind-attach resume config, read-only journal admission, a relay identity value, and a tool-name warning vocabulary.
- [x] (2026-12-07 07:29Z) Ran the existing live loopback suite against the 1.4.26 canary: 47 passed, 6 failed. Five are the container's sandbox failures and one is the compatibility test that expects the 1.4.25 fingerprint to be `tested`.
- [x] (2026-12-07 07:33Z) Verified a `cargo update` in a scratch worktree resolves a 1.88-compatible tree and compiles with `cargo check --locked --workspace --all-targets`.
- [x] (2026-12-07 07:35Z) Presented the plan and received approval.
- [x] (2026-12-07 07:38Z) Wrote this ExecPlan, refreshed `Cargo.lock` (32 packages) and `fuzz/Cargo.lock` (11 packages), and confirmed the workspace still compiles.
- [x] (2026-12-07 07:40Z) Vendored the 1.4.26 stable bundle (`sha256:f477959c...`) and updated `src/compat.rs`: 1.4.26 is tested and the vendored surface, 1.4.25 stays tested, the self-test table grew to 25 rows.
- [x] (2026-12-07 07:42Z) Implemented `/compact <instructions>` behind the 1.4.26 gate and the workflow-child model in the fold and `/workflow-child` listing, with unit, fake-host, and live coverage.
- [x] (2026-12-07 07:44Z) Updated the field matrix, README, ROADMAP, provenance, changelog, and nightly matrix; 1.4.26 is pinned alongside 1.4.25 on Linux, Windows x64, and macOS arm64.
- [x] (2026-12-07 07:45Z) Gates: fmt, Clippy `-D warnings`, 936 workspace tests, `--selftest`, npm launcher 4/4, Python 41 (6 skips), `install.sh` syntax, npm smoke, and the 1.88.0 MSRV check.
- [x] (2026-12-07 07:46Z) Live suites: 1.4.25 and 1.4.26 both report 49 passed and 5 failed; all five failures are the container's sandbox-dependent shell and monitor tests.
- [x] (2026-12-07 07:48Z) Reviewed the final diff and recorded the outcome. The change is left in the working tree for the user to commit and open for review.

## Surprises & Discoveries

- Observation: The latest Muse release is still 1.4.25, but a newer build exists on the canary channel.
  Evidence: `https://api.meta.ai/muse-code/channels/muse-stable` names `1.4.25-R9361.1` with state `public`; `https://api.meta.ai/muse-code/channels/muse-canary` names `1.4.26-R9515.1` with state `canary`. The SDK repository's `main` still ends at `e6ef4a6`, the 1.4.25 remirror.

- Observation: The 1.4.26 stable-schema delta is tiny and additive.
  Evidence: comparing the 1.4.26 build's `muse schema generate-json-schema --out` export with the vendored 1.4.25 bundle shows one new definition, `ResumedPrunedSubagent`, one changed `SessionResumeResult.prunedSubagents` reference, and one new optional `WorkflowChild.modelId` member. Methods, notifications, requests, errors, capabilities, and requirements are unchanged. The compatibility epoch stays 0.

- Observation: The new compaction instructions field is experimental but the adapter already opts into the experimental API.
  Evidence: `SessionCompactParams.instructions` carries `x-msp-stability: experimental` and says a connection without `experimentalApi` gets `experimentalRequired`. `src/msp.rs` initializes every host with `experimentalApi: true`; a raw probe of both 1.4.25 and 1.4.26 accepted the field syntactically, and 1.4.25 simply ignores it.

- Observation: The existing live suite already works against the 1.4.26 canary apart from the unrecorded fingerprint.
  Evidence: with `MUSE_CLI=/tmp/muse-1.4.26/muse MUSE_ACP_LOOPBACK=1`, the suite reported `47 passed; 6 failed`; five failures were the known sandbox-dependent shell and monitor tests, and `the_host_compatibility_epoch_is_recorded_from_a_real_handshake` failed only because it asserts `status=tested` and the adapter logs `status=degraded` for the unrecorded `sha256:8f406102...` fingerprint. Recording that fingerprint should make the suite 48 passed and leave the five environment failures.

- Observation: The dependency refresh is wider than one direct crate but safe to compile.
  Evidence: `cargo update --dry-run` moved 32 packages, including `serde_json` 1.0.154 -> 1.0.157, `serde_with` 3.24.0 -> 3.25.0, and `jiff` 0.2.39 -> 0.2.46 plus a new 1.1.0 line. A scratch worktree with those changes passed `cargo check --locked --workspace --all-targets`.

## Decision Log

- Decision: Adopt the 1.4.26 canary surface as an explicitly labeled preview, instead of waiting for it to reach stable.
  Rationale: the stable channel is still 1.4.25, so waiting would mean no version update; the canary build is checksum-pinned, the stable delta is additive, and the existing live suite already passes against it apart from the expected fingerprint test. The preview label and the retained 1.4.25 row keep the distinction visible.
  Date/Author: 2026-12-07, DeepSeek.

- Decision: Keep 1.4.25 in the compatibility table and in the nightly matrix.
  Rationale: 1.4.25 is the current stable channel build and must not become less tested because a canary build was adopted. Both fingerprints remain `tested`.
  Date/Author: 2026-12-07, DeepSeek.

- Decision: Treat `/compact <text>` on hosts before 1.4.26 as the existing explicit-skill submission, not as a new local error.
  Rationale: the current adapter deliberately submits `/compact <text>` as a skill when it is not the exact local command. Keeping that behavior avoids a compatibility break for older hosts; the command palette advertises the new `[<instructions>]` hint only when the host supports instructions.
  Date/Author: 2026-12-07, DeepSeek.

- Decision: Do not map `session/runningHooksChanged` to ACP in this change.
  Rationale: the adapter does not request the experimental `runningHooks` capability, the host already emits `hookRun` items for visible hook activity, and ACP has no transient "currently running hook" surface that would not duplicate or outlive those cards. The notification is recorded as intentionally ignored.
  Date/Author: 2026-12-07, DeepSeek.

- Decision: Do not adopt the rewind-attach config, read-only journal admission, relay identity, or tool-warning vocabulary.
  Rationale: the adapter does not implement rewind, does not act as a journal store, and does not consume peer settlement identities or named-toolset load warnings. Each gets a matrix or prose disposition so a later schema advance cannot drop it silently.
  Date/Author: 2026-12-07, DeepSeek.

## Outcomes & Retrospective

The adapter now builds on the refreshed lock, vendors and tests the Muse 1.4.26 canary stable surface, and supports `/compact <instructions>` on that host. The change is additive: on 1.4.25 the exact command still compacts normally, text after it keeps the historical explicit-skill fallback, and every existing frame test passes without an assertion change. The workflow-child listing gains the model only when the host reports one.

The evidence: the workspace suite reports 936 passing tests (319 unit, 486 fake-host integration, 7 JSON corpus, 1 live-host, 54 live-loopback when disabled, 4 1.3 matrix, 11 field matrix, 40 + 1 + 12 + 1 in the MSP client crate and its doc test). `--selftest` prints `kind=host-1.4.26 ... status=tested` beside the retained 1.4.25 row. The live loopback suites against the checksum-verified 1.4.25 and 1.4.26 builds both report 49 passed and 5 failed; the five failures are the same sandbox-dependent shell, approval, monitor, and skill tests that cannot run in this container, and none touches compaction or workflow children. The new live compact-instructions test passes on 1.4.26 and skips cleanly on 1.4.25.

What remains: 1.4.26 is still a canary, so when Muse promotes it to the stable channel the documentation's "preview" wording and the stable-baseline sentence should be revisited; no code change is expected. The SDK repository has not mirrored 1.4.26, so the stable bundle and transcript corpus continue to come from different sources until it does. The experimental running-hook, rewind-attach, read-only journal, relay identity, and named-toolset warning additions remain intentionally unused; each has a disposition in the roadmap or this plan. The pre-existing environment failures remain a nightly concern, not a change defect.

Lessons: the version gate belongs on the reported release rather than the fingerprint table, because the canary build reports a fingerprint before it is in any SDK release. Keeping the pre-1.4.26 explicit-skill fallback made the feature additive and kept the old test meaningful. The fake host's `.input` log is the clearest place to prove which MSP params the adapter sent without exposing adapter internals.

## Context and Orientation

The repository root is `/workspace/41cdc33d141252d253ca911f916294ab/muse-acp`. The adapter binary is `src/main.rs`; ACP serialization is `src/out.rs`; the ACP command palette and session helpers are `src/acp.rs`; the MSP host wrapper and version predicates are `src/msp.rs`; the transcript fold is `src/fold.rs`; and compatibility classification is `src/compat.rs`. The dependency-free MSP client lives in `crates/muse-msp-client/`.

The vendored schema corpus is under `tests/protocol/stable/`. `src/compat.rs` pins the bundle's SHA-256 in `SDK_SCHEMA_SHA256`, the live host's stable-surface fingerprint in `SDK_MANIFEST_FINGERPRINT`, and the bundle's compatibility epoch in `SDK_COMPATIBILITY_EPOCH`. The `--selftest` output and the startup `schema-compat` line use the same table. The field-level disposition matrix is in `ROADMAP.md` between the `msp-1.4.x-field-matrix` markers, and `tests/msp_140_field_matrix.rs` enforces that every addition in its `ADDITIONS` list has exactly one row and is still present in the vendored bundle. `docs/event-compatibility.md` has the notification-level matrix enforced by a test in `src/compat.rs`.

`/compact` is detected in `src/main.rs` before the normal protocol-command parser. The current test list calls the exact command a "protocol command" and preserves `/compact <text>` as an explicit skill submission. `available_commands` in `src/acp.rs` builds the editor command palette; `send_available_commands` is called after a session starts or resumes. `WorkflowChild` is defined in `src/fold.rs`, populated by `observe_workflow`, and shown by `parse_workflow_child_command` in `src/main.rs`.

"Stable surface" means the schema bundle the host exports without `--experimental`: the methods, notifications, requests, errors, capabilities, requirements, and definitions every client may use. "Experimental surface" is the larger bundle behind `experimentalApi`; this adapter opts into it. "Canary" means a public pre-stable build on Muse's canary channel, not the stable channel. "Tested" means this project has driven that exact fingerprint against a real host.

## Plan of Work

Milestone one refreshes both lock files and records the dependency diff. `cargo update` at the repository root moves the direct `serde_json` pin and the transitive tree; `cargo update --manifest-path fuzz/Cargo.toml` does the same for the fuzz workspace. The manifest itself does not change.

Milestone two moves the vendored stable bundle. Copy `manifest.json` and `msp.schema.json` from the 1.4.26 build's export into `tests/protocol/stable/`, record the source build and checksum in `tests/protocol/PROVENANCE.md`, and update `src/compat.rs`: add `HOST_1426_FINGERPRINT` (`sha256:8f4061022347a35a74dd7280ee3871006f512750a0c9ddc4d762778e9deeca54`), point `SDK_MANIFEST_FINGERPRINT` at it, set `SDK_SCHEMA_SHA256` to the new bundle bytes (`f477959cf578d98a5c98044c9d4a4f7faf4aa48e860cec8e6a6661774705f0a3`), add the table and self-test row, and keep the 1.4.25 fingerprint. Update the unit and integration tests that name the old surface.

Milestone three implements the two features. In `src/msp.rs`, add `supports_compact_instructions` as `at_least(1, 4, 26)`. In `src/main.rs`, extend the `/compact` detection to parse optional instructions from a single text block, reject an unsupported host only by keeping the old fallback, and add `instructions` to the `session/compact` params for supported hosts. In `src/acp.rs`, thread a `compact_instructions` flag through `available_commands` and `send_available_commands`, and add `[<instructions>]` to the compact command's hint only when supported. In `src/fold.rs`, add `model_id` to `WorkflowChild`, parse the optional `modelId`, and show it in the `/workflow-child` listing when nonempty.

Milestone four covers tests and documentation. Add fake-host tests for the 1.4.26 and 1.4.25 paths, including exact `/compact`, the leading-space escape, and the workflow-child model. Add the stable field-matrix rows for `WorkflowChild.modelId` and the three `ResumedPrunedSubagent` members. Update `README.md`, `ROADMAP.md`, `docs/event-compatibility.md`, `CHANGELOG.md`, and `.github/workflows/nightly.yml` with the 1.4.26 build and checksums, keeping 1.4.25.

Milestone five runs every gate and both live suites. Record the exact counts, fix any genuine regression, and leave environment-only failures attributed with evidence.

## Concrete Steps

From the repository root, refresh the locks:

    source ~/.cargo/env
    cargo update
    cargo update --manifest-path fuzz/Cargo.toml

Expect `serde_json` to move to 1.0.157 and the lock to gain and lose the `jiff` and `defmt` lines shown in the dry run. The manifests stay unchanged.

Vendor the schema from the verified build:

    cp /tmp/muse-1.4.26/schema-stable/manifest.json tests/protocol/stable/manifest.json
    cp /tmp/muse-1.4.26/schema-stable/msp.schema.json tests/protocol/stable/msp.schema.json
    sha256sum tests/protocol/stable/msp.schema.json

The bundle hash is `f477959c...`; the manifest hash remains `69d11dd0...` because the manifest carries no fingerprint.

Then edit the source, tests, and docs as described in the Plan of Work. Run:

    cargo fmt --check
    cargo clippy --locked --workspace --all-targets -- -D warnings
    cargo test --locked --workspace
    cargo run --locked -- --selftest
    node --test npm/test/launcher.test.cjs
    python3 -m unittest discover -s scripts -p 'test_*.py'
    sh -n install.sh
    node scripts/smoke_npm.cjs target/debug/muse-acp

Run the live suites with the two verified builds:

    MUSE_CLI=/tmp/muse-1.4.25/muse MUSE_ACP_LOOPBACK=1 \
      cargo test --locked -p muse-acp --test live_loopback -- --test-threads 2
    MUSE_CLI=/tmp/muse-1.4.26/muse MUSE_ACP_LOOPBACK=1 \
      cargo test --locked -p muse-acp --test live_loopback -- --test-threads 2

In this container the five shell and monitor tests are expected to fail because no usable bubblewrap is available; those failures predate the change and are not a reason to weaken an assertion. If a build outside `/tmp` is available, rerun there to remove the canary binary's writable-root warning as a variable.

## Validation and Acceptance

Acceptance is that a 1.4.26 host receives freeform compaction guidance while every existing editor workflow stays unchanged. Concretely, the fake-host test `compact_instructions_reach_a_1_4_26_host` must show a `session/compact` params line containing `"instructions": "Focus on the API"` and no `turn/start` carrying that text, and the 1.4.25 variant must show the old explicit-skill submission instead. Exact `/compact` must continue to produce the same v1 tool card or v2 compaction update as before. `cargo test --locked --workspace` must pass, including the compatibility table test that now names both 1.4.25 and 1.4.26 and the selftest count that grows by one row. `cargo run --locked -- --selftest` must print `kind=host-1.4.26 ... status=tested`, and the live suite against 1.4.26 must turn the previous 47/6 into 48/5, with the five remaining failures being the known sandbox tests.

The workflow-child acceptance is that a fake workflow item carrying `"modelId": "muse-spark-1.3"` makes `/workflow-child`'s usage listing include that model, while an item without it produces the old listing unchanged.

## Idempotence and Recovery

`cargo update` is a no-op once the lock is current. Copying the vendored bundle again is safe because the source is checksum-verified. The compatibility constants are checked against the bundle bytes, so a partial copy fails the corpus test rather than shipping a mismatched pin. The source edits are localized to named functions and fail to compile if the surrounding code moves. To roll back, restore `Cargo.lock`, `fuzz/Cargo.lock`, `tests/protocol/stable/`, `src/compat.rs`, and the touched source, test, and documentation files from `HEAD`. No user data, migrations, or persistent state are involved.

## Artifacts and Notes

The stable bundle delta is:

    + "ResumedPrunedSubagent": { ... "endedWorkflowRunId", "parentSubagentId", "subagentId" ... }
    SessionResumeResult.prunedSubagents: $ref ResumedPrunedSubagent (was PrunedSubagent)
    WorkflowChild.modelId: optional string

The host fingerprints are:

    1.4.25  sha256:6bf518067b065a503ea7d4f081a44fc056b532cf4b362a1894024863b25fb2aa
    1.4.26  sha256:8f4061022347a35a74dd7280ee3871006f512750a0c9ddc4d762778e9deeca54

The 1.4.26 canary artifact checksums used by the nightly matrix are:

    muse-x86-linux        85f47f20c13472565b723d476ddb74bf04cca5ee92dce646d9ceb9187200b14f
    muse-x86-windows.exe  db87fdd6a8a95843ac0a2ff77ff9890ae964c422946f6b0bfebd75a438376d29
    muse-aarch64-macos    4afff3a55998749e629da9ebc9d8cb80fc84b4019fd864dc7aebfc7667064424

The experimental compaction field is:

    SessionCompactParams.instructions: string, applies once to this compaction,
    omitted or blank means the ordinary summary, experimental, requires
    experimentalApi (which this adapter always requests).

## Interfaces and Dependencies

`Cargo.toml` keeps `agent-client-protocol = { version = "=5.6.1", features = ["unstable_end_turn_token_usage", "unstable_protocol_v2", "unstable_session_fork"] }`; the lock refresh does not alter it. `src/compat.rs` gains `pub const HOST_1426_FINGERPRINT: &str`; `SDK_MANIFEST_FINGERPRINT` aliases it; `SDK_SCHEMA_SHA256` is the new bundle hash; `SDK_COMPATIBILITY_EPOCH` stays 0.

`src/msp.rs` gains `HandshakeInfo::supports_compact_instructions(&self) -> bool`, true only when the host reports at least 1.4.26. `src/fold.rs::WorkflowChild` gains `pub model_id: String`. `src/acp.rs::available_commands` and `send_available_commands` gain a `compact_instructions: bool` parameter. `src/main.rs` gains a small parser for the compact command and builds `session/compact` params with an optional `instructions` string. The wire member is exactly `instructions`, matching the host schema; no ACP wire type changes, because the instructions travel only on MSP.


## Change Notes

2026-12-07: Created with the implementation and gate results. The plan records the canary decision, the 1.4.26 deltas, the two adopted features, the retained 1.4.25 baseline, and the environment-only live failures.

2026-12-07: Finalized after the 936-test workspace run, the 1.88.0 MSRV check, and the 49/5 live suites against both pinned builds.
