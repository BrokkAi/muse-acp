# Releasing muse-acp

Releases publish to `BrokkAi/muse-acp` GitHub Releases and to npm as
`@brokkai/muse-acp`. Cargo sets `publish = false`, so there is no crates.io
package. The native binary has no runtime dependencies; the npm package bundles
all six native binaries and a Node.js launcher. The same tag workflow publishes
GitHub assets first, then npm. See [npm publishing](docs/npm-publishing.md) for
trusted publisher setup, package verification, and recovery rules.

Each `v<version>` release has fourteen assets: `install.sh` and `install.ps1`, plus an archive and
`.sha256` sidecar for each of:

- `x86_64-unknown-linux-gnu` (tar.gz)
- `aarch64-unknown-linux-gnu` (tar.gz)
- `x86_64-apple-darwin` (tar.gz)
- `aarch64-apple-darwin` (tar.gz)
- `x86_64-pc-windows-msvc` (zip)
- `aarch64-pc-windows-msvc` (zip)

Names are `muse-acp-v<version>-<target>.<format>`. Each archive includes the
binary, README, LICENSE, NOTICE, and `release.json` with the exact commit,
version, platform, file hashes and permissions. Windows archives have flat
paths; Unix archives retain the installer's versioned parent directory.

## Build provenance

Every release asset has a GitHub build-provenance attestation. The build jobs
attest the six archives and their checksum sidecars, and the publisher attests
`install.sh` and `install.ps1`. Before uploading anything, the publisher
verifies all fourteen attestations, so a tag run fails closed when provenance
is missing.

To verify a downloaded asset:

```sh
gh attestation verify muse-acp-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz \
  --repo BrokkAi/muse-acp
```

`gh attestation verify` checks that the file's digest appears in an attestation
signed by GitHub Actions for this repository and reports the workflow, commit,
and event that produced it. The `.sha256` sidecar and the attestation both come
from the release, but only the attestation binds the bytes to the tagged
workflow run.

## Preparation (does not publish)

1. Fetch master and merge it into the job's `brb/release-*` topic branch.
   Preserve unreleased local work. Increment Cargo.toml and Cargo.lock together
   and update CHANGELOG.md. Never reuse a completed release version.
2. Run the contributing checks and `python3 -m unittest discover -s scripts -p
   'test_*.py'`. Push the topic branch and open a PR to master. `ci.yml` runs on
   PRs and on master, release-topic, and tag pushes. `release.yml` runs on master and release-topic pushes; these
   runs build/test all six platforms and validate the publisher without
   publishing. After a release, master keeps the released version until the
   next bump; its `release` runs still build and test every platform, but the
   publisher preflight passes as a no-op instead of failing on the existing
   tag, so a red `release` run on master is always a real failure. A manual
   dispatch is optional; it only validates, and additionally compares its
   rebuilt payloads with a prior successful push preflight at the same commit.
3. The `publisher` job uses the repository-scoped ephemeral `github.token`, with
   `contents: write` and `actions: read`, and no environment or external secret. It creates,
   updates, and deletes a disposable private draft (no assets or tag), proving
   that the actual job token can manage releases. The evidence survives draft
   deletion. Ref lookups assert no probe tag was created. Organizations must
   permit Actions, these runners/actions, and the job's write token. A denied
   token or approval is a blocking error; local gh credentials are not proof.
4. Merge the PR normally, respecting approvals and checks. The `ci` and
   `release` push runs at the merged commit are the release preflight; wait
   for both to succeed. No manual workflow dispatch is required.

   Optionally, verify the same evidence locally from a checkout detached at
   the merged commit (these commands never publish):

   ```sh
   export RELEASE_COMMIT=$(git rev-parse HEAD)
   export RELEASE_TAG=vX.Y.Z
   python3 scripts/release.py build
   python3 scripts/release.py version
   ```

   Replace `vX.Y.Z` with the proposed version's tag. Both require successful
   exact-SHA `ci` and `release` push runs and inspect the publisher steps.
   `build` also downloads that run's artifacts and validates every packaged
   payload — checksums, embedded manifests, permissions, documentation and
   installers — while `version` checks the tag/release namespace and audits any
   existing assets against their own manifests, so it needs no artifacts from
   another run. Authentication, network errors, missing/expired evidence,
   skipped jobs, and conflicting versions fail closed. Artifact retention is 30
   days; rerun the unchanged commit's non-publishing workflow if `build`
   evidence expires.

## Publication (separate authorization/phase)

Pushing the matching annotated `v*` tag at the merged commit is the only
release action; everything else runs in the tag workflow. Push it from an
authorized CLI identity; do not assume tags pushed with GITHUB_TOKEN will
trigger Actions. Never create/push tags during preflight. The publication
workflow builds all platforms before its publisher starts. Release builds pin
Rust 1.99.1. Both Windows targets use the MSVC `/Brepro` linker option to keep
PE timestamps and identifiers from varying run to run (see [LLVM's
reproducible-linking notes](https://blog.llvm.org/2019/11/deterministic-builds-with-clang-and-lld.html)).

Publication gates on provenance, not on byte equality with the branch build:
the tagged commit must have successful exact-commit `ci` and `release` push
runs, including a successful publisher authorization and staging step, and the
tag run then publishes and verifies the bytes it built itself. It must not
require two independent builds of one commit to be identical. Hosted-runner
updates (a new Visual Studio or Windows SDK on `windows-2025`) change PE
timestamps, CodeView GUIDs and import-table hints while leaving the compiled
code unchanged, so an equality gate turns a runner image update into a blocked
release. v0.17.0 failed exactly that way: the branch preflight was built on
runner image `20261007.264.1` and the tag build on `20261021.278.1`; the
Windows `.text`, `.data`, `.pdata` and `.reloc` sections were identical and
only those metadata bytes differed.

The payload comparison still exists as a drift audit: a manual
`workflow_dispatch` of the release workflow rebuilds all platforms and
compares its unpacked payloads with the newest successful same-commit push
run, failing if a runner or toolchain change altered the packaged bytes. Run
it when you want that answer; it never blocks a tag publication.

Before the first release asset upload, the publisher validates all artifacts,
exact version/tag/commit, existing release contents, and its own fresh
publishing credential. It creates missing draft state, uploads only missing
assets, reads each new upload back and compares it to the exact staged bytes,
verifies completeness, then makes the release public. No clobber or deletion
of conflicting assets is permitted.

Recovery accepts existing immutable artifacts only after validating their own
checksums and comparing unpacked bytes, executable permissions and commit/
version/platform metadata to the staged build. Compression differences alone
are acceptable; binary differences are not. For a partial draft archive missing its checksum, validate the archive contents
against the staged build, retain its exact uploaded bytes, and add a checksum
for those bytes; never replace the archive just because compression differs.
Already-public releases are verified read-only by the publication command.
Never move tags or replace assets of a completed release.

After publishing, the tag run's **Verify the published release** step runs
`python3 scripts/release.py published`. It requires a public release, the exact
tag commit and all fourteen assets, and verifies each archive against its own
checksum sidecar, embedded `release.json` (commit, version, platform, member
hashes and permissions) and the documentation and installers at the tag
commit. It deliberately does not rebuild: a release is verified on its own
terms, while an upload is still compared with the exact bytes that produced
it. The same command can be rerun
locally with `RELEASE_COMMIT` and `RELEASE_TAG` set. Both `ci.yml` and `release.yml`
must also succeed in the tag push context; branch evidence cannot replace tag
workflow verification. The installer consumes GitHub's latest release URL;
there is no independently published update feed.

The tag run must also complete **Publish npm package with trusted publishing**.
That step uses `id-token: write` for npm OIDC, publishes stable versions to
`latest` and prereleases to `next`, and is done once npm accepts the tarball.
It does not read the version back: npm makes no promise about how soon a new
version becomes readable, and a lagging read replica is not a failed release.
If npm publication fails after GitHub succeeds, follow the npm guide and rerun
the same tag workflow; do not replace the completed GitHub assets or reuse the
version for different package contents.

## Preserved partial 0.4.4 release

The unsuccessful v0.4.4 tag run 35319300040 left draft release 391285344 with
only install.sh (asset 572072007). Its tag remains at
ea1b57d0d86a242d2837f8b6a768d8ea0a04ae9e. Preparation preserves that tag and
asset; v0.4.5 includes the repair on a new commit. Do not resume the old workflow
or treat that incomplete draft as a completed release. Draft discovery uses
the authenticated paginated release list and GraphQL when REST tag lookup
returns 404; upload
readback and final completeness checks use the known release ID.

Release PATCH requests explicitly preserve tag_name; omitting it can rename a
draft to an untagged placeholder. The publisher probe validates discovery after
its update, as well as reading the updated body back through the release ID.
