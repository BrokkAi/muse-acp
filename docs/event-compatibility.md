# MSP event compatibility

This is the authoritative disposition matrix for the MSP stable schema pinned
under `tests/protocol/stable`. The disposition is the event's primary effect:

- **Mapped to ACP** emits an ACP response or `session/update` (including a
  negotiated ACP extension).
- **Internally tracked** changes adapter state without directly emitting an ACP
  message.
- **Consumed** is acted on without an ACP representation, for example recovery
  or diagnostics.
- **Intentionally ignored** is safe to receive but needs no action.
- **Unsupported pending protocol decision** has no safe mapping yet.

Some mapped events also update internal state. The details call out those
secondary effects.

## Published schema notifications

The schema includes notifications in both directions. `initialized` and
`userInput/engaged` are the client-to-server entries; all other rows below
are emitted by the MSP host.

<!-- schema-notifications:start -->
| MSP notification | Disposition | ACP behavior |
| --- | --- | --- |
| `approval/requested` | Mapped to ACP | Opens `session/request_permission`; duplicate approval IDs are suppressed and unusable requests fail closed. |
| `approval/reviewing` | Mapped to ACP | A native-reviewer activity notice, not a request (Muse 1.4.9+). The adapter emits reversible `session_info_update._meta.muse.approvalReviewing` rows keyed by source MSP session and approval id, carrying the human title and ACP tool kind. It opens no permission request and stores no pending decision. The release clears the row before `approval/requested` enters normal handling; `approval/resolved` or the owning turn terminal also clears it. |
| `approval/resolved` | Mapped to ACP | Withdraws an outstanding permission or feedback form with `$/cancel_request`, including child-stream approvals resolved elsewhere, and reasserts ACP v2 `running` when work remains. The permission response itself drives `approval/decide`. The terminal approval is remembered for the connection, keyed by its session, and any queued auto-review for it is dropped. A reattached session reads its durable `view/page` history once, when its first approval arrives, so a stale pending projection or reissued request can never reopen a resolved approval. |
| `approval/updated` | Mapped to ACP | Reasserts ACP v2 `running` state for an updated, still-active approval flow. |
| `computerUseSetup/changed` | Consumed | Logged as a target-aware diagnostic for the setup flow the opt-in `_session/computerUse` extension and `/cua` commands drive. The adapter keeps no CUA state, so the next read re-asks the host for setup, effective app choices, and any requested installed-app picker rows. A 1.4.7 copy without `sessionId` names the host's own setup, is delivered only to `computerUseHostSetup` holders, and is re-read with `/cua host` or `/cua host check`. |
| `initialized` | Consumed | Sent by the adapter after the MSP `initialize` handshake. An unexpected inbound copy is harmlessly ignored. |
| `item/completed` | Mapped to ACP | Folds the authoritative final item into message, tool-call, async-task, subagent, compaction, or other negotiated ACP updates. A completed `compaction` item settles standard ACP `compaction_update` for ACP v2 and negotiated ACP v1, or its legacy think-kind card for unnegotiated v1. A completed `monitorFeed` item settles the stable card keyed by `monitorId` and preserves the host truncation flag. A completed `agentMessage` declares its model-committed phase as `_meta.muse.messagePhase` (`commentary` or `finalAnswer`, Muse 1.4.8+; absent or unrecognized reads as `finalAnswer`): on an empty `agent_message_chunk` after streamed text, or on the resent or replayed text itself. An `agentMessage` with `cutOff: true` (Muse 1.4.7+) is marked once with `_meta.muse.cutOff` on the same update. Actual `toolCall` frames also carry `Item.tool` as standard ACP `ToolCall.name`. |
| `item/delta` | Mapped to ACP | Streams supported item field appends as ACP message or tool-call updates. A `monitorFeed` `text` delta accumulates into the stable monitor card, whose ACP content is a replacement snapshot. Unknown item fields and kinds are tolerated. |
| `item/started` | Mapped to ACP | Opens or upserts the corresponding ACP item and starts negotiated async-task, subagent, or standard compaction presentation where applicable. `monitorFeed` opens or reuses the card selected by `monitorId`. |
| `item/updated` | Mapped to ACP | Upserts the corresponding ACP item from its higher-revision snapshot, including monitor title, text, truncation facts, and standard compaction status. A revision that first marks a reply `cutOff`, including one after the reply settled, sends the same one-time `_meta.muse.cutOff` mark. |
| `model/completed` | Intentionally ignored | The settlement of a sessionless `model/complete` (Muse 1.4.15), delivered only to the connection that asked. The adapter never sends `model/complete`, so no copy reaches it; one that did would take the unhandled-notification path and be logged. |
| `monitor/inboxItemAdmitted` | Mapped to ACP | One monitor inbox admission (Muse 1.4.11+). Counted as pending against its monitor task (`taskId`, the monitor card's `monitorId`), and the monitor card's `_meta.muse.monitorInbox {pending, drained, voided}` is refreshed. The delivery text stays with the agent; it is not echoed to the transcript. [#330](https://github.com/BrokkAi/muse-acp/issues/330) |
| `monitor/inboxItemDrained` | Mapped to ACP | One inbox drain (Muse 1.4.11+): the item counts as drained unless a void of the same item carries a later recorded stamp (drain-vs-void latest-wins on `drainedAt`/`voidedAt`). Refreshes the card's `monitorInbox` counts. [#330](https://github.com/BrokkAi/muse-acp/issues/330) |
| `monitor/inboxItemVoided` | Mapped to ACP | One wake-missed void (Muse 1.4.11+): count-only by schema design, so it only moves the item to the card's `voided` count (latest-wins against a drain) and never adds a transcript row. [#330](https://github.com/BrokkAi/muse-acp/issues/330) |
| `plugin/changed` | Consumed | Logs the installed row as a diagnostic. The adapter keeps no plugin cache, so a client re-reads the opt-in `_session/plugins` view after a change. |
| `plugin/marketplaceChanged` | Consumed | Logs the marketplace and change as a diagnostic; clients re-read `_session/plugins` instead of a local cache. |
| `recap/completed` | Mapped to ACP | The single settlement of each `recap/request` the adapter made: `completed` publishes the (title-prefixed) summary as agent text and settles the held prompt `end_turn`, `cancelled` settles it `cancelled`, and `failed`/`timedOut`/unknown outcomes surface as failures. A settlement whose correlation id matches no in-flight request is logged and ignored. |
| `session/approvalModeChanged` | Internally tracked | Updates the selected approval-mode value used in later ACP configuration snapshots. |
| `session/branchChanged` | Mapped to ACP | Stores the latest branch fact and emits it in `session/update` metadata together with the current goal. |
| `session/closed` | Consumed | Logs the unload and its reason. An unload is not a deletion: the session is `notLoaded`, its log stays on disk, and `session/resume` reloads it, so it stays in ACP `session/list`. Muse 1.4.32 adds `journalError` to the reasons. |
| `session/contextUsage` | Mapped to ACP | Replaces the tracked context occupancy and emits ACP `usage_update` with used tokens, window size, and Muse pressure metadata. |
| `session/goalChanged` | Mapped to ACP | Stores replacement-or-clear semantics and emits the goal in `session/update` metadata together with branch state. |
| `session/leaveCompleted` | Consumed | The terminal of the `session/leave` the adapter sends when the editor closes a session on Muse 1.4.11+. Correlated by `commandId` and logged with its open `outcome` (`released`, `failed`) and `reason`; the ACP close was already answered, so it settles nothing. A terminal the adapter did not request is logged as such. [#329](https://github.com/BrokkAi/muse-acp/issues/329) |
| `session/listChanged` | Mapped to ACP | Replaces a cached list row when `sessionListStream` is granted; pushes a changed active-session title through `session_info_update`. |
| `session/modelChanged` | Mapped to ACP | Updates the selected model value, resets a held per-turn reasoning tier the new model does not serve, and resends the complete `configOptions` list. |
| `session/modelRouteUnserved` | Intentionally ignored | No ACP mapping; the unhandled-notification path logs a diagnostic. |
| `session/nameChanged` | Mapped to ACP | Replaces host title facts and publishes a changed title through `session_info_update`; a proven name origin (Muse 1.4.7+) rides it as `_meta.muse.nameOrigin`, and the optional generated short title (Muse 1.4.8+) rides it as `_meta.muse.generatedName`. Origin-only and generated-only changes publish too. An initial absent generated value is omitted; an authoritative withdrawal after publication is sent as null. |
| `session/reasoningEffortChanged` | Mapped to ACP | Updates the standing reasoning default and emits `config_option_update`; negotiated recommendations require a host `default` or `policy` source. |
| `session/started` | Internally tracked | Caches the new session's list row when Muse grants `sessionListStream`. The row may arrive before or after the `session/start` result. Clients still request `session/list` to discover membership changes. |
| `session/statusChanged` | Mapped to ACP | Publishes host status and attention metadata and ACP v2 state; directs pending-request reconciliation without inventing unknown status values. Muse 1.4.18 sends this adapter (an `experimentalApi` connection) the experimental `needsInput` status with `needsInputReasons` while a loaded session waits for an approval or an answer: the status rides `_meta.muse.status` verbatim, the reasons ride `_meta.muse.needsInputReasons` (an event without them clears them), and ACP v2 clients get `requires_action`. |
| `session/todoListChanged` | Mapped to ACP | Replaces the session plan with the reported todo list (plan id `muse-todo`); an empty list clears it. ACP v1 gets `plan` with an empty `entries` array, v2 gets `plan_update` / `plan_removed`. |
| `session/tokenUsage` | Mapped to ACP | Deduplicates completion usage, tracks cumulative, cache, and per-turn totals, prefers the host's own session `cost` (with its partial flag) over the catalog estimate on hosts that report it, and emits ACP `usage_update` once context occupancy is known. |
| `session/viewHealthChanged` | Consumed | Logs the view health and reason. `unavailable` (with `projectionUnavailable`, or Muse 1.4.15's push-only `projectionRebuildFailed` after the host's own re-load failed) logs guidance to reattach through resume; Muse 1.4.15's `healthy` logs that the host re-loaded the view and live delivery resumed. Unknown values are logged verbatim. |
| `skill/changed` | Mapped to ACP | Refreshes `skill/list` and the ACP available-command catalog. |
| `turn/completed` | Mapped to ACP | Settles the matching ACP prompt, reports its stop reason and per-turn usage, and moves ACP v2 to idle when no work remains. Failures also receive host detail. On Muse 1.4.32+, a completed turn's `finishReason` `length` settles as `max_tokens` and `content_filter` as `refusal`; other or unknown values settle as `end_turn`. |
| `turn/foregroundCompleted` | Mapped to ACP | Explicitly non-terminal: foreground work is done while background reminder checks hold the turn open, so the ACP prompt stays open until `turn/completed` / `turn/unqueued`. The adapter sends the SDK fold's renderer hint as `session_info_update._meta.muse.foregroundCompleted` (`turnId`, `blockingAgents`) plus one in-progress `Background checks: <agents>` card (per-agent cards instead with `MUSE_SHOW_REMINDERS`); both clear at the turn's terminal, before the prompt settles. A notice for a turn that already ended is ignored. Agent ids, never display names, are also logged. |
| `turn/modelAttemptStarted` | Mapped to ACP | Explicitly non-terminal (Muse 1.4.15): one model attempt of a running turn is starting, retries and later model steps included. When a `turn/modelRetryScheduled` hint is showing for that turn, its backoff is over, so the adapter clears it (`session_info_update._meta.muse.modelRetry: null`); otherwise nothing changes. A notice for a turn that already ended is ignored. |
| `turn/modelRetryScheduled` | Mapped to ACP | Explicitly non-terminal (Muse 1.4.8): a provider backoff behind one model attempt never settles or fails the ACP prompt. While the turn is running the adapter sends `session_info_update._meta.muse.modelRetry` (`turnId`, `attempt`, `nextAttempt`, `maxAttempts`, `retryDelayMs`, and `errorKind`/`system`/`httpStatus` when present) so an editor can show the retry countdown; `retryDelayMs` is the recorded backoff, not a fire time. A later retry replaces the hint and the turn's terminal clears it (`modelRetry: null`) before the prompt settles. `errorKind` is passed through verbatim, so an unknown kind folds; a notice for a turn that already ended is ignored. The same facts are logged like its sibling `turn/retryScheduled` ([#259](https://github.com/BrokkAi/muse-acp/issues/259)). |
| `turn/retracted` | Mapped to ACP | Accepted, absent, and unknown outcomes remove the retracted turn from tracked work and settle its ACP prompt as cancelled. An explicit `declined` outcome means the submission stood: a tracked prompt and active turn stay open for steering or a second Stop until the interrupt's ordinary `turn/completed` terminal, with one note explaining the held prompt: an ACP `notice` (ACP v2, or ACP v1 clients that advertise `clientCapabilities.session.notices`), otherwise agent text. A declined retract arriving after the terminal is logged and ignored. |
| `turn/retryScheduled` | Consumed | Records the attempt, backoff, and (1.4.6) the failing attempt's `errorKind`, `httpStatus`, and provider `system` in diagnostics. It remains non-terminal and never settles the ACP prompt. |
| `turn/started` | Internally tracked | Marks the active MSP turn so steering, cancellation, and reconciliation target the running work. |
| `turn/unqueued` | Mapped to ACP | Removes the reclaimed queued turn from tracked work and settles its ACP prompt as cancelled. |
| `usage/changed` | Mapped to ACP | Broadcasts the host's subscription observation to attached sessions as `_meta.muse.subscriptionUsage` (with the legacy flat alias), separately from cost estimates. |
| `userInput/engaged` | Intentionally ignored | A client-to-server engagement note: the user started interacting with a timed prompt, so the host disarms its auto-resolution countdown. The adapter sends no engagement notes itself; no ACP mapping, and an inbound copy would take the unhandled-notification path, which logs a diagnostic. |
| `userInput/requested` | Mapped to ACP | Opens ACP `elicitation/create` when form elicitation was negotiated; otherwise sends `userInput/cancel` so the turn cannot hang. |
| `userInput/settled` | Mapped to ACP | A question this adapter answered, cancelled, or interrupted is already cleared locally. A form still open for a question settled elsewhere (another client, an interrupt, auto-resolution) is withdrawn with `$/cancel_request`. |
| `view/gap` | Consumed | Pages forward from the bracket's `after` cursor until the walk meets `next` and recursively processes the missing events. When `next` is ephemeral (never paged) the walk runs to the end of the durable view, and live twins of the events it delivered are refused once. |
<!-- schema-notifications:end -->

## Host-emitted extensions

These notifications are handled by the adapter but are absent from the
vendored stable schema's `notifications` index. They belong to Muse's
experimental surface, which reaches the adapter because it connects with
`experimentalApi` (needed for `account/read` and `session/requestDrive`). The [Muse 1.3.0 disposition
matrix](../ROADMAP.md#9-richer-event-compatibility-matrix) also records host methods,
errors, and deliberate omissions.

| MSP notification | Disposition | ACP behavior |
| --- | --- | --- |
| `session/driveChanged` | Consumed | Muse 1.4.14 shared session daemon (`muse serve --join`) only: every connection hears each move of every session's drive. For its own sessions the adapter logs the session, reason, new holder's handshake name, and `youDrive`; it ignores other sessions and sends nothing to the editor. It does not track the drive: a turn refused `sessionInUse` asks for it back with `session/requestDrive` and is resent with the same `commandId` when granted; a `busy` answer keeps the refusal and names the holder in the editor's error. |
| `mcpServer/oauthLoginCompleted` | Intentionally ignored | The terminal of an MCP OAuth login, sent to every experimental connection. The adapter never starts such a login, so it logs the server name and outcome (never the free-text message) and sends nothing to the editor. |
| `session/activationChanged` | Consumed | Muse 1.4.18: a resume recomposed the session's skill and plugin selection and it differs from the one the session recorded (a plugin uninstalled, a policy or settings change). The resume proceeded. The adapter has no ACP surface for the selection, so it logs the session, both digests, and each item as `kind:id=state` with the reason a selected item is unavailable. |
| `plugin/removed` | Consumed | Muse 1.4.25 reports that removing an installed plugin landed. The adapter logs the removal, refreshes the session's `skill/list` catalog and available commands, and re-reads `hook/list` when the client negotiated hooks. It keeps no plugin cache, so a client re-reads the opt-in `_session/plugins` view for the authoritative inventory. |

## Server-initiated requests

These are JSON-RPC requests rather than notifications. The adapter must reply
to them as well as bridge their payloads. Any other server-initiated request is
**unsupported pending protocol decision** and receives the typed MSP
`methodNotFound` error instead of a synthetic success.

| MSP request | Disposition | Response and ACP behavior |
| --- | --- | --- |
| `approval/request` | Mapped to ACP | Replies `{}` to acknowledge handling, then opens the same deny-safe `session/request_permission` flow as `approval/requested`. |
| `userInput/request` | Mapped to ACP | Replies `{}` to acknowledge handling, then opens or safely cancels the same elicitation flow as `userInput/requested`. |

## Client commands related to events

`turn/interrupt`, `turn/unqueue`, `approval/decide`, `userInput/answer`, `userInput/cancel`,
`userInput/clarify`, and `userInput/interrupt` are adapter-to-host commands.
`userInput/interrupt` settles a pending question the user already partly
answered: the adapter stages multi-question prompts one question per form and
holds each confirmed answer, so a stop or a decline of a later question
carries the answers to the host and stops the turn. They are not event rows
and are covered by request-schema conformance tests. The same holds for the
`goal/set`, `goal/edit`, `goal/pause`, `goal/resume`, and `goal/clear`
commands, which editors reach through the adapter's `/goal` slash command
rather than as raw ACP methods (a command that wakes a goal turn keeps its
prompt open until that turn's `turn/completed`), for `session/rename`, which editors reach
through `/rename <name>` (the adapter requests the 1.4.8 `sessionRename`
capability and answers `/rename` with the typed `capabilityRequired` when a
host that knows the name withholds it; hosts that predate the registry entry
keep serving the method without the grant), and for `workflow/childControl`,
which editors reach
through `/workflow-child skip|retry <childId>`. `workflow/pause` and
`workflow/resume` are reached through `/workflow pause|resume [<runId>]`: a
single live run may be implied, the ids come from the folded workflow items
and are never guessed, and a bare `/workflow` lists the live runs.

## History replay policy

When an editor reconnects, the adapter seeds the transcript from the served
history (`session/load`, `session/resume` with `replayFrom: {"type":
"start"}`, and `session/fork`; subagent drill-down follows the same rule for
the child transcript). Every history item — regardless of kind — funnels
through the same fold handlers as live events, so a card that renders live
replays with the same title, `_meta.muse`, and `itemKind` on every path, and
with the same content except where the note below says otherwise. Kinds that
stay silent live (for example `reminderChild` with reminders off) stay silent
on replay.

Replay is history, not traffic, so two side effects of the live handlers are
suppressed while a batch replays:

- A finished `userShell` or shell `toolCall` renders as a text card; it opens
  or closes no agent-owned terminal.
- A finished backgrounded `toolCall`, `userShell`, or `workflow` announces no
  Async Tasks entry. Reconciliation after replay (`reconcile_active_tasks`)
  owns the restored task inventory and announces still-active work exactly
  once; in-flight items replayed from history register as active so
  reconciliation never duplicates them.

Downgraded history (`history.mode != "inline"`) serves no items, so replay
simply does not run and the adapter logs the downgrade.
