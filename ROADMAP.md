# muse-acp roadmap

This is a living roadmap for `muse-acp`. It records the direction that keeps the
adapter close to Muse Session Protocol (MSP), safe around approvals and file
access, and useful in real editor workflows.

- **Last revised:** 2026-12-15
- **Original planning baseline:** `v0.2.5`; current release history is in
  [CHANGELOG.md](CHANGELOG.md).
- **Protocol sources:** [Muse Code SDK][sdk] and [Muse Code Developer Docs][docs]
- **Comparable adapter used for feature benchmarking:** [`codex-acp`][codex-acp]
- **Reference snapshots used for this revision:** the Muse 1.4.32 canary
  stable surface (stable schema version 1, compatibility epoch 0, fingerprint
  `sha256:022acea0c0f8bafbacdbe79d2eae091330a14ec599b4821bf5968a850315c554`),
  from the `1.4.32-R10975.1` build's own
  `muse schema generate-json-schema` export, validated against that build and
  pinned in the live-host matrix; the fingerprint is the live handshake's and
  the release manifest's. The Muse 1.4.28 stable surface
  (`sha256:ae5eb5f0dea7d3019da71f157f9e703120d4d43648fdd367bef9d15218e21ed5`)
  from Muse SDK `98e9647`, byte-identical to the `1.4.28-R10562.1` build's own
  export, remains tested, and the transcript corpus is the `98e9647` SDK
  revision. The 1.4.26 canary surface
  (`sha256:8f4061022347a35a74dd7280ee3871006f512750a0c9ddc4d762778e9deeca54`)
  and the 1.4.25 stable surface
  (`sha256:6bf518067b065a503ea7d4f081a44fc056b532cf4b362a1894024863b25fb2aa`)
  remain tested. Also `codex-acp` `51d6247` (v1.11.0, 2026-09-10).

## Product principles

1. **Preserve Muse session semantics.** Sessions, approvals, resume behavior,
   queueing, cancellation, and usage should behave like Muse—not like detached
   one-shot `muse exec` calls.
2. **Fail closed.** Ambiguous approvals, host shutdown, unsupported protocol
   methods, and invalid roots must never expand permissions or silently pretend
   to succeed.
3. **Make protocol drift visible.** Muse MSP and the SDK are Developer Preview
   surfaces. Compatibility should be measured continuously and explained in
   actionable diagnostics.
4. **Keep editor onboarding simple.** One native binary, no required Node.js
   runtime, and conservative Zed/JetBrains settings edits.
5. **Do not fabricate data.** Usage and cost should clearly distinguish host
   facts, restored state, replayed history, and client-local estimates.
6. **Prefer protocol-native features.** Optional ACP extensions should map to
   MSP concepts rather than emulate semantics the host cannot guarantee.

## Current strengths

The adapter has a stateful foundation:

- one long-lived `muse serve` host for all ACP sessions;
- ACP v1 and v2 support;
- durable Muse session IDs across adapter restarts;
- history replay and session load/resume;
- concurrent/queued turns and terminal cancellation behavior;
- exact-turn steering with race-safe idle handling;
- image and embedded-context prompts;
- workspace-confined textual resource links;
- model, approval-mode, and reasoning-effort configuration;
- typed MSP approval subjects and multi-stage requirement handling;
- deny-safe approval and user-input fallback;
- restored context/cumulative usage and replay-safe completion pricing;
- checksummed release installation and comment-preserving editor setup.

The shipped adapter also includes native subagents and async tasks, forks,
compaction, file-change reports, bounded shutdown, host restart recovery, and
npm distribution. It adapts a saved `:auto-review` profile to `:ask-me` for its
serve child without changing the user's settings. See the README and changelog
for current behavior.

The MSP transport (handshake, request correlation, method-aware timeouts,
server-request routing, exit classification, and bounded shutdown) is the
dependency-free `muse-msp-client` workspace crate, together with the JSON
parser. The adapter drives its hosts through it and keeps Muse discovery,
the settings view, diagnostics, and every ACP mapping to itself (#328).

The status paragraphs below distinguish implemented work from open decisions.
Work-item and acceptance lists retain the original design requirements; they
are not all outstanding tasks.

## P0: protocol safety and compatibility

These are prerequisites for safely tracking a Developer Preview protocol.

### 1. Runtime schema compatibility diagnostics

Compare the MSP schema version and fingerprint reported by `muse serve` with a
compatibility table maintained in the adapter.

Status: **partially implemented.** Every launch classifies the handshake and
logs a machine-readable `schema-compat` line plus a `host-ready` line;
`--selftest` prints the offline table. Current policy: unknown fingerprints
degrade with a warning, while an unsupported envelope schema version fails
closed. Remaining work: enrich the table as live hosts are validated and feed
the verdict into richer support bundles.

**Work items**

- Seed the table with the inputs already known to differ: the adapter pins
  `sha256:03312c213efd14277a0e0a102f70adeae497a469ca4edf7242f479953ed758b7`
  (host 1.0.2). The SDK manifest at the earlier `fbce769` pin published
  `sha256:cfd31ee77d78fdada9febc4edccd29b0434ff8f6bf157c7c03fd0ecfcbc29f5a`
  (schema version 1, never live-validated; now unknown); the `a7c10c5` pin
  after it published the 1.3.0-R3401.1 fingerprint below, the `bb44be3`
  pin after that published the 1.4.2 fingerprint, the `537cc8d` pin after
  that published the live-validated 1.4.4 fingerprint, the `ea88c822` pin
  after that published the 1.4.6 fingerprint, the `a0c8611` pin after that
  published the 1.4.7 fingerprint, the `838d36a` pin after that published
  the 1.4.8 fingerprint, the `ae46934` pin after that published the 1.4.9
  fingerprint that Muse 1.4.10 carries unchanged, the `22a8a56` pin after
  that published the 1.4.11 fingerprint, the `09d67ec` pin after that
  published the 1.4.12 fingerprint, the `3dce908` pin published the 1.4.13
  fingerprint, the `a45cb67` pin published the 1.4.14 fingerprint, the
  `07e1548` pin published the 1.4.15 surface, whose fingerprint the SDK
  manifest no longer carries, the 1.4.18 stable bundle was that build's own
  export, the `649ca21` pin published the 1.4.20 surface, the `5fc95e5` pin
  published the 1.4.23 surface, the `e6ef4a6` pin published the 1.4.25
  surface, the `1.4.26-R9515.1` canary build exported the 1.4.26 surface, the
  `98e9647` pin published the 1.4.28 surface, and the `1.4.32-R10975.1`
  canary build exports the current 1.4.32 surface.
  Host 1.2.1 reports
  `sha256:c7ff6c5d1e89cd42f803aea1f05b8e72082f2099685802473eb726903484713b`
  (schema version 1; stable surface verified additive against the vendored
  bundle via the binary's own `muse schema` export, plus a live 1.2.1
  handshake, session lifecycle, and full turn). Host 1.3.0 reports
  `sha256:ab69549a7ebb423fce94068762da0b5ff3cdec1f8fc263dcc17248eda117f852`
  (schema version 1; stable surface verified additive against the vendored
  bundle, with a live handshake and session lifecycle smoke test). Host
  builds may expose more than one stable-surface fingerprint under the same
  release label: Muse 1.3.0-R3401.1 reports
  `sha256:7469c9e352e67def4a59df7e439984d7194fa351e1c8b7abb34060fd977ced81`
  (schema version 1; live handshake, session lifecycle, and full turn
  verified). Host 1.4.1 reports
  `sha256:e0e163db6ccf00dbe68402ce55d6319b3edc33c421f31e9583b587b2de8a118f`
  (schema version 1; the binary's `muse schema` export is additive over the
  1.3.0-R3401.1 surface, and the live-host smoke test passed). Host 1.4.2
  reports
  `sha256:61afea3112e0906e9dc3a536144278a74cb4b36fc6e20901a91d4432ba3568e2`
  (schema version 1; additive over 1.4.1 with `feedback/submit`,
  `session/list` filters, and cumulative cost fields, and the loopback
  live-host suite passed). Host 1.4.3 reports
  `sha256:4cb671082574037fc1070a136db7c0c8dc24e65e78cf3d209a10944ff9f9845f`
  (schema version 1; it removes `session/delete` and
  `session/deleteCompleted`, which the host now answers with
  `methodNotFound`, and is otherwise additive over 1.4.2 with `hook/list`,
  `plugin/list`, `userInput/interrupt`, `turn/foregroundCompleted`,
  `userInput/engaged`, the `hookRun` item kind, and tool receipts; the
  loopback live-host suite passed). Host 1.4.4 reports
  `sha256:7c94f153c41659cb3f1bd3c3e04438be254644cb2a97d65d48edc7449b74858a`
  (schema version 1; `session/delete` stays removed and the 1.4.4 surface
  otherwise adds `computerUseSettings/read`, `computerUseSettings/update`,
  `media/upload`, `session/sideChat`, `skill/setActivation`,
  `workflow/pause`, task-list and status vocabulary, and `SideProvenance`;
  validated by a live 1.4.4 handshake plus the binary's
  own schema export, which is identical to the vendored bundle). The SDK's
  `537cc8d` revision publishes exactly this 1.4.4 surface in both its
  top-level schema and its Python tree, with its packages at 1.4.4, and the
  adapter vendored it. The `ea88c822` pin publishes the 1.4.6 surface
  (`sha256:eae467ab60cb9a5d5af4de616830f065e59375c987fd59269c8cc33ed2a1137f`,
  schema version 1), and Muse 1.4.6-R6000.1 reports the same digest in its own
  published download manifest. The `a0c8611` pin publishes the 1.4.7 surface
  (`sha256:6de32db08bbbe0deb478d2bfcaba001e9fb490986bc80db3aceb4d996abf7df9`,
  schema version 1): `computerUseSetup/check`, the `computerUseHostSetup`
  grant with host-level setup reads, the handshake's optional
  `sandboxAvailability`/`sandboxUnavailableReason` facts, `SessionNameOrigin`
  on the session snapshot and name-change notification, and `Item.cutOff`
  for a partial agent message. Muse 1.4.7-R6101.1 reports that fingerprint
  byte-for-byte, and the pinned 1.4.7 build in the live-host matrix validates
  it; its own `muse schema generate-json-schema` export matched the
  then-vendored `a0c8611` bundle and manifest. The `838d36a` pin publishes the
  1.4.8 surface
  (`sha256:4e3200c3c9dc0cd7919d11022630d43f9bc1c5cdda375381e90b0183b5665069`,
  schema version 1): Computer Use app-level choices and the installed-app
  picker (`ComputerUseSettings.apps`/`.installedApps`,
  `ComputerUseSettingsReadParams.installed`,
  `ComputerUseSettingsUpdateParams.apps`), the agent-message phase
  (`Item.messagePhase` with the `MessagePhase` enum), the `monitorFeed` item
  kind (`Item.monitorId`/`Item.monitorDescription`, with `Item.truncated`
  and `Item.turnId` widened to cover it), the generated short title
  (`Session.generatedName`, `SessionNameChangedParams.generatedName`), the
  resume permission-profile pick (`SessionResumeParams.permissionProfile`),
  the skill's declared `title`, the `turn/modelRetryScheduled` notification,
  and the `sessionRename` capability. Muse 1.4.8-R6256.1 reports this
  fingerprint byte-for-byte, and its `muse schema generate-json-schema` export
  is byte-identical to the then-vendored `838d36a` bundle and manifest, so the
  pinned 1.4.8 build in the live-host matrix validated that corpus; the new
  surfaces have their own tracking issues
  ([#253](https://github.com/BrokkAi/muse-acp/issues/253) through
  [#260](https://github.com/BrokkAi/muse-acp/issues/260)). All three builds
  are pinned, so all three fingerprints classify as tested. The `ae46934`
  pin publishes the 1.4.9 surface
  (`sha256:5d3b43e5ccdb7dc4f5a32c380f5f2cde0f10e3059b93610afb2e73f73b1d914c`,
  schema version 1): the tool-call display label (`Item.displayLabel` with
  the `ToolDisplayLabel` active/done/neutral triple) and the
  `approval/reviewing` notification for an approval the host's native
  reviewer holds. Muse 1.4.10 carries this surface unchanged — its remirror
  touches no stable-schema file — and an installed Muse 1.4.10 exports a
  schema bundle byte-identical to the then-vendored `ae46934` copy while
  reporting this fingerprint byte-for-byte, so the adapter classifies it as degraded rather
  than unknown; with no pinned 1.4.9 or 1.4.10 build in the live-host matrix
  yet, it stays degraded rather than tested. The new surfaces have their own
  tracking issues
  ([#271](https://github.com/BrokkAi/muse-acp/issues/271) through
  [#273](https://github.com/BrokkAi/muse-acp/issues/273)). The `22a8a56`
  pin publishes the 1.4.11 surface
  (`sha256:f282ad16e21520d0cda68cb190149b86e2b062eef1dd282749360c05aa3d1082`,
  schema version 1): the `session/leave` command with its
  `session/leaveCompleted` terminal and the `leave` reason on
  `session/closed`, the monitor-inbox trio (`monitor/inboxItemAdmitted`,
  `monitor/inboxItemDrained`, `monitor/inboxItemVoided`), the `damagedRange`
  and `scheduledFire` item kinds with their item fields, goal creation and
  mutation timestamps, recovery observations and modes, the skill-invocation
  source, and the workflow-child `drained` join fact. An installed Muse
  1.4.11 exported a schema bundle byte-identical to the then-vendored copy
  while reporting this fingerprint byte-for-byte, and the pinned 1.4.11-R6667.1
  build runs in the nightly live-host matrix (Linux x86-64 full suite, macOS
  arm64 newest pin, Windows x64 workspace-root flows), so the adapter
  classifies it as tested
  ([#337](https://github.com/BrokkAi/muse-acp/issues/337)). Two
  host-side gaps on that build are tolerated with evidence rather than
  hidden: its Linux binary cannot read a file's creation time, so it refuses
  `session/fork` and `session/sideChat` with "file birth time is
  unavailable" (on GitHub's Ubuntu runners as well, while 1.4.8 branches
  fine there), and the two live tests skip on exactly that refusal; and it
  refuses a workflow child agent call under `reasoning_effort: none`, so the
  workflow-child live test names a supported effort.
  The new surfaces have their own tracking issues
  ([#329](https://github.com/BrokkAi/muse-acp/issues/329) through
  [#336](https://github.com/BrokkAi/muse-acp/issues/336)). The `09d67ec`
  pin publishes the 1.4.12 surface
  (`sha256:cfdb6d2525601b9bac76584ccb0610ab3a5539b5e4f51141f079b99b39fcb4e0`,
  schema version 1). Over 1.4.11 it is purely additive, with the method,
  notification, request, and error tables unchanged: computer-use approval
  card facts, the `backgroundTerminalCompletion` and `overdueNotice` item
  kinds, the `blockedPrompt` recall seed on `session/resume` and
  `session/read`, the history `checkpointBoundary`, and the task-list
  `command` and `executionMode`. An installed Muse 1.4.12 exported a schema
  bundle byte-identical to the then-vendored copy while reporting this
  fingerprint byte-for-byte, and the pinned 1.4.12-R6909.1 build runs in the
  nightly live-host matrix (Linux x86-64 full suite, macOS arm64 newest pin,
  Windows x64 workspace-root flows), so the adapter classifies it as tested
  ([#381](https://github.com/BrokkAi/muse-acp/issues/381)). Its
  dispositions are in the §9 field matrix, with follow-ups in
  [#384](https://github.com/BrokkAi/muse-acp/issues/384) through [#386](https://github.com/BrokkAi/muse-acp/issues/386).
  The `3dce908` pin publishes the 1.4.13 surface
  (`sha256:7fddaf646dbc317e5fcac0785e135eb04df14fbb0db1863089dfd6da21730e5b`,
  schema version 1). Over 1.4.12 it is purely additive, with the method,
  notification, request, error, and capability tables unchanged:
  computer-use approval data facts, the monitor tool-call replay hint and
  terminal-row anchor, the ManagedBash `Item.workId`, the queued inputs a
  `session/read` still holds, and a clarified resume permission-profile
  reset over a declared lost record. The pinned 1.4.13-R6996.1 build reports
  this digest and its own schema export is byte-identical to the vendored
  bundle, so the surface classifies as tested
  ([#399](https://github.com/BrokkAi/muse-acp/issues/399)); its
  dispositions are in the §9 field matrix, with follow-ups in
  [#395](https://github.com/BrokkAi/muse-acp/issues/395) through
  [#397](https://github.com/BrokkAi/muse-acp/issues/397) and
  [#398](https://github.com/BrokkAi/muse-acp/issues/398).
  The `a45cb67` pin publishes the 1.4.14 surface
  (`sha256:c94c3d1f2f51e6424074b9ec43eac3eedcf532d3dcd77351ec1383a87d3049c6`,
  schema version 1). Over 1.4.13 it is purely additive, with the method,
  notification, request, error, and capability tables unchanged. A stable
  `1.4.14-R7309.1` binary exports the same bundle, reports the same
  fingerprint, and passes both live suites; its Linux, macOS, and Windows
  artifacts are pinned in the nightly matrix. Every new definition and field
  has a §9 disposition.
  The `07e1548` pin publishes the 1.4.15 surface
  (`sha256:ef311d2dbf051ed9114556e14ad3980eb515104baa3409306a6817082a61d8cd`,
  schema version 1). From this pin the SDK derives the fingerprint from the
  schema bytes at build and no longer writes it into `manifest.json`, so the
  value comes from a live 1.4.15 handshake and the official release
  manifest, and `src/compat.rs` also pins the bundle's SHA-256. Over 1.4.14
  it is purely additive: five methods, two notifications, two errors, four
  item kinds, a reserved capability, and field additions, with nothing
  removed or newly required. A stable `1.4.15-R8339.1` binary exports the
  same bundle and reports the same fingerprint; its Linux, macOS, and
  Windows artifacts are pinned in the nightly matrix. Every addition has a
  §9 disposition.
  The 1.4.18 stable bundle is the `1.4.18-R8587.1` build's own export
  (`sha256:77dda18550adef14e257b015fe4e6490b722723f7d526df5ba4867939fff68a3`,
  schema version 1), taken because the SDK has not published 1.4.16, 1.4.17,
  or 1.4.18; the live handshake and the release manifest report the same
  fingerprint, and `src/compat.rs` pins the bundle's SHA-256. Over 1.4.15 it
  is purely additive and changes only definitions: a `bodyCompletion` item
  kind, the Bash Title, a superseded-result mark, a notice origin, two turn
  error kinds, a workflow stop refusal, the experimental-surface digest, a
  now-stable developer prompt, and a child read fact, with the method,
  notification, request, error, and capability tables unchanged. Its Linux,
  macOS, and Windows artifacts are pinned in the nightly matrix, and every
  addition has a §9 disposition. No 1.4.16 or 1.4.17 build was available to
  validate, so those fingerprints stay unclassified.
  The `649ca21` pin publishes the 1.4.20 surface
  (`sha256:283b1b125dcc9172928fb5d6711a92a353796d030a7c186988ed527a13cf07f0`,
  schema version 1), byte-identical to the `1.4.20-R8619.1` build's own
  export; the live handshake and the release manifest report the same
  fingerprint. Over 1.4.18 the only change is the optional
  `SessionStartParams.clear` flag, which has a §9 disposition. Its Linux,
  macOS, and Windows artifacts are pinned in the nightly matrix. No 1.4.19
  build was available to validate.
  The `5fc95e5` pin publishes the 1.4.23 surface
  (`sha256:b7fb9137267aa35c92424df37a5ac56287006a0e546b197bf0930d593fecbdb1`,
  schema version 1, compatibility epoch 0), byte-identical to the
  `1.4.23-R8977.1` build's own export; the live handshake and the release
  manifest report the same fingerprint. Over 1.4.20 it adds the browser
  notices on a Computer Use card, the `terminalRowBeforeItemId` row anchor,
  and the handshake's compatibility epoch, with every table unchanged; each
  has a §9 disposition. Its Linux, macOS, and Windows artifacts are pinned in
  the nightly matrix. No 1.4.21 or 1.4.22 build was available to validate.
  The `e6ef4a6` pin publishes the 1.4.25 surface
  (`sha256:6bf518067b065a503ea7d4f081a44fc056b532cf4b362a1894024863b25fb2aa`,
  schema version 1, compatibility epoch 0), byte-identical to the
  `1.4.25-R9361.1` build's own export; the release manifest publishes the
  same fingerprint. Muse 1.4.24 has no stable-schema change. Over 1.4.23,
  1.4.25 adds the optional pruned-child identity fields
  (`PrunedSubagent.parentSubagentId` and `PrunedSubagent.subagentId`) and
  clarifies two descriptions, with every table and required member unchanged;
  both additions have a §9 disposition. Its Linux, macOS, and Windows
  artifacts are pinned in the nightly matrix. Muse 1.4.24 remains
  unvalidated, so its fingerprint stays unclassified.
  The `1.4.26-R9515.1` canary build publishes the 1.4.26 stable surface
  (`sha256:8f4061022347a35a74dd7280ee3871006f512750a0c9ddc4d762778e9deeca54`,
  schema version 1, compatibility epoch 0) and its own export is the vendored
  bundle; the release manifest publishes the same fingerprint. Over 1.4.25,
  1.4.26 adds the optional `WorkflowChild.modelId` and the resume-side
  `ResumedPrunedSubagent` definition with `endedWorkflowRunId`, with every
  method, notification, request, error, capability, and requirement unchanged.
  On the experimental surface it adds `session/compact.instructions`, which
  `/compact <instructions>` uses on 1.4.26+, plus running-hook status,
  rewind-attach resume configuration, read-only journal admission, a relay
  identity value, and a tool-name warning vocabulary the adapter does not use.
  The 1.4.26 canary is pinned on Linux and Windows x64 alongside 1.4.25.
  The `98e9647` pin publishes the 1.4.28 surface
  (`sha256:ae5eb5f0dea7d3019da71f157f9e703120d4d43648fdd367bef9d15218e21ed5`,
  schema version 1, compatibility epoch 0), byte-identical to the
  `1.4.28-R10562.1` build's own export and the stable channel's build; the
  release manifest publishes the same fingerprint. Muse 1.4.27 has no pinned
  build and stays unclassified. Over 1.4.26, 1.4.28 adds the optional
  `Item.releaseCause`, `ModelVisibleContent.outputRef`,
  `SkillCatalogEntry.aliases`, and `SessionTokenUsageParams.refusal` members
  with the `ReleaseCause` and `TokenUsageRefusal` definitions, the `package`
  plugin source, and the `setupRequired` sandbox reason, with every method,
  notification, request, error, capability, and requirement unchanged; each
  addition has a §9 disposition and the adapter now logs `setupRequired`.
  On the experimental surface it adds computer-use live-view activity and
  preview frames, `plugin/approve` and `plugin/setEnabled`, plugin reply-call
  notifications, per-server MCP call policy and automatic yield,
  `session/compact.ifBusy` with the `queued` status, workflow script facts and
  the current phase, and an image `sourcePath`, none of which the adapter uses,
  and removes the workflow `phasePlan` members and the retired `nodes`
  members the adapter never read.
  The `1.4.32-R10975.1` canary build publishes the 1.4.32 stable surface
  (`sha256:022acea0c0f8bafbacdbe79d2eae091330a14ec599b4821bf5968a850315c554`,
  schema version 1, compatibility epoch 0) and its own export is the vendored
  bundle; the release manifest publishes the same fingerprint. Muse 1.4.28
  stays the stable-channel build. No build between 1.4.28 and 1.4.32 is pinned
  here, so those fingerprints stay unclassified. Over 1.4.28, 1.4.32 adds the
  optional `Item.summarizerUsage`, `TurnCompletedParams.finishReason`,
  `TurnCompletedParams.refusal`, `LastTurn.finishReason`, and
  `LastTurn.refusal` members and the `journalError` `SessionClosedReason`
  value, with every method, notification, request, error, capability, and
  requirement unchanged; each addition has a §9 disposition, and a completed
  turn's `length` and `content_filter` finish reasons now settle ACP as
  `max_tokens` and `refusal`. On the experimental surface it adds
  `session/setDeveloperPrompt`, `session/setModelFallback`, `skill/reload`,
  `feedback/solicited`, `session/modelFallbackChanged`, the model-fallback
  policy and cause fields, Google and OpenAI session endpoint overrides,
  `cwd` on session start, resume, and worktree facts, the `steered` compaction
  status, `TurnStart.clientOrigin`, `Item.watchStarted`, skill-import counts
  and quarantine paths, session-load approval-ceiling facts, and
  `ErrorData.forkValidationError`; none of these is used by the adapter.
  1.4.32 is the newest pin on Linux, Windows x64, and macOS arm64, alongside
  1.4.25, 1.4.26, and 1.4.28.
  Before 1.4.6, the
  Python tree and PyPI `muse-code-sdk` 1.3.1 published an intermediate
  `sha256:b1e6676d624e116e2c1b150fec3192200d2cbca8ed79898e44f8921759c7872f`
  surface while the top-level schema stayed on 1.3.0-R3401.1. Transcript
  fixtures intentionally carry their own
  fingerprint (`sha256:c8d1a2a1866814e220fd396d382a9a75861412feee884b5021b2ee359bd3dc59`)
  and must not be conflated with either surface.
- Record tested schema version/fingerprint pairs.
    - Include the host protocol version, adapter release, and support status.
    - Distinguish tested, warning, and incompatible combinations.
- Add the observed and expected identifiers to startup or self-test logs.
- Produce an actionable mismatch message before unrelated method failures occur.
- Decide separately whether fingerprint mismatch is fatal or degraded.
- Avoid relying only on a single source snapshot: the SDK repository and docs
  can briefly publish different schema fingerprints.
- Record host-versus-schema discrepancies as compatibility facts. An
  earlier example is now resolved: hosts emitted `session/started` while the
  published `MspNotification` union still omitted it, and SDK `bb44be3`
  publishes it together with `session/closed` and `session/deleteCompleted`.
  The live 1.4.2 host usually sends `session/started` before the
  `session/start` result, but not always, so the adapter does not depend on
  the order.

**Acceptance criteria**

- A host with an unknown fingerprint still yields a clear compatibility warning.
- Every supported branch has a machine-readable compatibility result.
- Self-test output includes adapter version, host version, schema version, and
  schema fingerprint.

### 2. Continuous conformance against the Muse schema corpus

The SDK publishes generated MSP types, a schema bundle, and recorded transcripts.
The Rust adapter should consume those artifacts as conformance inputs.

Status: **emissions validated and permission paths replayed.**
`tests/protocol/` vendors the 1.4.32 stable bundle and the SDK
`98e9647` transcript corpus (60 golden transcripts) with provenance and
license. CI now replays
every server-side item event through the notification fold (unknown kinds must
tolerate), validates every emitted ACP frame with the adapter's own parser,
fails if the vendored schema bytes drift from the compatibility table's pin, validates every adapter→host request frame against the schema bundle's
required fields and property types (via `serde_json`), and replays every corpus
approval payload through the permission mapping, requiring ordered choices
plus a deny fallback, and an env-gated `MUSE_ACP_LIVE_HOST=1` smoke test
drives a real host handshake, session lifecycle, and close (skipped with an
explicit message by default). The pinned 1.4.11-R6667.1 build in the
nightly matrix makes the 1.4.11 surface tested
([#337](https://github.com/BrokkAi/muse-acp/issues/337)), and the pinned
1.4.12-R6909.1 build makes the previously vendored 1.4.12 surface tested
([#381](https://github.com/BrokkAi/muse-acp/issues/381)). The pinned
1.4.13-R6996.1 build makes the formerly vendored 1.4.13 surface tested
([#399](https://github.com/BrokkAi/muse-acp/issues/399)). The stable
1.4.14-R7309.1 build and both live suites used in this revision make the
vendored 1.4.14 surface tested, and its Linux, macOS, and Windows artifacts
now pin the nightly matrix. The
1.4.9/1.4.10 surface stays degraded, since no 1.4.9 or 1.4.10 build is pinned. The `live-host` CI job also runs
`tests/live_loopback.rs` nightly against each supported pinned Muse build from
1.4.11 through 1.4.14 on Linux x86-64 and Windows x64, and the newest on macOS
arm64 (downloaded and checksum-verified), with no credentials: a real `muse serve`
whose model calls go to a scripted loopback provider. It covers prompt to
`end_turn`, shell approval allow and deny, a piped command whose approval
carries both stages, cancel during a streaming model step, reload after an
adapter restart, a crashed host's durable restart that re-attaches the
session, fork with its source history, `/compact` (declined on a short
session), `/goal`, `write_todos` as an editor plan, the AIR file-change
report, editor MCP forwarding, the `userInput` form, and a saved
`:auto-review` profile. Still to come (#176): subagent spawn, since Muse
offers no subagent tool to a model it does not know. The pinned builds now
span 1.3.0, 1.4.1 through 1.4.4, and 1.4.6 through 1.4.8.

The 1.4.2 re-pin is adopted: the live suite now also covers ACP
`session/delete` against a session this run created, the ownership refusal
for a session an earlier run created, a delete of a session that never
existed, Muse's own read tool inside an ACP `additionalDirectories` root, and
the reasoning selector against the host's own `model/list` variants.
`/feedback` is covered by the fake host only: a live submit would upload
feedback to Meta, which the suite never does.

Muse 1.4.3 is pinned too. It no longer serves `session/delete`, so the
delete tests skip there and a separate test checks that the host itself
answers `methodNotFound` and that the adapter stops advertising delete and
refuses it while keeping the session. Its `--disable-write` host also no
longer offers write tools at all (through 1.4.2 it offered them and denied
the call), so the read-only and Plan tests accept either refusal.

Muse 1.4.6, 1.4.7, and 1.4.8 join the matrix too: 1.4.6-R6000.1,
1.4.7-R6101.1, and 1.4.8-R6256.1 each run on Linux x86-64 and on Windows x64
for the workspace-root flows, and 1.4.8 takes over from 1.4.4 as the newest
build that also runs on macOS arm64. Every checksum is the value in the
release's own published download manifest. The newer surfaces also added two
host details the suite had to absorb: Muse omits the top-level `toolName` for
MCP tool approvals and carries it only as `subject.toolName`, which is the
approval-title fix for
[#239](https://github.com/BrokkAi/muse-acp/issues/239), and Muse 1.4.8
refuses a `workflow/resume` whose `name` differs from the recorded run
(`workflow_name_conflict`), so the loopback provider resumes a run without
inventing a name instead of renaming it. Local runs against the installed
1.4.8, the cached 1.4.7 binary, and the downloaded 1.4.6 build pass all 37
tests on each; that sweep is what moves the vendored `838d36a` corpus out of
`degraded`.

Windows x64 legs pin the same builds and run the workspace-root flows only:
multi-root `session/start`, and the sticky `turn/start` replacement after a
mode change and a load/re-attach, which together carry the Win32 verbatim
`\\?\C:\...` root form to the host. A live Windows run verified the form end
to end against 1.4.1, 1.4.2, 1.4.3, and 1.4.4 (issue #199): the pre-1.4.3
hosts accept it, so the adapter does not version-gate it. The same run met
Windows host-platform gaps outside those flows: 1.4.1/1.4.2 answer
`session/delete` with `UnsupportedPlatform`, the bash-based shell tests
behave differently than on Linux, and 1.4.1 forks fail their boundary check.
The 1.4.6, 1.4.7, and 1.4.8 legs have not run on a Windows host yet, so CI is
their first Windows evidence.

**Work items**

- Pin the stable-bundle source (currently the `1.4.32-R10975.1` canary export)
  and the SDK transcript revision (currently `98e9647`, 2026-12-08), and
  vendor `schema/msp/stable/manifest.json`, `schema/msp/stable/msp.schema.json`,
  and the `schema/msp/transcripts/` corpus under `tests/protocol/`, or fetch
  those locked sources in CI. The corpus already covers approvals, cancellation,
  compaction, cursor/gap recovery, goals, handshakes, models, pending-command
  reconciliation, resume, subagents, user input, user shell, workflows, and
  unknown-kind/state/stream tolerance.
- ~~Adopt the Muse 1.4 additive methods and fields that the `bb44be3` pin
  publishes.~~ Done: ACP `additionalDirectories` reach the host as
  `workspaceRoots` on `session/start` and `turn/start` (§8),
  `session/delete`/`session/deleteCompleted` back ACP `session/delete` in v1
  and v2, the catalog's per-model `variants`, `defaultReasoningEffort`, and
  `reasoningEffortVariants` drive the reasoning selector, cumulative cost
  and cache fields feed `usage_update` (§11), and `/feedback` uses
  `feedback/submit`.
- Validate JSON payloads emitted by the adapter against the schema bundle.
- Replay recorded MSP transcripts through the notification fold and permission
  paths.
- Add compatibility tests for typed MSP errors, especially stale approval
  requirements and invalid choices.
- Add an optional live-host smoke test gated by an environment variable and
  authenticated Muse installation.

**Acceptance criteria**

- CI fails when a schema change alters a method, result, notification, error, or
  field consumed by the adapter.
- Transcript replays do not depend on an authenticated Meta account.
- Live-host tests are optional and clearly distinguish skipped from failed.

### 3. Pending approval and user-input reconciliation

Use MSP `approval/listPending` to reconcile approvals and user-input prompts
after reconnect, resume, load, and view attachment.

Status: **implemented.** Every successful attach now pulls
`approval/listPending` and presents approvals and user input that were not
already displayed, deduplicated by id against displayed, queued, and settled
requests; concurrent approvals queue behind the displayed permission instead
of overwriting it. In-flight ACP prompts are reconciled one-to-one against
the folded active/queued turns after both `session/resume` and a host
restart: any prompt whose turn left the folded state settles explicitly as
`cancelled` (with a diagnostic) rather than hanging or claiming success.

**Work items**

- Call the pull endpoint after session resume/load and view attachment.
- Compare pending records against already displayed requests.
- Preserve current deduplication for replayed user-input forms.
- Define reconciliation behavior when a notification and pull result disagree.
- Ensure no pending request can be lost because a replay was missed.
- Extend the same reconciliation to queued turns: the resume snapshot carries
  `queuedTurns`, `pendingApprovals`, and `pendingUserInputs` (the SDK's SS4.13
  pending-command set). Use them to re-associate in-flight ACP prompts with
  admitted-but-not-launched turns, and reuse the original `commandId` when
  retrying an admitted command.

**Acceptance criteria**

- Dropping an approval/user-input notification still leaves the request visible
  after reconciliation.
- Replayed and pulled copies of the same request are displayed once.
- Stale requirements cannot satisfy a later approval stage.
- After reconnect/resume, in-flight ACP prompts correspond one-to-one with the
  snapshot's queued/active turns or settle with an explicit classification.

### 4. Method-specific handling of server-initiated requests

Do not return a generic `{}` result for every server-initiated MSP request.

Status: **implemented for the current schema.** Only `approval/request` and
`userInput/request` are acked `{}` and forwarded; every other server-initiated
request receives the typed `methodNotFound` error (matching the reference SDK
client's shape) and is logged with its id. New methods require a deliberate
table entry plus a disposition in the event matrix.

**Work items**

- Explicitly support known request methods such as `approval/request` and
  `userInput/request`.
- Return a protocol-appropriate unsupported response for unknown methods when a
  response is required.
- Log unknown methods with enough detail to add support safely.
- Keep unsupported methods fail-closed.

**Acceptance criteria**
- A future MSP request cannot accidentally receive an invalid success result.
- Unsupported requests are observable in diagnostics rather than silently lost.

### 5. Method-aware command timeout policy

Replace the single 60-second command timeout with policy appropriate to MSP
method semantics.

Status: **implemented.** Timeouts now follow a per-method table (30s for the
handshake/queries/control decisions, 180s for history-bearing lifecycle work,
60s default) with a global `MUSE_COMMAND_TIMEOUT_MS` override. Timeout errors
carry the method, request id, duration, and session when present. Retry
policy: reissue only with the original `commandId` (admission is idempotent);
never mint a fresh handle for a retry. Remaining work: profile the table
against slow real hosts and adjust.

**Work items**

- Profile normal and slow behavior for startup, `model/list`, resume, view
  paging, and approval decisions.
- Set method-specific defaults and allow an environment override.
- Include MSP method, request ID, timeout duration, and session ID in errors.
- Define which timed-out commands may be retried and how idempotency handles are
  reused.
- Add shutdown tests for commands waiting when the host exits.

**Acceptance criteria**

- Slow, legitimate resume operations do not become indistinguishable protocol
  failures.
- Retry cannot accidentally duplicate a non-idempotent operation.

## P1: editor onboarding, transparency, and parity

These items improve day-to-day reliability for existing users.

### 6. Authentication and host-readiness diagnostics

Current setup assumes `muse` is installed and authenticated. Make failures
obvious before the first prompt.

Status: **host-readiness and auth diagnostics implemented.** Spawn failures
distinguish a missing CLI (install/PATH/`MUSE_CLI` guidance) from a
non-executable one, `--selftest` reports `cli-ready`/`cli-unready` with the
binary and version without gating the exit status, and explicit host login or
expiry failures map to actionable ACP diagnostics. The adapter advertises one
ACP terminal auth method, `muse-login`, which runs `muse-acp login` and hands
the terminal to `muse login`. The ACP Registry requires an `agent` or
`terminal` method. The handshake also succeeds when `muse serve` cannot
start, so registry validation and editors without Muse get the auth method
and a per-request diagnostic instead of a dead agent. The adapter already
negotiates `experimentalApi` for `account/read`, and uses `account/logout`
for ACP logout (#303), with the same cleanup available without a client as
`muse-acp logout`, and the device-code branch of `account/loginStart` for
an in-protocol `agent` method, `muse-device-login`, offered only to clients
that advertise `elicitation.url` (#315): the verification page reaches the
client as a request-scoped URL elicitation, `account/loginCompleted` closes it
with `elicitation/complete`, and the login answers only once Muse grants it.
The secret-bearing `apiKey` branch stays out of scope, so no credential
crosses ACP. Browserless-login guidance remains documented below.

**Work items**

- Distinguish missing executable, unauthenticated host, expired session,
  unsupported host version, and host startup failure.
- Include the executable path and host version where available.
- Provide the next user action for each failure.
- Terminal auth (`muse-login` -> `muse-acp login`) is implemented, and so is
  the device-code `agent` method for URL-capable clients (#315); the
  secret-bearing `apiKey` branch stays out of scope. `account/changed` could
  still improve readiness diagnostics.
- Add browserless/remote-environment guidance.

**Acceptance criteria**

- A new user can tell whether to install Muse, log in, set `PATH`, upgrade
  `muse-acp`, or report a protocol incompatibility.
- Authentication errors do not appear as generic JSON-RPC internal errors.

### 7. Client MCP forwarding

Client MCP servers are forwarded to Muse through MSP 1.3.0 typed session
configuration (`SessionConfig.mcpServers`, gated by `sessionMcp`).

Status: **implemented.** The adapter requests `sessionMcp` and translates ACP
stdio and HTTP servers into `config.mcpServers` on `session/start` and
`session/resume`, each with `mode: optional`. A live Muse 1.4.1 host backed the
guarantees this item used to wait for. Tool calls arrive as
`mcp__<server>__<tool>` through the normal `approval/request` flow. Stdio
servers start in the session's workspace root. The host fixes a loaded
session's MCP set and does not persist it. A required server that cannot start
fails every turn, which is why client servers are sent as optional. Hosts
without the grant keep the old drop-and-log behavior. The design, probes, and
decisions are in `.agents/plans/session-mcp-forwarding.md`.

**Work items**

- Done: document the forwarding behavior and its limits in the README.
- Done: advertise HTTP MCP only with the host grant (v1
  `mcpCapabilities.http`, v2 `session.mcp`); log every dropped server by name,
  never by command, URL, environment, or header value.
- Done: stdio and streamable-HTTP servers; SSE and malformed entries are
  dropped without failing the session.
- Done: tool calls go through Muse approvals; the adapter grants no permission
  of its own because a client supplied a tool.
- Done: lifecycle. Loads re-send the servers, a conflicting reload attaches to
  the running set, and a restarted host gets the servers again. Forks start
  without them until Muse loads the fork again.
- Done: ACP v1 editor file access (#310). MSP cannot delegate Muse's own
  file tools, so the adapter adds its own session MCP server, `editor`, served
  over HTTP on 127.0.0.1 with a per-session bearer token. Its
  `read_text_file`, `write_text_file`, and `edit_text_file` tools call the
  client's `fs/read_text_file` and `fs/write_text_file` for clients that
  advertise `fs`, confined to the session's roots and refused for writes in
  Read-only and Plan modes. Completed writes carry a standard `diff`. Validated
  live on Muse 1.3.0, 1.4.8, and 1.4.11; the design is in
  `.agents/plans/editor-fs-bridge.md`.
- Done: ACP v1 editor terminals (#311). The same `editor` server adds
  `run_in_terminal` for clients that advertise `terminal`: the command runs in
  an editor terminal through `terminal/*`, the card embeds that terminal, and
  cancel or the call's timeout kills it. Approval prompts for editor tools
  name the file or command from the approval's `rawArgs`. Validated live on
  Muse 1.3.0, 1.4.8, and 1.4.11; the design is in
  `.agents/plans/editor-terminal-bridge.md`.
- Open: MSP has no way to add servers to a loaded session or a fork. Revisit
  if the host adds session unload or fork configuration.

**Acceptance criteria**

- Editor-supplied MCP tools are callable in Muse sessions and every call
  requires the session's Muse approval policy.
- Users can tell from logs and docs which servers were forwarded, which were
  dropped, and why.

### 8. Workspace roots and resource-link hardening

Clarify and test the adapter's multi-root behavior and continue tightening
local-read confinement.

Status: **implemented.** The adapter checks canonical paths against `cwd` plus
the explicit additional-directory list on each attach, validates local file
URIs and UTF-8 text, and bounds text expansion to 256 KiB. Tests cover symlinks,
repeated/nested roots, path traversal, hard links, and Windows paths. On Muse
1.4.1+ the same canonical root set is sent to the host as MSP `workspaceRoots`
(`session/start`, and a one-shot sticky replacement on the first user
`turn/start` after a load, resume, fork, or host re-attach), so Muse's own
tools work in the extra folders; older hosts keep adapter-side confinement and
log that Muse's own tools see only the primary root. Entries keep the
canonical Win32 verbatim form (`\\?\C:\...`) that `std::fs::canonicalize`
returns, because Muse 1.4.3 rejects the stripped form; live Windows runs
confirmed 1.4.1 and 1.4.2 accept the same entries (#199).

**Work items**

- ~~Document how ACP `cwd`, additional workspace directories, and MSP session
  roots map to one another.~~ Done in the README workspace section.
- Add tests for nested roots, repeated roots, symlinked roots, and unrelated
   roots.
- Audit textual resource links for symlink, path normalization, hard-link,
   case-normalization, and `file://` percent-encoding edge cases.
- Keep binary/blob resources rejected unless a safe typed representation is
   specified.
- Keep `MUSE_ALLOW_UNSCOPED_READS` opt-in and explicit.

**Acceptance criteria**

- No resource expansion can read outside all approved roots without the explicit
  unsafe-read override.
- Root behavior is identical across Zed and JetBrains fixtures.

### 9. Richer event compatibility matrix

Publish a full MSP-to-ACP event matrix so ignored and unsupported notifications
are intentional.

Status: **implemented.** The authoritative
[`docs/event-compatibility.md`](docs/event-compatibility.md) matrix classifies
every notification in the pinned stable schema, experimental host extras, and
the two supported server-initiated requests. A corpus test compares the published
notification rows to the schema index exactly, so additive or removed schema
events require an explicit documentation decision before CI passes.

**Initial matrix rows**

- `initialized`
- `view/gap`
- `session/started` and `session/closed`
  (published in the notification index since SDK `bb44be3`;
  `session/deleteCompleted` left the index again when 1.4.3 removed delete)
- `session/todoListChanged`
- `session/goalChanged`
- `session/branchChanged`
- `session/modelChanged`
- `session/approvalModeChanged`
- `session/statusChanged`
- `turn/started`
- `turn/unqueued`
- `turn/retryScheduled`
- `turn/retracted`
- `turn/completed`
- `item/delta`
- `item/started`
- `item/updated`
- `item/completed`
- `approval/requested`
- `approval/request`
- `approval/updated`
- `approval/resolved`
- `userInput/requested`
- `userInput/request`
- `userInput/settled`
- `session/contextUsage`
- `session/tokenUsage`
- `usage/read` (host query; mapped to `_meta.muse.subscriptionUsage`, with the legacy flat alias)
- `usage/changed` (host-global notification; mapped to `_meta.muse.subscriptionUsage`, with the legacy flat alias)

`approval/request` and `userInput/request` are server-initiated *requests*, not
notifications; list them in a separate section with their response policy.
`turn/interrupt` and `turn/unqueue` are client commands, not events.

Each row should state whether the event is consumed, mapped to ACP, internally
tracked, intentionally ignored, or unsupported pending a protocol decision.

`session/statusChanged` is **mapped to ACP and internally tracked**. The
adapter seeds the same `(status, attention)` projection from each returned
`Session`, publishes it in `session_info_update._meta.muse`, and emits the
standard v2 running/idle state for known load states or `requires_action` when
an attention flag is present. `approvalPending` and `inputPending` target
`approval/listPending` reconciliation; an explicit clear stops stale request
reconciliation. Unknown open status values use the generic
`unknown` projection and unknown attention flags are ignored. Its required
nullable `viewCursor` is adopted only when it is a string, preserving the last
usable cursor for the unload fold-failure arm.

**Muse Code 1.3.0 stable-surface additions**

The pinned schema bundle (`838d36a`) includes the Muse 1.3.0 additions, and
its notifications are classified in
[`docs/event-compatibility.md`](docs/event-compatibility.md). This inventory also
covers the added methods, error kinds, and requests, which that matrix does not
track. A disposition of **Unsupported pending protocol decision** means the adapter does not send or
surface the entry yet; the linked issue is the planned follow-up. Incoming
notifications with that disposition remain safe because the notification
fold's unknown-method path logs and continues.

<!-- msp-1.3.0-matrix:start -->
| MSP addition | Disposition | Adapter behavior or tracking |
| --- | --- | --- |
| `goal/clear` | Mapped to ACP | The adapter-local `/goal` slash command maps onto `goal/set`, `goal/edit`, `goal/pause`, `goal/resume`, and `goal/clear` and settles the prompt on the host ack, or on the terminal of a goal turn the command woke, which Stop interrupts; goal state streams back through `session/goalChanged`. |
| `goal/edit` | Mapped to ACP | The adapter-local `/goal` slash command maps onto `goal/set`, `goal/edit`, `goal/pause`, `goal/resume`, and `goal/clear` and settles the prompt on the host ack, or on the terminal of a goal turn the command woke, which Stop interrupts; goal state streams back through `session/goalChanged`. |
| `goal/pause` | Mapped to ACP | The adapter-local `/goal` slash command maps onto `goal/set`, `goal/edit`, `goal/pause`, `goal/resume`, and `goal/clear` and settles the prompt on the host ack, or on the terminal of a goal turn the command woke, which Stop interrupts; goal state streams back through `session/goalChanged`. |
| `goal/resume` | Mapped to ACP | The adapter-local `/goal` slash command maps onto `goal/set`, `goal/edit`, `goal/pause`, `goal/resume`, and `goal/clear` and settles the prompt on the host ack, or on the terminal of a goal turn the command woke, which Stop interrupts; goal state streams back through `session/goalChanged`. |
| `goal/set` | Mapped to ACP | The adapter-local `/goal` slash command maps onto `goal/set`, `goal/edit`, `goal/pause`, `goal/resume`, and `goal/clear` and settles the prompt on the host ack, or on the terminal of a goal turn the command woke, which Stop interrupts; goal state streams back through `session/goalChanged`. |
| `item/readOutput` | Mapped to ACP | Backs the opt-in `_session/readOutput` extension with bounded `offsetBytes`/`lengthBytes` reads of host-stored tool output. |
| `session/rename` | Mapped to ACP | The adapter-local `/rename <name>` slash command sends `session/rename` and settles the prompt on the host ack; the new title arrives through `session/nameChanged`. |
| `session/setReasoningEffort` | Mapped to ACP | Sent when the ACP reasoning `configOptions` selector picks a tier; the selector starts at "Muse default" and cannot clear a standing host default. |
| `skill/list` | Mapped to ACP | Read per session to build the ACP `available_commands_update` catalog; each skill command carries the skill's name as `_meta.muse.title` (see `SkillCatalogEntry.title` in the field matrix below). Slash prompts naming a listed skill become native skill turn parts. |
| `task/background` | Unsupported pending protocol decision | The adapter observes backgrounded items but does not issue the host control command; tracked by [#38](https://github.com/BrokkAi/muse-acp/issues/38). |
| `task/stop` | Mapped to ACP | Sent for `_session/async_task/stop` on a backgrounded tool task when AIR async tasks are negotiated; the terminal item event settles the task. |
| `task/stopAll` | Mapped to ACP | Sent on `session/cancel` when AIR async tasks are negotiated, so cancellation also stops the session's background work. |
| `usage/read` | Mapped to ACP | Reads the host-global subscription snapshot and publishes it as `_meta.muse.subscriptionUsage` (with the legacy flat alias), separately from cost estimates; an unavailable host keeps existing state. |
| `view/subscribe` | Mapped to ACP | Re-attaches at the last delivered cursor after resume or host restart so a durable suffix appended while detached is replayed; a failed subscribe keeps the resume attachment and logs a diagnostic. |
| `workflow/cancel` | Mapped to ACP | Sent for `_session/async_task/stop` on a workflow async task (keyed by `workflowRunId`); the ack is admission-only and the workflow settles from subsequent view events. |
| `workflow/childControl` | Mapped to ACP | The adapter-local `/workflow-child skip\|retry <childId>` slash command sends the child's current attempt from the latest folded workflow item and settles on the admission-only ack; a `stale_attempt` rejection is surfaced, never re-keyed. Workflow cards show each child's id. |
| `session/modelRouteUnserved` | Intentionally ignored | No ACP mapping or adapter state exists for a host routing observation; the unknown-notification path retains a diagnostic. |
| `session/nameChanged` | Mapped to ACP | Replaces host title facts and publishes changes through `session_info_update`, including name origin and the optional generated short-title metadata. |
| `session/reasoningEffortChanged` | Mapped to ACP | Updates the standing reasoning default and emits `config_option_update`; negotiated recommendations require a host `default` or `policy` source. |
| `session/statusChanged` | Mapped to ACP | Publishes host status and attention metadata and ACP v2 state; directs pending-request reconciliation without inventing unknown status values. |
| `session/viewHealthChanged` | Consumed | Logs the view health and reason: `unavailable` with guidance to reattach through resume, and Muse 1.4.15's `healthy` as the host's own re-load. |
| `skill/changed` | Mapped to ACP | Refreshes `skill/list` and the ACP available-command catalog. |
| `usage/changed` | Mapped to ACP | Broadcasts the host's subscription observation to attached sessions as `_meta.muse.subscriptionUsage` (with the legacy flat alias), separately from cost estimates. |
| `skillNotFound` | Mapped to ACP | Forwarded as ACP error `-32032` with the host's typed data, keeping the rejected selector visible; slash text naming no listed skill is sent as ordinary text instead. |
| `outputUnavailable` | Mapped to ACP | Forwarded from `_session/readOutput` with the host's typed availability facts (`availability`, `itemId`, `outputRef`) intact. |

Muse 1.3.0 also publishes a top-level `requests` index. Both entries are
deliberate server-initiated request paths and return the empty `RequestReceipt`
object already used by the adapter:

| MSP request | Disposition | Response and ACP behavior |
| --- | --- | --- |
| `approval/request` | Mapped to ACP | Reply `{}` as the `RequestReceipt`, then open the deny-safe `session/request_permission` flow. |
| `userInput/request` | Mapped to ACP | Reply `{}` as the `RequestReceipt`, then open ACP form elicitation or cancel safely when the client lacks that capability. |
<!-- msp-1.3.0-matrix:end -->

The request index has no additional unhandled entries. Unknown future request
methods still receive the typed MSP `methodNotFound` response in the reader
path, preserving the fail-closed policy from §4.

**Muse 1.4.x stable-surface additions**

Muse 1.4.1 through 1.4.32 grew the stable surface well past 1.3.0. The adapter
adopts the parts that fit its ACP mapping (workspace roots, reasoning tiers,
session delete on the hosts that serve it, `feedback/submit`, and
`session/list` filters) and records an explicit disposition below for the
rest, with a tracking issue where behavior remains undecided. The pinned
1.4.32 bundle is the authority.
The rows below record a disposition for the 1.4.x additions the adapter does
not drive, plus `feedback/submit`, which it does; incoming notifications with
no adapter arm stay safe because the unknown-method path in the fold logs and
continues.

| MSP addition | Disposition | Adapter behavior or tracking |
| --- | --- | --- |
| `feedback/submit` | Mapped to ACP | Backs the `/feedback` command on hosts that grant the `feedback` capability. |
| `plugin/list` | Mapped to ACP | Backs the opt-in `_session/plugins` extension (muse `plugins` capability), which returns the host's installed-plugin rows verbatim with no local cache. |
| `plugin/install` | Mapped to ACP | The adapter-local `/plugin install <marketplace> <name>` and `/plugin install <path> [default\|user\|project]` slash commands map onto the marketplace and local-path arms and settle on the host ack; the hold-open request keeps a 180-second host deadline. |
| `plugin/marketplaceAdd` | Mapped to ACP | The adapter-local `/plugin marketplace add <name> <source>` slash command adds a marketplace (`owner/repo`, git URL, `file://` URL, or host path) and settles on the host record ack. |
| `plugin/marketplaceRemove` | Mapped to ACP | The adapter-local `/plugin marketplace remove <name>` slash command removes a marketplace and settles on the host ack. |
| `plugin/marketplaceUpdate` | Mapped to ACP | The adapter-local `/plugin marketplace update <name>` slash command refreshes a marketplace and settles on the host record ack. |
| `recap/request` | Mapped to ACP | The adapter-local `/recap` slash command sends the request and holds the ACP prompt open (one recap per session) until `recap/completed` settles it with the host's summary. |
| `recap/cancel` | Mapped to ACP | `session/cancel` while a recap is in flight sends `recap/cancel` and settles the held prompt `cancelled`, so the host's 45-second timeout is never waited on. |
| `computerUseSettings/read` | Mapped to ACP | Read by the opt-in `_session/computerUse` extension (with optional `showBuiltIns`/`installed`) and rendered by `/cua status` and `/cua apps`; the settings object, including effective `apps`, is returned verbatim. |
| `computerUseSettings/update` | Mapped to ACP | `/cua set computerControl|screenshots ask|alwaysAllow`, `/cua block|unblock <bundleId>`, and `/cua app <bundleId> ask|alwaysAllow|blocked [...]` apply one all-or-nothing patch and render the returned settings. |
| `computerUseSetup/read` | Mapped to ACP | Read by `_session/computerUse` and `/cua [status]` for a session, and by `/cua host` with no `sessionId` for the host's own setup. Each renders the setup phase, the three permissions, and any refusal message verbatim. |
| `computerUseSetup/start` | Mapped to ACP | `/cua on` runs the setup between turns and renders the state it settles in, mirroring the TUI's `/cua on`. |
| `computerUseSetup/check` | Mapped to ACP | `/cua host check` reads the host's three macOS grants without prompting, opening System Settings, or starting a model turn. It needs `computerUseHostSetup`; a busy helper keeps the host's typed `commandRejected` `runtime_busy` data. |
| `skill/setActivation` | Mapped to ACP | The adapter-local `/skill-activation <selector> on\|userInvocableOnly\|off [scope]` slash command writes one skill's activation and settles on the host ack; the scope defaults to `user` and the closed vocabulary is validated locally. A refused selector keeps the host's typed `skillNotFound` data. |
| `skill/import` | Mapped to ACP | The adapter-local `/skill-import <claude\|codex> [dry-run] [force]` slash command imports foreign skills and renders the host's receipt (counts plus installed/quarantined/skipped/failed ids) as command text. Imported skills reach the catalog through the host's `skill/changed`; the adapter keeps no local activation or import cache. |
| `workflow/pause` | Mapped to ACP | The adapter-local `/workflow pause [<runId>]` slash command sends the run's pause and settles on the admission-only ack; the pause folds into the card's title and `_meta.muse.workflow.paused`. A single live run may be implied and a bare `/workflow` lists the live runs. |
| `workflow/resume` | Mapped to ACP | The adapter-local `/workflow resume [<runId>]` slash command sends the paused run's resume and settles on the admission-only ack, whose driven turn stays unowned so Stop can interrupt it. The resumed launch folds as a new workflow item whose `resumeFromRunId` names the run; Muse 1.4.6 reuses the run id, which the fold treats as a generation boundary. |
| `task/list` | Mapped to ACP | On resume and re-attach (Muse 1.4.6+, AIR async tasks negotiated) the adapter reads the host's authoritative inventory and seeds AIR async tasks for work the replayed history did not carry. A seeded task keeps the host task id as its AIR id, so `_session/async_task/stop` targets it and the item events that follow settle the same task instead of announcing a second one. `task/background` stays unsupported ([#38](https://github.com/BrokkAi/muse-acp/issues/38)). |
| `hook/list` | Mapped to ACP | Backs the opt-in `_session/hooks` extension (muse `hooks` capability), which returns the session's installed handler rows verbatim and seeds the fold's hook inventory. `hookRun` items render as `Hook <label>` cards whose `_meta.muse.hookRun` names the event, durable outcome, and—when the inventory has the row—the handler's origin and enabled switch. |
| `media/upload` | Mapped to ACP | A `resource_link` to a local `video/mp4`/`video/quicktime` file, or an embedded `video/*` blob, is uploaded in 1 MiB raw chunks (three-byte-aligned, so each base64 frame stays inside the host frame budget) with a client-minted `uploadId`, fresh `commandId` per chunk, and bounded per-chunk retries; the receipt becomes the turn's `video` part. Files are read only inside the approved roots and capped at 64 MiB. |
| `session/sideChat` | Mapped to ACP | Backs the opt-in `_session/sideChat` extension (muse `sideChat` capability): the call opens a side chat from a loaded session and returns the new session id with its `sideFrom` provenance, which the client attaches with its ordinary session methods (`session/resume`/`session/load`). The side is routed to the source's host and inherits its mode. `sideFrom` — and `forkedFrom` — also ride `session_info_update._meta.muse` when the session is attached. |
| `userInput/interrupt` | Mapped to ACP | A stop (`session/cancel`) or a decline of a staged question carrying confirmed answers settles the open prompt through `userInput/interrupt`, which hands the answers to the model and stops the turn; an unanswered prompt keeps the ordinary turn interrupt, and an unanswered decline keeps `userInput/cancel`. |
| `plugin/changed` | Consumed | Logged as an install-landed diagnostic; the adapter keeps no plugin cache, so clients re-read the opt-in `_session/plugins` view. |
| `plugin/marketplaceChanged` | Consumed | Logged as a marketplace-change diagnostic; clients re-read `_session/plugins` rather than a local cache. |
| `recap/completed` | Intentionally ignored | An inbound copy takes the unhandled-notification path; [#215](https://github.com/BrokkAi/muse-acp/issues/215) |
| `computerUseSetup/changed` | Consumed | Logged as a target-aware diagnostic; the adapter keeps no CUA state, so the next `_session/computerUse` read or `/cua` command re-reads the host's truth. A copy without `sessionId` names the host's own setup and is consumed only for `computerUseHostSetup` holders. |
| `computerUseSetup` capability | Mapped to ACP | Requested in the MSP handshake only when the ACP client opts in with `_meta.muse.computerUse`; the adapter's computer-use surface stays dark unless the host grants it. |
| `computerUseHostSetup` capability | Mapped to ACP | Requested alongside `computerUseSetup` under the same client opt-in. It independently gates `/cua host` and `/cua host check`; withholding it leaves those commands dark without disabling the per-session surface. |
| `marketplaceNotFound` (-32034) | Mapped to ACP | Forwarded with its registry code and the host's typed data from the plugin commands and the `_session/plugins` read. |
| `pluginNotFound` (-32035) | Mapped to ACP | Forwarded with its registry code and the host's typed data. |
| `marketplaceAlreadyExists` (-32036) | Mapped to ACP | Forwarded with its registry code and the host's typed data. |
| `pluginMutationsDisabled` (-32037) | Mapped to ACP | Forwarded with its registry code; the host's refusal never degrades to a generic failure. |
| `turn/modelRetryScheduled` | Mapped to ACP | A durable, non-terminal observation that a provider backoff behind one model attempt is waiting out its delay. The prompt stays open; while the turn runs the attempt facts reach the editor as `session_info_update._meta.muse.modelRetry` (attempt, next, max, delay, and the optional failing `errorKind`/`system`/`httpStatus`), cleared at the turn's terminal, and are logged like `turn/retryScheduled`. An unknown `errorKind` passes through verbatim ([#259](https://github.com/BrokkAi/muse-acp/issues/259)). |
| `sessionRename` capability | Mapped to ACP | Requested unconditionally at `initialize`, like `sessionListStream` and `feedback`, and recorded on the handshake. Muse 1.4.3–1.4.7 predate the registry entry: they ignore the unknown name and still serve `session/rename`, so `/rename` keeps working there. From 1.4.8 on the name is registered, and a withheld grant answers `/rename` with the typed `capabilityRequired` (-32010, `data.capability` = `sessionRename`) instead of sending an ungranted call. |
| `approval/reviewing` | Mapped to ACP | A reviewer-held activity notice, not a request. The adapter publishes reversible `session_info_update._meta.muse.approvalReviewing` rows keyed by source MSP session and approval id, with title and ACP tool kind. No permission prompt or decision is opened. `approval/requested` clears the row before normal approval handling; `approval/resolved` or the owning turn terminal also clears it. Adapter Auto-review remains independent and can handle the later release. [#271](https://github.com/BrokkAi/muse-acp/issues/271) |
| `session/leave` | Mapped to ACP | ACP `session/close` on Muse 1.4.11+ releases the host session after the close has stopped its work and dropped local state: the adapter sends `session/leave` with an explicit `stop: true` and answers the close on admission. The session stays in `session/list` as not loaded, and a resume reloads it; a refused leave is logged and Muse keeps the session loaded until idle. [#329](https://github.com/BrokkAi/muse-acp/issues/329) |
| `session/leaveCompleted` | Consumed | Correlated with the admitted `session/leave` by `commandId` (like `session/deleteCompleted`) and logged with its `outcome` and `reason`; it settles no ACP request. [#329](https://github.com/BrokkAi/muse-acp/issues/329) |
| `monitor/inboxItemAdmitted` | Mapped to ACP | One monitor inbox admission (Muse 1.4.11+). Counted as pending against its monitor task (`taskId`, the monitor card's `monitorId`), and the monitor card's `_meta.muse.monitorInbox {pending, drained, voided}` is refreshed. The delivery text stays with the agent; it is not echoed to the transcript. [#330](https://github.com/BrokkAi/muse-acp/issues/330) |
| `monitor/inboxItemDrained` | Mapped to ACP | One inbox drain (Muse 1.4.11+): the item counts as drained unless a void of the same item carries a later recorded stamp (drain-vs-void latest-wins on `drainedAt`/`voidedAt`). Refreshes the card's `monitorInbox` counts. [#330](https://github.com/BrokkAi/muse-acp/issues/330) |
| `monitor/inboxItemVoided` | Mapped to ACP | One wake-missed void (Muse 1.4.11+): count-only by schema design, so it only moves the item to the card's `voided` count (latest-wins against a drain) and never adds a transcript row. [#330](https://github.com/BrokkAi/muse-acp/issues/330) |
| `turn/modelAttemptStarted` | Mapped to ACP | Muse 1.4.15: a running turn's model attempt is starting, retries and later model steps included. Non-terminal. When a `turn/modelRetryScheduled` hint is showing for that turn, its backoff is over, so the adapter sends `session_info_update._meta.muse.modelRetry: null`; otherwise it changes nothing. |
| `model/complete` | Intentionally ignored | Muse 1.4.15's sessionless one-shot completion on the host's model. The adapter has no ACP surface that asks for a completion outside a session, so it never sends the method. |
| `model/cancel` | Intentionally ignored | Cancels the sending connection's own `model/complete`; the adapter never starts one. |
| `model/completed` | Intentionally ignored | The settlement of a `model/complete`, delivered only to the requesting connection, so none reaches the adapter; a stray copy takes the unhandled-notification path. |
| `session/declareExternalWait` | Intentionally ignored | Muse 1.4.15 lets a client say a loaded session waits on an external event, so the end-of-turn reminder boundary parks instead of re-verifying. ACP has no such declaration and the adapter does not invent one. |
| `session/clearExternalWait` | Intentionally ignored | The clearing twin of `session/declareExternalWait`, which the adapter never sends; the next user input clears a declaration anyway. |
| `subagent/list` | Intentionally ignored | Muse 1.4.15's subagent roster read. The adapter announces and tracks subagents from the item stream (and AIR or RFD subagent updates); a roster read adds no ACP behavior. |
| `approvalBrokerUnavailable` (-32058) | Mapped to ACP | Muse 1.4.15 refuses an `approval/decide` when the Computer Use lock broker cannot be reached. The ACP prompt has already settled, so the adapter tells the user in one sentence that the decision was not applied and to try again once Computer Use is available. It does not retry the decide. |
| `approvalResolving` (-32059) | Mapped to ACP | Muse 1.4.15 refuses an `approval/decide` for a Computer Use takeover already marked `resolving` while it waits on the lock broker. The adapter says the takeover is already being resolved and the decision was not applied. |
| `mxp` capability | Intentionally ignored | Reserved by Muse 1.4.15 (#38644) with no stable method or grant; the adapter does not request it. |

The remaining 1.4.x field-level and vocabulary additions — the `webSearch`
item kind, `mcpLinkError`, `TurnError.quota`, the retry/retraction detail
fields, the per-session `permissionProfile`, the per-turn `userShell`,
`SideProvenance`, and the newly required-but-nullable params — each carries an
explicit disposition in the field matrix below;
[#224](https://github.com/BrokkAi/muse-acp/issues/224) is resolved by that
matrix. The 1.4.7 additions have their own issues. `SessionNameOrigin`
(`Session.nameOrigin`, `SessionNameChangedParams.nameOrigin`) is adopted
([#242](https://github.com/BrokkAi/muse-acp/issues/242)); its rows are in
the field matrix below. The `Item.cutOff`
partial-message mark is adopted
([#243](https://github.com/BrokkAi/muse-acp/issues/243)), and so are the
`InitializeResult` sandbox facts (`sandboxAvailability`,
`sandboxUnavailableReason`,
[#241](https://github.com/BrokkAi/muse-acp/issues/241)); their rows are in the
field matrix below.

The 1.4.8 additions have their own issues. The Computer Use app-level list,
installed-app picker, and `apps` writer (`ComputerUseSettings.apps`,
`ComputerUseSettings.installedApps`, `ComputerUseSettingsReadParams.installed`,
`ComputerUseSettingsUpdateParams.apps`) are adopted
([#253](https://github.com/BrokkAi/muse-acp/issues/253); see the field-matrix
rows below); the agent-message
phase (`Item.messagePhase`, `MessagePhase`) is adopted
([#254](https://github.com/BrokkAi/muse-acp/issues/254); see the field-matrix
row below); the `monitorFeed`
item kind with `Item.monitorId`/`Item.monitorDescription` and the widened
`Item.truncated`/`Item.turnId` handling is adopted
([#255](https://github.com/BrokkAi/muse-acp/issues/255); see the
field-matrix rows below); the generated short
title (`Session.generatedName`,
`SessionNameChangedParams.generatedName`) is adopted
([#256](https://github.com/BrokkAi/muse-acp/issues/256); see the field-matrix
rows below); the resume
permission-profile pick (`SessionResumeParams.permissionProfile`) in
[#257](https://github.com/BrokkAi/muse-acp/issues/257) is adopted (see the
field-matrix row below). The skill's declared
`title` (`SkillCatalogEntry.title`) is adopted
([#258](https://github.com/BrokkAi/muse-acp/issues/258)); its row is in the
field matrix below. The `turn/modelRetryScheduled` notification is adopted
([#259](https://github.com/BrokkAi/muse-acp/issues/259); see the §9 row
above). The new
`sessionRename` capability was adopted in
[#260](https://github.com/BrokkAi/muse-acp/issues/260): the adapter requests
it at `initialize`, records the grant, and keeps `/rename` typed on a host
that withholds it (see the §9 row above).

The 1.4.9 additions are adopted. The tool-call display label
(`Item.displayLabel`, `ToolDisplayLabel`) landed through
[#272](https://github.com/BrokkAi/muse-acp/issues/272); the native-reviewer
hold notice (`approval/reviewing`) lands through
[#271](https://github.com/BrokkAi/muse-acp/issues/271). Muse 1.4.10 adds no
stable-schema surface of its own; its SDK fold clarification for declined
`turn/retracted` outcomes is re-examined against the adapter's
settle-both-arms handling in
[#273](https://github.com/BrokkAi/muse-acp/issues/273).

ACP `session/close` releases the host session through the 1.4.11
`session/leave` command, whose `session/leaveCompleted` terminal is
correlated and logged (#329). The monitor-inbox trio keeps per-monitor
pending, drained, and voided counts on the monitor card (#330). The `damagedRange` and `scheduledFire` item
kinds render their own cards with their facts in `_meta.muse` (#331, #332),
and the remaining field additions carry explicit dispositions in the field
matrix below.

The 1.4.13 additions are adopted or explicitly ignored. Computer-use approval
data facts name what the call would send
([#395](https://github.com/BrokkAi/muse-acp/issues/395)); monitor replay hints
and terminal-row anchors now control row placement
([#397](https://github.com/BrokkAi/muse-acp/issues/397)); and the ManagedBash
work ID rides the tool card and AIR task
([#396](https://github.com/BrokkAi/muse-acp/issues/396)).
The resume permission-profile reset over a declared lost record remains a
host-owned behavior checked against a real host
([#398](https://github.com/BrokkAi/muse-acp/issues/398)).
The queued inputs a `session/read` still holds are intentionally ignored:
the adapter reads sessions only for history (fork points and subagent
drill-down), where a delivery queue carries no decision.

Muse 1.4.14 adds earlier-history replay, held tool calls, monitor wake
attribution, bounded reviewer escalation reasons, session provenance,
request-scoped resume model selection, and provider-refusal detail. It also
adds metadata-only session sizing and drive-holder facts plus session-start
worker/`/new` graph inputs that the ACP adapter does not expose. Every
definition and field has a matrix row below, and no method, notification,
request, error, or capability changed.

Muse 1.4.15 adds system notices, peer-session messages, subagent input and
result rows, the Computer Use takeover approval with its two decide errors,
model-attempt starts, background-command exit facts and background-target
records, the nested subagent's parent, the workspace probe's degraded
reason, retained monitor inbox admissions in resume snapshots, and a fork's
rewind flag. It also adds sessionless model completions, external-wait
declarations, a subagent roster read, and read-only session drill-down facts
that the ACP adapter does not expose. Every method, notification, and error
has a row above, and every definition and field has a matrix row below. The
same release withholds a session's MCP servers in an untrusted workspace
without a wire signal; the adapter trusts the workspaces it serves (see the
README's "Workspace trust").

Muse 1.4.18 changes only definitions on the stable surface: a receipt row
for a backgrounded call's delivered result, the Bash Title on shell calls, a
superseded mark on a subagent's earlier result, the continued-child tools
notice origin, `contextOverflow` and `reasoningReplayRefused` turn failures,
a workflow stop's refusal kind, the experimental-surface digest in the
handshake, stable per-session developer instructions, and whether a child
read session's model turn runs. Every one has a matrix row below. On the
experimental surface the adapter opts into, a session waiting for its user
now reports `needsInput` with `needsInputReasons`, which the adapter carries
as a known status and maps to ACP v2 `requires_action`; start and resume
warnings and `session/activationChanged` are logged.

Muse 1.4.20 adds one optional stable member, `SessionStartParams.clear`,
which marks a start as a `/clear` for the new session's `SessionStart` hooks;
the matrix row below records why the adapter does not send it. The
experimental surface adds the per-session built-in tool restriction
(`SessionConfig.allowedBuiltInTools` with its `appliedBuiltInTools` echo),
which the schema declares but the host does not yet enforce, so the adapter
does not send it.

Muse 1.4.23 adds three optional stable members, each with a matrix row below.
A Computer Use browser card carries notices as flags for the client to word
(`ApprovalCuaCardFacts.browser`), which the permission prompt words. An item
can name the earlier item its row renders before
(`Item.terminalRowBeforeItemId`), which history replay honors. The handshake
reports the host's compatibility epoch (`SchemaInfo.compatibilityEpoch`, also
recorded at the bundle's root), which turns an unrecorded fingerprint at the
vendored epoch from `unknown` into an additive `degraded` verdict and names a
declared breaking advance when the epochs differ. On the experimental surface
the adapter opts into, Muse 1.4.23 adds a client-supplied skill catalog
(`ClientCapabilities.skillProvider` and the `skillProvider/*` requests), a
change feed of the host's local projection (`pluginData/subscribe`,
`pluginData/unsubscribe`, `pluginData/changed`), a worktree ask on
`session/resume`, the `ceilingKind` of a `limitsAboveMax` refusal, plugin
origins on `plugin/list` rows, and journal paging cursors. None has an ACP
counterpart the adapter can feed or serve: ACP editors do not offer agents a
skill catalog (ACP's unstable agent skills run the other way), the stock
1.4.23 build refuses `skillProvider` at `initialize` even with
`experimentalApi`, and the adapter starts no worktrees, sends no `limits`, and
does not act as a journal store. Plugin origins reach the editor unchanged,
because `_session/plugins` returns the `plugin/list` result verbatim.

Muse 1.4.25 changes only two stable fields, both on a pruned child below a
checkpoint boundary: `PrunedSubagent.parentSubagentId` and
`PrunedSubagent.subagentId`. They reach the adapter only through
`SessionReadResult.prunedSubagents` and
`SessionResumeResult.prunedSubagents`, which it intentionally ignores because
its reads replay transcript items and pruned children have no transcript or
running state to announce. On the experimental surface the adapter opts into,
1.4.24 and 1.4.25 add workflow phase-plan facts, a backgrounded shell's
persistent background status, a plugin-removal lifecycle, a `gate` field on
experimental method refusals, fork configuration and model selection, client
record reporting, and internal journal simplifications. The adapter maps
`plugin/remove` through `/plugin remove <id> [--delete-data]`; ordinary removal
preserves plugin data, and `plugin/removed` refreshes `skill/list`,
available commands, and negotiated `hook/list` inventory. `ErrorData.gate`
keeps its typed data on an ACP error and plugin refusals name the disabled
gate. The adapter does not report client records and does not act as a journal
store. Workflow phase plans remain tolerated but unmapped; Muse 1.4.28 replaces them with script facts and a current phase, also unmapped.

**Muse 1.4.x field-level and vocabulary additions**

Muse 1.4.6 grew fields and open vocabularies the adapter's tolerant fold had to
carry without an explicit decision. This matrix records one per addition — an
ACP mapping where the value earns one, or an explicit disposition where it does
not. `webSearch` items render through the unknown-kind generic card path,
`TurnError.quota` is branched on by presence (never by parsing `message`), the
`turn/retryScheduled` detail fields extend the diagnostic, and the 1.4.7
`Item.cutOff` partial-reply mark reaches the client as `_meta.muse.cutOff`
([#243](https://github.com/BrokkAi/muse-acp/issues/243)). The matrix is the
closed list of field additions with a recorded decision; the rest of the
surface is unchanged. `tests/msp_140_field_matrix.rs` enforces one row per
addition and checks each against the vendored bundle, so a schema advance
cannot drop a member without failing CI.

<!-- msp-1.4.x-field-matrix:start -->
| MSP addition | Disposition | Adapter behavior or tracking |
| --- | --- | --- |
| `ItemKind.webSearch` | Mapped to ACP | Rendered through the unknown-kind generic card path from the item's `fallbackText`, carrying `_meta.muse.itemKind`; a frame without a summary is tolerated and emits nothing. |
| `ItemKind.monitorFeed` | Mapped to ACP | Rendered as one stable `kind: "other"` tool card per monitor. `item/delta` on `text` accumulates and replaces the card content, the completed item settles it, and `Item.truncated` is forwarded from the host. `Item.turnId: null` is accepted because monitor events can arrive outside a turn. [#255](https://github.com/BrokkAi/muse-acp/issues/255) |
| `ComputerUseSettings.apps` | Mapped to ACP | Returned verbatim by the opt-in `_session/computerUse` extension and rendered by `/cua status` in host order with effective choice, host name, last-asked time, and lock reason. Absence means an older host; no rows are inferred. [#253](https://github.com/BrokkAi/muse-acp/issues/253) |
| `ComputerUseSettings.installedApps` | Mapped to ACP | Returned verbatim when the host answers an installed-app read and rendered by `/cua apps` as the human picker source. Missing rows are never synthesized. [#253](https://github.com/BrokkAi/muse-acp/issues/253) |
| `ComputerUseSettingsReadParams.installed` | Mapped to ACP | Forwarded from `_session/computerUse`'s optional `installed` request member and set by `/cua apps`; ordinary status reads omit it. [#253](https://github.com/BrokkAi/muse-acp/issues/253) |
| `ComputerUseSettingsUpdateParams.apps` | Mapped to ACP | `/cua app <bundleId> <choice> [<bundleId> <choice> ...]` sends one ordered all-or-nothing app patch, validates only the closed choice vocabulary, and renders the returned settings. Locked, duplicate, and overlapping host refusals stay typed. [#253](https://github.com/BrokkAi/muse-acp/issues/253) |
| `TurnErrorKind.mcpLinkError` | Mapped to ACP | The turn-failure projection names the kind verbatim and adds an MCP-link remedy ("check the server's configuration and credentials"); the host message and retryable judgment are preserved. |
| `TurnError.quota` | Mapped to ACP | The failure text appends the typed `QuotaDetail` (`limitKind` plus the reset wait); the adapter branches on the detail's presence, never on the message text. |
| `TurnRetryScheduledParams.errorKind` | Consumed | Recorded in the `turn/retryScheduled` diagnostic; the event stays non-terminal and never settles the ACP prompt. |
| `TurnRetryScheduledParams.httpStatus` | Consumed | Recorded in the `turn/retryScheduled` diagnostic; the event stays non-terminal and never settles the ACP prompt. |
| `TurnRetryScheduledParams.system` | Consumed | Recorded in the `turn/retryScheduled` diagnostic; the event stays non-terminal and never settles the ACP prompt. |
| `TurnRetractedParams.outcome` | Mapped to ACP | An explicit `declined` keeps a tracked prompt, active turn, steering target, and second Stop target open until the interrupt's ordinary `turn/completed` terminal; one note explains the held prompt, as an ACP `notice` where the client accepts one and as agent text otherwise. Accepted, absent, and unknown outcomes keep the final-retract cancellation path. A late declined retract for an already-settled turn is logged and ignored. |
| `SessionStartParams.permissionProfile` | Intentionally ignored | New sessions continue to use the host's configured default and the adapter's `approvalMode`; the separate Muse 1.4.8 launch pick on `session/resume` is mapped in the next row. |
| `SessionResumeParams.permissionProfile` | Mapped to ACP | `session/load` and `session/resume` accept a non-empty `_meta.muse.permissionProfile` and forward it only to MSP `session/resume`, including on the MCP-configuration conflict retry. Unknown/unavailable ids keep the host's typed `commandRejected` data. `session/fork` never carries it. Muse 1.4.13 spells out the lost-record case without changing the shape: omitted restores retained authority only, and over a declared lost record the host commits its never-wider reset before the pick, or commits the pick alone as that reset where the reset cannot commit; the adapter sends nothing extra and keeps the host's typed refusal ([#257](https://github.com/BrokkAi/muse-acp/issues/257), [#398](https://github.com/BrokkAi/muse-acp/issues/398)). The reset itself is a host-internal recovery decision over durable state that the live harness cannot declare: it can only damage a record, and Muse verifies the retained log's sequence chain and permission frames strictly, so every tampered shape meets a `resume_refused_class_c` refusal before any profile is consulted. The reachable case is therefore covered instead — the pick cannot resume an unrestorable record, and the adapter reports the record refusal rather than the settings hint it used to append, which pointed at `permissions.default_profile` for a healthy profile ([#398](https://github.com/BrokkAi/muse-acp/issues/398)). |
| `TurnStartParams.userShell` | Intentionally ignored | A `!cmd` queued behind a running turn is the app's own submit; the adapter drives shells through the `session/userShell` command instead. |
| `Session.sideFrom` | Mapped to ACP | Published as `session_info_update._meta.muse.sideFrom` when present; the nullable spelling tolerates `null` as "no side provenance". |
| `SessionBranchChangedParams.branch` | Mapped to ACP | Emitted in `session/update` metadata together with the goal; a null `branch` is preserved as null rather than dropped. |
| `SessionModelChangedParams.providerId` | Intentionally ignored | The adapter keys the model selector on `modelId`; the provider split is a host catalog detail with no ACP representation. |
| `SessionModelRouteUnservedParams.providerId` | Intentionally ignored | The whole `session/modelRouteUnserved` notification is intentionally ignored, so its provider field is never read. |
| `SessionTokenUsageParams.modelId` | Mapped to ACP | Keys the per-model cost legs under the prompt result's `_meta.muse.modelUsage`; a leg without a `modelId` is counted in the totals and left out rather than given an invented name. |
| `SessionGoalChangedParams.goal` | Mapped to ACP | An explicit null clears the goal metadata (clear is kept distinct from never-seen); a non-null goal is stored and emitted. |
| `Item.cutOff` | Mapped to ACP | A partial agent reply the host committed when the provider stream died is marked once with `_meta.muse.cutOff: true` and the host `itemId`, from whichever of `item/updated`, `item/completed`, a gap refill, or a history replay first carries the flag. A streamed reply gets an empty `agent_message_chunk` naming its `messageId` on ACP v2; a resent or replayed reply carries the mark on its own text update. A late mark only names the latest settled reply, and on ACP v1 (chunks attach by position) waits out a newer streaming reply. Never inferred, repeated, or cleared. [#243](https://github.com/BrokkAi/muse-acp/issues/243) |
| `Item.monitorId` | Mapped to ACP | Selects the stable ACP card id `monitor-<monitorId>` and is carried verbatim as `_meta.muse.monitorId`; a client can match it to the monitor tool call's item id. Later feed items for one monitor update the same card. [#255](https://github.com/BrokkAi/muse-acp/issues/255) |
| `Item.monitorDescription` | Mapped to ACP | The arm-time description labels the card as `Monitor: <description>` and is also carried as sanitized `_meta.muse.monitorDescription`. Control and bidi formatting characters are removed, whitespace is collapsed, and the label is bounded before rendering. [#255](https://github.com/BrokkAi/muse-acp/issues/255) |
| `InitializeResult.sandboxAvailability` | Consumed | Recorded on the handshake and logged as `host-sandbox server=<host> availability=<posture> reason=<reason>` beside `host-features`, the posture being `available`, `unavailable`, or `unknown`; `--support` probes a live host for the same line and `--selftest`'s offline row reads `unknown`. An absent field (a host before 1.4.7) or an unrecognized value reads as `unknown`, never as a guess. `unavailable` adds a visible warning; nothing is gated on it. [#241](https://github.com/BrokkAi/muse-acp/issues/241) |
| `InitializeResult.sandboxUnavailableReason` | Consumed | Reported as `reason=` on the `host-sandbox` line and in the warning only beside `unavailable`; a reason outside the published vocabulary reads as `unknown`, and an absent reason stays `none` — the adapter never infers one. [#241](https://github.com/BrokkAi/muse-acp/issues/241) |
| `Item.displayLabel` | Mapped to ACP | Tool-card titles prefer the host's own words: `active` while `inProgress`, `done` on `completed`, and `neutral` beside every other status. The selected string must be non-empty; absent, null, malformed, or empty labels fall back to the existing synthesized `tool: detail` title. The same title is used by live updates, history replay, and AIR async-task announcements. [#272](https://github.com/BrokkAi/muse-acp/issues/272) |
| `SkillCatalogEntry.title` | Mapped to ACP | Each skill command in `available_commands_update` carries the skill's name as `_meta.muse.title`: the declared `title` (Muse 1.4.8+, from `SKILL.md` `metadata.display-name`), else the host's `displayName`. The command `name` stays the selector, and the `description` stays the palette summary unless the host sent an empty one, when it falls back to that name. Adapter-local commands carry no title. [#258](https://github.com/BrokkAi/muse-acp/issues/258) |
| `Session.nameOrigin` | Mapped to ACP | The fold-only snapshot origin (`automatic` or `custom`, Muse 1.4.7+) is held with the name it describes and published as `session_info_update._meta.muse.nameOrigin` on attach. Absent and unrecognized future values read as unknown and stay unpublished; `session/list` rows never carry it and never erase a known origin for the same name. [#242](https://github.com/BrokkAi/muse-acp/issues/242) |
| `SessionNameChangedParams.nameOrigin` | Mapped to ACP | The same origin on the live rename fold rides the title's `session_info_update` as `_meta.muse.nameOrigin`, including when only the origin changed. Omitted or unrecognized reads as unknown for the new name rather than inheriting the previous name's provenance. [#242](https://github.com/BrokkAi/muse-acp/issues/242) |
| `Session.generatedName` | Mapped to ACP | The fold-only host-generated short title (Muse 1.4.8+) is restored from start, resume, load, and fork snapshots and published as `session_info_update._meta.muse.generatedName`. It remains independent of the canonical title; absence means unpublished and is never inferred from `name` or a title fallback. `session/list` rows never carry it and never erase a known value. [#256](https://github.com/BrokkAi/muse-acp/issues/256) |
| `SessionNameChangedParams.generatedName` | Mapped to ACP | The live replacement for the generated short title rides `session_info_update._meta.muse.generatedName`, including generated-only changes. An authoritative omission after publication is forwarded as `generatedName: null`; an initial omission publishes no key. [#256](https://github.com/BrokkAi/muse-acp/issues/256) |
| `Item.messagePhase` | Mapped to ACP | A completed agent reply declares the model-committed phase as `_meta.muse.messagePhase` (`commentary` or `finalAnswer`, Muse 1.4.8+). A streamed reply gets an empty `agent_message_chunk` naming its `messageId` on ACP v2; a resent, replayed, or cut-off reply carries the phase on its own marked update. An absent or unrecognized value reads as `finalAnswer`; the phase is never inferred from position and is never a turn-done signal. [#254](https://github.com/BrokkAi/muse-acp/issues/254) |
| `ItemKind.damagedRange` | Mapped to ACP | A damaged session-log range (Muse 1.4.11+) renders as a "Damaged session log range" card: the host's `fallbackText`, the records proven missing and unreadable lines, the readable window around the range, and the safe fork cut (`lastGoodTurnId`) when one exists. The `turnId: null` shape is accepted. [#331](https://github.com/BrokkAi/muse-acp/issues/331) |
| `ItemKind.scheduledFire` | Mapped to ACP | One delivery of a scheduled cron job (Muse 1.4.11+) renders as a "Scheduled job <jobId> fired" card with its occurrence number, scheduled time, and next fire (or "Final delivery" when the occurrence facts carry no next fire), epochs shown as UTC. [#332](https://github.com/BrokkAi/muse-acp/issues/332) |
| `Item.damagedRange` | Mapped to ACP | The range's cost object rides the card's `_meta.muse.damagedRange` verbatim and is stated in its text (see `ItemKind.damagedRange`). |
| `Item.deliveryNumber` | Mapped to ACP | Shown as the scheduled-fire card's occurrence number and carried in `_meta.muse.scheduledFire`. |
| `Item.jobId` | Mapped to ACP | Names the scheduled-fire card and rides `_meta.muse.scheduledFire`. |
| `Item.nextFireAtMs` | Mapped to ACP | Shown as the next fire time (UTC) and carried verbatim in `_meta.muse.scheduledFire`; absent with occurrence facts reads as a final delivery. |
| `Item.scheduledFireAtMs` | Mapped to ACP | Shown as the fire's scheduled time (UTC) and carried verbatim in `_meta.muse.scheduledFire`. |
| `Goal.createdAtMs` | Mapped to ACP | The goal block is stored and emitted as raw MSP JSON, so the creation timestamp rides the `session/update` goal metadata (`_meta.goal.createdAtMs`) verbatim when the host sends it; absence (tool-result adoptions, pre-1.4.11 logs) emits nothing, never a fabricated zero. The adapter keeps the verbatim epoch rather than rendering an age, which editors can derive. A fake-host test pins both cases. [#333](https://github.com/BrokkAi/muse-acp/issues/333) |
| `Goal.updatedAtMs` | Mapped to ACP | The mutation timestamp rides the same raw goal metadata verbatim, like its creation stamp above, and is likewise never fabricated when absent. [#333](https://github.com/BrokkAi/muse-acp/issues/333) |
| `SessionClosedReason.leave` | Consumed | Logged verbatim by the existing `session/closed` arm beside `idle` and `hostShutdown`; it follows the `session/leave` the adapter sends when the editor closes a session. |
| `SessionResumeParams.recoveryMode` | Intentionally ignored | Decided in [#334](https://github.com/BrokkAi/muse-acp/issues/334): ACP has no recovery concept for an editor to choose, so the adapter never sends a choice. Omission preserves the retained choice, which is the schema's legacy behavior, and a warm attach would reject a mismatched explicit choice. |
| `SessionStartParams.recoveryMode` | Intentionally ignored | Decided in [#334](https://github.com/BrokkAi/muse-acp/issues/334): the recovery choice for a new session is never sent; omission keeps legacy behavior, which the schema calls out explicitly. |
| `ErrorData.recoveryObservation` | Mapped to ACP | A complete observation (all six members non-null) on a host error that reaches the editor, such as a refused resume, load, fork, or prompt, rides the ACP error's `data.recoveryObservation` verbatim and is logged as one `recovery observation` diagnostic line; an approval-decision failure logs it too. An incomplete observation establishes no recovery and is dropped. The qualification is never read as an acceptance receipt. [#334](https://github.com/BrokkAi/muse-acp/issues/334) |
| `SessionReadResult.recoveryObservation` | Intentionally ignored | The adapter reads sessions only for history (fork points, subagent drill-down), where the observation carries no decision; resumed and re-attached sessions keep their existing behavior. [#334](https://github.com/BrokkAi/muse-acp/issues/334) |
| `SubagentResult.drained` | Mapped to ACP | The host's parent-consumed join fact (Muse 1.4.11+) rides the subagent card as `_meta.muse.subagent.drained: true` and a "Delivered to the parent agent." line, from the first update that carries it; absent until then and never cleared. Card completion still follows the item's own status: the adapter derives no join of its own, so there is nothing for the flag to disagree with. From Muse 1.4.15 each consumed result also arrives as its own `subagentResult` card (see `ItemKind.subagentResult`), and the schema has a client that knows the kind draw one `Finished` member per consumed result from those items, keeping the flag only for a child with none. So once a child has a `subagentResult` item, its subagent card drops the line and keeps `drained` only in `_meta`. Either arrival order works: a card that already showed the line is re-sent once without it when the child's first result item arrives, and a history replay that holds the result item renders the card without the line from the start. A child with no such item, as on a host before 1.4.15 or in a replayed history without the kind, keeps the line. [#336](https://github.com/BrokkAi/muse-acp/issues/336) [#470](https://github.com/BrokkAi/muse-acp/issues/470) |
| `TurnInputPart.source` | Mapped to ACP | On Muse 1.4.11+ a skill part names its picked catalog copy: the adapter keeps a `skill/list` row's `source` when it is in the closed `bundled`/`user`/`project`/`plugin` vocabulary and the catalog holds exactly one copy of that selector, and sends it with the skill part. Two copies of one selector stay ambiguous to an editor command, so they, older hosts, and rows without a valid source keep the bare `(selector)` resolution. [#335](https://github.com/BrokkAi/muse-acp/issues/335) |
| `ItemKind.backgroundTerminalCompletion` | Mapped to ACP | A finished backgrounded command (Muse 1.4.12+) renders as a "Background command <outcome>: <command>" card, the outcome taken from `terminalStatus` (finished, failed, was cancelled, timed out, was rejected), with the completion output as content. Without the facts it keeps the generic `fallbackText` card. When AIR async tasks are negotiated and the call's AIR task was announced but never settled (its own terminal was missed), the completion settles it from `terminalStatus`, resolving a task seeded from `task/list` (keyed by the host item id) through the tool item that names the call id. The same fallback runs when `session/resume` restores the AIR task set from durable history, so a call the history still shows running beside its completion is settled rather than restored as running; a state the call already reported is never overridden. [#384](https://github.com/BrokkAi/muse-acp/issues/384) |
| `ItemKind.overdueNotice` | Mapped to ACP | Rendered through the unknown-kind generic card path from `fallbackText` (Muse 1.4.12+), carrying `_meta.muse.itemKind`. The stable schema gives the kind no fields of its own, so there is nothing more to show; decided in [#384](https://github.com/BrokkAi/muse-acp/issues/384). |
| `Item.backgroundTerminalCompletion` | Mapped to ACP | The five facts (`command`, `output`, `outputTruncated`, `terminalStatus`, `toolCallId`) ride the card's `_meta.muse.backgroundTerminalCompletion` verbatim. The card title uses the sanitized command, the content is the output with a "(output truncated by Muse)" line when `outputTruncated`, and `toolCallId` finds the AIR task to settle (see `ItemKind.backgroundTerminalCompletion`). Muse 1.4.15's optional `exitCode` and `reason` ride the same object (see their rows). [#384](https://github.com/BrokkAi/muse-acp/issues/384) |
| `ApprovalRequestParams.cuaCardFacts` | Mapped to ACP | A computer-use permission prompt (Muse 1.4.12+) shows the card facts as its tool call's text `content`, in the host's words: the page host (with its `xn--` form when it differs), the window title, and each consequential step as `Step N: <action> <roleWord> <label> — <effect>`, a key step naming its chord and only a point step reading "at x,y". The window title, labels, and chords are the app's own text, so they are sanitized to one line, capped at 200 characters, and quoted as Markdown code spans, where no link (including GFM's bare-URL and email autolinks), image, or markup can form; text with nothing printable left is dropped. The facts also ride `_meta.muse.cuaCardFacts` verbatim. The title, kind, and deny-safe choices are unchanged, and other approvals carry no facts. [#385](https://github.com/BrokkAi/muse-acp/issues/385) |
| `SessionResumeResult.blockedPrompt` | Mapped to ACP | The recall seed for the latest blocked prompt (Muse 1.4.12+) rides the `session/load` and `session/resume` result as `_meta.muse.blockedPrompt: {text}`, the exact submitted text, so an editor can refill its prompt box. ACP has no standard recall surface, and the schema makes the seed data only, so it is never replayed as a user message; an absent or empty seed adds nothing. [#386](https://github.com/BrokkAi/muse-acp/issues/386) |
| `SessionReadResult.blockedPrompt` | Intentionally ignored | The adapter reads sessions only for history (fork points, subagent drill-down), where a recall seed carries no decision; the resume copy reaches the editor ([#386](https://github.com/BrokkAi/muse-acp/issues/386)). |
| `SessionHistory.checkpointBoundary` | Intentionally ignored | The checkpoint-prune boundary (Muse 1.4.12+) marks which served rows predate the selected checkpoint. The adapter has no checkpoint or rewind surface and replays every served row, and the schema makes absence a non-assertion, so nothing depends on it. |
| `TaskListEntry.command` | Intentionally ignored | Seeded async tasks keep their name from the row's `tool` or `kind`. The raw command text (Muse 1.4.12+) is never forwarded, since the schema leaves redaction to clients. |
| `TaskListEntry.executionMode` | Mapped to ACP | When `task/list` seeds the AIR async-task inventory after a resume or re-attach, a `foreground` row (Muse 1.4.12+) is skipped: it is the running turn's own work, not a background task. `background`, absent (older hosts list background rows only), and unknown modes, which the schema says to ignore, keep seeding. |
| `ApprovalCuaCardFacts.data` | Mapped to ACP | Muse 1.4.13 lists the data an approved computer-use call would send as `ApprovalCuaDataFact` rows: an open `kind`, the scanner's open `secretKind` tag, and an `ApprovalCuaMask` (`prefix`, `last4`, `chars`) that never carries the value. The permission prompt shows one `Data: …` line per row, worded from the host's mask and never with the value: a known `secretKind` is worded (`GitHub token`) and given its mask (`ghp_…3f9a`, `password=… (12 chars)`, or the length alone), while `other` and any unknown `kind` or `secretKind` degrade to a generic row (`Data: a value`, `Data: a secret`) instead of being dropped, as the schema requires. The mask is app-derived, so it is sanitized and quoted as one code span like the window title; the verbatim facts still ride `_meta.muse.cuaCardFacts`. A card with any data offers only one-shot choices, which the existing deny-safe choices already are. [#395](https://github.com/BrokkAi/muse-acp/issues/395) |
| `Item.replayHint` | Mapped to ACP | Muse 1.4.13 attaches the D26 replay hint to a monitor `toolCall`. The adapter uses `afterItemId` as the row anchor when `terminalRowAfterItemId` is absent and preserves the complete `{afterItemId,rowKinds}` object in `_meta.muse.replayHint`. `rowKinds` stays an open verbatim vocabulary rather than being translated or dropped. [#397](https://github.com/BrokkAi/muse-acp/issues/397) |
| `Item.terminalRowAfterItemId` | Mapped to ACP | Muse 1.4.13 names the item after whose rows a terminal `toolCall` row renders (ADR 56496 D2/D3). A live or replayed row waits when that anchor is still ahead, emits immediately when it is already known, and flushes at its turn boundary if the anchor never arrives. Muse 1.4.15 also sets it on a `subagent` whose result drained; the deferral is kind-agnostic, so that card waits the same way, and applies the delivered-line rule (see `SubagentResult.drained`) when it is released. [#397](https://github.com/BrokkAi/muse-acp/issues/397) |
| `Item.workId` | Mapped to ACP | Muse 1.4.13 carries a ManagedBash Work ID verbatim when registered. It rides the tool card and, for a backgrounded live call, the AIR `async_task_spawned` update as `_meta.muse.workId`. AIR task IDs keep the existing v1 derivation, so absence and stop identity are unchanged. [#396](https://github.com/BrokkAi/muse-acp/issues/396) |
| `SessionReadResult.queuedInputs` | Intentionally ignored | The inputs still queued for delivery to the read session (Muse 1.4.13+, absent-when-empty) with their log `sequence` and optional join keys. The adapter reads sessions only for history (fork points and subagent drill-down), where a delivery queue carries no decision, and it never renders the read result as a transcript. |
| `ApprovalRequestParams.reviewerReason` | Mapped to ACP | Muse 1.4.14's bounded reviewer escalation reason is shown as a sanitized `Reviewer concern: …` content line and preserved verbatim in the permission's `_meta.muse.reviewerReason`. It remains a display hint only; titles and choices still drive the decision. |
| `ItemKind.earlierHistory` | Mapped to ACP | A checkpoint-pruned transcript tail renders as one `Earlier conversation` card, with schema roles labelled `User`/`Assistant` and the full facts in `_meta.muse.earlierHistory`. Unknown roles are skipped as the schema directs. |
| `Item.earlierHistory` | Mapped to ACP | The `{messages}` facts supply the role-labelled content and verbatim metadata for the `earlierHistory` card. |
| `Item.held` | Mapped to ACP | A held non-terminal tool call is shown as ACP `pending` with a waiting title suffix and `_meta.muse.held:true`. The release update explicitly sends `held:false` so clients that merge metadata do not retain a stale hold. |
| `Item.heldFor` | Mapped to ACP | The open hold reason is preserved in `_meta.muse.heldFor`; `approval` and `hook` add specific title suffixes, unknown values use a generic waiting suffix, and release sends `heldFor:null`. |
| `Item.wakeSourceDescriptions` | Mapped to ACP | The non-empty Monitor source-description array rides the answering agent message's `_meta.muse.wakeSourceDescriptions` in order. The model text is not rewritten. |
| `Session.driveHolder` | Intentionally ignored | The live drive-grant holder is served only on `session/read`; the adapter's reads are transcript drill-downs, not session-list presence or drive authority. |
| `Session.itemCount` | Intentionally ignored | The published-head ordinal is a metadata-read sizing hint for a Console first page. The adapter pages event ranges and does not expose this metric to ACP clients. |
| `Session.logBytes` | Intentionally ignored | The durable log byte count is a metadata-read sizing hint served beside `itemCount`; it has no editor-facing behavior in this adapter. |
| `Session.resumedByClient` | Mapped to ACP | Muse 1.4.14 provenance from the most recent wire resume is forwarded as `_meta.muse.resumedByClient`; absence retains the last fact and explicit null clears it. |
| `Session.spawnedBy` | Mapped to ACP | The exact spawning session and optional project/thread labels are forwarded verbatim as `_meta.muse.spawnedBy`, retaining or clearing on the same additive-optional rules. |
| `SessionReadResult.worktree` | Intentionally ignored | Runtime-worktree facts are served on a child `session/read`. The adapter uses that read only to replay transcript items and has no child ACP session-list or worktree surface. |
| `SessionResumeParams.modelId` | Mapped to ACP | ACP `session/resume`/`session/load` accepts `_meta.muse.modelId` as a non-empty string and forwards it to MSP `session/resume.modelId`, including the MCP-conflict retry. Explicit null, empty, and non-string values fail locally before the host call. Muse 1.4.15 keeps the recorded model when it refuses the override and, for a connection that opted into `experimentalApi` (this adapter does), returns `modelIdRefusal {modelId, reason}`, which the ACP load/resume response carries verbatim as `_meta.muse.modelIdRefusal` and the adapter logs; the model selector already shows the kept model. |
| `SessionStartParams.previousSessionId` | Intentionally ignored | The adapter has no `/new` predecessor concept and never links an ACP new session to an outgoing session. |
| `SessionStartParams.spawnedBy` | Intentionally ignored | Muse worker sessions can name their exact spawner at start, while this adapter's ACP session/new surface has no worker-spawn endpoint or caller-supplied session provenance. |
| `TurnError.requestDenied` | Mapped to ACP | An exact live `true` adds one provider-refusal sentence to the failed turn's editor message. Absence remains a non-assertion and never implies the request was accepted. |
| `ViewPageParams.maxBytes` | Intentionally ignored | The caller byte-cap is for Console page sizing. The adapter's internal history and gap paging use the server budget and do not expose a byte-budget selector. |
| `ItemKind.systemNotice` | Mapped to ACP | Muse 1.4.15 system-chrome notices (Monitor, skills startup, scheduled fire, incomplete generation, hook, paused workflow checkpoint, and Muse 1.4.18's continued-child tools) render as host cards. A known origin titles the card from the first non-blank line of `text` and never from `fallbackText`, which is the summary for a client that does not know the origin; an absent or unknown origin uses `fallbackText`, falling back to `text` only when there is none. Either title is led by `Warning:` or `Error:` when the host classified the level, and no summary is ever synthesized. The full `text` is the content when it says more; the facts ride `_meta.muse.systemNotice`. A notice with neither text renders no card. |
| `Item.noticeOrigin` | Mapped to ACP | The producing family rides `_meta.muse.systemNotice.origin` verbatim. Absent stays absent: the adapter never infers an origin, and unknown values pass through. |
| `Item.noticeSeverity` | Mapped to ACP | `warning` and `error` lead the card title; any value, unknown ones included, rides `_meta.muse.systemNotice.severity`. Absent means unclassified, never `info`. |
| `Item.noticeKind` | Mapped to ACP | The optional open machine code rides `_meta.muse.systemNotice.kind` verbatim. |
| `Item.noticeSubject` | Mapped to ACP | The notice's durable subject (`{id, label}`; for `hook`, the hook run's item id) rides `_meta.muse.systemNotice.subject` verbatim. |
| `ItemKind.peerMessage` | Mapped to ACP | A message another session sent this one renders as a `Message from <sender>` card whose content is the body (see `Item.peerMessage`); without the facts it keeps the generic `fallbackText` card. |
| `Item.peerMessage` | Mapped to ACP | The four facts (`senderLabel`, `senderSessionId`, `remote`, `body`) ride `_meta.muse.peerMessage` verbatim. `senderLabel` is host-shaped display text, sanitized to one line in the title; the never-cut `body` is the card content. |
| `ItemKind.subagentInput` | Mapped to ACP | Input the parent queued for or delivered to a subagent renders as an `Input queued for <agent>` or `Input delivered to <agent>` card, with the item's `text` (else `fallbackText`) as content. The host sends no `role` or `agentPath` on this kind, so `<agent>` is the observed child's `role`, else its `agentPath`, from the sibling `subagent` item; an unobserved child falls back to the item's own `agentPath`, then its `subagentId`, then `a subagent`. An unknown phase renders no card, as the schema directs. |
| `Item.inputPhase` | Mapped to ACP | `queued` and `delivered` choose the card's wording and ride `_meta.muse.subagentInput.inputPhase`; any other value suppresses the card. |
| `Item.deliveredBeforeTurnEnd` | Mapped to ACP | Rides `_meta.muse.subagentInput.deliveredBeforeTurnEnd` verbatim when present; absence asserts nothing. |
| `ItemKind.subagentResult` | Mapped to ACP | Each consumed subagent attempt renders as a `Result from <agent>` card, with the outcome in parentheses when known and the item's `text` (else `fallbackText`) as content. `<agent>` follows the same rule as `subagentInput`: the observed child's `role`, else its `agentPath`, then the item's own `agentPath`, its `subagentId`, and `a subagent`. Each card stands for one consumed result, so the child's subagent card no longer says "Delivered to the parent agent." once the child has one; `drained` stays in that card's `_meta` (see `SubagentResult.drained`). [#470](https://github.com/BrokkAi/muse-acp/issues/470) |
| `Item.resultStatus` | Mapped to ACP | `completed`, `failed`, and `cancelled` name the outcome and ride `_meta.muse.subagentResult.resultStatus`; an unknown value is treated as absent, as the schema directs. |
| `Item.parentSubagentId` | Mapped to ACP | The subagent whose own session spawned a nested child rides the child's card as `_meta.muse.parentSubagentId` verbatim; absent for a direct child and never derived from `agentPath`. |
| `Item.backgroundTarget` | Mapped to ACP | A tool call's live background-target record (`toolCallId`, `backgroundRequested`, `foregroundWaitActive`, `manualReleaseAdmissible`) rides the tool card's `_meta.muse.backgroundTarget` verbatim. When a later snapshot omits it (the call settled or unregistered), the card sends one explicit `backgroundTarget: null`, because clients merge `_meta`. The adapter still does not issue `task/background` ([#38](https://github.com/BrokkAi/muse-acp/issues/38)). |
| `ApprovalSubject.holder` | Mapped to ACP | A Muse 1.4.15 `computerUseTakeover` approval is titled `Take over Computer Use from <session label>` (never the internal `cua_setup` tool), its content says when the holder took and last used Computer Use with the label as a code span, and the holder rides `_meta.muse.holder` verbatim. The host's "Take over" and "Keep" choices are unchanged. |
| `ApprovalResolvedParams.abortReason` | Consumed | Why an `abort` was not a cancel (`lockEpochEnded`, `brokerUnavailable`, open) is logged with the approval id. The resolution already withdraws any open prompt; ACP has no withdrawal reason to carry it. |
| `BackgroundTerminalCompletion.exitCode` | Mapped to ACP | The terminal record's exit code adds an `Exit code N` line (negative values included) to the background-command card and rides `_meta.muse.backgroundTerminalCompletion` verbatim; absent when the record carries none. |
| `BackgroundTerminalCompletion.reason` | Mapped to ACP | The terminal record's reason adds a sanitized `Reason: …` line to the background-command card and rides `_meta.muse.backgroundTerminalCompletion` verbatim. |
| `ForkProvenance.isRewind` | Mapped to ACP | The adapter forwards `forkedFrom` verbatim as `_meta.muse.forkedFrom`, so the rewind flag reaches the editor unchanged; absent still means unknown, never an ordinary fork. |
| `Session.probeDegradedReason` | Mapped to ACP | Why the workspace status probe produced no reading rides `_meta.muse.probeDegradedReason` on `session_info_update` and `session/list` rows, verbatim (unknown values included). A lifecycle or pulled row that omits it keeps the last value and an explicit null clears it; a streamed list row that omits it clears it, like `branch`. |
| `Session.externalWait` | Intentionally ignored | A live external-wait declaration is served only on `session/read`, which the adapter uses for transcript drill-down; it never declares one (see `session/declareExternalWait`). |
| `SessionReadResult.deliveredInputs` | Intentionally ignored | The inputs a read session delivered to its subagents are a drill-down join for clients that render subagent queues; the adapter reads sessions only for history. |
| `SessionReadResult.prunedSubagents` | Intentionally ignored | Child sessions pruned below a checkpoint are listed on a read; the adapter's reads replay transcript items only. |
| `SessionResumeResult.prunedSubagents` | Intentionally ignored | The resume twin of the read member. Pruned children have no transcript to replay and are not running, so the adapter announces no subagent for them. |
| `RuntimeWorktree.cleanupReason` | Intentionally ignored | Worktree cleanup outcomes ride `SessionReadResult.worktree`, which the adapter already ignores. |
| `RuntimeWorktree.cleanupDiagnostic` | Intentionally ignored | The recorded cleanup diagnostic rides the same ignored worktree object. |
| `SnapshotState.monitorInbox` | Mapped to ACP | On resume the retained monitor admissions, with their drain and void stamps, seed the fold's inbox before any replay, so a resumed monitor card shows its `_meta.muse.monitorInbox` counts at once; later live inbox events update them. An older host sends none and nothing changes. |
| `HistoryNoneReason.projectionRebuildFailed` | Consumed | Push-only on `session/viewHealthChanged` after the host's own re-load of a failed view failed; logged with the existing reattach guidance. |
| `SessionViewHealth.healthy` | Consumed | Muse 1.4.15 reports a view the host re-loaded; the adapter logs that live delivery resumed instead of the unavailable guidance. |
| `ItemKind.bodyCompletion` | Mapped to ACP | Muse 1.4.18's receipt row for a backgrounded call whose result reached the agent renders as a `Background task finished` (or `failed`, `was cancelled`, `timed out`, `was rejected`) card with the bounded result summary as content. For a negotiated JetBrains AIR async task it also settles the task, never overriding a state the call already reported. Without the facts it keeps the generic `fallbackText` card. |
| `Item.bodyCompletion` | Mapped to ACP | The facts (`status`, `resultSummary`, `correlation`, `receipt`, `originCallId`) ride `_meta.muse.bodyCompletion` verbatim; `originCallId` is the original tool card's ACP id. An `unresolved` correlation adds a line saying Muse could not link the result to its call, naming the item's `taskId`, which also rides `_meta.muse.taskId`. |
| `Item.bashTitle` | Mapped to ACP | A managed Bash call's Bash Title (the model's `description`, served while the host's own `bash_titles` gate is on) titles the tool card after the host's `displayLabel` and before the command line, sanitized to one line, and rides `_meta.muse.bashTitle`. The command stays in `rawInput`, the ACP v2 terminal, and the approval prompt. |
| `SubagentResult.superseded` | Mapped to ACP | A result a newer attempt superseded adds `A newer attempt has started since this result.` to the subagent card and `superseded: true` to `_meta.muse.subagent`; a `resultReady` child is never settled from a superseded result, since the child's status comes from `controlStatus`. |
| `NoticeOrigin.continuedChildTools` | Mapped to ACP | Muse 1.4.18's continued-child tools notice is a `systemNotice` like the others; its origin rides `_meta.muse.systemNotice.origin` verbatim with no special case. |
| `TurnErrorKind.contextOverflow` | Mapped to ACP | The failed turn's editor message keeps the kind and adds that the conversation no longer fits the model's context window, suggesting `/compact` or a new session. |
| `TurnErrorKind.reasoningReplayRefused` | Mapped to ACP | The failed turn's editor message keeps the kind and adds that the provider refused to replay earlier reasoning, suggesting the model that produced it or a new session. |
| `ErrorData.stopRefusal` | Mapped to ACP | A refused `workflow/cancel` behind an AIR async-task stop returns the host message with `(stop refused: <kind>)`, the open refusal kind sanitized to one line. The adapter's other stops do not use `workflow/cancel`. |
| `SchemaInfo.experimentalFingerprint` | Consumed | The adapter opts into the experimental surface, so the handshake's digest of it is logged beside `schema-compat` as `schema-compat-experimental ... experimental_fingerprint=...`. Absent means unknown; it does not affect classification. |
| `SessionConfig.developerPrompt` | Mapped to ACP | ACP `systemPrompt` (stable since ACP schema 1.16) in `append` mode, advertised on Muse 1.4.18+ and sent as `config.developerPrompt` on `session/start` and `session/resume`, and on a fork by a follow-up `session/resume`, since `session/fork` takes no configuration and Muse does not carry the prompt into a fork. A live capture shows Muse adds it ahead of its developer context and keeps its built-in instructions; `override`, non-text content, and a blank prompt (Muse's explicit clear) are refused with `-32602` ([#318](https://github.com/BrokkAi/muse-acp/issues/318)). |
| `SessionReadResult.modelTurnRunning` | Intentionally ignored | Whether a child read session's model turn runs is served on a `subagent` session read; the adapter reads sessions only to replay history. |
| `SessionStartParams.clear` | Intentionally ignored | Muse 1.4.20 marks a start as a `/clear`, so the new session's `SessionStart` hooks see source `clear` instead of `startup`. An ACP `session/new` is a plain start, which omission keeps, and ACP has no clear signal. The adapter offers no `/clear` command: an ACP session id names one Muse session, so clearing in place would rebind it to a new Muse session that `session/load` and `session/list` could no longer reach under that id. Editors start a fresh thread with `session/new`. |
| `ApprovalCuaCardFacts.browser` | Mapped to ACP | A Muse 1.4.23 Computer Use browser card leads its permission prompt with `Browser: <name>` (host display text, quoted as a code span like the window title) and words each notice the host flags, since the schema leaves the words to the client: `firstUse` adds "First use: Computer Use has not used this browser on this Mac before, and it will act signed in as you.", and `windowConsent` adds "Computer Use will open its own window in this browser and bring the browser to the front (asked once per session)." An absent or `false` flag shows nothing. The facts still ride `_meta.muse.cuaCardFacts` verbatim. |
| `Item.terminalRowBeforeItemId` | Mapped to ACP | Muse 1.4.23 names the item whose rows a `backgroundTerminalCompletion` or a Finished-row `toolCall` renders before. History replay moves such a row in front of that item when the item comes earlier in the batch; rows moved in front of one item keep their order, a moved row does not open or close a turn, and a row also held by `terminalRowAfterItemId` still waits for that anchor. A live row cannot be moved in front of a card the editor already shows, because ACP only appends, and one whose target has not rendered yet already lands before it. The host's "coalesced region" is its TUI grouping; the adapter gives each item its own card. |
| `SchemaInfo.compatibilityEpoch` | Consumed | Muse 1.4.23 reports the count of declared non-additive advances of the stable surface; the vendored bundle records its own (0) at its root, pinned by `compat::SDK_COMPATIBILITY_EPOCH`. The `schema-compat` line logs `compatibility_epoch=` (`absent` for older hosts or a value that is not a non-negative integer). A recorded fingerprint keeps its verdict. An unrecorded one at the vendored epoch is `degraded` ("every stable difference is additive") instead of `unknown`; at another epoch it stays `unknown` and the detail names the declared non-additive advance. Neither blocks: only the envelope schema version does. |
| `PrunedSubagent.parentSubagentId` | Intentionally ignored | Muse 1.4.25 can name the nested parent of a child pruned below a checkpoint. It rides `SessionReadResult.prunedSubagents`, which the adapter already ignores because its reads replay transcript items only and pruned children have no transcript or running state to announce. Muse 1.4.26's resume twin is `ResumedPrunedSubagent`. |
| `PrunedSubagent.subagentId` | Intentionally ignored | Muse 1.4.25 can add the pruned child's durable subagent id beside the session id. The adapter does not expose the pruned-child roster, so the new optional join key has no ACP surface. |
| `WorkflowChild.modelId` | Mapped to ACP | Muse 1.4.26 names the model a running workflow child attempt used. The fold keeps it, and `/workflow-child`'s usage listing appends `, model <id>` when the host reported one; an absent value leaves the listing unchanged. Control itself still keys on the run, child, and attempt. |
| `ResumedPrunedSubagent.parentSubagentId` | Intentionally ignored | Muse 1.4.26's resume-side pruned-child entry keeps the nested parent identity from `PrunedSubagent`. `SessionResumeResult.prunedSubagents` is ignored for the same reason as the read-side roster: there is no transcript or running state to announce. |
| `ResumedPrunedSubagent.subagentId` | Intentionally ignored | The resume-side entry's durable child id is another join key into the ignored pruned-child roster, with no ACP surface. |
| `ResumedPrunedSubagent.endedWorkflowRunId` | Intentionally ignored | Muse 1.4.26 can name the ended Workflow run a pruned child belonged to. It arrives only on `SessionResumeResult.prunedSubagents`, which the adapter ignores; a child that can no longer be followed up has no live card or control to add. |
| `Item.releaseCause` | Intentionally ignored | Muse 1.4.28 says why a `toolCall`'s foreground wait ended while the call kept running: `automaticYield` when the runtime released a held MCP call on its own. The adapter already shows the call as backgrounded from `background`; a user's release keeps `background` and `backgroundInitiator` only, and no ACP field carries the cause. |
| `ModelVisibleContent.outputRef` | Intentionally ignored | Muse 1.4.28 names the `tool_image` ref `item/readOutput` serves for an image entry in a tool call's model-visible content. The adapter shows tool output as text and does not read output refs, so it has no use for the ref. |
| `SkillCatalogEntry.aliases` | Intentionally ignored | Muse 1.4.28 lists extra names a skill answers to. The adapter advertises each skill under its own name and does not add alias names to the command palette. |
| `SessionTokenUsageParams.refusal` | Intentionally ignored | Muse 1.4.28 attaches the provider safety filter's category and whether the reply had output when a completion ends with `content_filter`. The adapter does not read the member, and ACP has no field for the filter detail beyond the turn's stop reason. |
| `SandboxUnavailableReason.setupRequired` | Consumed | Muse 1.4.28 adds `setupRequired` to the reasons a host reports for an `unavailable` sandbox. It is logged as `reason=setupRequired` on the `host-sandbox` line and in the warning, instead of reading as `unknown`. |
| `PluginSource.package` | Intentionally ignored | Muse 1.4.28 adds a `package` origin for plugins installed from a downloaded plugin package. Plugin origins reach the editor unchanged because `_session/plugins` returns the `plugin/list` result verbatim, so no adapter code reads the value. |
| `Item.summarizerUsage` | Intentionally ignored | Muse 1.4.32 reports the provider usage of a compaction's summary call(s) on the completed `compaction` item. ACP's `compaction_update` has no usage field, and the adapter does not synthesize one; cumulative and per-turn usage continue to come from `session/tokenUsage`. |
| `TurnCompletedParams.finishReason` | Mapped to ACP | Muse 1.4.32 reports how the run's last model response stopped. On a `completed` turn, `length` settles as ACP `max_tokens` and `content_filter` as `refusal`; `stop`, `tool_calls`, `other`, and unknown values stay `end_turn`. A failed or cancelled terminal keeps its existing stop reason and ACP v1 still surfaces failures as errors. |
| `TurnCompletedParams.refusal` | Intentionally ignored | Muse 1.4.32 attaches the provider safety filter's category and whether the reply had output when `finishReason` is `content_filter`. The stop reason maps to ACP `refusal` through `finishReason`; the adapter keeps the filter detail out of logs and has no further ACP field for it. |
| `LastTurn.finishReason` | Intentionally ignored | Muse 1.4.32 copies a turn's finish reason into `SessionReadResult.lastTurn` and `SessionResumeResult.lastTurn`. The adapter does not surface stored last-turn metadata on load or resume; live turns use `TurnCompletedParams.finishReason`. |
| `LastTurn.refusal` | Intentionally ignored | Muse 1.4.32 copies the provider refusal detail into `lastTurn`. The adapter does not read `lastTurn`'s stored result on load or resume, and the live turn's stop reason already maps through `TurnCompletedParams.finishReason`. |
| `SessionClosedReason.journalError` | Consumed | Muse 1.4.32 adds `journalError` to the reasons a host reports on `session/closed`. The existing `session/closed` arm logs the reason verbatim beside `idle`, `hostShutdown`, and `leave`; an unload is still not a deletion. |
<!-- msp-1.4.x-field-matrix:end -->

**Acceptance criteria**

- Every schema notification has a documented disposition.
- CI checks that new schema notifications require an explicit matrix decision.
- The matrix distinguishes published notifications, host-emitted extras, and
  server-initiated requests.
- Every Muse 1.3.0 method, notification, error kind, and request entry has a
  recorded disposition; unsupported adapter surfaces link to their tracking
  issue.
- New notification names are tolerated before their follow-up support lands;
  they are logged and do not terminate the adapter.

### 10. Truncation and large-output policy

Tool output is currently bounded for editor usability. Make truncation explicit
and configurable.

Status: **implemented.** The output bound is configurable through
`MUSE_TOOL_OUTPUT_LIMIT` (clamped to a 200-character floor), adapter cuts emit
both the human `…[truncated]` marker and machine-readable
`_meta.muse.truncated` with `source`, `originalChars`, `retainedChars`,
`headChars`, and `tailChars`,
and a host-saturated surface reports `source: "host"` without claiming an
adapter cut. Negotiated clients can fetch stored bytes through the
`_session/readOutput` adapter extension, which forwards `item/readOutput` byte
ranges and preserves typed `outputUnavailable` data. Head and tail are retained
on Unicode scalar boundaries, with the marker included in the display budget.

**Work items**

- Consume the host's own truncation facts rather than only local bounds:
  `item.truncated` marks a saturated streamed surface (`agentMessage.text`,
  `reasoning.summary[*]`, `toolCall/userShell.visibleOutput`), and
  `outputRef` names stored output that can be fetched via `item/readOutput`.
- Preserve `itemId`, `outputRef`, `patchRef`, and edit-family `patchSummary` on
  tool cards so clients can identify and retrieve the durable surface.
- Keep fetch-through behind explicit `_meta.muse.capabilities: ["readOutput"]`
  negotiation; return the host's `-32041 outputUnavailable` facts distinctly.
- Add visible truncation metadata and original/retained length.
- Make the limit configurable.
- Consider preserving both head and tail for logs and errors.
- Never truncate approval subjects, decision-critical text, IDs, or requirement
  references.
- Add tests for Unicode boundaries and nested JSON content.

**Acceptance criteria**

- Editors can show that output was shortened.
- A client that negotiates `readOutput` can retrieve a saturated stored surface
  by byte range, and can distinguish `outputUnavailable` from generic failure.
- No truncation changes the apparent success or permission semantics of a tool
  call.

### 11. Usage and cost semantics

Keep usage forwarding accurate and make client-local estimates harder to
misinterpret.

Status: **implemented — largely pre-existing.** The usage-forwarding work
(PR #9, `pzoltowski/usage-forwarding`) already shipped host/derived
separation, replay-once accounting, rate-refresh replacement, attach-time
restore, and the scope documentation before this roadmap was written; this
item existed to protect those semantics. The two genuinely open pieces landed
afterwards: the explicit estimate labeling (now
`cost._meta.muse: {source: adapter-estimate, basis: catalog-list-price,
billing: false}`, after ACP's `Cost` shape demanded the move into `_meta`)
and cached-input pricing at the catalog `cached` rate (clamped to prompt
tokens, from the per-completion `usage.cachedTokens` the host already reports).

Muse 1.4.2's own session cost is **mapped to ACP**: when the host reports
`session/tokenUsage.cost`, `usage_update.cost` is the host's figure with its
`partial` flag and the adapter's catalog estimate is not emitted at all; a
cumulative object without `cost` clears it. The estimate's provenance moved
into `_meta` because ACP's `Cost` has no root-level extension points, and the
host's `cacheReadTokens`/`cacheWriteTokens` ride
`_meta.muse.cumulative` (with a legacy flat alias).

Muse 1.3.0 subscription usage is **mapped to ACP**. The adapter queries
`usage/read` when a session is attached and adopts `usage/changed` as a
host-global observation for every attached session. It carries the raw
`SubscriptionUsage` object in `_meta.muse.subscriptionUsage`, labeled
`source: msp-host-observation` and `billing: false`, so the `observedAtMs`,
tier, 5h-class window, and weekly block cannot be mistaken for the adapter's
token estimate or for billing. The adapter preserves truthful absence, emits
the observation alongside `usage_update` when ACP context usage is available,
and uses `session_info_update` when it is not; it never fabricates `used` or
`size` values and never reprices replayed history.

**Work items**

- Keep host-provided context/cumulative usage separate from derived values.
- ~~Mark cost explicitly as a local list-price estimate in metadata.~~ Done;
  on 1.4.2+ hosts the host's own cost replaces the estimate.
- Omit numeric cost unless all required rate fields are available.
- Preserve replay-once accounting.
- Handle model catalog updates without resurrecting stale rates.
- Surface host-observed subscription usage without merging it into token totals
  or local cost estimates.
- Prefer the host's own session cost over the local estimate wherever the
  host reports one, and never present a partial host figure as final.
- Document exclusions: historic completions, unavailable rates, cached-input
  differences, taxes/discounts, regional pricing, and actual billing.

**Acceptance criteria**
- Users can distinguish host usage facts from client estimates.
- Refilling a history gap or reconnecting cannot duplicate cost.

## P2: feature breadth

Add features only where MSP can provide authoritative behavior.

### 12. Plan/todo visibility

MSP v1 already provides the authoritative signal. `session/todoListChanged`
carries the full list wholesale (`TodoItem { text, status, activeForm? }`,
status `pending|inProgress|completed|cancelled` plus open values), the resume
snapshot serves `state.todoList`, and an empty `items` array is a cleared
list. Map it to ACP `plan`/`plan_update`, matching `codex-acp`'s plan
presentation.

Status: **implemented.** `session/todoListChanged` and the resume snapshot's
`state.todoList` map to ACP plan updates (whole-list replacement, empty list
clears the plan, `cancelled` and unknown statuses stay `pending`). v1 clients
receive `plan` with the full `entries` array; v2 clients receive `plan_update`
with an `items` plan and `plan_removed` when the list clears. Remaining work:
none for either wire shape.

**Work items**

- Fold `session/todoListChanged` by replacing the whole list on every event;
  order by `viewCursor` (the `revision` field is diagnostics-only).
- Emit ACP `plan` once and `plan_update` thereafter, mapping
  `inProgress` to an in-progress entry and unknown statuses to pending.
- Restore the plan from the resume snapshot (`state.todoList`).
- Test transitions: created, updated, completed, cancelled, cleared, and
  unknown open statuses.

**Acceptance criteria**
- Users can see long-running task progress without relying only on tool output.

### 13. Per-turn file-change report

Provide an editor-friendly summary of files changed during a turn.

Status: **implemented for authoritative native file tools.** After bilateral
AIR v1 negotiation, a prompt-scoped request receives one correlated report at
turn completion. Successful MSP `toolCall` records supply explicit paths;
rejected calls are excluded, replayed item ids and paths are deduplicated, and
shell or unknown tools make the report incomplete rather than causing path
inference. Reports are path-only and bounded, so deletes and binary files do
not require unsafe content reads.

**Work items**

- Identify the authoritative MSP source for changed paths. No dedicated
  file-change event exists in MSP v1; writes surface as `toolCall` items.
  `codex-acp` computes its report from a hidden read-only fork; MSP's
  `session/fork` (see item 19) is the analogous primitive if a host-derived
  report is ever built.
- Represent adds, edits, deletions, renames, and binary changes safely.
- Consider an ACP extension only after client capability negotiation.
- Ensure resumed sessions do not duplicate reports.

**Acceptance criteria**
- A user can see which files were touched in a completed turn.
- The report never infers a write that the host did not report.

### 14. Reasoning and status visibility

MSP v1 provides a native `reasoning` item kind: `summary[]` streams part-wise
via `item/delta` field `summary.<n>`, committed raw reasoning rides `text`,
and `truncated` marks server-side saturation. `codex-acp` maps its equivalent
signal to ACP `agent_thought_chunk`; do the same rather than dropping it.

Status: **reasoning implemented.** Summary parts stream as
`agent_thought_chunk` with a section break on part transitions; a completion
with no observed deltas emits the committed summary (or raw text) exactly
once, and host-side truncation is logged rather than presented as complete.
Unknown future item kinds render generically from `fallbackText` (with the
source kind in `_meta.muse.itemKind`) and stay invisible when the host
supplies no summary. On Muse 1.4.1+ the reasoning-effort selector offers
exactly the selected model's `variants`, with the catalog's
`reasoningEffortVariants` descriptions, and refreshes on a model change; a
model that cannot describe its tiers keeps the fixed list.

**Work items**

- Fold `reasoning` items and stream summary parts as `agent_thought_chunk`.
- Emit the committed summary (or raw text when no summary exists) exactly once
  at completion when deltas were missed.
- Respect `item.truncated`; never present saturated text as complete.
- Use non-misleading generic status when detailed content is unavailable.
- Render unknown item kinds generically from `fallbackText` rather than
  silently hiding them.
- Respect host privacy/redaction behavior.

**Acceptance criteria**
- The editor remains responsive during long turns.
- Generic status is not labeled as model reasoning.

### 15. Branch, goal, retry, and retraction state

Surface session-level state without corrupting prompt settlement.

Status: **implemented (display plus `/goal` control).**
`session/goalChanged` (including explicit `null` clears) publishes the
provider-neutral `_meta.goal` presentation on `session_info_update`;
`session/branchChanged` publishes a namespaced branch observation; both are
restored from the resume snapshot. An accepted, absent, or unknown
`turn/retracted` outcome settles the tracked prompt as cancelled (v1 result,
v2 idle) and clears the active turn, so a late `turn/completed` finds nothing
left to settle. An explicit `declined` outcome keeps the prompt and active turn
until the interrupt's ordinary terminal, preserving steering and a second Stop
target; a late declined retract after the terminal is logged and ignored.
`turn/retryScheduled` stays non-settling per schema (it never resolves a
turn-wait) and records attempt facts in diagnostics. Race tests pin accepted
retract-then-completed, declined running-first and terminal-first ordering,
second Stop during a declined retract, and retry-then-completed
settle-exactly-once.

The `/goal` slash command maps onto the stable MSP `goal/set`, `goal/edit`,
`goal/pause`, `goal/resume`, and `goal/clear` methods with the host TUI
syntax. A command whose ack names a fresh goal turn (an idle wake) keeps the
ACP prompt open as that turn's own, so the editor shows it running and
`session/cancel` interrupts it (the host then pauses the goal); other commands
settle on the ack. `session/cancel` also interrupts a running turn no prompt
owns, such as a host goal continuation. Bare `/goal`, lone control words
(`/goal stop`), and malformed invocations fail closed with usage guidance and
never reach the host. @-mentions join the objective as `[@name](uri)` links,
and goal commands bypass the pending-approval hold. Direct ACP `goal/*` methods
stay outside the negotiated surface and are still rejected (`-32601`),
pinned by `goal_control_remains_host_driven_without_acp_negotiation`.
Host-issued changes are still folded and published with MSP's wake gates
intact: set/edit/resume may wake an idle unfinished goal, while pause/clear
never wake.

**Work items**
- Represent branch changes (`BranchState { branch, vcs, workspaceRoot }` from
  `session/branchChanged`; branch may be `null` on detached HEAD) in
  metadata/status.
- Publish goal display state from `session/goalChanged` (`Goal { objective,
  status, percentComplete, currentWork?, nextWork? }`) and the resume snapshot
  (`state.goal`) via `session_info_update`, mirroring the provider-neutral
  goal presentation `codex-acp` uses. Pass through out-of-contract statuses
  and >100 percentages without clamping.
- Keep goal control host-driven until ACP provides a negotiated goal-mutation
  surface; do not route editor requests to MSP under an invented method.
- ~~Ensure retry/retract notifications settle or supersede affected queued ACP
  prompts.~~
- ~~Add race tests against terminal `turn/completed` events.~~

**Acceptance criteria**
- No queued ACP request hangs or falsely reports success because a turn was
  retracted or retried.

### 16. Background tasks and the user shell

MSP v1 can represent this work: `session/userShell` (gated on the
`userShell` initialize capability) runs shell commands outside any turn;
`userShell` items carry `commandText`, `exitCode`/`exitSignal`,
`visibleOutput`, and a null `turnId`; and a `toolCall` may be durably
backgrounded (`background: true`, `backgroundInitiator: user|timeout`).

Status: **AIR async tasks and MSP 1.3.0 task control implemented.** After bilateral AIR
negotiation, backgrounded tool calls mark their command card
(`_meta.jetbrains.air.asyncTasks.backgrounded`) and emit
`async_task_spawned`/`async_task_state_update`; user-shell items map to their
own shell tasks with exit facts settled from code/signal. Durable resume folds
restore active tasks without replaying old terminal work. `_session/async_task/stop`
maps one AIR task to MSP `task/stop`, and `session/cancel` maps background work
to `task/stopAll`; item terminal events remain authoritative. The explicit editor
`_session/userShell` feature requires both `_meta.muse.capabilities: ["userShell"]`
and AIR `asyncTasks`; only that posture requests the host capability, and calls
still require a host grant. The editor supplies a stable commandId for retries.
Durable restart restores task outcomes without relaunching shell commands;
permanent disconnect retires active indicators with terminal-unknown metadata.

**Work items**

- Map backgrounded `toolCall`/`userShell` items to the AIR async-tasks
  extension (spawned/state updates plus targeted and blanket stop) only after
  bilateral capability negotiation, as `codex-acp` does.
- Request the `userShell` host capability only when an editor feature needs it,
  and never request it by default.
- Surface `userShell` exit facts verbatim (code vs signal number); do not
  invent signal names.
- Ensure root-routed permissions apply to background work.
- Define host-shutdown and adapter-restart behavior.

**Acceptance criteria**
- Users can observe and stop qualifying long-running work without losing turn
  settlement.

### 17. Subagents

The earlier premise — wait for MSP to expose native semantics — is resolved.
MSP v1 publishes `subagent/sendMessage`, `subagent/followupTask`,
`subagent/interrupt`, `subagent/stop`, `subagent/resume`, `subagent/reopen`,
`subagent/close`, and `subagent/readResult`; `subagent`, `workflow`, and
`reminderChild` item kinds carry `subagentId`, `childSessionId`,
`controlStatus`, `result`, and transitive `usage`; and the transcript corpus
covers nested lifecycles, steering replay/rejection, and close round-trips.

Status: **native sessions and controls implemented (spawn/state/child replay).**
After bilateral negotiation (canonical `subagents` capability or AIR's
`nativeSubagentSessions`), the adapter advertises the capability in both
protocol versions, emits idempotent `subagent_spawned` announcements with MSP
provenance and `subagent_state_update` terminals (`completed`/`failed`/
`cancelled`/`disconnected` for recovery states), and replays the child
transcript onto the child session id through one `session/read` drill-down.
The eight `subagent/*` controls forward the caller's command id through the
observed owner session, with lifecycle admission and generic item status
checks that fail closed. Without negotiation the legacy tool cards remain.
Legacy visibility: as synthetic tool cards (`agent: objective` titles, result
summaries, child state lines) carrying `subagentId`, `childSessionId`,
`controlStatus`, and run provenance in `_meta.muse`, so no child work is
silently dropped.

**Work items**

- Implement the draft ACP subagent RFD on top of MSP children after bilateral
  capability negotiation (`subagent_spawned`/`subagent_state_update`), keeping
  a tool-call-shaped representation for non-negotiating clients.
- Route child output through `childSessionId` using `session/read`/
  `view/page` drill-down rather than inventing a second protocol.
- Map `controlStatus` transitions (`accepted`, `starting`, `running`,
  `resultReady`, `closing`, `closed`, `recoveryPending`,
  `manualReconciliation`) to ACP child states; the generic item `status`
  remains the terminal authority.
- Route child approvals/user input fail-closed through the owner session;
  a child must never inherit or widen root/permission scope.
- Reconstruct the child tree on `session/load`; an unproven outcome stays
  unknown rather than being reported as success or failure.

**Acceptance criteria**
- A child agent cannot inherit or widen root/permission scope implicitly.

### 18. Context compaction visibility

MSP provides `session/compact` (with `CompactionOutcome`
`compacted|noop|failed|cancelled`), `compaction` items (`tokensBefore`,
`tokensAfter`, `outcome`, `reason`, `strategyId`, `summarizedThrough`), and
`ContextPressureLevel` (`normal|warning|blocked`) on context usage.

Status: **items and command implemented with ACP-native presentation.**
Compaction items surface as standard `compaction_update` entities on ACP v2
and on ACP v1 clients that advertise `clientCapabilities.session.compaction`.
The older v1 fallback remains a think-kind tool call with
`contextCompaction` v1 provenance. Token and host outcome facts ride
`_meta.muse.contextCompaction`; a bare `/compact` prompt maps to
`session/compact` and settles the ACP prompt honestly for both `accepted` and
`noop`, and the context pressure level rides `usage_update` as
`_meta.muse.pressure`.

**Work items**

- Surface `compaction` items through negotiated ACP `compaction_update`, with
  the legacy think-kind tool card only as a v1 fallback.
- Add a `/compact` slash command mapped to `session/compact`; report `noop`
  and failure outcomes honestly.
- Carry the pressure level alongside `usage_update` where the client accepts
  metadata.
- Treat `summarizedThrough` as opaque provenance: display only, never parse it
  or use it as a cursor.

**Acceptance criteria**
- A user can see that compaction happened and whether it succeeded.
- Compaction visibility never changes turn settlement or permissions.

### 19. ACP session fork

ACP defines `session/fork` (including AIR fork-point metadata) and
`codex-acp` advertises the capability. MSP provides `session/fork` with a
`ForkCutPoint { lastTurnId }` cutting through a completed turn, plus durable
`ForkProvenance` on the new session.

Status: **implemented for message-id and fingerprint cut points.** Both
protocol versions advertise the fork capability; an omitted cut point maps to
"all completed turns", an AIR `messageId` point resolves through
`session/read` to the owning turn, and a `messageFingerprint`
(`sha256:<64 hex>` of agent-authored message text, dependency-free SHA-256)
resolves with 1-based `messageOccurrence` among duplicate texts. Unresolvable
or malformed points fail closed with explicit invalid-params errors instead
of silently copying extra history. The new session's own inline/snapshot/paged
history is folded before registration, through the returned view head only;
queued live duplicates are suppressed. ACP v1 replays immediately, and v2
replays when `replayFrom` is present (matching resume). `forkedFrom` is preserved
in result metadata. A failed history read never registers a partial ACP session.

**Work items**

- Advertise the ACP `fork` session capability and map `session/fork` to the
  MSP command with a fresh UUIDv7 `commandId`.
- Resolve AIR fork points (`messageId`, `messageFingerprint`, occurrence) by
  reading history (`session/read`) to find the owning completed turn; map
  unresolved points to an explicit invalid-params error rather than a silent
  full copy.
- Default an omitted cut point to "all completed turns".
- Rebuild the new session's view exactly like `session/resume`, and preserve
  `forkedFrom` provenance for diagnostics.

**Acceptance criteria**
- A fork reproduces the source history through the requested turn and no
  further.
- Fork failures never leave an ACP session half-registered.

### 20. Recommended values and session presentation

Small editor-facing parity items from the `codex-acp` comparison.

Status: **host-sourced recommendations and session titles implemented.** After AIR
`recommendedValue` negotiation, the model selector carries the catalog's
`isDefault` row as `_meta.jetbrains.air.recommendedValue`, only when that
value appears among the advertised options; recommendation metadata never
overrides the current selection and is omitted without negotiation.
Reasoning recommendations require an explicit valid `reasoningEffort` fact with
source `default` or `policy`, from a snapshot or live host event, under the same
negotiation gate; when the host set no session-level fact, the current model's
catalog `defaultReasoningEffort` is used instead. User-authored defaults and
unknown sources do not create a recommendation; later user selection does not
overwrite a known recommendation.
Session titles use host `name`, `title`, then `firstUserPrompt` facts; transcript
text is never mined to invent a title.

**Work items**

- ~~Implement the AIR `recommendedValue` extension for the model selector from
  the catalog's `isDefault` row, after client capability negotiation; emit a
  recommendation only when the value is present among advertised options.~~
- ~~Consider reasoning-effort recommendations if the host ever publishes a
  default; do not fabricate one.~~ Done: a session-level `default`/`policy`
  fact wins, else the current model's catalog `defaultReasoningEffort`, and
  only when the value is among the offered options.
- Consider lightweight session titles for `session/list` if clients render
  them; derive only from host-provided facts, never from prompt text mining.

**Acceptance criteria**
- Recommended metadata never overrides the user's current selection.
- No presentation data is inferred from content the host did not provide.

## P3: engineering hardening and maintenance

These reduce long-term maintenance cost as the protocol and test matrix grow.

### 21. JSON robustness and fuzzing

The dependency-free parser is a security- and reliability-critical component.

Status: **property and differential testing implemented.** A deterministic
xorshift generator round-trips 20,000 random values (control characters,
quotes, backslashes, multi-byte scalar values, boundary numbers) through
serialize→parse→serialize with identity, and a base64-framed corpus is
classified by Python's `json` module with the adapter's verdicts required to
match. The differential corpus immediately caught and fixed a real bug:
trailing commas were accepted. Python-only extensions (`NaN`, `Infinity`) and
lone surrogates stay intentionally stricter and are pinned by dedicated tests.
Coverage-guided parser/serializer fuzzing now lives in `fuzz/`, with an independent
strict-parser oracle, checked-in seeds replayed by ordinary CI, and an optional
manual nightly/libFuzzer workflow. The first campaign caught signed Unicode
escapes being accepted; the strict hex check and regression seed preserve the fix.
See [fuzz/README.md](fuzz/README.md) for bounded runs and failure minimization.

**Work items**

- Add parser/serializer fuzzing.
- Add differential tests against a known-good JSON implementation in CI without
  adding a runtime dependency.
- Continue testing strict numbers, Unicode surrogate pairs, depth limits, and
  malformed input.
- Add malformed-notification and malformed-server-request recovery tests.

**Acceptance criteria**
- Fuzz failures cannot panic or deadlock the adapter.
- Invalid JSON never terminates an otherwise healthy stdio connection.

### 22. Shutdown and lock robustness

Handle host death and internal lock failure deterministically.

Status: **restart and lock robustness implemented.** A crashed host whose
handshake reported `durable` (or omitted durability, which the schema reads
as durable) is relaunched up to three times with backoff, every known session
is re-attached via `session/resume`, pending requests are reconciled, and
in-flight prompts settle explicitly against the reattached fold. Ephemeral or
unknown profiles still fail closed, exhausted restarts settle all requests
before exiting, and the exited child is reaped. Mutex acquisition now
recovers from poisoning (`unwrap_or_else(|p| p.into_inner())`) across the
session store, host writer, handshake, child handle, and stdout: the locks
guard plain data, so a panic in one thread must not cascade into a wedged
adapter. A client-disconnect test pins that stdin EOF exits promptly even
with a turn in flight. A connection-wide shutdown deadline starts on the stdin
reader before EOF/shutdown enters the main queue; local guards bound child reap,
stderr drain, and pending-request settlement. Even a blocked editor pipe or host
command cannot strand exit. Outstanding requests receive explicit errors when
the output channel is usable; expiry records a diagnostic and exits nonzero.
`MUSE_SHUTDOWN_TIMEOUT_MS` defaults to 8000 (plus a 250ms final drain window).

**Work items**
- Audit mutex poisoning and convert it into bounded, explicit adapter errors.
- Test reader-thread exit while commands are pending.
- Test writes to a closed editor stdout and closed host stdin.
- Reap the child process and drain/capture stderr without deadlock.
- Add timeout protection around all shutdown paths.
- Add deterministic host-restart handling for durable sessions: on abnormal
  host death, respawn `muse serve`, re-run the initialize handshake, and
  re-attach known sessions via `session/resume` instead of failing every
  in-flight turn and exiting. `codex-acp` restarts its provider this way, and
  the Muse SDK defines the durability/host-death obligations the adapter must
  discharge.
- Classify live turn-waits by the handshake's durability profile: durable
  sessions recover terminals on resume; unrecognized or ephemeral profiles
  mark in-progress items terminal-unknown and refuse `commandId` replay.
- Bound the restart loop (for example, N attempts with backoff) and surface
  the classification in diagnostics. Each restart retries its launch up to
  three times, and a cross-generation budget admits at most five automatic
  restarts in any ten minutes with growing backoff, so a host that crashes
  right after every relaunch stops the adapter with an explicit message
  ([#133](https://github.com/BrokkAi/muse-acp/issues/133)).

**Acceptance criteria**
- Host or client disconnect settles all open ACP requests.
- Shutdown cannot block indefinitely on I/O or lock ownership.
- A transient host crash recovers durable sessions without duplicate turns
  or double-settled prompts; an unrecoverable crash degrades explicitly.

### 23. Single-source version metadata

Use Cargo package metadata for all adapter version strings.

Status: **implemented.** All adapter version strings derive from
`env!("CARGO_PKG_VERSION")`, and a regression test rejects hardcoded release
literals.

**Work items**

- Replace literal `0.2.5` strings in initialization payloads with
  `env!("CARGO_PKG_VERSION")`.
- Add a test that prevents version literals from drifting.
- Include adapter and host version in diagnostics.

**Acceptance criteria**
- A release changes the reported version in exactly one source.

### 24. Installer safety and platform coverage

Keep editor installation conservative while expanding supported environments.

Status: **implemented.** Editor settings are
replaced through a same-directory temp file plus rename, failed writes roll
back to the pre-edit content (with the `.bak` path named if rollback itself
fails), and a test pins that no temp files leak. Comment/sibling preservation,
idempotency, and existing-file shapes were already covered; the README states
the supported OS/architecture/runtime matrix. Releases publish checksum-
verifying `install.sh` and `install.ps1` installers for the Unix targets and
the Windows x86_64 and arm64 MSVC targets.

**Work items**

- Preserve comments, sibling settings, and rollback behavior.
- Validate replacement settings before writing.
- Add atomic write/rollback for all editor config paths.
- Add automated install/uninstall tests for more existing-file shapes.
- Formalize Windows installation and path behavior where Muse supports it.
- Document Linux arm64 limitations and provide a compatibility matrix.

**Acceptance criteria**
- A failed install never leaves partially replaced editor configuration.
- Supported OS/architecture/runtime combinations are explicit.

### 25. Diagnostic levels and log contract

Make support reports reproducible without exposing secrets or workspace data.

Status: **implemented.** `muse-acp --support` emits a redacted bundle
(adapter version, compatibility table, CLI readiness, safe `MUSE_*`
configuration; unknown `MUSE_*` variables by name only) and never reads the
environment wholesale or workspace files. `MUSE_LOG=debug` adds per-method
tracing in both directions (names only — never payloads, ids, or content);
tests pin that prompt text cannot leak into trace output.

**Work items**

- Define concise default logs and richer opt-in diagnostics.
- Redact tokens, environment secrets, approval feedback, and file contents.
- Include protocol fingerprints, versions, method names, and event IDs.
- Document a log bundle format for bug reports.

**Acceptance criteria**
- Users can collect useful diagnostics without pasting source or credentials.

## Explicit near-term non-goals

- **Do not replace MSP with repeated `muse exec` calls.** One-shot wrappers can
  remain useful elsewhere, but they are not this adapter's architecture.
- **Do not fabricate ACP extensions** for host concepts MSP cannot authorize or
  restore.
- **Do not weaken approvals to improve automation convenience.**
- **Do not silently expand filesystem scope.**
- **Do not present local price estimates as Muse billing.**
- **Do not add runtime dependencies solely for convenience.**

## Success metrics

Track these alongside each release:

- number of schema notifications/methods with explicit compatibility decisions;
- CI coverage from the pinned MSP schema/transcript corpus;
- unresolved protocol mismatches at release;
- live-host smoke-test pass rate when a host is available;
- failed/failing/hung ACP requests after host disconnect;
- durable sessions recovered without duplicate turns after a host restart;
- duplicate approval/user-input presentations after resume;
- missed pending approvals found by reconciliation;
- resource-link escape attempts blocked;
- editor install/uninstall tests covering preserved existing settings;
- count of manually duplicated adapter version strings;
- startup diagnostics that identify the next user action.

## Original release checkpoints

The 0.3–0.5 groupings below are historical planning milestones, not upcoming
releases or an exact account of which version shipped each feature. Use the
changelog for that history. The 1.0 criteria remain a future stability target.

### `v0.3.0` — Compatibility-safe MSP adapter

- Runtime schema compatibility table and diagnostics.
- Pinned schema/transcript CI corpus.
- Pending approval/user-input reconciliation.
- Method-specific server request handling.
- Method-aware command timeout policy.
- Single-source version metadata.

### `v0.3.x` — Operational reliability

- Authentication/readiness diagnostics.
- MCP policy warning and documentation.
- Root/resource-link hardening.
- Shutdown and lock robustness.
- Durable-session host restart and pending-set reconciliation.
- Event compatibility matrix.
- Explicit truncation metadata.

### `v0.4.0` — Richer editor integration

- Plan/todo visibility.
- Reasoning thought-stream visibility.
- Context compaction visibility.
- Per-turn file-change report.
- Branch/retry/retract status settlement.
- Diagnostic levels and redacted support bundles.

### `v0.5.0` — MSP-native breadth

- Native subagent sessions mapped from MSP `subagent/*` and child items.
- Background tasks and the user shell via the AIR async-tasks extension.
- ACP session fork mapped to MSP `session/fork`.
- Recommended model values from the catalog default.

### `v1.0.0` — Stable adapter

- Muse schema compatibility process proven across multiple host releases.
- Full event disposition matrix.
- Optional live-host smoke suite.
- Documented OS/runtime matrix.
- Security review of root confinement, approvals, MCP policy, and installer.
- Clear support policy for Developer Preview protocol changes.

## Maintenance policy

Update this file whenever:

- a Muse SDK schema version changes;
- a compatibility result changes;
- an intentional event disposition changes;
- an optional ACP extension is adopted or rejected;
- a security boundary changes;
- a release checkpoint is completed or redefined.

[sdk]: https://github.com/meta-models/muse-code-sdk
[docs]: https://meta-models.github.io/muse-code-sdk/
[codex-acp]: https://github.com/agentclientprotocol/codex-acp
