# Vendored Muse MSP conformance corpus

- **Source:** the stable bundle is the `1.4.32-R10975.1` canary build's own
  export, taken 2026-12-15; the transcript corpus is
  <https://github.com/meta-models/muse-code-sdk> at
  `98e9647d51652e3cc0a8cffc28b360617f14fe2c`
  ("remirror: 1.4.28 from the internal source tree (tracked internally)",
  2026-12-08), because the SDK has no newer published revision than 1.4.28.
- **Stable bundle (`stable/`):** the 1.4.32-R10975.1 canary build's own
  `muse schema generate-json-schema --out DIR` export (`manifest.json` and
  `msp.schema.json`, copied byte for byte; build SHA-256
  `bfab5ab4af70a330bd9528434ebe5ec395997cc0dcfa6c11e861f93b692167f4`
  for Linux x86-64). The fingerprint recorded in `src/compat.rs`
  (`sha256:022acea0c0f8bafbacdbe79d2eae091330a14ec599b4821bf5968a850315c554`)
  is the one a live 1.4.32 handshake reports and the official
  1.4.32-R10975.1 release manifest publishes as `msp_schema_fingerprint`, and
  `SDK_SCHEMA_SHA256` there pins the bundle bytes it belongs to
  (`9b69a2af256a2a50d1d2424b8eceabb0392426e8d9f631fc05f220f034e61cd6`), so
  the fingerprint classifies as tested. The bundle records its compatibility
  epoch (`0`) at its root, which `SDK_COMPATIBILITY_EPOCH` pins. Muse 1.4.32 is
  a canary build; the stable channel still serves 1.4.28. No build between
  1.4.28 and 1.4.32 is pinned here and they stay unclassified. Over 1.4.28,
  1.4.32 adds the optional `Item.summarizerUsage`,
  `TurnCompletedParams.finishReason`, `TurnCompletedParams.refusal`,
  `LastTurn.finishReason`, and `LastTurn.refusal` members and the
  `journalError` `SessionClosedReason` value, and clarifies several
  descriptions; methods, notifications, requests, errors, capabilities, and
  requirements are unchanged. The `stable/manifest.json` bytes are unchanged.
  The previous stable bundle was the 1.4.28-R10562.1 build's own export, which
  was byte-identical to SDK `98e9647`'s `schema/msp/stable/`, before it the
  1.4.26-R9515.1 canary build's own export, SDK `e6ef4a6` (Muse 1.4.25), SDK
  `5fc95e5` (Muse 1.4.23), and SDK `649ca21` (Muse 1.4.20).
- **Transcripts (`transcripts/`):** the SDK `98e9647` revision's
  `schema/msp/transcripts/`, copied without `schema/msp/msp.d.ts` or
  `schema/msp/experimental/`; the revision's `python/`, `clients/`, `rust/`,
  and `scripts/` trees are not vendored. The stable bundle has since moved to
  the 1.4.32 canary build's export while the transcripts remain the 1.4.28 SDK
  corpus; the 1.4.32 stable surface is additive, so the 1.4.28 transcripts
  still validate against it. Over the previous `e6ef4a6` corpus, two scenarios
  were added (`approval-mode-ceiling` and `reasoning-committed-stream`) and the
  recorded frames of the existing scenarios were regenerated for the 1.4.28
  view cursor. Since `07e1548` the SDK no longer writes the fingerprint into
  the transcript manifests; it derives it from the schema bytes at build.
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
