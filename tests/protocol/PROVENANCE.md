# Vendored Muse MSP conformance corpus

- **Source:** <https://github.com/meta-models/muse-code-sdk> at
  `98e9647d51652e3cc0a8cffc28b360617f14fe2c`
  ("remirror: 1.4.28 from the internal source tree (tracked internally)",
  2026-12-08), for both the stable bundle and the transcript corpus.
- **Stable bundle (`stable/`):** the same revision's `schema/msp/stable/`
  (`manifest.json` and `msp.schema.json`, copied byte for byte), taken
  2026-12-08. The bundle is byte-identical to the stable 1.4.28-R10562.1
  build's own `muse schema generate-json-schema --out DIR` export (build
  SHA-256 `987080744b3928c3dd9b6ad1165632991b089c044609af7daec1efcd303d4202`
  for Linux x86-64). The fingerprint recorded in `src/compat.rs`
  (`sha256:ae5eb5f0dea7d3019da71f157f9e703120d4d43648fdd367bef9d15218e21ed5`)
  is the one a live 1.4.28 handshake reports and the official 1.4.28-R10562.1
  release manifest publishes as `msp_schema_fingerprint`, and
  `SDK_SCHEMA_SHA256` there pins the bundle bytes it belongs to
  (`d600c0c793cb50596bc618268e9a5efce7f05f80676f2207a58f12c7e7561240`), so
  the fingerprint classifies as tested. The bundle records its compatibility
  epoch (`0`) at its root, which `SDK_COMPATIBILITY_EPOCH` pins. Muse 1.4.27
  has no pinned build and is unclassified. Over 1.4.26, 1.4.28 adds the
  optional `Item.releaseCause`, `ModelVisibleContent.outputRef`,
  `SkillCatalogEntry.aliases`, and `SessionTokenUsageParams.refusal` members,
  the `ReleaseCause` and `TokenUsageRefusal` definitions, the `package`
  `PluginSource` value, and the `setupRequired` `SandboxUnavailableReason`
  value, and clarifies several descriptions; methods, notifications, requests,
  errors, capabilities, and requirements are unchanged. The
  `stable/manifest.json` bytes are unchanged. The previous stable bundle was
  the 1.4.26-R9515.1 canary build's own export, before it SDK `e6ef4a6`
  (Muse 1.4.25), SDK `5fc95e5` (Muse 1.4.23), and SDK `649ca21` (Muse
  1.4.20).
- **Transcripts (`transcripts/`):** the same `98e9647` revision, so both
  corpora again come from one source. Only `schema/msp/transcripts/` was
  copied, without `schema/msp/msp.d.ts` or `schema/msp/experimental/`; the
  revision's `python/`, `clients/`, `rust/`, and `scripts/` trees are not
  vendored. Over the previous `e6ef4a6` corpus, two scenarios were added
  (`approval-mode-ceiling` and `reasoning-committed-stream`) and the recorded
  frames of the existing scenarios were regenerated for the 1.4.28 view
  cursor. Since `07e1548` the SDK no longer writes the fingerprint into the
  transcript manifests; it derives it from the schema bytes at build.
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
