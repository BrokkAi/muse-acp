# Vendored Muse MSP conformance corpus

- **Source:** <https://github.com/meta-models/muse-code-sdk> for the
  transcript corpus, and the pinned `1.4.26-R9515.1` build for the stable
  bundle.
- **Stable bundle (`stable/`):** the `1.4.26-R9515.1` build's own
  `muse schema generate-json-schema --out DIR` export (`manifest.json` and
  `msp.schema.json`, copied byte for byte), taken 2026-12-07 from the canary
  artifact whose SHA-256 is
  `85f47f20c13472565b723d476ddb74bf04cca5ee92dce646d9ceb9187200b14f` and
  whose release manifest publishes
  `sha256:8f4061022347a35a74dd7280ee3871006f512750a0c9ddc4d762778e9deeca54`
  as `msp_schema_fingerprint`. That fingerprint is the one a live 1.4.26
  handshake reports, and `SDK_SCHEMA_SHA256` there pins the bundle bytes it
  belongs to, so the fingerprint classifies as tested. The bundle records its
  compatibility epoch (`0`) at its root, which `SDK_COMPATIBILITY_EPOCH` pins.
  The Muse SDK repository at `e6ef4a64473d9865d3dfb385688ec2caab09e5dc` still
  publishes only the 1.4.25 surface; no 1.4.26 remirror exists yet, so this
  bundle's source is the pinned canary build, not an SDK revision. Over 1.4.25,
  1.4.26 adds the optional `WorkflowChild.modelId` member and the resume-side
  `ResumedPrunedSubagent` definition with `endedWorkflowRunId`,
  `parentSubagentId`, and `subagentId`; methods, notifications, requests,
  errors, capabilities, and requirements are unchanged. The
  `stable/manifest.json` bytes are unchanged. The previous stable bundle was
  1.4.25 from SDK `e6ef4a6`, and before it SDK `5fc95e5` (Muse 1.4.23) and SDK
  `649ca21` (Muse 1.4.20).
- **Transcripts (`transcripts/`):** <https://github.com/meta-models/muse-code-sdk>
  at `e6ef4a64473d9865d3dfb385688ec2caab09e5dc`
  ("remirror: 1.4.25 from the internal source tree (tracked internally)",
  2026-11-21), the 1.4.25 revision. The stable bundle has since moved ahead to
  the 1.4.26 canary, so the two corpora now come from different sources. Only
  `schema/msp/transcripts/` was copied, without `schema/msp/msp.d.ts` or
  `schema/msp/experimental/`; the revision's `python/`, `clients/`, `rust/`,
  and `scripts/` trees are not vendored. No transcript scenario or recorded
  frame changed over 1.4.23; only the transcript README's
  `regenerationJustification.scope` contract changed. Since `07e1548` the SDK
  no longer writes the fingerprint into the transcript manifests; it derives
  it from the schema bytes at build.
- **License:** MIT — see `LICENSE.muse-code-sdk`
- **Contents:**
  - `stable/manifest.json` — schema version (and, before `07e1548`, the
    stable-surface fingerprint)
  - `stable/msp.schema.json` — the stable v1 JSON schema bundle
  - `transcripts/` — the recorded golden-transcript corpus

The transcript README is upstream documentation. Its `schema/msp/` paths,
`tbh-conformance` package, and regeneration commands refer to the Muse SDK's
source repository, not this adapter checkout. Here the corpus lives under
`tests/protocol/` and is checked by `cargo test --locked` (including the
`compat` tests in `src/compat.rs`). The local adapter integration tests use
`tests/fixtures/fake_serve.py`. Host behavior the schema does not state is
documented in [the event matrix](../../docs/event-compatibility.md) and
[the roadmap](../../ROADMAP.md).

Update `stable/` only by re-copying a single source, either an SDK
revision's `schema/msp/stable/` or a pinned Muse build's own export, and
`transcripts/` only from a single SDK revision, and record each source here.
After every update, `compat::SDK_SCHEMA_SHA256` in `src/compat.rs` must match the SHA-256 of
`stable/msp.schema.json`, `compat::SDK_MANIFEST_FINGERPRINT` must be the
fingerprint a live host of that release reports (and `stable/manifest.json`'s
`fingerprint`, when the manifest carries one), and
`compat::SDK_COMPATIBILITY_EPOCH` must be the bundle's root
`compatibilityEpoch`.
