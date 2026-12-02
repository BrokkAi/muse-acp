# Adopt ACP Rust SDK 5.6.1

This ExecPlan is a living document. The sections `Progress`, `Surprises & Discoveries`, `Decision Log`, and `Outcomes & Retrospective` must be kept up to date as work proceeds. It is maintained in accordance with `.agents/PLANS.md` at the repository root.


## Purpose / Big Picture


`muse-acp` is an adapter: it speaks ACP (the Agent Client Protocol an editor such as Zed or a JetBrains IDE uses to drive a coding agent over stdio) on one side and MSP (the JSON-RPC session protocol the `muse serve` binary speaks) on the other. The ACP side runs on the official Rust SDK, the `agent-client-protocol` crate, pinned to an exact version in `Cargo.toml` because the SDK's `unstable_*` feature flags may change shape in any minor release. The pin was `=5.3.0` (schema crate 1.18.0). The SDK has since published 5.4.0, 5.5.0, 5.5.1, 5.6.0, and 5.6.1 (schema crate 1.22.0).

After this change the adapter builds and ships on 5.6.1 and stays on the maintained line of the SDK, which matters because a protocol library's bug fixes reach every editor session the adapter serves. Two of the five releases changed the SDK's public surface in ways this repository touched: schema 1.20.0 promoted plan operations and subagent sessions out of their unstable feature gates, and schema 1.21.1/1.22.0 changed the Rust shape of two ACP v2 payloads the adapter emits. The frames on the wire are unchanged, which is the user-visible promise of this change: an editor sees byte-identical ACP traffic before and after.

To see it working, run the repository gates from the repository root and observe them pass with no change in what any test asserts about frames:

    cargo fmt --check
    cargo clippy --locked --workspace --all-targets -- -D warnings
    cargo test --locked --workspace

The strongest single piece of evidence is `tests/acp_serve.rs`, which drives the built adapter as a child process against the fake MSP host in `tests/fixtures/fake_serve.py` and asserts on the JSON frames it writes to its ACP peer, parsing them rather than matching server internals. It contains 484 such tests, including `stored_tool_patches_become_v2_diff_content` and `compact_command_uses_standard_acp_compaction_when_supported`, which check the two v2 payloads whose Rust shape moved, and they pass unmodified.


## Progress


- [x] (2026-12-02 14:00Z) Confirmed the current pin (`agent-client-protocol = =5.3.0`, schema 1.18.0) and that crates.io's newest is 5.6.1; read the release notes for 5.4.0 through 5.6.1.
- [x] (2026-12-02 14:10Z) Confirmed the Muse side needs no change: the vendored MSP corpus is Muse SDK `e6ef4a6` (1.4.25), that repository's default branch head is still `e6ef4a6`, and `https://api.meta.ai/muse-code/channels/muse-stable` still names `1.4.25-R9361.1`.
- [x] (2026-12-02 14:20Z) Established a build baseline: the tree at 5.3.0 compiles and its tests run, so a later failure is attributable to the bump.
- [x] (2026-12-02 14:30Z) Bumped the pin to `=5.6.1`, dropped the two now-stable feature flags, refreshed `Cargo.lock` (three packages moved; no new dependency), and fixed the two source sites the newer schema changed.
- [x] (2026-12-02 14:40Z) Gates: fmt, Clippy with `-D warnings`, the full workspace suite (929 tests), `--selftest`, the npm launcher tests (4/4), the Python script tests (41, 6 skipped), `install.sh` syntax, and the npm smoke run.
- [x] (2026-12-02 14:50Z) Downloaded the pinned Muse 1.4.25-R9361.1 Linux build, matched its SHA-256 to the release manifest (`c1b728fb...`), and confirmed its own `muse schema generate-json-schema` export is byte-identical to the vendored `tests/protocol/stable/` bundle.
- [x] (2026-12-02 15:00Z) Live loopback suite against that binary: 48 of 53 pass; the 5 shell and monitor tests fail on `bwrap: Can't mount proc on /newroot/proc: Operation not permitted`, and the same 5 fail identically on the pre-change tree at 5.3.0, so the container is the cause.
- [x] (2026-12-02 15:20Z) Opened [#499](https://github.com/BrokkAi/muse-acp/pull/499) and reviewed it: no correctness or compatibility defect; two editorial nits fixed in a follow-up commit (changelog led with feature-flag minutiae, pin comment was abstract). SlopCop passes.
- [x] (2026-12-02 15:40Z) A CI re-run failed `test` on the comment-only commit with `an_air_child_that_runs_again_is_a_new_generation`, an ordering race this change does not touch; tracked as [#500](https://github.com/BrokkAi/muse-acp/issues/500). Re-running the failed jobs passed all six checks.


## Surprises & Discoveries


- Observation: Five SDK minor releases cost only two source edits in this adapter.
  Evidence: at 5.6.1 the compiler reported exactly two errors, both in `src/out.rs`, and the whole suite passed after fixing them and nothing else.

- Observation: The two features the adapter used to opt into are gone because their surfaces became stable, not because they were removed.
  Evidence: the crates.io feature list for 5.3.0 contains `unstable_plan_operations` and `unstable_subagents`; 5.6.1's does not, and the code that builds `SubagentUpdate` notifications compiles without either flag, since schema 1.20.0 made plan operations and subagent sessions stable.

- Observation: The newer schema boxes a v2 payload and turns compaction updates into patches.
  Evidence: `agent-client-protocol-schema` 1.22.0 declares `ToolCallContent::Diff(Box<Diff>)` and `CompactionUpdate::new(compaction_id)` with `status` as a `MaybeUndefined<CompactionStatus>` set through a builder, where 1.18.0 took the status as the second constructor argument.

- Observation: The exact-frame tests prove wire equivalence without new tests.
  Evidence: `tests/acp_serve.rs` asserts `"type":"diff"` in a v2 diff card and `"status":"completed"` in the v2 compaction lifecycle; both pass unchanged, and `Cargo.lock` gained only the three SDK packages.

- Observation: The live loopback suite fails five shell tests in this container, for reasons that predate this change.
  Evidence: with `MUSE_CLI` set to the pinned 1.4.25 build, `cargo test -p muse-acp --test live_loopback` reports `48 passed; 5 failed`, and every failure is `tool failed: environment failure: bubblewrap setup failed before command execution: bwrap: Can't mount proc on /newroot/proc: Operation not permitted`. The same five tests fail the same way at the pre-change pin in a clean worktree of `HEAD`.

- Observation: The Muse SDK repository has not moved since the 1.4.25 remirror, so there is nothing to re-vendor.
  Evidence: `git ls-remote https://github.com/meta-models/muse-code-sdk HEAD` returns `e6ef4a64473d9865d3dfb385688ec2caab09e5dc`, the revision already recorded in `tests/protocol/PROVENANCE.md`, and its newest commits are the 1.4.25 (2026-11-21) and 1.4.24 (2026-11-19) remirrors.

- Observation: One CI run of this pull request failed a test this change cannot affect, and a re-run was green.
  Evidence: run 46905746814's `test` job failed `an_air_child_that_runs_again_is_a_new_generation` at `tests/acp_serve.rs:13878` with the new generation's `subagent_spawned` observed before the ended generation's `subagent_state_update: completed`. That commit changed only two comments, and the same source had passed in run 46904590555, so both orders are reachable from one binary. `Fold::settle_subagent` in `src/fold.rs` states the intended order and enforces it by holding a child's terminal state while its transcript is read, so this is a real pre-existing race, filed as [#500](https://github.com/BrokkAi/muse-acp/issues/500) rather than papered over by relaxing the test. It does not reproduce here: 40 runs of the test alone and 12 full `acp_serve` runs at `--test-threads 16` were green.

- Observation: The pinned Muse build is still 1.4.25, and it still exports exactly the vendored stable bundle.
  Evidence: `channels/muse-stable` names `1.4.25-R9361.1`; its Linux artifact's SHA-256 is `c1b728fb9732503c...` as the release manifest publishes; and that binary's `muse schema generate-json-schema --out` output is byte-identical to `tests/protocol/stable/manifest.json` and `msp.schema.json`.


## Decision Log


- Decision: Move the pin straight to the newest published version, 5.6.1, instead of stepping through 5.4.0, 5.5.0, 5.5.1, and 5.6.0.
  Rationale: the pin is exact, so intermediate versions are never shipped; the safety property a stepwise upgrade would buy is per-release bisection, and the suite here is fast enough to attribute a failure directly.
  Date/Author: 2026-12-02, Claude.

- Decision: Drop `unstable_plan_operations` and `unstable_subagents` from the feature list and keep `unstable_protocol_v2`, `unstable_session_fork`, and `unstable_end_turn_token_usage`.
  Rationale: the first two no longer exist in 5.6.1 because schema 1.20.0 made them stable, so the adapter keeps that surface and stops opting into anything; the remaining three still gate surfaces the adapter uses.
  Date/Author: 2026-12-02, Claude.

- Decision: Do not adopt the surfaces the newer schema adds: session cursors and prompt idempotency keys (schema 1.19.0, behind `unstable_session_cursors`), the `IndexMap` re-export (1.21.0), and MCP/`message` attribution (1.22.0).
  Rationale: each is a behavior change that needs its own design and its own fake-host coverage, and none fixes a defect a user has reported. Keeping this change to the pin keeps the ACP traffic provably identical.
  Date/Author: 2026-12-02, Claude.

- Decision: Leave the Muse-side pin and the vendored conformance corpus alone.
  Rationale: the Muse SDK repository has not moved since the 1.4.25 remirror, and Muse's stable channel still serves 1.4.25, so there is nothing to re-vendor and the fingerprints in `src/compat.rs` stay correct.
  Date/Author: 2026-12-02, Claude.


## Outcomes & Retrospective


The adapter builds against `agent-client-protocol` 5.6.1 (schema crate 1.22.0, derive 5.6.1) with a 14-line diff to `Cargo.lock`, a two-line feature edit in `Cargo.toml`, and two-line source changes in `src/out.rs`. Every repository gate passes, and no test assertion changed, so the ACP frames an editor receives are unchanged. Against the pinned Muse 1.4.25 build the live loopback suite passes 48 of 53; the five failures are shell and monitor tests the container cannot run at all, since the same five fail identically at the pre-change pin.

What remains: session cursors with prompt idempotency keys, `session/options`, agent skills, prompt suggestions, the speed config category, and MCP/`message` attribution are all surfaces this adapter still does not use; each needs its own plan if a host starts asking for it. The five sandbox-dependent live tests are for the nightly matrix, which runs on hosts with working user namespaces. Separately, [#500](https://github.com/BrokkAi/muse-acp/issues/500) tracks an AIR subagent ordering race observed once during this pull request's CI.

Lessons: the SDK's release notes per crate are the fastest way to tell a representation change from a wire change, and the exact-frame integration suite is what makes a five-version jump cheap — it, not a manual diff, is the thing that proves an upgrade is invisible to editors.


## Context and Orientation


The dependency and its feature flags live in `/workspace/6de5f81bab4454f88cc90b5c627aabe4/muse-acp/Cargo.toml`, in the `[dependencies]` table, with a comment recording why the pin is exact. `Cargo.lock` pins the resolved tree. Two ACP protocol versions exist: v1, the version editors speak today, and v2, an experimental revision this adapter also serves when a client negotiates it; the schema types for both are re-exported as `agent_client_protocol::v1::schema` and `agent_client_protocol::v2::schema`, and `src/out.rs` aliases them `s1` and `s2`.

`src/out.rs` is the adapter's only ACP-serialization module: it turns Muse items and cards into ACP session updates. `content_v2` maps one card's content into the v2 tool-call content enum, and `compaction` builds the `compaction_update` a `/compact` turn produces for either protocol version. `tests/acp_serve.rs` starts the real adapter binary against the fake MSP host and asserts on ACP frames; `tests/live_loopback.rs` does the same against a real `muse serve` with a scripted loopback model provider and is skipped unless `MUSE_ACP_LOOPBACK=1`.

"Schema crate" means `agent-client-protocol-schema`, the dependency that holds the generated wire types; "derive crate" means `agent-client-protocol-derive`. The adapter's MSP side (`src/msp.rs`, `crates/muse-msp-client`) and its vendored Muse conformance corpus under `tests/protocol/` are unrelated to this change, which is why the Muse pin does not move with it.


## Plan of Work


Milestone 1 establishes the baseline: build and test the tree at the current pin so that later failures are attributable. Milestone 2 moves the pin to `=5.6.1`, adjusts the feature list to the flags that still exist, refreshes `Cargo.lock`, and repairs whatever the compiler reports. Milestone 3 runs the full gate list from `CONTRIBUTING.md` and records the results, including the fake-host integration suite that proves the wire output did not move. Milestone 4 records the change in `CHANGELOG.md` under `## Unreleased` and in this plan.


## Concrete Steps


From the repository root, with a Rust toolchain on `PATH`:

    cargo test --no-run --locked
    cargo update -p agent-client-protocol
    cargo build --all-targets

The middle command prints the three packages that move:

    Updating agent-client-protocol v5.3.0 -> v5.6.1
    Updating agent-client-protocol-derive v5.3.0 -> v5.6.1
    Updating agent-client-protocol-schema v1.18.0 -> v1.22.0

Edit `Cargo.toml` to read `version = "=5.6.1"` with the feature list `unstable_end_turn_token_usage`, `unstable_protocol_v2`, `unstable_session_fork`, then edit `src/out.rs` in `content_v2` to wrap the diff payload as `s2::ToolCallContent::Diff(Box::new(s2::Diff::patch(diff.patch, changes)))` and in `compaction` to build `s2::CompactionUpdate::new(compaction_id.to_string()).status(status)`.

Then run the gates:

    cargo fmt --check
    cargo clippy --locked --workspace --all-targets -- -D warnings
    cargo test --locked --workspace
    cargo run --locked -- --selftest
    node --test npm/test/launcher.test.cjs
    python3 -m unittest discover -s scripts -p 'test_*.py'
    sh -n install.sh
    node scripts/smoke_npm.cjs target/debug/muse-acp

The workspace suite reports 929 passing tests: 875 in `muse-acp` across its unit tests, fake-host integration tests, JSON corpus and field-matrix suites, and self-skipping live suites, plus 54 in the `muse-msp-client` crate.

To exercise the adapter against a real host, download the pinned build from the release manifest (`https://api.meta.ai/muse-code/channels/muse-stable` names the version; the version's `manifest.json` gives each artifact's URL and SHA-256), verify the checksum, and run:

    MUSE_CLI=$HOME/muse-1.4.25/muse MUSE_ACP_LOOPBACK=1 \
      cargo test --locked -p muse-acp --test live_loopback -- --test-threads 2

Expect `48 passed; 5 failed` in a container without usable user namespaces, where the five are `a_piped_shell_command_asks_with_every_stage`, `an_approved_shell_command_runs_and_a_rejected_one_does_not`, `auto_review_decides_a_shell_approval_against_a_real_host`, `monitor_feed_reaches_a_real_host`, and `skill_activation_reaches_a_real_host`, each failing on `bwrap: Can't mount proc on /newroot/proc: Operation not permitted`. On a host with working user namespaces expect 53 passed.


## Validation and Acceptance


Acceptance is that the adapter's ACP traffic is unchanged while its dependency moves. Concretely: `cargo test --locked --workspace` passes with no test edited, including `stored_tool_patches_become_v2_diff_content`, which asserts a v2 `"type":"diff"` tool-call content with its changes and `git_patch` text, and `compact_command_uses_standard_acp_compaction_when_supported`, which asserts a v2 `compaction_update` carrying `"status":"completed"`; either would fail if the representation change had altered the frames. `cargo clippy --locked --workspace --all-targets -- -D warnings` passes, so the newer SDK's stricter API documentation and lint posture do not leak warning debt into this crate. `cargo run --locked -- --selftest` prints its `schema-compat` lines and exits zero. The npm launcher tests report `pass 4 fail 0`, and the Python script tests report `Ran 41 tests` with `OK (skipped=6)`.

Beyond compilation, the risk this change carries is silent wire drift, and the fake-host suite is the demonstration that there is none: it parses the frames the adapter writes and asserts on their JSON members, so a changed field name, a moved payload, or a newly required member fails a test rather than reaching an editor.


## Idempotence and Recovery


Every step is repeatable: `cargo update -p agent-client-protocol` is a no-op once the lock is at 5.6.1, and the source edits are single-line replacements that fail loudly if the surrounding code moved. To roll back, restore `Cargo.toml`, `src/out.rs`, and `Cargo.lock` from the commit before this change; nothing else in the tree depends on the SDK version. No data, migrations, or user state are involved.


## Artifacts and Notes


The dependency diff:

    [[package]]
    name = "agent-client-protocol"
    -version = "5.3.0"
    +version = "5.6.1"

    [[package]]
    name = "agent-client-protocol-schema"
    -version = "1.18.0"
    +version = "1.22.0"

The two source sites:

    -            s2::ToolCallContent::Diff(s2::Diff::patch(diff.patch, changes))
    +            s2::ToolCallContent::Diff(Box::new(s2::Diff::patch(diff.patch, changes)))

    -        let mut update = s2::CompactionUpdate::new(compaction_id.to_string(), status);
    +        let mut update = s2::CompactionUpdate::new(compaction_id.to_string()).status(status);

The upstream release notes that matter, from `github.com/agentclientprotocol/rust-sdk`: 5.4.0 adopted schema 1.19.0 with session cursors and prompt idempotency keys; 5.5.0 adopted 1.20.0 with stable plan operations and subagent sessions, then 1.21.0 to re-export `IndexMap` and 1.21.1 for boxed v2 payloads; 5.6.0 adopted 1.22.0 with MCP/`message` attribution; 5.6.1 fixed MCP request routing by server id. Only the 1.20.0 and 1.21.1 notes describe changes this adapter's code touches.


## Interfaces and Dependencies


`Cargo.toml` declares `agent-client-protocol = { version = "=5.6.1", features = ["unstable_end_turn_token_usage", "unstable_protocol_v2", "unstable_session_fork"] }`, which resolves `agent-client-protocol-derive` 5.6.1 and `agent-client-protocol-schema` 1.22.0 and introduces no new crate into the lock file. The two types at the boundary are `agent_client_protocol::v2::schema::ToolCallContent`, whose `Diff` variant now holds `Box<Diff>`, and `agent_client_protocol::v2::schema::CompactionUpdate`, whose constructor takes only the `CompactionId` and whose `status`, `summary`, `error`, and `meta` fields are patch-style and set through their builder methods. `src/out.rs` is the only module that names either type.


## Change Notes


2026-12-02: Created during the upgrade, after the pin, the two schema-driven edits, and the gate run.

2026-12-02: Recorded the live loopback result against the pinned 1.4.25 build and the pre-change comparison that attributes its five failures to the container's unusable user namespaces; added the live-suite commands to Concrete Steps and named the specific frame tests in Validation.

2026-12-02: Recorded the pull request, its review, and the one CI failure it hit — an AIR subagent ordering race filed as #500, which reconfirmed green on re-run and left the test's assertion in place.
