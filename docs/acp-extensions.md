# ACP extension contract

This page is the client-facing contract for Muse-specific ACP extensions and
metadata. It covers both protocol versions. Standard ACP fields take precedence
whenever they can express the same fact.


## Negotiation

ACP v1 clients advertise capabilities under
`initialize.params.clientCapabilities`; ACP v2 clients use
`initialize.params.capabilities`. Muse-specific capability opt-ins use
`_meta.muse`.

| Capability | Direction | Meaning |
| --- | --- | --- |
| `_meta.muse.capabilities: ["computerUse"]` | Client to agent | Request the Muse computer-use host grants and `_session/computerUse`. |
| `_meta.muse.capabilities: ["hooks"]` | Client to agent | Enable `_session/hooks`. |
| `_meta.muse.capabilities: ["plugins"]` | Client to agent | Enable `_session/plugins`. |
| `_meta.muse.capabilities: ["readOutput"]` | Client to agent | Enable `_session/readOutput`. |
| `_meta.muse.capabilities: ["sideChat"]` | Client to agent | Enable `_session/sideChat`. |
| `_meta.muse.capabilities: ["userShell"]` | Client to agent | Allow `_session/userShell`; AIR `asyncTasks` and a host grant are also required. |
| `_meta.muse.computerUse: true` | Client to agent | Legacy boolean spelling accepted for computer use. |
| `_meta.steering.supported: true` | Agent to client | Advertises the `_session/steering` convention. |
| `_meta.steering.idleBehaviors: ["promptRequired"]` | Agent to client | Advertises that a steer sent with `idleBehavior: "promptRequired"` while no turn is running is returned as `promptRequired` instead of starting a turn. |
| `_meta.jetbrains.air` | Both | JetBrains AIR's extension, which the adapter follows as AIR specifies it. A client that declares `_meta.jetbrains.air` on `initialize` is AIR; its `version` (an integer of at least 1) and `capabilities` array enable each capability it lists. Only an AIR client gets AIR keys: the `initialize` response's top-level `_meta.jetbrains.air` (`version: 1` and the agent's capabilities `agentFileChangeReport`, `nativeSubagentSessions`, `asyncTasks`, `recommendedValue`) and, on ACP v1, the draft `agentCapabilities.sessionCapabilities.subagents`. |

ACP v1 clients also advertise standard compaction support with
`clientCapabilities.session.compaction: {}`. ACP v2 needs no compaction
capability.

The adapter speaks ACP through the official `agent-client-protocol` Rust SDK.
Every request is parsed into the negotiated version's schema type, so a
request that does not fit the schema is refused with `-32602` before Muse
sees it, and fields the schema does not define are ignored unless this page
names them. JSON-RPC batches are refused with one `-32600` and none of their
entries run.

On Muse 1.4.18+ `initialize` advertises `systemPrompt: {}` in the session
capabilities (ACP v1 `sessionCapabilities`, v2 `session`): `append` mode
only, text content only. The text becomes Muse's per-session developer
prompt; see the README's "System prompts". ACP v2 resumes that replay history
end the replay with `replay_complete`, and withhold it when Muse served only
part of the history.


## Extension methods

Extension method names begin with `_`. Unsupported methods return JSON-RPC
method-not-found; clients must negotiate the corresponding capability before
calling one.

| Method | Enabled by | Purpose and fallback |
| --- | --- | --- |
| `_session/steering` | `_meta.steering.supported` | Inject text into an exact turn. The ecosystem `session/inject` proposal remains the future standard. |
| `_session/readOutput` | `muse.capabilities: ["readOutput"]` | Read host-stored tool output by reference. |
| `_session/hooks` | `muse.capabilities: ["hooks"]` | Read installed hook handlers. |
| `_session/sideChat` | `muse.capabilities: ["sideChat"]` | Create a side session from a loaded session. |
| `_session/plugins` | `muse.capabilities: ["plugins"]` | Read installed plugin rows: the host's `plugin/list` result, verbatim, including Muse 1.4.23's experimental `origin` (`{marketplace}` or `{localPath}`) where the host can name it. |
| `_session/computerUse` | `muse.capabilities: ["computerUse"]` | Read or update computer-use setup and settings. |
| `_session/userShell` | `muse.capabilities: ["userShell"]` plus AIR `asyncTasks` and host grant | Run a shell command outside a turn. |
| `_session/async_task/stop` | AIR `asyncTasks` | Stop one background task: `{sessionId, asyncTaskId}` answers `{"stopped": true}` when Muse takes the stop, whose outcome then arrives as the task's state update, and `{"stopped": false}` for an unknown session or task, one already finished or stopping, or without the capability. Only a failed stop is an error. Without it, `session/cancel` maps to host stop-all behavior. The task updates are AIR's `async_task_spawned` (`asyncTaskId`, `name`, `taskType`, `description`, `showInTranscript`, `canStop`, `toolCallId`) and `async_task_state_update`; ACP v2 carries them as `_async_task_spawned` and `_async_task_state_update`. |
| `_session/hooks`, `_session/plugins`, and other reads | Their listed opt-ins | When unavailable, use ordinary prompt commands only where the README documents them; otherwise the surface stays absent. |

### Methods outside the schema

Each protocol version serves only the methods its schema defines, and every
Muse method starts with `_`, as ACP requires of extensions. Any other method
gets `-32601`, and as a notification it is ignored. So ACP v2 clients resume
with `session/resume` (with `replayFrom` to replay history; there is no
`session/load`) and log out with `auth/logout`; ACP v1 clients use
`authenticate` and `logout`. The model is set through the `model` config
option; the legacy unstable `session/set_model` is not served. Closing stdin
ends the session; there is no `shutdown` or `exit` method.

### ACP provider configuration is not supported

The adapter does not serve ACP's unstable provider-configuration methods
(`providers/list`, `providers/set`, and `providers/disable`) and does not
advertise the `providers` capability, so each call gets `-32601`.

Muse's session protocol gives the adapter nothing to map them onto. The pinned
stable schema (`tests/protocol/stable`, Muse 1.4.32) has no method that reads
or writes a provider endpoint. `providerId` appears only as a routing field,
on `session/start`, the model catalog, `session/setModel` selections, and the
model-change notifications. No member carries an API type or a base URL, and
the only `headers` member belongs to the streamable-HTTP MCP server config.
Muse's experimental schema bundle is not vendored here, so this finding covers
the stable surface only. Revisit it when a Muse release adds a method that
lists or sets a provider's endpoint
([#316](https://github.com/BrokkAi/muse-acp/issues/316)).

### Native subagents

A Muse subagent's child session is announced on its parent session and the
child's transcript is sent under the child's session id:

| Client | Updates on the parent |
| --- | --- |
| ACP v1 with `clientCapabilities.subagents: {}`, not AIR | The ACP subagents RFD's `subagent_update`: `sessionId` (the child), `title` (the agent path), `description` (the objective), `state` (`running` while the fold sees it run; then `idle` with `stopReason` `end_turn`, `error` or `cancelled`, or `unknown` when Muse lost track of the child), and `_meta.muse` provenance (`subagentId`, `depth`, `controlStatus`). `capabilities` stays unset, so the client may not mutate the child session. |
| ACP v2, not AIR | The same `subagent_update`; the RFD makes it a baseline v2 requirement that needs no capability. |
| JetBrains AIR with `clientCapabilities.subagents` or AIR `nativeSubagentSessions` | AIR's `subagent_spawned` (`subagentSessionId`, `name`, `task`, `capabilities: {}`, `_meta.muse`) and `subagent_state_update` (`completed`, `failed`, `cancelled`, `disconnected`), never `subagent_update`. A child ends at its first terminal state: nothing more is sent for it. When it runs again, the run is a new generation with its own session id, `<child>:generation:<n>` (from 2): a new `subagent_spawned`, its transcript under that id, and its own terminal state. A child's terminal state follows its transcript. ACP v2 carries both under AIR's v2 tag `_subagent_update`, with the same fields. |
| JetBrains AIR without either, and anything else | Synthesized `subagent` tool cards. |

With native subagents the extension requests `_subagent/sendMessage`,
`_subagent/followupTask`, `_subagent/interrupt`, `_subagent/stop`,
`_subagent/resume`, `_subagent/reopen`, `_subagent/close`, and
`_subagent/readResult` (`{sessionId, commandId, subagentId, ...}`) forward
to the Muse commands `subagent/<name>` when the child's lifecycle allows
them; without native subagents they are refused.


## Lifecycle request metadata

| Location | Direction | Shape and behavior |
| --- | --- | --- |
| `session/load` or `session/resume` `params._meta.muse.permissionProfile` | Client to agent | Non-empty host-catalog profile id. Forwarded to Muse `session/resume`; unknown/unavailable ids keep the host's typed `commandRejected`. `session/fork` never forwards it. |
| `session/load` or `session/resume` `params._meta.muse.modelId` | Client to agent | Non-empty Muse model id for Muse 1.4.14+ `session/resume.modelId`. It changes the model inside the retained provider and is forwarded on the MCP-conflict retry. Explicit null, empty, and non-string values fail locally with invalid params. |
| `session/load` or `session/resume` `params._meta.mspSessionId` | Client to agent | Legacy recovery id for a session stored under an adapter-generated ACP id. Omit for normal modern sessions. |
| `session/load`, `session/resume`, `session/new`, and `session/fork` result `_meta.mspSessionId` | Agent to client | The durable Muse session id. Modern ACP `sessionId` normally already equals it; this is primarily compatibility metadata. |
| `session/fork` request `_meta.jetbrains.air.fork` | Client to agent | AIR's fork point, `{version: 1, messageId, messageFingerprint?, messageOccurrence?}`: the fork keeps the history up to that agent message. It counts only with `version` 1 and a non-blank `messageId`; otherwise the whole session is forked. An id with a `:segment:<n>` suffix also matches the message without it. When no message has the id, a `sha256:<64 hex>` `messageFingerprint` of the message text picks the only match, or the `messageOccurrence`-th (1-based) of equal messages. A point that matches nothing fails with `-32602` before Muse forks. A fork replays no history, in either version: the client replays it with a later load or resume. |
| Prompt `_meta.jetbrains.air.agentFileChangeReportRequest` | Client to agent | `{version: 1, requestId}` requests one AIR file-change report for the turn, sent as a `session_info_update` before the prompt's answer: `status: "reported"` with the paths when the turn completed, else `status: "unavailable"` with `reason` `cancelled` or `providerError`. A malformed request and a repeated request id are ignored. |
| `_session/steering` `_meta.steering.idleBehavior` | Client to agent | `promptRequired`: when no turn is running, return `{"outcome":"promptRequired","reason":"noRunningTurn"}` instead of starting a turn, so the client can send the text as a prompt. Other values are rejected. |

`session/new` does not accept the Muse resume profile extension. Host
permission profiles are separate from ACP `approvalMode`.


## Lifecycle result metadata

| Location | Shape | Meaning |
| --- | --- | --- |
| `session/new`, `session/load`, `session/resume`, `session/fork` result `_meta.mspSessionId` | string | Compatibility id described above. |
| Fork result `_meta.muse.forkedFrom` | object | Host fork provenance. |
| `session/load` and `session/resume` result `_meta.muse.modelIdRefusal` | `{modelId, reason}` | Muse 1.4.15+: Muse refused the request's `_meta.muse.modelId` and kept the session's recorded model, which the model selector shows. `reason` is the host's display text, passed through verbatim; show it once. Absent when no model was requested or the host accepted it. |
| `session/load` and `session/resume` result `_meta.muse.blockedPrompt` | `{text}` | Muse 1.4.12+: the latest blocked main prompt, the exact submitted text, passed through verbatim. It is recall data: a client may refill its prompt box with `text`, and must not show it as history. The adapter never replays it as a message. Absent when nothing is blocked or on older hosts. |
| Side-chat result / attached side session `_meta.muse.sideFrom` | object | Host side-chat provenance. |
| ACP v1 `session/set_mode` result `_meta.muse.mode` | string | The approval mode Muse applied, which can differ from the requested one. The result is otherwise the schema's empty `SetSessionModeResponse`. |
| Config option `_meta.jetbrains.air.recommendedValue` | string | AIR's recommended model (the catalog default) and reasoning tier (the host's recommendation, else the model's default tier), always one of the selector's values. With it, the reasoning selector has no ambiguous "Muse default" row: while the session keeps Muse's default, the recommended tier is shown as current. An explicit choice stays current. |
| Auth method `_meta["terminal-auth"]` | `{label, command, args}` | Legacy terminal-auth description used with older editors. |


## Session information metadata

ACP `session_info_update` is the shared surface for live session facts.
In ACP v2, `_meta` patches by top-level key. Muse therefore publishes the
complete current `muse` object whenever any Muse member changes. Clients must
not deep-merge partial `muse` objects; they replace the stored `muse` value with
the value from the latest frame.

| Key | Shape | Meaning |
| --- | --- | --- |
| `_meta.goal` | object or `null` | Provider-neutral goal display state. `null` is an authoritative clear. Muse 1.4.11+ goals carry `createdAtMs` and `updatedAtMs` (epoch milliseconds) verbatim from the durable goal row; a goal whose producer never recorded them omits them, never reporting zero. |
| `_meta.muse.branch` | object or `null` | Branch/VCS/workspace observation from the host. |
| `_meta.muse.status` | string | Host session status: `notLoaded`, `idle`, `running`, Muse 1.4.18's `needsInput` (the session waits for an approval or an answer), or `unknown` for a newer value. ACP v2 also receives standard `state_update`, with `needsInput` as `requires_action`. |
| `_meta.muse.attention` | array of strings | Known host attention flags. Unknown flags are ignored. |
| `_meta.muse.needsInputReasons` | array of strings | Muse 1.4.18+: why the session needs its user (`approvalPending`, `inputPending`, or a newer value, verbatim), present while `status` is `needsInput`. Also on `session/list` rows. A status event without it clears it; a lifecycle row that omits it retains it. |
| `_meta.muse.nameOrigin` | `automatic` or `custom` | Proven title origin. Unknown origins are omitted. |
| `_meta.muse.generatedName` | string or `null` | Host-generated short title. `null` withdraws a previously published value. |
| `_meta.muse.sideFrom` | object | Side-chat parent provenance. |
| `_meta.muse.forkedFrom` | object | Fork provenance. |
| `_meta.muse.resumedByClient` | object | Muse 1.4.14+: the `{name,version}` provenance of the connection whose wire resume most recently loaded the session. Absence retains the known fact; explicit null clears it. |
| `_meta.muse.probeDegradedReason` | string | Muse 1.4.15+: why the workspace status probe produced no fresh reading (`skippedUntrusted`, `skippedSandboxUnavailable`, `probeFailed`, or a newer value, passed through verbatim). Also on `session/list` rows. A lifecycle row that omits it retains it and explicit null clears it; a streamed list row that omits it clears it. |
| `_meta.muse.spawnedBy` | object | Muse 1.4.14+: `{parentSessionId,project?,thread?}` naming the exact session that opened this one. Provenance only; absence retains and null clears. |
| `_meta.muse.approvalReviewing` | array or `null` | Native reviewer activity rows. `null` clears the prior rows when none remain. |
| `_meta.muse.foregroundCompleted` | object or `null` | `turnId` and `blockingAgents` while foreground work is done but background checks hold the prompt open. `null` clears the hint at the terminal. |
| `_meta.muse.modelRetry` | object or `null` | Current model-attempt backoff details. `null` clears the hint when Muse 1.4.15+ reports the retried attempt starting (`turn/modelAttemptStarted`), or at the turn terminal. |
| `_meta.muse.subscriptionUsage` | object or `null` | Host subscription observation, separate from billing and ACP context usage. `null` clears a prior value. The legacy `_meta.museSubscriptionUsage` alias is also emitted. |

The complete `muse` object can contain any combination of the keys above.
`session/list` rows carry the same retained `_meta.muse` snapshot, including
branch, attention, and Muse 1.4.14 provenance. List rows are pull-only
snapshots, not patch targets. The read-only sizing and live drive-holder facts
(`itemCount`, `logBytes`, `driveHolder`) are intentionally not exposed.


## Commands, messages, and tool cards

Standard ACP fields carry standard meaning:

- session title: `session_info_update.title`
- available-command selector: `availableCommands[].name`
- tool identity: `ToolCall.name`
- display title: `ToolCall.title`
- tool category and lifecycle: `ToolCall.kind` and `ToolCall.status`
- invocation input: `ToolCall.rawInput`
- streamed tool output on ACP v2: each `item/delta` on a tool or shell card's
  `output` field is appended with `tool_call_content_chunk`, up to the
  adapter's display budget (`MUSE_TOOL_OUTPUT_LIMIT`); the completion still
  replaces the card's whole content with the bounded final output, so the
  result matches a replacement alone. ACP v1 cards show output at completion
- shell output on ACP v2: a `bash` (or `shell`) tool call or user shell that
  runs gets an agent-owned terminal `term-<itemId>`. The card's content becomes
  a `terminal` reference; `terminal_update` carries the command (and `cwd`
  only for an explicit absolute-resolvable `workdir`), streamed output
  arrives as base64 `terminal_output_chunk` within the display budget, and the
  final `terminal_update` replaces the output with the bounded final text and
  sets `exitStatus`: a user shell's `exitCode`, with its signal number under
  `exitStatus._meta.muse.exitSignal` because Muse never names signals; a shell
  tool call records no exit code, so its exit status is empty. A call refused
  or cancelled before it ran keeps its text card
- file edits on ACP v2: a `diff` content item after the card's text output,
  built from the host's stored patch (`patchRef`, `kind: "tool_patch"`, read
  through `item/readOutput` when the call completes). `changes` lists each
  file as `modify`, or as `add` when a whole-file write (`write_file`,
  `create_file`) replaced no prior lines; `patch` is `git_patch` text with
  absolute paths. Muse's stored patch records neither file modes nor a
  missing final newline, so the patch carries no mode lines or
  `\ No newline at end of file` markers, and rewriting an existing empty file
  reads as an add. Calls without a stored patch, history replays, and ACP v1
  (whose `oldText`/`newText` need whole-file contents the patch does not
  hold) keep the text card
- follow-along file locations: `ToolCall.locations`, as absolute paths taken
  only from the explicit path arguments of Muse's file tools (`read_file`,
  `write_file`, `edit_file`, and the older single-path and move tools);
  shell, search, MCP, and unknown tools carry none
- context usage and cost: `usage_update.used`, `.size`, and `.cost`

Muse adds only facts with no standard ACP field:

| Location | Muse metadata |
| --- | --- |
| Skill command | `_meta.muse.title`: declared or host display name. The command's `name` remains the selector. |
| Agent-message update | `_meta.muse.messagePhase`: `commentary` or `finalAnswer`. |
| Agent-message update | `_meta.muse.cutOff: true` plus `_meta.muse.itemId` when the host committed a partial reply after a provider-stream failure. |
| Agent-message update | `_meta.muse.wakeSourceDescriptions`: Muse 1.4.14+ ordered Monitor source descriptions for a wake turn's first answer. The text is unchanged. |
| Tool/host card | `_meta.muse.itemId`, `outputRef`, `patchRef`, `patchSummary`, and `truncated`. |
| Tool card | `_meta.muse.workId`: Muse 1.4.13+ ManagedBash Work ID, also present on the live AIR `async_task_spawned` update when the call registers one. It is a join key; the AIR `asyncTaskId` keeps its existing derivation. |
| Tool card | `_meta.muse.replayHint: {afterItemId,rowKinds}` on a Muse 1.4.13+ monitor call. The row waits for `afterItemId` when it is still ahead, and `rowKinds` is passed verbatim as an open vocabulary. |
| Tool card | `_meta.muse.backgroundTarget: {toolCallId, backgroundRequested, foregroundWaitActive, manualReleaseAdmissible}` (Muse 1.4.15+), verbatim, while the call is a live background candidate. When the host stops sending it the card sends `backgroundTarget: null` once. |
| Tool card | `_meta.muse.bashTitle` (Muse 1.4.18+): a managed Bash call's Bash Title, the model's description of the command. It is also the card title unless the host sent a `displayLabel`; the command stays in `rawInput` and, on ACP v2, the terminal. |
| Tool card | `_meta.muse.held` and `heldFor` (Muse 1.4.14+) while a call is held before execution. Non-terminal held calls use ACP status `pending` and a visible waiting title suffix; release sends `held:false` and `heldFor:null`. |
| Unknown or synthetic host item | `_meta.muse.itemKind`. |
| Earlier-history card (Muse 1.4.14+) | `_meta.muse.itemKind: "earlierHistory"` plus the complete `_meta.muse.earlierHistory: {messages}`. The card shows only known `user` and `assistant` roles as role-labelled stored transcript text; it never pretends they are new turns. |
| Monitor card | `_meta.muse.monitorId`, `monitorDescription`, and `truncated`. On Muse 1.4.11+, `monitorInbox: {pending, drained, voided}` counts the monitor's inbox items: admitted and not yet settled, drained to the agent, and voided by a missed wake (a drain and a void of one item settle latest-wins on their recorded stamps). |
| Subagent card | `_meta.muse.parentSubagentId` (Muse 1.4.15+): the subagent whose own session spawned this nested child, verbatim; absent for a direct child. |
| Subagent card | `_meta.muse.subagent: {subagentId, childSessionId, controlStatus, depth, drained, superseded}`. `drained: true` (Muse 1.4.11+) is the host's fact that the parent consumed the result; it is absent until then and never cleared. The card text also says "Delivered to the parent agent." unless the child has a subagent result card (Muse 1.4.15+), which then stands for the consumed result; a card that already said it is updated once without the line when the child's first result card arrives. `superseded: true` (Muse 1.4.18+) says a newer attempt started after the shown result, also stated in the card text; the child's state then follows `controlStatus`. |
| Workflow card | `_meta.muse.workflow: {workflowRunId, entryId, scriptId, triggerSource, paused, resumeFromRunId}`. |
| Hook card | `_meta.muse.hookRun: {hookKey, event, runStatus, reason, handlerKind, enabled}`. |
| User-shell card | `_meta.muse.userShell: {exitCode, exitSignal}`. |
| Reminder card | `_meta.muse.reminderChild: {reminderAgentId, generationId, taskId, childSessionId, childSessionLogPath}`. |
| Background-check card | `_meta.muse.turnId` and `blockingAgents`. |
| Damaged session-log range card (Muse 1.4.11+) | `_meta.muse.damagedRange: {missingRecords, unreadableLines, readableBeforeAt, readableAfterAt, lastGoodTurnId}`, verbatim. `lastGoodTurnId` is the safe fork cut. |
| Computer-use permission request (Muse 1.4.12+) | `toolCall._meta.muse.cuaCardFacts: {browser, page, windowTitle, data, steps}`, verbatim, for editors that render the card natively. The same facts are always shown as the request's text `content`: on a Muse 1.4.23 browser card, `Browser: <name>` and one sentence per notice the host flags (`firstUse`: Computer Use has not used this browser on this Mac before and will act signed in as you; `windowConsent`: it will open its own window in this browser and bring the browser to the front, asked once per session), then the page host (with its `xn--` form when it differs), the window title, each data row as `Data: …`, and each step as `Step N: <action> <roleWord> <label> — <effect>`. Muse 1.4.13's `data` rows name the data the call would send, worded from the host's mask and never with the value, which the schema does not send: a known `secretKind` is worded (a GitHub token) and given its mask (`ghp_…3f9a`, `password=… (12 chars)`, or the length alone), while `other` and any unknown `kind` or `secretKind` degrade to a generic row (`Data: a secret`, `Data: a value`) rather than being dropped. A card with data offers only one-shot choices, which the adapter's deny-safe set already is. The browser name, window title, labels, chords, and masks are host display text or the app's own data, so in the content each is one sanitized line of at most 200 characters inside a Markdown code span (the fence is longer than any backtick run in the text), so no link, autolink, image, or markup can form; the verbatim metadata is unsanitized. |
| Computer Use takeover permission request (Muse 1.4.15+) | `toolCall._meta.muse.holder: {sessionLabel, acquiredAt, lastActivityAt}`, verbatim. The title is `Take over Computer Use from <session label>` and the content says when that session took and last used Computer Use, with the label as a code span. The host's choices (Take over, Keep) are unchanged. |
| Permission request (Muse 1.4.14+) | `toolCall._meta.muse.reviewerReason`: bounded host reviewer-escalation reason, verbatim. It is also shown as one sanitized `Reviewer concern:` line whose reason is literal code-span content. It is a display hint only and never changes the title or choices. |
| Background-command completion card (Muse 1.4.12+) | `_meta.muse.backgroundTerminalCompletion: {command, output, outputTruncated, terminalStatus, toolCallId}`, verbatim, beside `_meta.muse.itemKind`. `toolCallId` is the backgrounded call's card id. Muse 1.4.15 adds optional `exitCode` and `reason`, also shown as `Exit code N` and `Reason: …` lines. |
| System notice card (Muse 1.4.15+) | `_meta.muse.itemKind: "systemNotice"` plus `_meta.muse.systemNotice: {origin, severity, kind, subject}` with only the members the host sent, verbatim. A notice from a known origin (`monitor`, `skillsStartup`, `scheduledFire`, `incompleteGeneration`, `hook`, `workflowCheckpoint`, `continuedChildTools`) is titled from the first line of its `text`; an absent or unknown origin uses `fallbackText`, then `text`. Either title keeps the `Warning:` or `Error:` prefix, and the full text is the content. |
| Peer message card (Muse 1.4.15+) | `_meta.muse.itemKind: "peerMessage"` plus `_meta.muse.peerMessage: {senderLabel, senderSessionId, remote, body}`, verbatim. Titled `Message from <sender>`; the body is the content. |
| Subagent input card (Muse 1.4.15+) | `_meta.muse.itemKind: "subagentInput"` plus `_meta.muse.subagentInput: {inputPhase, deliveredBeforeTurnEnd, subagentId}` (members the host sent). Titled `Input queued for <agent>` or `Input delivered to <agent>`; `<agent>` is the observed child's `role`, else its `agentPath`, then the item's own `agentPath`, its `subagentId`, and `a subagent`. An unknown phase renders no card. |
| Subagent result card (Muse 1.4.15+) | `_meta.muse.itemKind: "subagentResult"` plus `_meta.muse.subagentResult: {resultStatus, subagentId}`. Titled `Result from <agent>`, with `(completed)`, `(failed)`, or `(cancelled)` when known; `<agent>` follows the subagent input rule. An unknown status is omitted. Each card stands for one consumed result, so the child's subagent card drops its delivered line and keeps `drained` in `_meta`. |
| Background-task receipt card (Muse 1.4.18+) | `_meta.muse.itemKind: "bodyCompletion"` plus `_meta.muse.bodyCompletion: {status, resultSummary, correlation, receipt, originCallId}`, verbatim, and `_meta.muse.taskId` when the host sent one. `originCallId` is the backgrounded call's card id. Titled `Background task finished` (or `failed`, `was cancelled`, `timed out`, `was rejected`), with the result summary as content and a line when Muse could not link the result to its call (`correlation: "unresolved"`). |
| Scheduled-fire card (Muse 1.4.11+) | `_meta.muse.scheduledFire: {jobId, deliveryNumber, scheduledFireAtMs, nextFireAtMs}`, verbatim epochs in milliseconds. |

### Notices

One-shot messages that need no clearing and are not session history use the
standard `notice` update: always on ACP v2, and on ACP v1 only after
`clientCapabilities.session.notices: {}`; otherwise the same text arrives as
agent text. Today that is the note that Muse declined to retract a submitted
message (`severity: "info"`). Persistent hints (`modelRetry`,
`foregroundCompleted`, `approvalReviewing`) stay in clearable
`session_info_update._meta.muse` rows, because a notice cannot be cleared.
Auto-review denials, the deny-safe permission fallback, and a rejected
approval decision stay in the transcript: they explain why an action did not
happen, and an ACP v2 client may ignore notices.

`_meta.muse.truncated` has either `{source: "host"}` or the adapter truncation
facts `{source, originalChars, retainedChars, headChars, tailChars}`.


## Context compaction

ACP compaction is a standard session-update entity:

| Protocol | Behavior |
| --- | --- |
| ACP v2 | Always uses standard `compaction_update`. |
| ACP v1 with `clientCapabilities.session.compaction: {}` | Uses standard `compaction_update`. |
| ACP v1 without the capability | Uses a legacy think-kind tool card with `_meta.contextCompaction: {version: 1}`. |

The standard update uses the Muse item id as `compactionId` and maps the host
operation to `in_progress`, `completed`, `failed`, or `cancelled`. Muse exposes
no user-visible retained summary on this event, so `summary` is omitted rather
than synthesized. An unknown future compaction status is sent as the open
extension status `_museUnknown`; it is never guessed to be success or failure.
`outcome: "noop"` uses `_museNoop` rather than claiming that context was
compacted.

Host provenance rides
`_meta.muse.contextCompaction: {version, status?, outcome?, reason?, trigger?,
strategyId?, summarizedThrough?, tokensBefore?, tokensAfter?}`.


## Error data

A host refusal that reaches the editor keeps Muse's typed data where the
adapter forwards it (`commandRejected`, `capabilityRequired`, and similar
kinds). On Muse 1.4.11+, an error that carries a complete recovery
observation also has `data.recoveryObservation` with the construction's
`constructionId`, `sessionId`, `requestedMode`, `effectiveMode`,
`effectiveSource`, and `qualification`, verbatim. It describes whether
recovery was available for that construction; it is never an acceptance
receipt for the failed request. An incomplete observation is dropped.

A live failed `turn/completed` error with Muse 1.4.14
`requestDenied: true` adds a plain `The provider refused this request`
sentence to the editor-facing failure text. Absence is not an assertion that
the provider accepted the request, so no inverse sentence is emitted.


## Usage metadata

ACP context occupancy and cumulative cost use standard `usage_update.used`,
`.size`, and `.cost`.

| Location | Key and meaning |
| --- | --- |
| `usage_update._meta.muse.cumulative` | Counted-once prompt/output/total/cache totals. |
| `usage_update._meta.muse.pressure` | Host context-pressure label. |
| `usage_update._meta.muse.subscriptionUsage` | Host subscription observation. |
| `usage_update.cost._meta.muse` | Cost provenance: host-reported versus adapter catalog estimate, partial and billing flags. |
| Prompt-result `usage._meta` | `muse.modelCalls`, optional `apiDurationMs`, and per-model `modelUsage`; `mjolnir.dev/usage-scope: "turn"` is a compatibility discriminator. |

The older top-level `museCumulative`, `musePressure`, and
`museSubscriptionUsage` spellings remain compatibility aliases in the same
frames. New clients should use the nested `muse` members.


## Standard mapping status

| Muse concept | Standard ACP surface | Remaining extension |
| --- | --- | --- |
| Session title and generated title | `session_info_update.title` | `generatedName`, `nameOrigin` |
| Session activity | ACP v2 `state_update` | host `status` and `attention` details |
| Tool identity and display | `ToolCall.name`, `.title`, `.kind`, `.status`, `.rawInput` | host item references and synthetic-card provenance |
| Context and cost | `usage_update.used`, `.size`, `.cost` | cumulative/subscription details |
| Compaction | `compaction_update` with negotiated v1 fallback | legacy v1 tool card and host provenance |
| Permission requests | `session/request_permission` | `approvalReviewing` activity rows |
| User questions | `elicitation/create` when negotiated, with titled fields and choices | option previews in a choice's `_meta.muse.preview` (`{content, format}`) |
| Turn steering | No stable standard method yet | `_session/steering` |
| Goals and branch | No standard session method/field | `_meta.goal`, `_meta.muse.branch` |
