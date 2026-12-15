#!/usr/bin/env python3
"""Fake `muse serve` MSP host for the committed ACP integration test.

Speaks just enough MSP JSON-RPC (line-delimited, over stdin/stdout) for the
adapter handshake, then plays one scripted scenario per run. FAKE_SCENARIO
selects the script; FAKE_MODE sets the folded host approval mode
(default promptUnmatched); FAKE_LOG (optional) records received methods.

Scenarios (TURN_N = incrementing turn id per turn/start):
  happy        agentMessage completion, then turn/completed(completed)
  failed       no message, then turn/completed(failed)
  tool         toolCall completion with result text, then completed
  tool_display_label toolCall active->done plus a failed neutral card, then
               completed; titles come from Item.displayLabel
  file_changes successful native file tools, including a replayed completion
  file_changes_ambiguous a shell tool whose writes cannot be inferred safely
  approval     approval/requested notification (two choices), then completed
  approval_reviewing_then_requested native review activity, then the released
               approval request and completed
  approval_reviewing_then_resolved native review activity, then a terminal
               resolution without a permission request
  approval_reviewing_hold native review activity only; no decision request
  approval_reviewing_child_identity parent and child reviews reuse ap-1
  approval_req approval/request server-initiated REQUEST (no notification)
  approval_hang stays pending after the approval so client decisions can be tested
  approval_resolved_elsewhere approval/requested, then approval/resolved by policy
  child_approval_resolved a child-stream approval, then approval/resolved on the child
  child_then_parent_approval a child ap-1 is resolved, then the parent asks
               for its own ap-1 with the same requirement
  parent_resolved_beside_child a child ap-1 is displayed, then the parent's
               ap-1 resolves
  resolved_ghost listPending returns a resolved approval plus a genuine one;
               view/page carries the durable approval/resolved for the ghost.
               FAKE_GHOST_PAGES=N puts it on the Nth backward page;
               FAKE_GHOST_REISSUE=1 keeps listPending empty and has the next
               prompt reissue both approvals instead
  question_settled_elsewhere userInput/requested, then userInput/settled by another actor
  questions    userInput/requested with options, then completed
  questions_multiple userInput/requested with multiple-selection options
  questions_resume reissue a pending question after both attach and usage backfill
  questions_partial two-question ask whose turn waits for userInput/interrupt
               (FAKE_QUESTION_SHAPE=pair)
  queued       1st turn/start: silence; 2nd: completed(TURN_1), completed(TURN_2)
  cancel_request 1st turn runs; later turns queue until one is reclaimed
  unqueued     turn/unqueued for the turn (never runs)
  retracted    turn/retracted for the turn (no completion follows)
  retract_then_completed retract, then a late turn/completed (settle once)
  declined_retract_then_completed declined retract, then the normal reply and
               terminal; the submission stood but the interrupt still ran
  declined_retract_after_completed terminal first, then the declined retract
               (the live 1.4.10 order after committed output)
  declined_retract_quiet declined retract only, for steering and second Stop
  retry_then_completed turn/retryScheduled, then a normal completion
  model_retry_then_completed turn/modelRetryScheduled (unknown errorKind, no
               httpStatus/system), then a normal completion
  model_attempt_after_retry turn/modelAttemptStarted, a model retry, then
               the attempt start that ends its backoff (Muse 1.4.15)
  foreground_then_completed turn/foregroundCompleted (background checks hold
                        the turn open), then a normal completion
  message_phase commentary then unknown-phase agentMessage completions,
                        then a normal completion
  foreground_then_retracted turn/foregroundCompleted, then turn/retracted
  deferred_launch_error queued admission followed by a launchError terminal
  quiet        turn/start answers only; nothing follows (for close/cancel)
  subagent_control live native child; FAKE_SUBAGENT_CONTROL_STATUS selects its state
  subagent_child_approval child approval without displayable choices
  host_exit_classified exit after a turn/start ack with FAKE_HOST_EXIT_CODE
  host_exit_before_ack exit before a turn/start admission response
  host_exit_relaunch_unavailable first exit is retryable, replacement exits 5
  host_crash_loop every generation crashes (exit 1) right after it is usable
  support_exit stdin-free serve probe writes stderr and exits with a code
  workflow_control live workflow; workflow/cancel emits the later item/turn
               views, workflow/pause folds paused, workflow/resume launches
               the resumed run
  skills_changed skill/list changes after a skill/changed notification
               (FAKE_SKILL_REFRESH_FAILS=1: the re-read has no skills array)
  skill_not_found skill/list still lists `stale`; turn/start rejects it
  skill_control skill/setActivation writes and skill/import receipts
  skill_titles skill/list rows with and without a declared 1.4.8 `title`,
               plus one with an empty description
  side_chat    session/sideChat opens a side session with sideFrom provenance
  task_list_seed task/list seeds async tasks after a resume whose history is
               empty (skipping a 1.4.12 foreground row); the item terminal
               then settles the seeded task
  plugin_control plugin/list rows, plugin/removed refresh, and the
               install/remove/marketplace receipts; FAKE_PLUGIN_REMOVE_ERROR=gate
               or missing refuses removal with the corresponding typed body
  media_upload media/upload chunks reassemble into the video store
  async_task_stop       background task then a targeted task/stop terminal
  async_task_stop_all   background tasks then task/stopAll terminals
  hook_run     a hookRun item around the turn; hook/list serves the inventory
  recap        recap/request settles with a completed summary
  recap_pending recap/request is accepted and never settles (for cancels)
  recap_failed recap/request settles failed(providerFailed)
  recap_timeout recap/request settles timedOut
  recap_noop   recap/request acks noop, off-schema, and never settles
  load         session/resume serves inline history (for session/load replay)
  resume_active session/resume reports a running turn (for steering reattach)
  async_resume session/resume reports running background work
  catalog_grows model/list expands after the first snapshot
  catalog_refresh_failure valid catalog, malformed response, RPC error, empty catalog
  usage_turn   two model legs from two models plus a replayed leg, one turn
  usage_turn_cancelled one model leg, then a cancelled terminal
  usage_gap    view/gap refill page overlapping a live completion
  gap_after_next view/gap flushed after `next` (real host order); two-page refill
  gap_ephemeral_next the gap's `next` is an item/delta, so paging runs past it
  gap_cursor_cycle view/page answers with a nextCursor loop
  usage_rates_dropped priced catalog, then a refresh whose model has no cost
  usage_rates_empty   ... then a refresh returning models: []
  usage_rates_invalid ... then a refresh whose rates do not parse
  usage_rates_failure ... then a FAILED refresh (rates must survive)
  usage_resume session/resume serves an anchoredSnapshot carrying usage
  reasoning_resume session/resume restores a standing reasoning default
  reasoning_legacy rejects the 1.3.0 session-default method
  usage_snapshot_null snapshot whose contextUsage is null (the common shape)
  usage_inline inline by default; the explicit snapshot rung carries usage
  usage_inline_nosnapshot every rung downgrades; only the durable page has
               totals, and contextUsage is never durable (as on the real host)
  session_list_stream grants sessionListStream and emits row replace events,
               then a schema-shaped session/closed unload after session/list
  session_list_stream_denied sends the notification without granting the capability
  session_list_pagination returns a second page when its cursor is forwarded
  status_flags   session/statusChanged status, attention, open-enum, and null
                 viewCursor handling
  needs_input_status Muse 1.4.18's experimental needsInput status with its
                 needsInputReasons, then a running event that clears them
  session_metadata host-authored title candidates, branch/attention metadata,
                   and a live session/nameChanged notification
  session_list_workspace_filter return no host sessions for an unmatched root
  session_list_pagination two-page session/list response keyed by its cursor
  view_subscribe_gap session/resume requires explicit cursor replay; the host
               sends the replayed item twice to verify adapter deduplication
  view_health     emits an unavailable live-view health notification
  subscription_usage  usage/read returns the host snapshot and usage/changed
                      sends a changed subscription observation
  subscription_first_observation  usage/read is absent before the first
                                  usage/changed notification
  rename_live  session/nameChanged updates a connected session
  rename_resume Session.name changes between start and resume
  rename_snapshot SnapshotState.name is the only name on resume
  rename_clear  resume reports a null name and must clear a stale title
  rename_list   session/list exposes the authoritative session name
  name_origin  Session.nameOrigin is automatic at start and custom (with a
               new name) on resume; one prompt folds custom, an unknown
               future origin, no origin, then an origin-only re-fold
  generated_name Session.generatedName is restored from the start snapshot,
               then live nameChanged frames replace it and clear it; list
               rows carry only the canonical name
  monitor_feed  monitorFeed items stream into one card keyed by monitorId,
                sanitize the model-controlled description, and honor
                host truncation
  tool_stored_output tool result with outputRef/patchRef metadata
  tool_output_unavailable outputRef exists but item/readOutput fails
  close_stdin  closes the host's stdin after initialization, then exits
  stdout_close_stays_alive closes stdout but keeps the child alive briefly
  stderr_flood writes enough stderr to require a concurrent drain
  goal_wake    an idle goal/set|edit|resume wakes a goal turn that answers
               and completes (the ack names the fresh turn)
  goal_wake_hang the woken goal turn runs until turn/interrupt, which pauses
               the goal; a later wake verb names it as the busy turn
  goal_continuation the woken goal turn completes, then the host starts its
               own follow-up turn that runs until turn/interrupt
  mcp_oauth_completed an experimental mcpServer/oauthLoginCompleted from
               another client's login flow follows the session/start ack

Host identity (every scenario): FAKE_SERVER_VERSION sets serverInfo.version
(default 0.0.0-fixture, which no version gate accepts), and
FAKE_SESSION_DURABILITY sets sessionDurability (absent by default, which MSP
reads as durable). FAKE_SANDBOX_AVAILABILITY and FAKE_SANDBOX_UNAVAILABLE_REASON
set the 1.4.7 sandboxAvailability and sandboxUnavailableReason facts verbatim
(both absent by default, like a host before 1.4.7); either may carry a value
outside the published vocabulary.

Session delete: `session/delete` acks, then reports `session/deleteCompleted`.
FAKE_DELETE_OUTCOME=failed sends a failed terminal with FAKE_DELETE_REASON
(default ownershipUnavailable) and FAKE_DELETE_PHYSICAL (default none);
FAKE_DELETE_REJECT=session_deleted|runtime_busy|sessionNotFound rejects at
admission; FAKE_DELETE_DELAY_MS delays the terminal; FAKE_DELETE_EXIT=1 exits
after the ack instead of reporting. A completed delete hides the id from later
session/list results. FAKE_LIST_NULL_ROOT=1 adds a row without a workspace
root; FAKE_LIST_REJECT_CURSOR=1 rejects a paged session/list with invalid
params.

Feedback: `feedback/submit` is granted when `feedback` is requested unless
FAKE_NO_FEEDBACK=1 (which makes the method fail with capabilityRequired).
FAKE_FEEDBACK_OUTCOME selects the result outcome (default uploaded);
FAKE_FEEDBACK_NOTES=1 adds sessionNote and localTracingNote;
FAKE_FEEDBACK_HOST_ERROR=1 fails the method with an internal error.

Session rename: `sessionRename` is granted when requested unless
FAKE_NO_SESSION_RENAME=1. Unlike the enforced grants above, the withheld
grant still answers `session/rename` (status accepted), matching the live
1.4.8 host, which registers the capability but does not enforce it; that
leaves the adapter's own gate as the only thing between a withheld grant and
a silent rename. FAKE_SERVER_VERSION decides whether that gate applies: a
1.4.8+ version withholds the capability, while an older version merely
ignores the unknown name and the adapter keeps driving `session/rename`.

FAKE_RENAME_NAMING_UNAVAILABLE=N rejects the first N `session/rename`
requests with the live non-retryable `commandRejected` reason
`naming_unavailable` (#471, #508); later ones succeed. Each rejected request
is also logged to FAKE_INPUT, so a test can count the attempts.

Computer use: `computerUseSetup` and `computerUseHostSetup` are granted
independently when requested. FAKE_NO_COMPUTER_USE=1 withholds the
per-session grant; FAKE_NO_COMPUTER_USE_HOST=1 withholds the host grant.
`computerUseSetup/read` and `/start` answer a session state when sessionId is
present and a host state when it is omitted. `computerUseSetup/check` answers
the host state and emits a sessionless `computerUseSetup/changed`.
FAKE_CUA_HOST_BUSY=1 rejects check with commandRejected runtime_busy.

Session MCP (every scenario): `sessionMcp` is granted when requested unless
FAKE_NO_SESSION_MCP=1. As on the live host, a non-empty config.mcpServers
without the grant fails with capabilityRequired. FAKE_MCP_CONFLICT=1 rejects
the first session/resume that carries a non-empty config.mcpServers with the
live `session_configuration_conflict` error.

Editor tool approvals: FAKE_APPROVAL_SUBJECT=editor-terminal makes the
approval an `mcp__editor__run_in_terminal` call with rawArgs. The scenarios
`editor_approval_updated` (approval/reviewing with rawArgs, then an
approval/updated without them) and `editor_approval_late_args`
(approval/updated without rawArgs, then approval/requested with them) leave
the turn open.

Resumed background completion: with `async_resume`,
FAKE_RESUME_BG_COMPLETION=1 puts a Muse 1.4.12 backgroundTerminalCompletion
for the still-running `call-bg-resumed` first in the resumed history.

Blocked-prompt recall: FAKE_BLOCKED_PROMPT=<text> adds Muse 1.4.12
`blockedPrompt: {text}` to every session/resume result.

Computer-use approvals: FAKE_APPROVAL_SUBJECT=computer-use adds Muse 1.4.12
`cuaCardFacts` (page, window title with Markdown link syntax, one labeled
step) to the approval. FAKE_APPROVAL_SUBJECT=computer-use-browser sends a
Muse 1.4.23 browser card: `cuaCardFacts.browser` with both notices.

Turn steering: `turn/steer` echoes `expectedTurnId` by default.
FAKE_STEER_ABSORB_TURN=<id> answers with that turn instead, the way a host
that finds the expected turn gone can steer into the turn it is running now
rather than refusing the request.

Drive handover (Muse 1.4.14 shared daemon): `drive_taken` and `drive_busy`
start with another client holding the session's drive, so `turn/start` and
`turn/steer` are refused `sessionInUse` until `session/requestDrive` is
granted (`drive_taken`) or answered `busy` with holder `tbh_tui`
(`drive_busy`). With FAKE_DRIVE_LOST_AFTER_TURN=1, any scenario hands the
drive to `tbh_tui` once the first turn is admitted, the way Muse's app takes
a running session, and `session/requestDrive` grants it back. Each move is
broadcast as `session/driveChanged`. FAKE_REQUEST_DRIVE_ERROR=1 answers
`session/requestDrive` with `methodNotFound`, as a host without it would.

Editor file tools: `editor_bridge` records the adapter's `editor` server from
session/start or session/resume config.mcpServers and, on turn/start, plays
Muse's MCP client against it from a thread: initialize, the initialized
notification, tools/list, then one tools/call per FAKE_BRIDGE_CALLS entry
({name, arguments, noCallId?}), each between item/started and item/completed
for `mcp__editor__<name>`, then turn/completed. FAKE_BRIDGE_PROBE=1 also
sends requests without the token, with a wrong token, with an Origin
header, and a GET. Every exchange and each start/resume config is appended
to FAKE_BRIDGE_LOG as one JSON line. Without an `editor` server the turn
answers "no editor server".

Log flood (fixture self-test): FAKE_LOG_FLOOD=N speaks no MSP. The process
prints `ready`, waits for one stdin line, then appends N lines
`<FAKE_FLOOD_TAG>-<i>` to FAKE_LOG, so a test can start several at once.
With FAKE_FLOOD_SYNC_EVERY=K it prints `sync` and waits for another stdin
line every K lines, so the test can restart all writers together and recreate
the t=0 contention the Windows seek-then-write race needs.
"""
import base64
import json
import os
import sys
import threading
import time

FP = "sha256:03312c213efd14277a0e0a102f70adeae497a469ca4edf7242f479953ed758b7"
SCHEMA = {"fingerprint": FP, "version": 1}
MSP_SID = os.environ.get("FAKE_SESSION_ID", "msp-sess-1")
SCENARIO = os.environ.get("FAKE_SCENARIO", "happy")
MODE = os.environ.get("FAKE_MODE", "promptUnmatched")
# The adapter launches a third, memory-only host for auto-review. It mints a
# distinct reviewer session per session/start and answers each review turn
# with scripted JSON.
REVIEW_HOST = "--no-session-log" in sys.argv
REVIEW_SESSIONS = [0]
# When set, session/setApprovalMode folds to this mode instead of echoing the
# request, modelling a host that downgrades or pins the effective mode.
FOLDED_MODE = os.environ.get("FAKE_FOLDED_MODE", "")
LOG = os.environ.get("FAKE_LOG", "")
TURNS = [0]
# The turn a `questions_partial` prompt belongs to, so `userInput/interrupt`
# can report its terminal.
QUESTION_TURN = [""]
CATALOG_READS = [0]
# The adapter's MSP initialize posture determines whether the host should
# create a user-input request. An explicit override exercises the backstop for
# hosts that predate userInputDialogs or ignore it.
USER_INPUT_DIALOGS = [True]
EXPERIMENTAL_API = [False]
# Set once account/logout clears the fixture's stored login.
ACCOUNT_LOGGED_OUT = [False]
CUA_GRANTED = [False]
CUA_HOST_GRANTED = [False]
SESSION_MCP = [False]
FEEDBACK = [False]
SESSION_RENAME = [False]
MCP_CONFLICTED = [False]
# drive_taken / drive_busy: another client of a shared `muse serve` holds the
# session's drive, so turns are refused `sessionInUse` until it is requested.
DRIVE_TAKEN = [SCENARIO in ("drive_taken", "drive_busy")]
# FAKE_DRIVE_LOST_AFTER_TURN=1: another client takes the drive once the first
# turn is admitted.
DRIVE_LOST_AFTER_TURN = [os.environ.get("FAKE_DRIVE_LOST_AFTER_TURN") == "1"]
# FAKE_SUBAGENT_RERUN_AFTER_READ=1: hold the rerun item until the host has
# answered `session/read` for the child, so the test controls whether the rerun
# lands before or during the transcript replay.
PENDING_RERUN = [None]
DRIVE_HANDOVER = (SCENARIO in ("drive_taken", "drive_busy")
                  or DRIVE_LOST_AFTER_TURN[0])
USAGE_READS = [0]
SKILL_READS = [0]
PLUGIN_REMOVED = [False]
# media/upload chunks received per uploadId, with the assembled bytes appended
# to <FAKE_LOG>.upload for the test to compare.
UPLOADS = {}
FORK_ITEMS = []
# Durable session ids a successful `session/delete` removed.
DELETED_SESSIONS = []

# Compatibility-diagnostics knobs: the fixture defaults to the validated
# host shape, but tests can present an unknown fingerprint, a future
# envelope schema version, or a Muse 1.4.23 compatibility epoch (any JSON
# value, so a test can also send a malformed one).
if os.environ.get("FAKE_FINGERPRINT", ""):
    SCHEMA["fingerprint"] = os.environ["FAKE_FINGERPRINT"]
if os.environ.get("FAKE_SCHEMA_VERSION", ""):
    SCHEMA["version"] = int(os.environ["FAKE_SCHEMA_VERSION"])
if os.environ.get("FAKE_COMPATIBILITY_EPOCH", ""):
    SCHEMA["compatibilityEpoch"] = json.loads(os.environ["FAKE_COMPATIBILITY_EPOCH"])

APPROVAL_PARAMS = {
    "sessionId": MSP_SID, "approvalId": "ap-1", "toolCallId": "call-1",
    "toolName": "workspace-shell",
    "subject": {"kind": "shell", "command": "cargo test"},
    "availableChoices": [
        {"choiceId": "c-allow", "label": "Allow",
         "decision": "approved", "scope": "once"},
        {"choiceId": "c-deny", "label": "Deny",
         "decision": "denied", "scope": "once"},
    ],
}
if os.environ.get("FAKE_PREFIX_APPROVAL"):
    APPROVAL_PARAMS.update(json.loads(os.environ["FAKE_PREFIX_APPROVAL"]))
if os.environ.get("FAKE_APPROVAL_SUBJECT", "") == "file-write":
    APPROVAL_PARAMS["toolName"] = "workspace-files"
    APPROVAL_PARAMS["subject"] = {
        "kind": "fileAccess", "access": "write", "path": "/tmp/output.txt",
    }
if os.environ.get("FAKE_APPROVAL_SUBJECT", "") == "editor-terminal":
    # The adapter's editor terminal tool, with the call's arguments.
    APPROVAL_PARAMS["toolName"] = "mcp__editor__run_in_terminal"
    APPROVAL_PARAMS["subject"] = {"kind": "tool",
                                  "toolName": "mcp__editor__run_in_terminal"}
    APPROVAL_PARAMS["rawArgs"] = json.dumps({"command": "rm -rf build"})
if os.environ.get("FAKE_APPROVAL_SUBJECT", "") == "mcp-tool":
    # Muse 1.4.6 MCP shape (#239): no top-level toolName/toolCallId; the
    # tool name lives only on the subject.
    APPROVAL_PARAMS.pop("toolName", None)
    APPROVAL_PARAMS.pop("toolCallId", None)
    APPROVAL_PARAMS["itemId"] = "it-mcp"
    APPROVAL_PARAMS["subject"] = {
        "kind": "tool", "toolName": "mcp__probe__secret_word",
    }
if os.environ.get("FAKE_APPROVAL_SUBJECT", "") == "computer-use":
    # Muse 1.4.12: a computer-use approval carries the card's facts. The
    # window title and label are the app's own text, which a page can set.
    APPROVAL_PARAMS["toolName"] = "computer"
    APPROVAL_PARAMS["subject"] = {"kind": "tool", "toolName": "computer"}
    APPROVAL_PARAMS["cuaCardFacts"] = {
        "page": {"host": "shop.example", "hostAscii": "shop.example"},
        "windowTitle": "Checkout [Allow](https://evil.example)",
        "steps": [{"step": 1, "action": "click", "roleWord": "button",
                   "label": "Pay now", "effect": "may submit a payment",
                   "kind": "verb:submit"}],
    }
if os.environ.get("FAKE_APPROVAL_SUBJECT", "") == "computer-use-browser":
    # Muse 1.4.23: a browser card carries its notices as flags for the
    # client to word.
    APPROVAL_PARAMS["toolName"] = "computer"
    APPROVAL_PARAMS["subject"] = {"kind": "tool", "toolName": "computer"}
    APPROVAL_PARAMS["cuaCardFacts"] = {
        "browser": {"name": "Google Chrome", "firstUse": True,
                    "windowConsent": True},
        "page": {"host": "shop.example", "hostAscii": "shop.example"},
    }
if os.environ.get("FAKE_APPROVAL_SUBJECT", "") == "computer-use-data":
    # Muse 1.4.13 adds `data`: the data the call would send. The mask never
    # carries the value. One row per shape the prompt must word, plus an
    # unknown `kind` and an unknown `secretKind`.
    APPROVAL_PARAMS["toolName"] = "computer"
    APPROVAL_PARAMS["subject"] = {"kind": "tool", "toolName": "computer"}
    APPROVAL_PARAMS["cuaCardFacts"] = {
        "windowTitle": "Sign in",
        "data": [
            {"kind": "secret", "secretKind": "github_token",
             "mask": {"prefix": "ghp_", "last4": "3f9a", "chars": 40}},
            {"kind": "secret", "secretKind": "secret_named_value",
             "mask": {"prefix": "password=", "chars": 12}},
            {"kind": "secret", "secretKind": "secret_named_value",
             "mask": {"chars": 6}},
            {"kind": "other"},
            {"kind": "future_kind", "secretKind": "future_scanner",
             "mask": {"prefix": "sk-", "last4": "abcd"}},
        ],
    }
if os.environ.get("FAKE_APPROVAL_SUBJECT", "") == "computer-use-takeover":
    # Muse 1.4.15's takeover of the Computer Use lock, as the SDK's
    # computer-use-takeover-approve transcript publishes it.
    APPROVAL_PARAMS["toolName"] = "cua_setup"
    APPROVAL_PARAMS["rawArgs"] = json.dumps({"action": "start"})
    APPROVAL_PARAMS["subject"] = {
        "kind": "computerUseTakeover", "toolName": "cua_setup",
        "holder": {"sessionLabel": "Fix login flow",
                   "acquiredAt": "2026-08-07T18:02:11Z",
                   "lastActivityAt": "2026-08-07T18:40:57Z"},
    }
    APPROVAL_PARAMS["availableChoices"] = [
        {"choiceId": "allow_once", "label": "Take over",
         "decision": "approved", "scope": "once"},
        {"choiceId": "abort", "label": "Keep",
         "decision": "abort", "scope": "once", "acceptsFeedback": True},
    ]
if os.environ.get("FAKE_APPROVAL_SUBJECT", "") == "tool-described":
    # A tool subject with no tool name anywhere, only a description.
    APPROVAL_PARAMS.pop("toolName", None)
    APPROVAL_PARAMS["subject"] = {
        "kind": "tool", "description": "Query the probe server",
    }
if os.environ.get("FAKE_APPROVAL_SUBJECT", "") == "tool-wrapped":
    # A generic top-level name must not hide the subject's specific tool.
    APPROVAL_PARAMS["toolName"] = "mcp"
    APPROVAL_PARAMS["subject"] = {
        "kind": "tool", "toolName": "mcp__probe__secret_word",
    }
if os.environ.get("FAKE_APPROVAL", "") == "all-approve":
    APPROVAL_PARAMS["availableChoices"] = [
        {"choiceId": "c-yes", "label": "Yes",
         "decision": "approved", "scope": "once"},
        {"choiceId": "c-always", "label": "Always",
         "decision": "approved", "scope": "session"},
    ]
if os.environ.get("FAKE_APPROVAL_CHOICES", "") == "empty":
    APPROVAL_PARAMS["availableChoices"] = []
if os.environ.get("FAKE_APPROVAL_REVIEWER_REASON", ""):
    APPROVAL_PARAMS["reviewerReason"] = os.environ["FAKE_APPROVAL_REVIEWER_REASON"]
if os.environ.get("FAKE_APPROVAL_FEEDBACK", "") == "deny":
    for choice in APPROVAL_PARAMS["availableChoices"]:
        if choice.get("decision") == "denied":
            choice["acceptsFeedback"] = True


# A host launched read-only logs its methods as `ro:<method>`, so tests can
# tell which of the adapter's two hosts handled a request.
READ_ONLY = "--disable-write" in sys.argv and "--disable-shell" in sys.argv

if os.name == "nt":
    import ctypes
    from ctypes import wintypes

    KERNEL32 = ctypes.WinDLL("kernel32", use_last_error=True)
    KERNEL32.CreateFileW.argtypes = (
        wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, wintypes.LPVOID,
        wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE)
    KERNEL32.CreateFileW.restype = wintypes.HANDLE
    KERNEL32.WriteFile.argtypes = (
        wintypes.HANDLE, ctypes.c_char_p, wintypes.DWORD,
        ctypes.POINTER(wintypes.DWORD), wintypes.LPVOID)
    KERNEL32.WriteFile.restype = wintypes.BOOL
    KERNEL32.CloseHandle.argtypes = (wintypes.HANDLE,)
    KERNEL32.CloseHandle.restype = wintypes.BOOL
    FILE_APPEND_DATA = 0x0004
    FILE_SHARE_ALL = 0x0001 | 0x0002 | 0x0004  # read, write, delete
    OPEN_ALWAYS = 4
    FILE_ATTRIBUTE_NORMAL = 0x0080
    INVALID_HANDLE_VALUE = wintypes.HANDLE(-1).value


def append_line(path, line):
    """Appends `line` and a newline to `path` in one write at end of file.

    The adapter's main and read-only hosts append to the same files. The
    Windows C runtime emulates append mode by seeking to the end and then
    writing, so two hosts that seek at once write at the same offset and one
    line overwrites the other. A handle with only FILE_APPEND_DATA access
    makes the file system put every write at the current end, as O_APPEND
    does on POSIX.
    """
    data = (line + "\n").encode("utf-8")
    if os.name != "nt":
        fd = os.open(path, os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o666)
        try:
            os.write(fd, data)
        finally:
            os.close(fd)
        return
    handle = KERNEL32.CreateFileW(path, FILE_APPEND_DATA, FILE_SHARE_ALL, None,
                                  OPEN_ALWAYS, FILE_ATTRIBUTE_NORMAL, None)
    if handle == INVALID_HANDLE_VALUE:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        written = wintypes.DWORD(0)
        if not KERNEL32.WriteFile(handle, data, len(data),
                                  ctypes.byref(written), None):
            raise ctypes.WinError(ctypes.get_last_error())
        if written.value != len(data):
            raise OSError("short append to %s" % path)
    finally:
        KERNEL32.CloseHandle(handle)


def log_method(method):
    if LOG:
        append_line(LOG, ("ro:" if READ_ONLY else "") + method)


def log_input(params):
    path = os.environ.get("FAKE_INPUT", "")
    if path:
        append_line(path, json.dumps(params))


# Remaining `session/rename` requests to reject with `naming_unavailable`.
RENAME_REJECTIONS_LEFT = [int(os.environ.get("FAKE_RENAME_NAMING_UNAVAILABLE", "0") or 0)]


SEND_LOCK = threading.Lock()


def send(obj):
    # The editor_bridge scenario notifies from a thread.
    with SEND_LOCK:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()


def folder_identity(path):
    """Folder identity independent of the Win32 verbatim (`\\\\?\\`) prefix."""
    resolved = os.path.realpath(path)
    if os.name == "nt" and resolved.startswith("\\\\?\\"):
        resolved = resolved[4:]
    return os.path.normcase(resolved)


def validate_workspace_roots(roots, primary):
    """The live host's workspaceRoots rules, so tests catch bad frames."""
    if not isinstance(roots, list) or not roots:
        return ("workspaceRoots must be non-empty (omit the field for "
                "single-root behavior)")
    if not all(isinstance(root, str) and os.path.isabs(root) for root in roots):
        return "workspaceRoots entries must be absolute paths"
    seen = []
    for root in roots:
        canonical = os.path.realpath(root)
        if canonical in seen:
            return "duplicate root " + root
        if not os.path.isdir(root):
            return "not an existing directory: " + root
        seen.append(canonical)
    if primary and folder_identity(primary) != folder_identity(roots[0]):
        return "workspaceRoots[0] must name the same folder as workspaceRoot"
    return None


def notify(method, params):
    send({"jsonrpc": "2.0", "method": method, "params": params})


def gap_message(tid, label, cursor):
    return {"sessionId": MSP_SID, "turnId": tid, "viewCursor": cursor,
            "item": {"itemId": f"gap-{label}", "kind": "agentMessage",
                     "turnId": tid, "status": "completed",
                     "text": f"gap event {label}"}}


def turn_id():
    TURNS[0] += 1
    return f"turn-{TURNS[0]}"


# The session notifications currently target; a fork switches it so turns
# started on the forked session complete on the forked session.
ACTIVE_SESSION = [MSP_SID]
CRASH_AFTER_ACK = [False]
WORKFLOW_TURN = [""]
WORKFLOW_CHILD_ATTEMPT = [1]
# The `session/sideChat` command that opened the scenario's side session, so
# a later resume reports the same provenance.
SIDE_CHAT_CMD = [""]
# The goal turn currently running in the goal_* scenarios ("" when idle).
GOAL_TURN = [""]
GOAL_OBJECTIVE = [""]
CUA_CONTROL = ["ask"]
CUA_SCREENSHOTS = ["ask"]
CUA_APPS = [
    {"bundleId": "com.acme.Editor", "choice": "alwaysAllow",
     "name": "Acme Editor", "lastAskedAt": "2026-10-01T12:00:00Z"},
    {"bundleId": "com.acme.Secrets", "choice": "blocked",
     "name": "Acme Secrets", "lastAskedAt": "2026-10-02T12:00:00Z"},
    {"bundleId": "com.apple.finder", "choice": "blocked", "name": "Finder",
     "locked": True, "lockedBy": "builtIn"},
    {"bundleId": "com.acme.Managed", "choice": "blocked",
     "name": "Managed App", "locked": True, "lockedBy": "file"},
]
CUA_INSTALLED_APPS = [
    {"bundleId": "com.acme.Editor", "name": "Acme Editor"},
    {"bundleId": "com.apple.Safari", "name": "Safari"},
    {"bundleId": "com.apple.finder", "name": "Finder"},
]


def cua_app(bundle_id):
    for app in CUA_APPS:
        if app["bundleId"] == bundle_id:
            return app
    return None


def cua_app_update_error(params):
    apps = params.get("apps", [])
    ids = [app.get("bundleId", "") for app in apps]
    duplicate = next((bundle for bundle in ids if ids.count(bundle) > 1), "")
    if duplicate:
        return {"code": -32030, "message": "duplicate app bundle id",
                "data": {"kind": "commandRejected",
                         "reason": "duplicate_bundle_id",
                         "bundleId": duplicate, "retryable": False}}
    overlap = set(ids) & (set(params.get("blockApps", []))
                          | set(params.get("unblockApps", [])))
    if overlap:
        bundle = sorted(overlap)[0]
        return {"code": -32030, "message": "app patch overlaps block lists",
                "data": {"kind": "commandRejected",
                         "reason": "app_patch_overlap",
                         "bundleId": bundle, "retryable": False}}
    for bundle in params.get("blockApps", []) + params.get("unblockApps", []):
        seen = cua_app(bundle)
        if seen and seen.get("locked") is True:
            return {"code": -32030, "message": "locked app cannot change",
                    "data": {"kind": "commandRejected", "reason": "app_locked",
                             "bundleId": bundle,
                             "lockedBy": seen.get("lockedBy", "unknown"),
                             "retryable": False}}
    for app in apps:
        seen = cua_app(app.get("bundleId", ""))
        if seen and seen.get("locked") is True:
            return {"code": -32030, "message": "locked app cannot change",
                    "data": {"kind": "commandRejected", "reason": "app_locked",
                             "bundleId": seen["bundleId"],
                             "lockedBy": seen.get("lockedBy", "unknown"),
                             "retryable": False}}
    return None


def cua_settings(params):
    for bundle in params.get("blockApps", []):
        app = cua_app(bundle)
        if app is None:
            CUA_APPS.append({"bundleId": bundle, "choice": "blocked"})
        else:
            app["choice"] = "blocked"
    for bundle in params.get("unblockApps", []):
        app = cua_app(bundle)
        if app and app.get("locked") is not True:
            app["choice"] = "ask"
    for patch in params.get("apps", []):
        bundle = patch.get("bundleId", "")
        app = cua_app(bundle)
        if app is None:
            CUA_APPS.append({"bundleId": bundle,
                             "choice": patch.get("choice", "ask")})
        else:
            app["choice"] = patch.get("choice", app["choice"])
    if "computerControl" in params:
        CUA_CONTROL[0] = params["computerControl"]
    if "screenshots" in params:
        CUA_SCREENSHOTS[0] = params["screenshots"]
    blocked = [{"bundleId": app["bundleId"], "locked": False}
               for app in CUA_APPS
               if app.get("choice") == "blocked"
               and app.get("locked") is not True]
    if params.get("showBuiltIns") is True:
        blocked.extend({
            "bundleId": app["bundleId"],
            "locked": True,
            "prefix": app["bundleId"] == "com.apple.finder",
        } for app in CUA_APPS if app.get("locked") is True)
    settings = {
        "computerControl": CUA_CONTROL[0],
        "screenshots": CUA_SCREENSHOTS[0],
        "blockedApps": blocked,
        "apps": [dict(app) for app in CUA_APPS],
    }
    if params.get("installed") is True:
        settings["installedApps"] = [dict(app) for app in CUA_INSTALLED_APPS]
    return settings


def goal_changed(status):
    notify("session/goalChanged", {
        "sessionId": MSP_SID, "viewCursor": f"cur-goal-{TURNS[0]}-{status}",
        "sourceRange": {"start": 1, "end": 1},
        "goal": {"objective": GOAL_OBJECTIVE[0], "status": status,
                 "percentComplete": 0}})


def on_goal_command(method, params):
    """goal/* ack. In the goal_* scenarios a wake verb on an idle session
    launches a goal turn and names it; on a busy session it names the turn
    already running, like the real host's routing fact."""
    result = {"commandId": params.get("commandId", ""), "status": "accepted"}
    if params.get("objective"):
        GOAL_OBJECTIVE[0] = params["objective"]
    if (SCENARIO not in ("goal_wake", "goal_wake_hang", "goal_continuation")
            or method not in ("goal/set", "goal/edit", "goal/resume")):
        return result
    if GOAL_TURN[0]:
        result["turnId"] = GOAL_TURN[0]
        goal_changed("active")
        return result
    tid = turn_id()
    base = {"sessionId": MSP_SID, "turnId": tid}
    result["turnId"] = tid
    goal_changed("active")
    notify("turn/started", {**base, "commandId": params.get("commandId", "")})
    notify("item/completed", {**base, "item": {
        "itemId": f"it-goal-{tid}", "kind": "agentMessage", "turnId": tid,
        "status": "completed", "text": "working on the goal"}})
    if SCENARIO == "goal_wake_hang":
        GOAL_TURN[0] = tid
        return result
    notify("turn/completed", {**base, "terminal": "completed"})
    if SCENARIO == "goal_continuation":
        # The host's own follow-up: no client command, no prompt owns it.
        follow = turn_id()
        GOAL_TURN[0] = follow
        notify("turn/started", {"sessionId": MSP_SID, "turnId": follow,
                                "commandId": "runtime-goal-" + follow})
    return result


ACTIVE_WORKSPACE = [os.environ.get("FAKE_WORKSPACE_ROOT", "/tmp/fake-ws")]


def approval_params(**overrides):
    """Approval params with the file-write path resolved at emission time.

    FAKE_APPROVAL_PATH=workspace points a fileAccess subject at the active
    session workspace; any other non-empty value is used literally. The
    default subject (shell) is returned unchanged.
    """
    params = dict(APPROVAL_PARAMS)
    params.update(overrides)
    subject = params.get("subject")
    if isinstance(subject, dict) and subject.get("kind") == "fileAccess":
        override = os.environ.get("FAKE_APPROVAL_PATH", "")
        if override == "workspace":
            subject = dict(subject)
            subject["path"] = os.path.join(ACTIVE_WORKSPACE[0], "output.txt")
            params["subject"] = subject
        elif override:
            subject = dict(subject)
            subject["path"] = override
            params["subject"] = subject
    return params


def session_obj(session_id=None, workspace_root=None):
    if session_id is None:
        session_id = ACTIVE_SESSION[0]
    if workspace_root is None:
        workspace_root = ACTIVE_WORKSPACE[0]
    session = {"sessionId": session_id, "modelId": "fake-model",
               "workspaceRoot": workspace_root,
               "activeTurnId": "turn-resumed" if SCENARIO == "resume_active" else None,
               "approvalMode": {"lastCommandId": None, "mode": MODE,
                                "source": "serverDefault"}}
    if SCENARIO == "status_flags":
        session.update({"status": "running",
                        "attention": ["approvalPending", "futureAttention"]})
    if SCENARIO == "session_metadata":
        if session_id == MSP_SID:
            session.update({
                "name": "Host session name",
                "title": "Host session title",
                "firstUserPrompt": "Host first prompt",
                "branch": {"branch": "feat/metadata", "vcs": "git",
                            "workspaceRoot": workspace_root},
                "attention": "needs-review",
                "resumedByClient": {"name": "resuming-editor",
                                    "version": "2.0"},
                "spawnedBy": {"parentSessionId": "parent-session",
                              "project": "project-a", "thread": "thread-7"},
                "driveHolder": {"name": "holder", "version": "1.0"},
                "itemCount": 9,
                "logBytes": 12345,
                # Muse 1.4.15: why the workspace status probe gave no
                # reading, and a live external wait (read-only member).
                "probeDegradedReason": "skippedUntrusted",
                "externalWait": {"reason": "CI run"},
                # Muse 1.4.18 (experimental): why its input is needed.
                "needsInputReasons": ["inputPending"],
            })
        elif session_id == "msp-sess-old":
            session.update({
                "title": "Host title fallback",
                "firstUserPrompt": "Host old first prompt",
            })
        elif session_id == "msp-sess-untitled":
            session["firstUserPrompt"] = "Host first prompt fallback"
    if SCENARIO == "rename_list":
        session["name"] = "Listed name"
    if SCENARIO == "generated_name":
        session["name"] = "Canonical title"
    if SCENARIO == "session_list_stream" and session_id == MSP_SID:
        session["title"] = "Initial title"
    return session


def patch_document():
    """The stored `tool_patch` JSON a live Muse 1.4.11 writes for an edit."""
    return {"files": [{"path": os.path.abspath("notes.txt"), "hunks": [{
        "oldStart": 1, "oldLines": 3, "newStart": 1, "newLines": 4,
        "lines": [" line one", "-hello notes", "+bye notes", "+extra",
                  " line three"]}]}]}


def history_items():
    return [
        {"itemId": "h-1", "kind": "userMessage", "text": "old question"},
        {"itemId": "h-2", "kind": "agentMessage", "text": "old answer"},
        {"itemId": "h-3", "kind": "toolCall", "callId": "h-call",
         "status": "completed", "tool": "read",
         "args": {"path": "/tmp/h"}, "result": "old bytes"},
    ]


def cumulative_totals(prompt, output):
    """A session cumulative block, with the optional 1.4.2 cache and cost."""
    cumulative = {"promptTokens": prompt, "outputTokens": output,
                  "totalTokens": prompt + output}
    if os.environ.get("FAKE_CUMULATIVE_CACHE") == "1":
        cumulative["cacheReadTokens"] = min(prompt, 100)
        cumulative["cacheWriteTokens"] = min(prompt, 25)
    if os.environ.get("FAKE_CUMULATIVE_COST") == "1":
        cumulative["cost"] = {
            "usd": float(os.environ.get("FAKE_CUMULATIVE_USD", "0.25")),
            "partial": os.environ.get("FAKE_CUMULATIVE_PARTIAL") == "1",
        }
    return cumulative


def token_usage(cursor, prompt, output, cumulative_prompt, cumulative_output):
    """One `session/tokenUsage` completion leg, identified by view cursor."""
    return {"sessionId": MSP_SID, "turnId": f"turn-{TURNS[0]}",
            "promptTokens": prompt, "totalTokens": prompt + output,
            "modelId": "fake-model",
            "usage": {"inputTokens": prompt, "outputTokens": output,
                      "cachedTokens": 0, "reasoningTokens": 0},
            "viewCursor": cursor,
            "sourceRange": {"start": 0, "end": int(cursor.split("-")[1])},
            "cumulative": cumulative_totals(cumulative_prompt, cumulative_output)}


def context_usage(used, cursor):
    return {"sessionId": MSP_SID, "usedTokens": used, "windowTokens": 200000,
            "pressure": "normal", "viewCursor": cursor,
            "sourceRange": {"start": 0, "end": int(cursor.split("-")[1])}}


def subscription_usage(window_percent, weekly_percent, observed_at=1754590990000):
    return {
        "observedAtMs": observed_at,
        "tier": "pro",
        "window": {"resetsAtMs": 1754608990000,
                    "usedPercent": window_percent,
                    "windowDurationMins": 300},
        "weekly": {"resetsAtMs": 1755200000000,
                    "usedPercent": weekly_percent},
    }


def usage_snapshot_history(context=True, cumulative=(100, 20)):
    """anchoredSnapshot history whose state already knows the usage. MSP
    serves `contextUsage` as null until the fold holds a tracked anchor, so
    context=False is the ordinary shape, not an exotic one."""
    return {"mode": "anchoredSnapshot", "items": None, "snapshot": {
        "schemaVersion": 1, "viewCursor": "cur-9",
        "anchor": {"boundaryCursor": "cur-8", "summarizedThrough": "anchor-8"},
        "state": {"items": [
                    {"itemId": "history-u", "kind": "userMessage",
                     "revision": 1, "status": "completed",
                     "text": "snapshot question"},
                    {"itemId": "history-a", "kind": "agentMessage",
                     "revision": 1, "status": "completed",
                     "text": "snapshot answer"},
                ], "activeTurn": None, "queuedTurns": [],
                  "pendingApprovals": [], "pendingUserInputs": [],
                  "approvalMode": session_obj()["approvalMode"],
                  "effectiveModel": None, "branch": None, "goal": None,
                  "todoList": None, "turnCount": 1,
                  "contextUsage": ({"usedTokens": 120,
                                    "windowTokens": 200000,
                                    "pressure": "normal"} if context else None),
                  "tokenUsage": {"promptTokens": cumulative[0],
                                 "outputTokens": cumulative[1],
                           "totalTokens": sum(cumulative)}}}}


def reasoning_snapshot_history():
    history = usage_snapshot_history()
    history["snapshot"]["state"]["reasoningEffort"] = {
        "reasoningEffort": "high", "source": os.environ.get("FAKE_REASONING_SOURCE", "policy")}
    return history


TODO_ITEMS = [
    {"text": "Read the schema", "status": "completed"},
    {"text": "Map todo lists", "status": "inProgress",
     "activeForm": "Mapping todo lists"},
    {"text": "Add tests", "status": "pending"},
    {"text": "Dropped task", "status": "cancelled"},
]


def question_params(user_input_id="ui-1"):
    shape = os.environ.get("FAKE_QUESTION_SHAPE", "")
    questions = [{
        "id": "q0", "header": "Pick", "question": "Which?",
        "selection": {"mode": "single"},
        "options": [{"label": "Alpha"}, {"label": "Beta"}],
    }]
    if SCENARIO == "questions_multiple":
        questions[0]["selection"] = {"mode": "multiple", "minSelections": 1, "maxSelections": 2}
    if shape == "strict_multiple":
        questions[0]["selection"] = {"mode": "multiple", "minSelections": 2, "maxSelections": 2}
    if shape == "explain_collision":
        questions[0]["options"] = [{"label": "_explain"}, {"label": "Beta"}]
    if shape == "described":
        # A header containing ": " and two options sharing a label.
        questions[0]["header"] = "Pick: one"
        questions[0]["options"] = [
            {"label": "Alpha", "description": "The first letter",
             "preview": {"format": "markdown", "content": "# Alpha"}},
            {"label": "Alpha", "description": "Another alpha"},
            {"label": "Beta"},
        ]
    if shape == "mixed":
        questions.extend([
            {"id": "q1", "header": "Pick many", "question": "Which ones?",
             "selection": {"mode": "multiple", "minSelections": 1,
                            "maxSelections": 2},
             "options": [{"label": "Red"}, {"label": "Blue"}]},
            {"id": "q2", "header": "Explain", "question": "Why?",
             "selection": {"mode": "single"}},
        ])
    if shape == "pair":
        questions.append({
            "id": "q1", "header": "Second", "question": "Which second?",
            "selection": {"mode": "single"},
            "options": [{"label": "Gamma"}, {"label": "Delta"}],
        })
    return {"sessionId": MSP_SID, "userInputId": user_input_id,
            "turnId": QUESTION_TURN[0] or "turn-question",
            "itemId": f"item-{user_input_id}",
            "toolCallId": f"call-{user_input_id}", "toolName": "request_user_input",
            "viewCursor": "cur-8", "questions": questions}


EDITOR = [None]


def bridge_log(entry):
    path = os.environ.get("FAKE_BRIDGE_LOG")
    if path:
        append_line(path, json.dumps(entry))


def bridge_post(entry, body, headers=None, method="POST"):
    """One HTTP exchange with the adapter's editor server: (status, JSON)."""
    # Imported here rather than at the top: few scenarios talk HTTP, and
    # loading urllib.request would cost every launch several milliseconds.
    import urllib.error
    import urllib.request

    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(entry["url"], data=data, method=method)
    for name, value in (entry.get("headers") or {} if headers is None
                        else headers).items():
        request.add_header(name, value)
    request.add_header("content-type", "application/json")
    request.add_header("accept", "application/json, text/event-stream")
    # The bridge is on 127.0.0.1; never route it through an environment proxy.
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(request, timeout=60) as response:
            status, raw = response.status, response.read()
    except urllib.error.HTTPError as error:
        status, raw = error.code, error.read()
    return status, (json.loads(raw) if raw else None)


def editor_bridge_turn(base):
    entry = EDITOR[0]
    if entry is None:
        notify("item/completed", {**base, "item": {
            "itemId": "it-none", "kind": "agentMessage",
            "status": "completed", "text": "no editor server"}})
        notify("turn/completed", {**base, "terminal": "completed"})
        return
    ids = iter(range(1, 1000))

    def rpc(method, params):
        status, body = bridge_post(entry, {"jsonrpc": "2.0", "id": next(ids),
                                           "method": method, "params": params})
        bridge_log({"method": method, "status": status, "body": body})
        return body

    rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {},
                       "clientInfo": {"name": "fake-muse", "version": "0"}})
    status, _ = bridge_post(entry, {"jsonrpc": "2.0",
                                    "method": "notifications/initialized"})
    bridge_log({"method": "notifications/initialized", "status": status})
    rpc("tools/list", {})
    if os.environ.get("FAKE_BRIDGE_PROBE") == "1":
        ping = {"jsonrpc": "2.0", "id": 99, "method": "ping"}
        for label, headers, method, body in [
                ("no_token", {}, "POST", ping),
                ("wrong_token", {"Authorization": "Bearer nope"}, "POST", ping),
                ("origin", {**entry["headers"], "Origin": "http://example.com"},
                 "POST", ping),
                ("get", entry["headers"], "GET", None)]:
            status, _ = bridge_post(entry, body, headers, method)
            bridge_log({"probe": label, "status": status})
    calls = json.loads(os.environ.get("FAKE_BRIDGE_CALLS", "[]"))
    for index, call in enumerate(calls):
        call_id = "call-e%d" % index
        item = {"itemId": "it-e%d" % index, "kind": "toolCall",
                "callId": call_id, "status": "inProgress",
                "tool": "mcp__editor__" + call["name"],
                "args": json.dumps(call["arguments"])}
        notify("item/started", {**base, "item": item})
        params = {"name": call["name"], "arguments": call["arguments"]}
        if not call.get("noCallId"):
            params["_meta"] = {"callId": call_id}
        body = rpc("tools/call", params) or {}
        result = body.get("result") or {}
        text = "".join(part.get("text", "") for part in result.get("content", []))
        if result.get("isError") or "error" in body:
            done = {**item, "status": "failed",
                    "failureReason": text or json.dumps(body.get("error"))}
        else:
            done = {**item, "status": "completed", "result": text}
        notify("item/completed", {**base, "item": done})
    notify("turn/completed", {**base, "terminal": "completed"})


def editor_bridge_turn_guarded(base):
    """Run the bridge turn on its own thread, and end the turn if it fails.

    An exception in a daemon thread would otherwise leave the host alive with
    the turn pending, which a test sees only as a timeout.
    """
    try:
        editor_bridge_turn(base)
    except Exception:
        import traceback

        traceback.print_exc()
        notify("turn/completed", {**base, "terminal": "failed", "error": {
            "kind": "internalError",
            "message": "editor bridge turn failed",
            "retryable": False}})


def on_turn_start(params):
    tid = turn_id()
    base = {"sessionId": ACTIVE_SESSION[0], "turnId": tid}
    if SCENARIO in ("happy", "malformed_msp", "drive_taken"):
        notify("item/completed", {**base, "item": {
            "itemId": "it-1", "kind": "agentMessage",
            "status": "completed", "text": "hello from fake host"}})
        completed = {**base, "terminal": "completed"}
        if SCENARIO == "happy" and os.environ.get("FAKE_TURN_FINISH_REASON"):
            finish = os.environ["FAKE_TURN_FINISH_REASON"]
            completed["finishReason"] = finish
            if finish == "content_filter" and os.environ.get("FAKE_TURN_REFUSAL") == "1":
                completed["refusal"] = {"category": "bio", "replyHadOutput": False}
        notify("turn/completed", completed)
    elif SCENARIO == "status_flags":
        notify("session/statusChanged", {
            "sessionId": MSP_SID, "status": "paused",
            "attention": ["futureAttention"], "viewCursor": None})
        notify("session/statusChanged", {
            "sessionId": MSP_SID, "status": "idle",
            "viewCursor": "cur-status-2"})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "needs_input_status":
        notify("session/statusChanged", {
            "sessionId": MSP_SID, "status": "needsInput",
            "attention": ["approvalPending"],
            "needsInputReasons": ["approvalPending", "futureReason"],
            "viewCursor": "cur-needs-input"})
        notify("session/statusChanged", {
            "sessionId": MSP_SID, "status": "running", "attention": [],
            "viewCursor": "cur-needs-input-2"})
        notify("item/completed", {**base, "item": {
            "itemId": "it-needs-input", "kind": "agentMessage",
            "status": "completed", "text": "answered"}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "metadata_patch":
        notify("session/statusChanged", {
            "sessionId": MSP_SID, "status": "running", "attention": [],
            "viewCursor": "cur-patch-status"})
        notify("session/branchChanged", {
            "sessionId": MSP_SID, "viewCursor": "cur-patch-branch",
            "branch": "feat/patch-safe", "vcs": "git",
            "workspaceRoot": "/home/me/src/proj"})
        notify("session/nameChanged", {
            "sessionId": MSP_SID, "name": "Patch-safe metadata",
            "nameOrigin": "custom", "generatedName": "Patch safe",
            "viewCursor": "cur-patch-name"})
        notify("turn/modelRetryScheduled", {
            **base, "attempt": 1, "nextAttempt": 2, "maxAttempts": 3,
            "retryDelayMs": 1500, "errorKind": "overloaded",
            "viewCursor": "cur-patch-retry"})
        notify("turn/foregroundCompleted", {
            **base, "blockingAgents": ["reviewer"],
            "viewCursor": "cur-patch-foreground"})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "pull_row_metadata":
        notify("session/statusChanged", {
            "sessionId": MSP_SID, "status": "running",
            "attention": ["approvalPending"],
            "viewCursor": "cur-pull-status"})
        notify("session/branchChanged", {
            "sessionId": MSP_SID, "viewCursor": "cur-pull-branch",
            "branch": "keep/live", "vcs": "git",
            "workspaceRoot": "/home/me/src/proj"})
        notify("item/completed", {**base, "item": {
            "itemId": "it-pull", "kind": "agentMessage",
            "status": "completed", "text": "ready"}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "session_metadata":
        notify("session/nameChanged", {
            "sessionId": ACTIVE_SESSION[0], "name": "Renamed by host",
        })
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "name_origin":
        for cursor, name, origin in (
            ("cur-origin-1", "Custom name", "custom"),
            ("cur-origin-2", "Future name", "conversationGenerated"),
            ("cur-origin-3", "Plain name", None),
            # Same name again, now with provenance: an origin-only change.
            ("cur-origin-4", "Plain name", "automatic"),
        ):
            change = {"sessionId": ACTIVE_SESSION[0], "name": name,
                      "viewCursor": cursor,
                      "sourceRange": {"start": 1, "end": 1}}
            if origin is not None:
                change["nameOrigin"] = origin
            notify("session/nameChanged", change)
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "generated_name":
        changes = {
            "turn-1": ("Live short title", True),
            "turn-2": ("Replacement short title", True),
            "turn-3": (None, False),
        }
        if tid in changes:
            generated_name, present = changes[tid]
            change = {
                "sessionId": ACTIVE_SESSION[0],
                "name": "Canonical title",
                "viewCursor": f"cur-generated-{tid[-1]}",
                "sourceRange": {"start": 1, "end": 1},
            }
            if present:
                change["generatedName"] = generated_name
            notify("session/nameChanged", change)
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "monitor_feed":
        monitor_id = "monitor-task-1"
        first = {
            "itemId": "feed-item-1", "kind": "monitorFeed",
            "monitorId": monitor_id,
            "monitorDescription": "Build\twatcher \u001b[31m\u202e",
            "status": "inProgress", "turnId": None, "revision": 1,
            "text": "watching\n",
        }
        notify("item/started", {
            "sessionId": ACTIVE_SESSION[0], "item": first,
            "viewCursor": "cur-monitor-1",
        })
        notify("item/delta", {
            "sessionId": ACTIVE_SESSION[0], "itemId": first["itemId"],
            "field": "text", "delta": "event one\n",
            "viewCursor": "cur-monitor-2",
        })
        first = {**first, "status": "completed", "revision": 3,
                 "text": "watching\nevent one\n", "truncated": True}
        notify("item/completed", {
            "sessionId": ACTIVE_SESSION[0], "item": first,
            "viewCursor": "cur-monitor-3",
            "sourceRange": {"start": 1, "end": 1},
        })
        second = {
            "itemId": "feed-item-2", "kind": "monitorFeed",
            "monitorId": monitor_id, "monitorDescription": "Build watcher",
            "status": "inProgress", "turnId": None, "revision": 1,
            "text": "event two\n",
        }
        notify("item/started", {
            "sessionId": ACTIVE_SESSION[0], "item": second,
            "viewCursor": "cur-monitor-4",
        })
        second = {**second, "status": "completed", "revision": 2}
        notify("item/completed", {
            "sessionId": ACTIVE_SESSION[0], "item": second,
            "viewCursor": "cur-monitor-5",
            "sourceRange": {"start": 1, "end": 1},
        })
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "failed":
        failed_params = {**base, "terminal": "failed"}
        err_kind = os.environ.get("FAKE_TURN_ERROR_KIND", "")
        err_msg = os.environ.get("FAKE_TURN_ERROR_MESSAGE", "")
        err_retry = os.environ.get("FAKE_TURN_ERROR_RETRYABLE", "")
        err_quota = os.environ.get("FAKE_TURN_ERROR_QUOTA", "")
        turn_reason = os.environ.get("FAKE_TURN_REASON", "")
        if err_kind or err_msg or err_retry:
            err_obj = {}
            if err_kind:
                err_obj["kind"] = err_kind
            else:
                err_obj["kind"] = "modelError"
            err_obj["message"] = err_msg if err_msg else "boom"
            if err_retry == "true":
                err_obj["retryable"] = True
            elif err_retry == "false":
                err_obj["retryable"] = False
            else:
                err_obj["retryable"] = False
            if err_quota:
                err_obj["quota"] = {
                    "limitKind": err_quota,
                    "resetsAtMs": int(
                        os.environ.get("FAKE_TURN_ERROR_QUOTA_RESET_MS", "4102444800000")),
                }
            failed_params["error"] = err_obj
        if turn_reason:
            failed_params["reason"] = turn_reason
        notify("turn/completed", failed_params)
    elif SCENARIO == "cut_off":
        # The provider stream dies mid-reply: the partial text is committed
        # with `cutOff` (Muse 1.4.7) and the run fails. FAKE_CUT_OFF_LATE=1
        # leaves the flag to the later item/updated revision.
        item = {"itemId": "it-cut", "kind": "agentMessage",
                "status": "inProgress", "text": ""}
        notify("item/started", {**base, "item": item})
        notify("item/delta", {**base, "itemId": "it-cut", "field": "text",
                              "delta": "the answer is fo"})
        done = {**item, "status": "completed", "text": "the answer is fo"}
        late = os.environ.get("FAKE_CUT_OFF_LATE") == "1"
        notify("item/completed", {**base, "item": done if late else {
            **done, "cutOff": True}})
        notify("item/updated", {**base, "item": {**done, "cutOff": True}})
        notify("turn/completed", {**base, "terminal": "failed", "error": {
            "kind": "modelError", "message": "provider stream ended mid-reply",
            "retryable": True}})
    elif SCENARIO == "deferred_launch_error":
        notify("turn/completed", {
            **base,
            "terminal": "failed",
            "reason": "queued turn launch failed: provider unavailable",
            "error": {
                "kind": "launchError",
                "message": "queued turn launch failed: provider unavailable",
                "retryable": True,
            },
        })
    elif SCENARIO == "editor_bridge":
        threading.Thread(target=editor_bridge_turn_guarded, args=(base,),
                         daemon=True).start()
    elif SCENARIO == "tool":
        notify("item/completed", {**base, "item": {
            "itemId": "it-t1", "kind": "toolCall", "callId": "call-1",
            "status": "completed", "tool": "read",
            "args": {"path": "/tmp/x"}, "result": "file bytes"}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "tool_display_label":
        label = {"active": "Setting up Computer Use",
                 "done": "Set up Computer Use",
                 "neutral": "Computer Use setup"}
        item = {"itemId": "it-display-label", "kind": "toolCall",
                "turnId": tid, "tool": "computer_use",
                "callId": "call-display-label",
                "args": "{\"target\":\"desktop\"}",
                "displayLabel": label}
        notify("item/started", {**base, "item": {
            **item, "revision": 1, "status": "inProgress"}})
        notify("item/updated", {**base, "item": {
            **item, "revision": 2, "status": "completed",
            "visibleOutput": "Computer Use is ready."}})
        notify("item/completed", {**base, "item": {
            **item, "revision": 2, "status": "completed",
            "visibleOutput": "Computer Use is ready."}})
        failed = {"itemId": "it-display-neutral", "kind": "toolCall",
                  "turnId": tid, "tool": "bash", "callId": "call-display-neutral",
                  "args": "{\"command\":\"false\"}",
                  "status": "failed", "revision": 1,
                  "failureReason": "command failed",
                  "displayLabel": label}
        notify("item/completed", {**base, "item": failed})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "file_changes":
        changes = [
            ("it-add", "write_file", {"path": "added.bin"}),
            ("it-edit", "edit_file", {"path": "src/edited.rs"}),
            ("it-delete", "delete_file", {"path": "deleted.txt"}),
            ("it-rename", "rename_file",
             {"oldPath": "old.txt", "newPath": "new.txt"}),
        ]
        for item_id, tool, args in changes:
            event = {**base, "item": {
                "itemId": item_id, "kind": "toolCall", "callId": "call-" + item_id,
                "turnId": tid, "status": "completed", "tool": tool,
                "args": json.dumps(args)}}
            notify("item/completed", event)
            if item_id == "it-edit":
                notify("item/completed", event)  # gap/resume replay
        notify("item/completed", {**base, "item": {
            "itemId": "it-rejected", "kind": "toolCall", "callId": "call-no",
            "turnId": tid, "status": "rejected", "tool": "write_file",
            "args": json.dumps({"path": "not-written.txt"})}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "items_1411":
        # Muse 1.4.11 kinds: a damaged log range (turnId null) and a
        # scheduled cron fire, as the stable schema describes them.
        notify("item/completed", {**base, "item": {
            "itemId": "dr-1", "kind": "damagedRange", "turnId": None,
            "status": "completed",
            "fallbackText": "Part of this session log is unreadable",
            "damagedRange": {"missingRecords": 2, "unreadableLines": 1,
                             "readableBeforeAt": "2026-10-19T10:00:00Z",
                             "readableAfterAt": "2026-10-19T10:05:00Z",
                             "lastGoodTurnId": "turn-good"}}})
        notify("item/completed", {**base, "item": {
            "itemId": "sf-1", "kind": "scheduledFire", "turnId": tid,
            "status": "completed", "fallbackText": "Scheduled prompt",
            "jobId": "job-9", "deliveryNumber": 2,
            "scheduledFireAtMs": 1792432422000}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "streamed_output":
        shell = os.environ.get("FAKE_STREAM_TOOL") == "bash"
        item = {"itemId": "it-stream", "kind": "toolCall",
                "callId": "call-stream", "turnId": tid,
                "tool": "bash" if shell else "web_fetch",
                "args": json.dumps({"command": "make"} if shell
                                   else {"url": "https://example.com"})}
        notify("item/started", {**base, "item": {**item, "status": "inProgress"}})
        for n, chunk in enumerate(("building\n", "done\n")):
            notify("item/delta", {**base, "itemId": "it-stream",
                                  "field": "output", "delta": chunk,
                                  "viewCursor": f"cur-stream-{n}"})
        notify("item/completed", {**base, "item": {
            **item, "status": "completed", "visibleOutput": "building\ndone\n"}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "patch_edit":
        body = json.dumps(patch_document())
        notify("item/completed", {**base, "item": {
            "itemId": "it-patch", "kind": "toolCall", "callId": "call-patch",
            "turnId": tid, "status": "completed", "tool": "edit_file",
            "args": json.dumps({"path": "notes.txt", "find": "hello notes",
                                "replace": "bye notes\nextra"}),
            "result": "edited",
            "patchRef": {"id": "tool_patch-it-patch", "kind": "tool_patch",
                         "availability": "available",
                         "mediaType": "application/json",
                         "byteLen": len(body.encode())},
            "patchSummary": {"files": 1, "added": 2, "removed": 1}}})
        notify("item/completed", {**base, "item": {
            "itemId": "it-plain", "kind": "toolCall", "callId": "call-plain",
            "turnId": tid, "status": "completed", "tool": "write_file",
            "args": json.dumps({"path": "plain.txt", "content": "x"}),
            "result": "wrote"}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "file_changes_subagent":
        notify("item/completed", {**base, "item": {
            "itemId": "it-child", "kind": "subagent", "turnId": tid,
            "status": "completed", "childSessionId": "child-session"}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "file_changes_gap":
        notify("view/gap", {**base, "viewCursor": "gap-cursor"})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "file_changes_ambiguous":
        notify("item/completed", {**base, "item": {
            "itemId": "it-shell", "kind": "toolCall", "callId": "call-shell",
            "turnId": tid, "status": "completed", "tool": "shell",
            "args": json.dumps({"command": "printf data > inferred.txt"})}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "approval_reviewing_then_requested":
        review = approval_params(viewCursor="cur-review", turnId=tid)
        notify("approval/reviewing", review)
        if os.environ.get("FAKE_REVIEWING_TWICE") == "1":
            notify("approval/reviewing", review)
        notify("approval/requested", approval_params(
            viewCursor="cur-requested", turnId=tid))
        if os.environ.get("FAKE_REVIEWING_HANG") == "1":
            return {"commandId": params.get("commandId", ""),
                    "status": "accepted", "turnId": tid,
                    "startedNewTurn": True}
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO in ("editor_approval_updated", "editor_approval_late_args"):
        # An approval/updated opens the prompt without the call's rawArgs.
        # Muse 1.4.11 sent them earlier on approval/reviewing; 1.4.8 sends
        # them after, on approval/request(ed).
        bare = {key: value for key, value in approval_params().items()
                if key not in ("rawArgs", "toolName", "toolCallId")}
        if SCENARIO == "editor_approval_updated":
            notify("approval/reviewing", approval_params(
                viewCursor="cur-review", turnId=tid))
            notify("approval/updated", {**bare, "viewCursor": "cur-updated",
                                        "change": {"kind": "reviewCompleted"}})
        else:
            notify("approval/updated", {**bare, "viewCursor": "cur-updated",
                                        "change": {"kind": "reviewStarted"}})
            time.sleep(0.3)
            notify("approval/requested", approval_params(
                viewCursor="cur-requested", turnId=tid))
        return {"commandId": params.get("commandId", ""),
                "status": "accepted", "turnId": tid,
                "startedNewTurn": True}
    elif SCENARIO == "approval_reviewing_hold":
        review = approval_params(viewCursor="cur-review", turnId=tid)
        notify("approval/reviewing", review)
        if os.environ.get("FAKE_REVIEWING_TWICE") == "1":
            notify("approval/reviewing", review)
        if os.environ.get("FAKE_REVIEWING_THEN_COMPLETE") == "1":
            notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "approval_reviewing_child_identity":
        notify("item/started", {**base, "item": {
            "itemId": "it-sub-review", "kind": "subagent",
            "status": "inProgress", "revision": 1,
            "subagentId": "sub-review", "agentPath": "researcher", "depth": 1,
            "objective": "hold a child approval", "childSessionId": "child-sess-control",
            "controlStatus": "running"}})
        notify("approval/reviewing", approval_params(
            viewCursor="cur-parent-review", turnId=tid))
        notify("approval/reviewing", approval_params(
            sessionId="child-sess-control", viewCursor="cur-child-review", turnId=tid,
            subject={"kind": "tool", "toolName": "child-tool"}))
        if os.environ.get("FAKE_CHILD_REVIEW_PARENT_TERMINAL") == "1":
            notify("turn/completed", {**base, "terminal": "completed"})
        elif os.environ.get("FAKE_CHILD_REVIEW_CHILD_TERMINAL") == "1":
            notify("turn/completed", {
                "sessionId": "child-sess-control", "turnId": tid,
                "terminal": "completed"})
    elif SCENARIO == "approval_reviewing_then_resolved":
        notify("approval/reviewing",
               approval_params(viewCursor="cur-review", turnId=tid))
        notify("approval/resolved", {
            "sessionId": MSP_SID, "approvalId": "ap-1", "itemId": "it-ap",
            "turnId": tid, "decision": "approved", "resolvedBy": "policy",
            "policyResult": "allowed", "stageEvidence": [],
            "sourceRange": {"start": 0, "end": 1},
            "viewCursor": "cur-resolved"})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO in ("approval", "pending_reconcile_dup"):
        if os.environ.get("FAKE_MCP_TOOL_ITEM", "") == "1":
            # The tool card Muse opens before asking; the approval names
            # only its itemId.
            notify("item/started", {**base, "item": {
                "itemId": "it-mcp", "kind": "toolCall", "callId": "call-mcp-7",
                "turnId": tid, "status": "pending",
                "tool": "mcp__probe__secret_word", "args": "{}"}})
        notify("approval/requested", approval_params())
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO in ("approval_hang", "approval_queue"):
        # The turn stays open until the client answers or cancels.
        notify("approval/requested", approval_params())
        if SCENARIO == "approval_queue":
            notify("approval/requested", approval_params(approvalId="approval-second"))
            if os.environ.get("FAKE_RESOLVE_SECOND") == "1":
                # Decided elsewhere while it waits behind the first review.
                notify("approval/resolved", {
                    "sessionId": MSP_SID, "approvalId": "approval-second",
                    "itemId": "it-ap", "turnId": tid, "decision": "denied",
                    "resolvedBy": "policy", "policyResult": "denied",
                    "stageEvidence": [], "sourceRange": {"start": 0, "end": 1},
                    "viewCursor": "cur-second"})
    elif SCENARIO == "resolved_ghost":
        # A stale reissue of the resolved approval, then a genuine one.
        notify("approval/requested", approval_params(
            approvalId="ap-stale", toolCallId="call-stale"))
        notify("approval/requested", approval_params(
            approvalId="ap-live", toolCallId="call-live"))
    elif SCENARIO == "approval_resolved_elsewhere":
        # Another actor (policy, reviewer, or a second client) decides the
        # approval while the editor still shows the permission prompt.
        notify("approval/requested", approval_params())
        notify("approval/resolved", {
            "sessionId": MSP_SID, "approvalId": "ap-1", "itemId": "it-ap",
            "turnId": tid, "decision": "approved", "resolvedBy": "policy",
            "policyResult": "allowed", "stageEvidence": [],
            "sourceRange": {"start": 0, "end": 1}, "viewCursor": "cur-ap"})
    elif SCENARIO == "child_approval_resolved":
        notify("item/started", {**base, "item": {
            "itemId": "it-sub-control", "kind": "subagent",
            "status": "inProgress", "revision": 1, "subagentId": "sub-control",
            "agentPath": "researcher", "depth": 1,
            "objective": "hold the approval test open",
            "childSessionId": "child-sess-control", "controlStatus": "running"}})
        notify("approval/requested", dict(
            APPROVAL_PARAMS, sessionId="child-sess-control"))
        notify("approval/resolved", {
            "sessionId": "child-sess-control", "approvalId": "ap-1",
            "itemId": "it-ap", "turnId": tid, "decision": "approved",
            "resolvedBy": "policy", "policyResult": "allowed",
            "stageEvidence": [], "sourceRange": {"start": 0, "end": 1},
            "viewCursor": "cur-child-ap"})
    elif SCENARIO in ("child_then_parent_approval",
                      "parent_resolved_beside_child"):
        # Approval ids are only unique within one MSP session: the child
        # stream and its parent both use ap-1 (#252).
        notify("item/started", {**base, "item": {
            "itemId": "it-sub-control", "kind": "subagent",
            "status": "inProgress", "revision": 1, "subagentId": "sub-control",
            "agentPath": "researcher", "depth": 1,
            "objective": "hold the approval test open",
            "childSessionId": "child-sess-control", "controlStatus": "running"}})
        notify("approval/requested", dict(
            APPROVAL_PARAMS, sessionId="child-sess-control",
            toolCallId="call-child"))
        resolved_sid = MSP_SID
        if SCENARIO == "child_then_parent_approval":
            resolved_sid = "child-sess-control"
        notify("approval/resolved", {
            "sessionId": resolved_sid, "approvalId": "ap-1",
            "itemId": "it-ap", "turnId": tid, "decision": "approved",
            "resolvedBy": "policy", "policyResult": "allowed",
            "stageEvidence": [], "sourceRange": {"start": 0, "end": 1},
            "viewCursor": "cur-ap-resolved"})
        if SCENARIO == "child_then_parent_approval":
            notify("approval/requested", dict(
                APPROVAL_PARAMS, toolCallId="call-parent"))
    elif SCENARIO == "question_settled_elsewhere":
        notify("userInput/requested", question_params("ui-1"))
        notify("userInput/settled", {
            "sessionId": MSP_SID, "userInputId": "ui-1", "outcome": "cancelled",
            "answers": [], "clarification": None, "decidedByCommandId": None,
            "reason": "answered in another client",
            "sourceRange": {"start": 0, "end": 1}, "viewCursor": "cur-settled"})
    elif SCENARIO == "approval_req":
        # Reissued multi-stage style: a server-initiated REQUEST with its
        # own id, no notification. Adapter must ack it AND bridge it.
        send({"jsonrpc": "2.0", "id": 9100, "method": "approval/request",
              "params": dict(APPROVAL_PARAMS)})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO in ("questions", "questions_multiple", "questions_resume"):
        qid = "ui-2" if SCENARIO == "questions_resume" else "ui-1"
        if (USER_INPUT_DIALOGS[0]
                or os.environ.get("FAKE_IGNORE_USER_INPUT_DIALOGS") == "1"):
            notify("userInput/requested", question_params(qid))
            if SCENARIO == "questions_resume":
                # The request and view notification also describe the same ask.
                send({"jsonrpc": "2.0", "id": 9200, "method": "userInput/request",
                      "params": question_params(qid)})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "questions_partial":
        # A two-question ask whose turn stays open until the client answers
        # every question or settles the prompt through userInput/interrupt.
        QUESTION_TURN[0] = tid
        notify("userInput/requested", question_params("ui-pair"))
    elif SCENARIO == "tool_huge_output":
        notify("item/completed", {**base, "item": {
            "itemId": "it-big", "kind": "toolCall", "callId": "call-big",
            "status": "completed", "tool": "read",
            "args": {"path": "/tmp/big"}, "result": "START" + "x" * 19980 + "FAILURE AT END!"}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "tool_host_truncated":
        notify("item/completed", {**base, "item": {
            "itemId": "it-ht", "kind": "toolCall", "callId": "call-ht",
            "status": "completed", "tool": "read",
            "args": {"path": "/tmp/ht"}, "result": "short bounded text",
            "truncated": True}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO in ("tool_stored_output", "tool_output_unavailable"):
        availability = "missing" if SCENARIO == "tool_output_unavailable" else "available"
        notify("item/completed", {**base, "item": {
            "itemId": "it-stored", "kind": "toolCall", "callId": "call-stored",
            "status": "completed", "tool": "apply_patch",
            "args": {"path": "/tmp/x"}, "visibleOutput": "bounded prefix",
            "truncated": True,
            "outputRef": {"availability": availability, "byteLen": 20,
                           "id": "out-1", "kind": "tool_output",
                           "mediaType": "text/plain", "uri": "muse://out-1"},
            "patchRef": {"availability": availability, "byteLen": 31,
                          "id": "patch-1", "kind": "tool_patch",
                          "mediaType": "application/json", "uri": "muse://patch-1"},
            "patchSummary": {"files": 2, "added": 4, "removed": 1}}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "host_exit_quiet":
        # Crash immediately after the turn/start ack: the turn is in flight
        # when the host dies, and the replacement host reports an idle fold.
        CRASH_AFTER_ACK[0] = True
    elif SCENARIO in ("host_exit_classified", "host_exit_relaunch_unavailable"):
        # Exit after the admission ack so the adapter can classify the
        # successful spawn separately from a launch/spawn failure.
        CRASH_AFTER_ACK[0] = True
    elif SCENARIO == "host_crash_loop":
        # First generation: crash after a turn ack. Every replacement crashes
        # right after its session/resume ack (see result_for), so the host
        # never stays up and the adapter must stop relaunching it.
        CRASH_AFTER_ACK[0] = True
    elif SCENARIO == "host_exit":
        # Complete the turn, then die like a crashed host once the ack is on
        # the wire: the adapter must restart, re-attach, and keep serving.
        notify("item/completed", {**base, "item": {
            "itemId": "it-hx", "kind": "agentMessage", "status": "completed",
            "text": "before the crash"}})
        notify("turn/completed", {**base, "terminal": "completed"})
        CRASH_AFTER_ACK[0] = True
    elif SCENARIO == "view_health":
        notify("session/viewHealthChanged", {
            "sessionId": MSP_SID, "health": "unavailable",
            "noneReason": "projectionUnavailable"})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "todo":
        notify("session/todoListChanged", {
            "sessionId": MSP_SID, "viewCursor": "cur-t1",
            "revision": 1, "sourceTool": "todo_write",
            "items": TODO_ITEMS})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "todo_cleared":
        notify("session/todoListChanged", {
            "sessionId": MSP_SID, "viewCursor": "cur-t1",
            "revision": 1, "sourceTool": "todo_write", "items": TODO_ITEMS})
        notify("session/todoListChanged", {
            "sessionId": MSP_SID, "viewCursor": "cur-t2",
            "revision": 2, "sourceTool": "todo_write", "items": []})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "reasoning_stream":
        rid = "it-r1"
        notify("item/started", {**base, "item": {
            "itemId": rid, "kind": "reasoning", "status": "inProgress",
            "revision": 1}})
        notify("item/delta", {"sessionId": MSP_SID, "itemId": rid,
                              "field": "summary.0", "delta": "Considering ",
                              "viewCursor": "cur-r1"})
        notify("item/delta", {"sessionId": MSP_SID, "itemId": rid,
                              "field": "summary.0", "delta": "the schema",
                              "viewCursor": "cur-r2"})
        notify("item/delta", {"sessionId": MSP_SID, "itemId": rid,
                              "field": "summary.1", "delta": "Then testing",
                              "viewCursor": "cur-r3"})
        notify("item/completed", {**base, "item": {
            "itemId": rid, "kind": "reasoning", "status": "completed",
            "revision": 2, "truncated": False,
            "summary": ["Considering the schema", "Then testing"]}})
        notify("item/completed", {**base, "item": {
            "itemId": "it-m1", "kind": "agentMessage", "status": "completed",
            "text": "done"}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "subagent_native":
        sid_item = "it-subn"
        notify("item/started", {**base, "item": {
            "itemId": sid_item, "kind": "subagent", "status": "inProgress",
            "revision": 1, "subagentId": "sub-n1", "agentPath": "researcher",
            "depth": 1, "objective": "survey failing tests",
            "childSessionId": "child-sess-native", "controlStatus": "running"}})
        notify("item/completed", {**base, "item": {
            "itemId": sid_item, "kind": "subagent", "status": "completed",
            "revision": 2, "subagentId": "sub-n1", "agentPath": "researcher",
            "depth": 1, "objective": "survey failing tests",
            "childSessionId": "child-sess-native", "controlStatus": "closed",
            "result": {"summary": "native child finished",
                       "evidenceRefs": [], "artifactRefs": []}}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "subagent_result_ready":
        # Three control-tool children reach resultReady while their items
        # stay in progress. Only b and c are later closed; c's result carries
        # an errorKind, which the host closes as failed (#430).
        children = {"a": {}, "b": {}, "c": {"errorKind": "provider_error"}}
        for n, err in children.items():
            result = {"summary": f"task {n} done", "evidenceRefs": [],
                      "artifactRefs": [], **err}
            item = {"itemId": f"it-ready-{n}", "kind": "subagent",
                    "status": "inProgress", "subagentId": f"subagent-{n}",
                    "agentPath": "researcher", "depth": 1,
                    "objective": f"task {n}",
                    "childSessionId": f"child-sess-ready-{n}"}
            notify("item/started", {**base, "item": {
                **item, "revision": 1, "controlStatus": "running"}})
            notify("item/updated", {**base, "item": {
                **item, "revision": 2, "controlStatus": "running"}})
            notify("item/updated", {**base, "item": {
                **item, "revision": 3, "controlStatus": "resultReady",
                "result": result}})
            notify("item/updated", {**base, "item": {
                **item, "revision": 4, "controlStatus": "resultReady",
                "result": result}})
            if n == "a" and os.environ.get("FAKE_SUBAGENT_RERUN") == "1":
                # The owner messages the settled child again: it runs, then
                # holds a new result. A test can hold the rerun until the
                # child transcript read has been answered, so the rerun can
                # land while that read is replaying its transcript.
                rerun = result
                if os.environ.get("FAKE_SUBAGENT_RERUN_FAILS") == "1":
                    rerun = {**result, "errorKind": "provider_error"}
                if os.environ.get("FAKE_SUBAGENT_RERUN_AFTER_READ") == "1":
                    PENDING_RERUN[0] = (dict(base), dict(item), rerun)
                else:
                    notify("item/updated", {**base, "item": {
                        **item, "revision": 5, "controlStatus": "running"}})
                    notify("item/updated", {**base, "item": {
                        **item, "revision": 6, "controlStatus": "resultReady",
                        "result": rerun}})
            if n != "a":
                notify("item/completed", {**base, "item": {
                    **item, "revision": 5, "controlStatus": "closed",
                    "status": "failed" if err else "completed",
                    "result": result}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "subagent_control":
        control = os.environ.get("FAKE_SUBAGENT_CONTROL_STATUS", "running")
        item_status = os.environ.get("FAKE_SUBAGENT_ITEM_STATUS", "inProgress")
        notify("item/started", {**base, "item": {
            "itemId": "it-sub-control", "kind": "subagent",
            "status": item_status, "revision": 1, "subagentId": "sub-control",
            "agentPath": "researcher", "depth": 1,
            "objective": "hold the control test open",
            "childSessionId": "child-sess-control",
            "controlStatus": control}})
    elif SCENARIO == "subagent_child_approval":
        notify("item/started", {**base, "item": {
            "itemId": "it-sub-control", "kind": "subagent",
            "status": "inProgress", "revision": 1, "subagentId": "sub-control",
            "agentPath": "researcher", "depth": 1,
            "objective": "hold the approval test open",
            "childSessionId": "child-sess-control", "controlStatus": "running"}})
        notify("approval/requested", dict(
            APPROVAL_PARAMS, sessionId="child-sess-control", availableChoices=[]))
    elif SCENARIO == "subagent":
        sid_item = "it-sub1"
        notify("item/started", {**base, "item": {
            "itemId": sid_item, "kind": "subagent", "status": "inProgress",
            "revision": 1, "subagentId": "sub-1", "agentPath": "researcher",
            "depth": 1, "objective": "survey failing tests",
            "childSessionId": "child-sess-1", "controlStatus": "running"}})
        notify("item/completed", {**base, "item": {
            "itemId": sid_item, "kind": "subagent", "status": "completed",
            "revision": 2, "subagentId": "sub-1", "agentPath": "researcher",
            "depth": 1, "objective": "survey failing tests",
            "childSessionId": "child-sess-1", "controlStatus": "closed",
            "result": {"summary": "child finished", "evidenceRefs": [],
                       "artifactRefs": []}}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "workflow":
        wf = "it-wf1"
        notify("item/updated", {**base, "item": {
            "itemId": wf, "kind": "workflow", "status": "inProgress",
            "revision": 2, "workflowRunId": "wfr-1", "entryId": "triage-batch",
            "scriptId": "triage@sha256:aa10", "triggerSource": "modelProposal",
            "children": [{"childId": "c1", "attempt": 1, "status": "started",
                          "phase": "triage", "label": "triage issue #1"}]}})
        notify("item/completed", {**base, "item": {
            "itemId": wf, "kind": "workflow", "status": "completed",
            "revision": 3, "workflowRunId": "wfr-1", "entryId": "triage-batch",
            "scriptId": "triage@sha256:aa10", "triggerSource": "modelProposal",
            "children": [{"childId": "c1", "attempt": 1, "status": "completed",
                          "label": "triage issue #1"}]}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "workflow_control":
        wf = "it-wf-control"
        WORKFLOW_TURN[0] = tid
        notify("item/updated", {**base, "item": {
            "itemId": wf, "kind": "workflow", "status": "inProgress",
            "revision": 2, "workflowRunId": "wfr-control",
            "entryId": "triage-batch", "scriptId": "triage@sha256:aa10",
            "triggerSource": "modelProposal",
            "children": [{"childId": "c1", "attempt": 1, "status": "started",
                          "phase": "triage", "label": "triage issue #1",
                          "modelId": "muse-spark-1.3"}]}})
    elif SCENARIO == "hook_run":
        # A configured hook runs around the turn: the item opens, settles with
        # its durable outcome, and the inventory (hook/list) names the handler.
        notify("item/started", {**base, "item": {
            "itemId": "it-hook", "kind": "hookRun", "status": "inProgress",
            "revision": 1, "hookKey": "fmt-on-save", "event": "postToolUse",
            "label": "Format on save"}})
        notify("item/completed", {**base, "item": {
            "itemId": "it-hook", "kind": "hookRun", "status": "completed",
            "revision": 2, "hookKey": "fmt-on-save", "event": "postToolUse",
            "label": "Format on save", "runStatus": "completed",
            "reason": "formatted 2 files"}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "media_upload":
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "task_list_seed":
        # A turn after the resume settles the seeded item-backed task; its
        # item id is the host task id the seed announced.
        notify("item/completed", {**base, "item": {
            "itemId": "it-bg-seed", "kind": "toolCall", "callId": "call-bg-seed",
            "status": "completed", "revision": 2, "tool": "workspace-shell",
            "args": {"command": "npm watch"}, "background": True,
            "backgroundInitiator": "timeout"}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "async_task":
        # A backgrounded toolCall plus a user-shell item: both are async work.
        work_item = {
            "itemId": "it-bg1", "kind": "toolCall", "callId": "call-bg1",
            "status": "inProgress", "revision": 2, "tool": "workspace-shell",
            "args": {"command": "npm watch"}, "background": True,
            "backgroundInitiator": "user"}
        if os.environ.get("FAKE_WORK_ID", ""):
            work_item["workId"] = os.environ["FAKE_WORK_ID"]
        notify("item/updated", {**base, "item": work_item})
        notify("item/started", {"sessionId": MSP_SID, "item": {
            "itemId": "it-sh2", "kind": "userShell", "status": "inProgress",
            "revision": 1, "turnId": None, "commandText": "cargo watch"},
            "viewCursor": "cur-sh2"})
        notify("item/completed", {"sessionId": MSP_SID, "item": {
            "itemId": "it-sh2", "kind": "userShell", "status": "completed",
            "revision": 2, "turnId": None, "commandText": "cargo watch",
            "exitSignal": 9, "visibleOutput": "watching"},
            "viewCursor": "cur-sh3"})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "async_task_stop":
        # Leave a background task live so the ACP task-stop path can target it.
        notify("item/updated", {**base, "item": {
            "itemId": "it-bg-stop", "kind": "toolCall", "callId": "call-bg-stop",
            "status": "inProgress", "revision": 1, "tool": "workspace-shell",
            "args": {"command": "npm watch"}, "background": True,
            "backgroundInitiator": "user"}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "async_task_stop_all":
        # Keep two background tasks live until ACP session/cancel maps to the
        # MSP blanket command.
        for item_id, call_id, command in [
            ("it-bg-all-1", "call-bg-all-1", "npm watch"),
            ("it-bg-all-2", "call-bg-all-2", "cargo watch"),
        ]:
            notify("item/updated", {**base, "item": {
                "itemId": item_id, "kind": "toolCall", "callId": call_id,
                "status": "inProgress", "revision": 1, "tool": "workspace-shell",
                "args": {"command": command}, "background": True,
                "backgroundInitiator": "user"}})
    elif SCENARIO == "usershell_item":
        notify("item/completed", {"sessionId": MSP_SID, "item": {
            "itemId": "it-sh1", "kind": "userShell", "status": "completed",
            "revision": 1, "turnId": None, "commandText": "git status",
            "exitCode": 0, "visibleOutput": "## main", "durationMs": 120},
            "viewCursor": "cur-sh1"})
        notify("item/completed", {**base, "item": {
            "itemId": "it-m2", "kind": "agentMessage", "status": "completed",
            "text": "shell done"}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "unknown_kind":
        notify("item/completed", {**base, "item": {
            "itemId": "it-u1", "kind": "hologramPreview", "status": "completed",
            "revision": 1, "fallbackText": "Previewed a hologram"}})
        notify("item/completed", {**base, "item": {
            "itemId": "it-u2", "kind": "mysteryKind", "status": "completed",
            "revision": 1}})
        notify("item/completed", {**base, "item": {
            "itemId": "it-m3", "kind": "agentMessage", "status": "completed",
            "text": "done"}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "goal_branch":
        goal = {"objective": "Green the suite", "status": "active",
                "percentComplete": 42,
                "currentWork": "Fixing fold tests",
                "nextWork": "Re-run CI"}
        if os.environ.get("FAKE_GOAL_STAMPS") == "1":
            # Muse 1.4.11 stamps, verbatim from the durable goal row.
            goal.update({"createdAtMs": 1792432422000,
                         "updatedAtMs": 1792436022000})
        notify("session/goalChanged", {
            "sessionId": MSP_SID, "viewCursor": "cur-g1", "goal": goal})
        notify("session/branchChanged", {
            "sessionId": MSP_SID, "viewCursor": "cur-b1",
            "branch": "feat/msp", "vcs": "git",
            "workspaceRoot": "/home/me/src/proj"})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "goal_clear":
        notify("session/goalChanged", {
            "sessionId": MSP_SID, "viewCursor": "cur-g1",
            "goal": {"objective": "Old", "status": "active",
                     "percentComplete": 10}})
        notify("session/goalChanged", {
            "sessionId": MSP_SID, "viewCursor": "cur-g2", "goal": None})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "reasoning_quiet":
        # No deltas: the completed summary must still be emitted once.
        notify("item/completed", {**base, "item": {
            "itemId": "it-r9", "kind": "reasoning", "status": "completed",
            "revision": 1, "summary": ["Committed thought"]}})
        notify("item/completed", {**base, "item": {
            "itemId": "it-m9", "kind": "agentMessage", "status": "completed",
            "text": "done"}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "queued":
        if TURNS[0] == 2:
            notify("turn/completed", {"sessionId": MSP_SID,
                                     "turnId": "turn-1",
                                     "terminal": "completed"})
            notify("turn/completed", {"sessionId": MSP_SID,
                                     "turnId": "turn-2",
                                     "terminal": "completed"})
    elif SCENARIO == "cancel_request":
        # Leave the running turn and all queued turns open. The test drives
        # the targeted reclaim, then uses session/cancel to clean up the
        # remaining turns and prove they were left alone.
        pass
    elif SCENARIO == "unqueued":
        notify("turn/unqueued", dict(base))
    elif SCENARIO == "retracted":
        # The submission is durably retracted: no turn/completed follows.
        # An absent outcome reads as accepted; the env var exercises declined.
        retract = {**base, "commandId": params.get("commandId", "")}
        outcome = os.environ.get("FAKE_RETRACT_OUTCOME", "")
        if outcome:
            retract["outcome"] = outcome
        notify("turn/retracted", retract)
    elif SCENARIO == "retract_then_completed":
        # A terminal still arrives after the retract: settle exactly once.
        notify("turn/retracted", {**base, "commandId": params.get("commandId", "")})
        notify("turn/completed", {**base, "terminal": "cancelled"})
    elif SCENARIO == "declined_retract_then_completed":
        # The interrupt still stops the turn, but the submission stood, so
        # the adapter must wait for the ordinary terminal instead of settling
        # cancelled at the retract event.
        declined = {**base, "commandId": params.get("commandId", ""),
                    "outcome": "declined"}
        notify("turn/retracted", declined)
        if os.environ.get("FAKE_DECLINED_RETRACT_TWICE") == "1":
            notify("turn/retracted", declined)
        notify("item/completed", {**base, "item": {
            "itemId": "it-declined-retract", "kind": "agentMessage",
            "status": "completed", "revision": 1,
            "text": "continued after declined retract"}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "declined_retract_quiet":
        declined = {**base, "commandId": params.get("commandId", ""),
                    "outcome": "declined"}
        notify("turn/retracted", declined)
        if os.environ.get("FAKE_DECLINED_RETRACT_TWICE") == "1":
            notify("turn/retracted", declined)
    elif SCENARIO == "declined_retract_after_completed":
        notify("turn/completed", {**base, "terminal": "cancelled"})
        notify("turn/retracted", {**base,
                                  "commandId": params.get("commandId", ""),
                                  "outcome": "declined"})
    elif SCENARIO == "retry_then_completed":
        # Retry is non-terminal: the later completion settles, exactly once.
        notify("turn/retryScheduled", {**base,
                                      "attempt": 1, "nextAttempt": 2,
                                      "maxAttempts": 3, "retryDelayMs": 2000,
                                      "reason": "provider stream disconnected",
                                      "errorKind": "overloaded", "httpStatus": 529,
                                      "system": "meta"})
        notify("item/completed", {**base, "item": {
            "itemId": "it-rt", "kind": "agentMessage",
            "status": "completed", "text": "recovered"}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "model_retry_then_completed":
        # The model-layer sibling (Muse 1.4.8) is equally non-terminal. The
        # errorKind is open vocabulary and system/httpStatus are optional, so
        # an unknown kind with both omitted must still fold.
        # A copy arriving after the terminal (a replay) is stale and must not
        # reopen the hint.
        def model_retry(attempt, cursor):
            record = {"id": f"ev-{cursor}", "sequence": attempt}
            notify("turn/modelRetryScheduled", {**base,
                                               "attempt": attempt,
                                               "nextAttempt": attempt + 1,
                                               "maxAttempts": 4, "retryDelayMs": 1500,
                                               "errorKind": "someFutureKind",
                                               "viewCursor": cursor,
                                               "sourceRange": {"first": record,
                                                               "last": record,
                                                               "stream": {"id": "st-1",
                                                                          "kind": "session"}}})
        model_retry(1, "cur-mr")
        notify("item/completed", {**base, "item": {
            "itemId": "it-mr", "kind": "agentMessage",
            "status": "completed", "text": "recovered"}})
        notify("turn/completed", {**base, "terminal": "completed"})
        model_retry(2, "cur-mr-stale")
    elif SCENARIO == "model_attempt_after_retry":
        # Muse 1.4.15: `turn/modelAttemptStarted` opens each model attempt.
        # The first one comes before any retry and changes nothing; the one
        # after a scheduled retry ends that backoff, so its hint goes away
        # before the reply streams.
        def attempt_started(cursor):
            record = {"id": f"ev-{cursor}", "sequence": 1}
            notify("turn/modelAttemptStarted", {**base, "viewCursor": cursor,
                                                "sourceRange": {"first": record,
                                                                "last": record,
                                                                "stream": {"id": "st-1",
                                                                           "kind": "session"}}})
        attempt_started("cur-ma-1")
        notify("turn/modelRetryScheduled", {**base, "attempt": 1, "nextAttempt": 2,
                                           "maxAttempts": 4, "retryDelayMs": 1500,
                                           "viewCursor": "cur-ma-retry"})
        attempt_started("cur-ma-2")
        notify("item/completed", {**base, "item": {
            "itemId": "it-ma", "kind": "agentMessage",
            "status": "completed", "text": "second attempt answered"}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "foreground_then_completed":
        # Foreground completion is non-terminal: background reminder checks
        # still hold the turn open, so only the later completion settles.
        notify("item/completed", {**base, "item": {
            "itemId": "it-fg", "kind": "agentMessage",
            "status": "completed", "text": "foreground done"}})
        notify("turn/foregroundCompleted", {**base,
                                            "blockingAgents": ["agent-1", "agent-2"],
                                            "viewCursor": "cur-fg",
                                            "sourceRange": {"start": 0, "end": 1}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "message_phase":
        # The 1.4.8 agent-message phase rides the completed item: commentary
        # stays distinguishable from the final answer, and an unknown value
        # still renders its text as the final answer.
        notify("item/completed", {**base, "item": {
            "itemId": "it-commentary", "kind": "agentMessage",
            "status": "completed", "text": "working through it",
            "messagePhase": "commentary"}})
        notify("item/completed", {**base, "item": {
            "itemId": "it-final", "kind": "agentMessage",
            "status": "completed", "text": "done",
            "messagePhase": "someday"}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "foreground_then_retracted":
        # A retract settles the prompt while background checks hold the turn.
        notify("turn/foregroundCompleted", {**base,
                                            "blockingAgents": ["agent-1"],
                                            "viewCursor": "cur-fg",
                                            "sourceRange": {"start": 0, "end": 1}})
        notify("turn/retracted", {**base, "commandId": params.get("commandId", "")})
    elif SCENARIO == "usage":
        # A tokenUsage before any contextUsage has no used/size pair and
        # must be held back, not emitted with nulls.
        notify("session/tokenUsage", {
            "sessionId": MSP_SID, "turnId": tid,
            "promptTokens": 100, "totalTokens": 120, "modelId": "fake-model",
            "usage": {"inputTokens": 100, "outputTokens": 20,
                      "cachedTokens": 0, "reasoningTokens": 0},
            "viewCursor": "cur-0", "sourceRange": {"start": 0, "end": 1},
            "cumulative": cumulative_totals(100, 20)})
        notify("session/contextUsage", {
            "sessionId": MSP_SID, "usedTokens": 1234, "windowTokens": 200000,
            "pressure": "normal", "viewCursor": "cur-1",
            "sourceRange": {"start": 0, "end": 1}})
        notify("session/tokenUsage", {
            "sessionId": MSP_SID, "turnId": tid,
            "promptTokens": 1000, "totalTokens": 1500, "modelId": "fake-model",
            "usage": {"inputTokens": 1000, "outputTokens": 500,
                      "cachedTokens": 0, "reasoningTokens": 0},
            "viewCursor": "cur-2", "sourceRange": {"start": 0, "end": 2},
            "cumulative": cumulative_totals(5000, 2500)})
        # Pre-schema record: no modelId, so an unpriced leg. Totals still
        # advance; the running cost must not.
        notify("session/tokenUsage", {
            "sessionId": MSP_SID, "turnId": tid,
            "promptTokens": 1000, "totalTokens": 1500,
            "usage": {"inputTokens": 1000, "outputTokens": 500,
                      "cachedTokens": 0, "reasoningTokens": 0},
            "viewCursor": "cur-3", "sourceRange": {"start": 0, "end": 3},
            "cumulative": cumulative_totals(6000, 3000)})
        notify("item/completed", {**base, "item": {
            "itemId": "it-1", "kind": "agentMessage",
            "status": "completed", "text": "done"}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "usage_cached":
        # Cached tokens are a subset of prompt tokens: the estimate must
        # charge them at the catalog cached rate, not the full input rate.
        notify("session/contextUsage", context_usage(1500, "cur-1"))
        notify("session/tokenUsage", {
            "sessionId": MSP_SID, "turnId": tid,
            "promptTokens": 1000, "totalTokens": 1500, "modelId": "fake-model",
            "usage": {"inputTokens": 1000, "outputTokens": 500,
                      "cachedTokens": 800, "reasoningTokens": 0},
            "viewCursor": "cur-2", "sourceRange": {"start": 0, "end": 2},
            "cumulative": {"promptTokens": 1000, "outputTokens": 500,
                           "totalTokens": 1500}})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO in ("subscription_usage", "subscription_first_observation"):
        # The notification is host-global and carries no sessionId. The
        # adapter must attach it to every ACP session without treating it as
        # token usage or a local cost estimate.
        notify("session/contextUsage", context_usage(1500, "cur-1"))
        notify("usage/changed", subscription_usage(23, 61))
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "usage_turn":
        # Two model calls in one turn, from two models, plus a replay of the
        # second leg's view cursor. The prompt result must carry the sum of
        # the two distinct legs, the replay counted once.
        notify("session/contextUsage", context_usage(1500, "cur-1"))
        leg_a = {
            "sessionId": MSP_SID, "turnId": tid,
            "promptTokens": 1000, "totalTokens": 1500, "modelId": "fake-model",
            "durationMs": 1200,
            "usage": {"inputTokens": 1000, "outputTokens": 500,
                      "cachedTokens": 200, "reasoningTokens": 50,
                      "cacheReadTokens": 200, "cacheWriteTokens": 30},
            "viewCursor": "cur-2", "sourceRange": {"start": 0, "end": 2},
            "cumulative": {"promptTokens": 1000, "outputTokens": 500,
                           "totalTokens": 1500}}
        leg_b = {
            "sessionId": MSP_SID, "turnId": tid,
            "promptTokens": 400, "totalTokens": 700, "modelId": "other-model",
            "durationMs": 800,
            "usage": {"inputTokens": 400, "outputTokens": 300,
                      "cachedTokens": 0, "reasoningTokens": 10},
            "viewCursor": "cur-3", "sourceRange": {"start": 0, "end": 3},
            "cumulative": {"promptTokens": 1400, "outputTokens": 800,
                           "totalTokens": 2200}}
        notify("session/tokenUsage", leg_a)
        notify("session/tokenUsage", leg_b)
        notify("session/tokenUsage", dict(leg_b))
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "usage_turn_cancelled":
        # One leg, then a cancelled terminal: the settled prompt result still
        # reports what the turn spent.
        notify("session/tokenUsage", {
            "sessionId": MSP_SID, "turnId": tid,
            "promptTokens": 1000, "totalTokens": 1500, "modelId": "fake-model",
            "durationMs": 700,
            "usage": {"inputTokens": 1000, "outputTokens": 500,
                      "cachedTokens": 0, "reasoningTokens": 0},
            "viewCursor": "cur-2", "sourceRange": {"start": 0, "end": 2},
            "cumulative": {"promptTokens": 1000, "outputTokens": 500,
                           "totalTokens": 1500}})
        notify("turn/completed", {**base, "terminal": "cancelled"})
    elif SCENARIO == "gap_after_next":
        # A real host flushes the gap bracket at its next ACCEPTED delivery,
        # so `next` (cur-3) is folded before the view/gap that names the
        # hole. cur-2 was dropped from the live stream.
        notify("item/completed", gap_message(tid, "A", "cur-1"))
        notify("item/completed", gap_message(tid, "C", "cur-3"))
        notify("view/gap", {"sessionId": MSP_SID,
                            "after": "cur-1", "next": "cur-3"})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "gap_ephemeral_next":
        # `next` names an ephemeral item/delta, which view/page never serves.
        # The turn's durable terminal follows the gap on the live stream.
        notify("item/completed", gap_message(tid, "A", "cur-1"))
        notify("item/delta", {"sessionId": MSP_SID, "itemId": "gap-streaming",
                              "delta": "partial", "viewCursor": "cur-3"})
        notify("view/gap", {"sessionId": MSP_SID,
                            "after": "cur-1", "next": "cur-3"})
        notify("turn/completed", {**base, "terminal": "completed",
                                  "viewCursor": "cur-5"})
    elif SCENARIO == "gap_cursor_cycle":
        notify("item/completed", gap_message(tid, "A", "cur-1"))
        notify("item/completed", gap_message(tid, "C", "cur-9"))
        notify("view/gap", {"sessionId": MSP_SID,
                            "after": "cur-1", "next": "cur-9"})
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "usage_gap":
        # cur-3 is delivered twice: once by the view/gap refill page and
        # once on the live stream. Two distinct completions, one price each.
        notify("session/contextUsage", context_usage(120, "cur-1"))
        notify("view/gap", {"sessionId": MSP_SID,
                            "after": "cur-1", "next": "cur-3"})
        notify("session/tokenUsage", token_usage("cur-3", 1000, 500, 1100, 520))
        notify("session/contextUsage", context_usage(1620, "cur-4"))
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO in ("usage_rates_dropped", "usage_rates_empty",
                      "usage_rates_invalid", "usage_rates_failure"):
        if TURNS[0] == 1:
            notify("session/contextUsage", context_usage(120, "cur-1"))
        notify("session/tokenUsage", token_usage(
            f"cur-{TURNS[0] + 1}", 100, 20, 100 * TURNS[0], 20 * TURNS[0]))
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "usage_inline_nosnapshot":
        # The occupancy only ever arrives live; the totals must already be
        # the ones read back from the durable page, never null.
        notify("session/contextUsage", context_usage(1500, "cur-9"))
        notify("session/tokenUsage", token_usage("cur-10", 100, 20, 400, 80))
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "usage_snapshot_null":
        # Turn 1 establishes real occupancy; turn 2 runs after a reattach
        # whose snapshot has no contextUsage, and reports no new occupancy.
        if TURNS[0] == 1:
            notify("session/contextUsage", context_usage(120, "cur-1"))
        notify("session/tokenUsage", token_usage(
            f"cur-{TURNS[0] + 1}", 100, 20, 100 * TURNS[0], 20 * TURNS[0]))
        notify("turn/completed", {**base, "terminal": "completed"})
    elif SCENARIO == "usage_resume":
        # Occupancy is unchanged after the resume, so the host emits no
        # contextUsage: only the restored window makes this leg sendable.
        notify("session/tokenUsage", token_usage("cur-10", 100, 20, 200, 40))
        notify("turn/completed", {**base, "terminal": "completed"})
    disposition = (
        "queued"
        if SCENARIO == "deferred_launch_error"
        or (SCENARIO in ("queued", "cancel_request") and TURNS[0] > 1)
        else "started"
    )
    return {
        "commandId": params.get("commandId", ""),
        "status": "accepted",
        "turnId": tid,
        "disposition": disposition,
        "startedNewTurn": disposition == "started",
    }


def result_for(method, msg):
    if REVIEW_HOST:
        if method == "session/start":
            REVIEW_SESSIONS[0] += 1
            log_method(f"review-session-{REVIEW_SESSIONS[0]}")
            return {"session": session_obj(
                        session_id=f"msp-reviewer-{REVIEW_SESSIONS[0]}"),
                    "viewCursor": "cur-review"}
        if method == "turn/start":
            log_input(msg.get("params", {}))
            return {"status": "accepted"}
    if method == "initialize":
        requested = (msg.get("params", {}).get("capabilities", {})
                     .get("requestedCapabilities", []))
        granted = (["sessionListStream"]
                   if SCENARIO == "session_list_stream"
                   and "sessionListStream" in requested else [])
        if SCENARIO.startswith("user_shell") and "userShell" in requested:
            granted.append("userShell")
        SESSION_MCP[0] = ("sessionMcp" in requested
                          and os.environ.get("FAKE_NO_SESSION_MCP") != "1")
        if SESSION_MCP[0]:
            granted.append("sessionMcp")
        FEEDBACK[0] = ("feedback" in requested
                       and os.environ.get("FAKE_NO_FEEDBACK") != "1")
        if FEEDBACK[0]:
            granted.append("feedback")
        CUA_GRANTED[0] = ("computerUseSetup" in requested
                          and os.environ.get("FAKE_NO_COMPUTER_USE") != "1")
        if CUA_GRANTED[0]:
            granted.append("computerUseSetup")
        CUA_HOST_GRANTED[0] = ("computerUseHostSetup" in requested
                               and os.environ.get("FAKE_NO_COMPUTER_USE_HOST") != "1")
        if CUA_HOST_GRANTED[0]:
            granted.append("computerUseHostSetup")
        SESSION_RENAME[0] = ("sessionRename" in requested
                             and os.environ.get("FAKE_NO_SESSION_RENAME") != "1")
        if SESSION_RENAME[0]:
            granted.append("sessionRename")
        USER_INPUT_DIALOGS[0] = msg.get("params", {}).get("capabilities", {}).get(
            "userInputDialogs", True) is not False
        EXPERIMENTAL_API[0] = msg.get("params", {}).get("capabilities", {}).get(
            "experimentalApi") is True
        result = {
            "schema": SCHEMA,
            "grantedCapabilities": granted,
            "serverInfo": {
                "name": "muse-session-server-fixture",
                "version": os.environ.get("FAKE_SERVER_VERSION", "0.0.0-fixture"),
            },
        }
        if os.environ.get("FAKE_SESSION_DURABILITY", ""):
            result["sessionDurability"] = os.environ["FAKE_SESSION_DURABILITY"]
        if os.environ.get("FAKE_SANDBOX_AVAILABILITY", ""):
            result["sandboxAvailability"] = os.environ["FAKE_SANDBOX_AVAILABILITY"]
        if os.environ.get("FAKE_SANDBOX_UNAVAILABLE_REASON", ""):
            result["sandboxUnavailableReason"] = os.environ["FAKE_SANDBOX_UNAVAILABLE_REASON"]
        return result
    if method == "approval/listPending":
        if SCENARIO == "pending_reconcile":
            return {"approvals": [dict(APPROVAL_PARAMS, approvalId="ap-reconcile")],
                    "userInputs": [question_params("ui-reconcile")]}
        if SCENARIO == "pending_reconcile_dup":
            # The same approval the adapter is already displaying.
            return {"approvals": [dict(APPROVAL_PARAMS)], "userInputs": []}
        if (SCENARIO == "resolved_ghost"
                and os.environ.get("FAKE_GHOST_REISSUE") != "1"):
            # The host wrongly reports a terminal approval as pending,
            # alongside a distinct genuine one (issue #238).
            return {"approvals": [
                        approval_params(approvalId="ap-stale",
                                        toolCallId="call-stale"),
                        approval_params(approvalId="ap-live",
                                        toolCallId="call-live")],
                    "userInputs": []}
        if SCENARIO == "status_flags":
            return {"approvals": [dict(APPROVAL_PARAMS, approvalId="ap-status")],
                    "userInputs": [question_params("ui-status")]}
        return {"approvals": [], "userInputs": []}
    if method == "usage/read":
        USAGE_READS[0] += 1
        if SCENARIO == "subscription_usage":
            return {"usage": subscription_usage(11, 37)}
        return {}
    if method == "session/start":
        workspace_root = msg.get("params", {}).get("workspaceRoot", "/tmp/fake-ws")
        ACTIVE_WORKSPACE[0] = workspace_root
        result = {"session": session_obj(), "viewCursor": "cur-0"}
        if SCENARIO == "rename_live":
            result["session"]["name"] = "Before rename"
        elif SCENARIO == "rename_resume":
            result["session"]["name"] = "Before resume"
        elif SCENARIO == "rename_clear":
            result["session"]["name"] = "Before clear"
        elif SCENARIO == "name_origin":
            result["session"]["name"] = "Auto name"
            result["session"]["nameOrigin"] = "automatic"
        elif SCENARIO == "generated_name":
            result["session"]["generatedName"] = "Initial short title"
        return result
    if method == "skill/list":
        log_input(msg.get("params", {}))
        SKILL_READS[0] += 1
        if (SCENARIO == "skills_changed" and SKILL_READS[0] > 1
                and os.environ.get("FAKE_SKILL_REFRESH_FAILS") == "1"):
            return {}
        if SCENARIO == "skills_changed" and SKILL_READS[0] > 1:
            return {"skills": [{
                "selector": "review",
                "description": "Review the current changes",
                "displayName": "Review",
                "argumentHint": "what to review",
                "source": "project",
            }]}
        skills = [{
            "selector": "plan",
            "description": "Create a grounded plan",
            "displayName": "Plan",
            "argumentHint": "what to plan",
            "source": "bundled",
        }]
        if SCENARIO == "plugin_control" and not PLUGIN_REMOVED[0]:
            skills.append({
                "selector": "threejs",
                "description": "Build three-dimensional scenes",
                "displayName": "Three.js",
                "source": "plugin",
                "pluginId": "threejs",
            })
        if SCENARIO == "skill_titles":
            # Muse 1.4.8: `title` is the skill's declared name and is absent
            # when the skill declares none; `displayName` stays required.
            skills[0]["title"] = "Grounded Planner"
            skills.append({"selector": "lint", "description": "",
                           "displayName": "Lint", "title": "Style Checker",
                           "source": "user"})
            skills.append({"selector": "tidy", "description": "Tidy imports",
                           "displayName": "Tidy", "source": "project"})
        if os.environ.get("FAKE_DUPLICATE_SKILL") == "1":
            # Two catalog copies of one selector, as a project skill can
            # shadow a bundled one (Muse 1.4.11 `SkillInvocationSource`).
            skills.append({"selector": "plan", "description": "Project plan",
                           "displayName": "Plan", "source": "project"})
        if SCENARIO == "skill_not_found":
            # The catalog read races the skill's removal: the adapter still
            # lists `stale`, but the host no longer resolves it.
            skills.append({"selector": "stale", "description": "Removed",
                           "displayName": "Stale", "source": "project"})
        return {"skills": skills}
    if method == "item/readOutput":
        params = msg.get("params", {})
        offset = params.get("offsetBytes", 0)
        if params.get("outputRef", "").startswith("tool_patch-"):
            log_input({"patchRead": params.get("outputRef")})
            body = json.dumps(patch_document())
            return {"byteLen": len(body.encode()), "content": body,
                    "encoding": "utf8", "eof": True,
                    "mediaType": "application/json", "offsetBytes": offset}
        return {"byteLen": 18, "content": "full stored output",
                "encoding": "utf8", "eof": True,
                "mediaType": "text/plain", "offsetBytes": offset}
    if method == "session/resume":
        if SCENARIO == "host_crash_loop":
            CRASH_AFTER_ACK[0] = True
        params = msg.get("params", {})
        log_input(params)
        # Only the explicitly requested snapshot rung can carry occupancy;
        # the default `auto` rung resolves to inline on the real host.
        snapshot_rung = params.get("history") == "snapshot"
        if (SCENARIO.startswith("fork_history") and FORK_ITEMS
                and params.get("sessionId") == "msp-sess-forked"):
            # The fork keeps the history it copied.
            history = {"mode": "inline", "items": FORK_ITEMS, "snapshot": None}
        elif SCENARIO == "usage_resume":
            history = usage_snapshot_history()
        elif SCENARIO == "reasoning_resume":
            history = reasoning_snapshot_history()
        elif SCENARIO == "todo_resume":
            history = usage_snapshot_history()
            history["snapshot"]["state"]["todoList"] = {
                "items": TODO_ITEMS, "revision": 3,
                "sourceTool": "todo_write"}
        elif SCENARIO == "goal_branch_resume":
            history = usage_snapshot_history()
            history["snapshot"]["state"]["goal"] = {
                "objective": "Snapshot goal", "status": "paused",
                "percentComplete": 5}
            history["snapshot"]["state"]["branch"] = {
                "branch": "main", "vcs": "git",
                "workspaceRoot": "/home/me/src/proj"}
        elif SCENARIO == "usage_snapshot_null":
            history = usage_snapshot_history(context=False)
        elif SCENARIO == "rename_snapshot":
            history = usage_snapshot_history()
            history["snapshot"]["state"]["name"] = "Snapshot name"
        elif SCENARIO == "user_shell_recovered":
            history = {"mode": "inline", "snapshot": None, "items": [{
                "itemId": "shell-explicit", "kind": "userShell", "turnId": None,
                "commandText": "sleep 1", "status": "completed", "revision": 2,
                "exitCode": 7, "visibleOutput": "recovered shell terminal"}]}
        elif SCENARIO == "async_resume":
            history = {"mode": "inline", "snapshot": None, "items": [
                {"itemId": "bg-resumed", "kind": "toolCall",
                 "callId": "call-bg-resumed", "status": "inProgress",
                 "tool": "workspace-shell", "args": {"command": "npm watch"},
                 "background": True, "backgroundInitiator": "timeout"},
                {"itemId": "shell-resumed", "kind": "userShell",
                 "status": "inProgress", "turnId": None,
                 "commandText": "cargo watch"},
                {"itemId": "shell-done", "kind": "userShell",
                 "status": "completed", "turnId": None,
                 "commandText": "old command", "exitCode": 0},
            ]}
            if os.environ.get("FAKE_RESUME_BG_COMPLETION") == "1":
                # Muse 1.4.12: the backgrounded call's completion is in the
                # durable fold while the call itself still reads running.
                # Listed first, so the adapter must restore the task before
                # settling it.
                history["items"].insert(0, {
                    "itemId": "btc-resumed",
                    "kind": "backgroundTerminalCompletion",
                    "status": "completed", "turnId": None,
                    "fallbackText": "Background command failed",
                    "backgroundTerminalCompletion": {
                        "command": "npm watch", "output": "exit 1",
                        "outputTruncated": False,
                        "terminalStatus": "failed",
                        "toolCallId": "call-bg-resumed"}})
        elif SCENARIO == "task_list_seed":
            # The adapter must learn about running work from `task/list`;
            # nothing in this history carries it.
            history = {"mode": "inline", "items": [], "snapshot": None}
        elif SCENARIO == "cards_load":
            # Every host card kind in one inline history, plus one finished
            # backgrounded call beside its durable completion and one
            # still-running backgrounded call (for #393 replay parity).
            history = {"mode": "inline", "snapshot": None, "items": [
                {"itemId": "card-web", "kind": "webSearch", "status": "completed",
                 "turnId": None, "fallbackText": "Searched the web for fixtures"},
                {"itemId": "card-hook", "kind": "hookRun", "status": "completed",
                 "turnId": None, "label": "pre-commit", "runStatus": "failed",
                 "reason": "exited 1"},
                {"itemId": "card-wf", "kind": "workflow", "status": "completed",
                 "turnId": None, "workflowRunId": "wfr-cards",
                 "entryId": "nightly"},
                {"itemId": "card-bg", "kind": "toolCall",
                 "callId": "call-card-bg", "status": "completed",
                 "tool": "workspace-shell", "args": {"command": "npm run build"},
                 "background": True, "visibleOutput": "build done"},
                {"itemId": "card-btc", "kind": "backgroundTerminalCompletion",
                 "status": "completed", "turnId": None,
                 "backgroundTerminalCompletion": {
                     "command": "npm run build", "output": "build done",
                     "outputTruncated": False, "terminalStatus": "completed",
                     "toolCallId": "call-card-bg"}},
                {"itemId": "card-shell", "kind": "userShell", "status": "completed",
                 "turnId": None, "commandText": "cargo test",
                 "visibleOutput": "test ok", "exitCode": 0},
                {"itemId": "card-dmg", "kind": "damagedRange", "status": "completed",
                 "turnId": None,
                 "damagedRange": {"missingRecords": 2, "unreadableLines": 5}},
                {"itemId": "card-cron", "kind": "scheduledFire",
                 "status": "completed", "turnId": None, "jobId": "nightly",
                 "deliveryNumber": 3},
                {"itemId": "card-earlier", "kind": "earlierHistory",
                 "status": "completed", "turnId": None,
                 "earlierHistory": {"messages": [
                     {"role": "user", "text": "earlier question"},
                     {"role": "assistant", "text": "earlier answer"},
                     {"role": "futureRole", "text": "hidden"}]}},
                {"itemId": "card-future", "kind": "futureCardKind",
                 "status": "completed", "turnId": None,
                 "fallbackText": "A future card"},
                {"itemId": "card-mon", "kind": "monitorFeed", "status": "completed",
                 "turnId": None, "monitorId": "mon-cards",
                 "monitorDescription": "Cards monitor", "text": "done"},
                {"itemId": "card-monitor-tool", "kind": "toolCall",
                 "callId": "call-monitor-tool", "status": "completed",
                 "tool": "monitor", "visibleOutput": "watched",
                 "replayHint": {"afterItemId": "card-marker",
                                "rowKinds": ["reminderCheck", "futureRow"]},
                 "args": {"description": "Watched monitor"}},
                {"itemId": "card-marker", "kind": "toolCall",
                 "callId": "call-marker", "status": "completed",
                 "tool": "bash", "visibleOutput": "marker",
                 "args": {"command": "true"}},
                {"itemId": "card-active", "kind": "toolCall",
                 "callId": "call-card-active", "status": "inProgress",
                 "tool": "workspace-shell", "args": {"command": "npm watch"},
                 "background": True},
            ]}
        elif SCENARIO == "task_list_seed":
            # The adapter must learn about running work from `task/list`;
            # nothing in this history carries it.
            history = {"mode": "inline", "items": [], "snapshot": None}
        elif SCENARIO in ("usage_inline", "questions_resume") and snapshot_rung:
            history = usage_snapshot_history(cumulative=(300, 60))
        else:
            history = {"mode": "inline", "items": history_items(),
                       "snapshot": None}
        pending = []
        if SCENARIO == "questions_resume":
            pending = [{"kind": "userInput", "userInputId": "ui-1",
                        "viewCursor": "cur-8"}]
            if history.get("snapshot"):
                history["snapshot"]["state"]["pendingUserInputs"] = [
                    {"userInputId": "ui-1", "itemId": "item-ui-1",
                     "viewCursor": "cur-8"}]
        workspace_root = (os.environ.get("FAKE_WORKSPACE_ROOT", "/tmp")
                          if SCENARIO == "resume_active" else None)
        session = session_obj(params.get("sessionId", MSP_SID), workspace_root)
        if SCENARIO == "cancel_request" and os.environ.get("FAKE_RESUME_QUEUED"):
            session["activeTurnId"] = "turn-2"
        if SCENARIO == "rename_resume":
            session["name"] = "Renamed outside adapter"
        elif SCENARIO == "name_origin":
            session["name"] = "Resumed name"
            session["nameOrigin"] = "custom"
        elif SCENARIO == "generated_name":
            session["generatedName"] = "Resumed short title"
        elif SCENARIO == "rename_clear":
            session["name"] = None
        elif SCENARIO == "side_chat" and params.get("sessionId") == "msp-sess-side":
            session["sideFrom"] = {
                "sessionId": MSP_SID,
                "commandId": SIDE_CHAT_CMD[0],
                "cutCursor": "opaque-side-cut",
            }
        result = {"session": session,
                  "viewCursor": "cur-9",
                  "pendingRequests": pending,
                  "history": history}
        # Muse 1.4.12's recall seed for the latest blocked prompt.
        if os.environ.get("FAKE_BLOCKED_PROMPT"):
            result["blockedPrompt"] = {"text": os.environ["FAKE_BLOCKED_PROMPT"]}
        return result
    if method == "view/subscribe":
        params = msg.get("params", {})
        log_input(params)
        return {"viewCursor": "cur-9"}
    if method == "view/page" and SCENARIO.startswith("fork_history"):
        params = msg.get("params", {})
        if SCENARIO == "fork_history_failure":
            return {"events": [], "nextCursor": "stuck"}
        def event(cursor, item):
            return {"method": "item/completed", "params": {
                "sessionId": ACTIVE_SESSION[0], "viewCursor": cursor, "item": item}}
        if not params.get("cursor"):
            return {"events": [event("fork-start", dict(FORK_ITEMS[0], text="partial"))],
                    "nextCursor": "fork-start"}
        events = [event("fork-start", dict(FORK_ITEMS[0], text="partial"))]
        events.extend(event("fork-head" if i == len(FORK_ITEMS) - 1 else "fork-middle", item)
                      for i, item in enumerate(FORK_ITEMS))
        events.append(event("after-fork-head", {"itemId": "too-late", "kind": "agentMessage",
                                               "text": "must not replay", "status": "completed"}))
        return {"events": events, "nextCursor": None}
    if method == "view/page":
        if SCENARIO == "file_changes_gap":
            return {"items": [{"itemId": "gap-write", "kind": "toolCall",
                "callId": "gap-call", "turnId": "turn-1", "status": "completed",
                "tool": "write_file", "args": {"path": "gap-written.txt"}}]}
        page = msg.get("params", {})
        log_input(page)
        if SCENARIO == "gap_after_next":
            # Two pages walk the hole; the second ends at `next`, which the
            # live stream already delivered, and one event beyond it.
            if page.get("cursor") == "cur-1":
                return {"events": [{"method": "item/completed",
                                    "params": gap_message("turn-1", "B", "cur-2")}],
                        "nextCursor": "cur-2"}
            if page.get("cursor") == "cur-2":
                return {"events": [
                    {"method": "item/completed",
                     "params": gap_message("turn-1", "C", "cur-3")},
                    {"method": "item/completed",
                     "params": gap_message("turn-1", "D", "cur-4")}],
                    "nextCursor": "cur-4"}
            return {"events": [], "nextCursor": None}
        if SCENARIO == "gap_ephemeral_next":
            if page.get("cursor") == "cur-1":
                return {"events": [
                    {"method": "item/completed",
                     "params": gap_message("turn-1", "B", "cur-2")},
                    {"method": "turn/completed",
                     "params": {"sessionId": MSP_SID, "turnId": "turn-1",
                                "terminal": "completed", "viewCursor": "cur-5"}}],
                    "nextCursor": None}
            return {"events": [], "nextCursor": None}
        if SCENARIO == "gap_cursor_cycle":
            # A misbehaving host: cur-1 -> cur-2 -> cur-1 -> ...
            if page.get("cursor") == "cur-1":
                return {"events": [{"method": "item/completed",
                                    "params": gap_message("turn-1", "B", "cur-2")}],
                        "nextCursor": "cur-2"}
            return {"events": [{"method": "item/completed",
                                "params": gap_message("turn-1", "X", "cur-3")}],
                    "nextCursor": "cur-1"}
        if SCENARIO == "usage_gap" and page.get("direction") != "backward":
            # Refill overlaps the live stream: cur-3 is in this page too.
            return {"events": [
                {"method": "session/tokenUsage",
                 "params": token_usage("cur-2", 100, 20, 100, 20)},
                {"method": "session/tokenUsage",
                 "params": token_usage("cur-3", 1000, 500, 1100, 520)}],
                "nextCursor": "cur-3"}
        if (SCENARIO in ("usage_inline", "usage_inline_nosnapshot")
                and page.get("direction") == "backward"):
            # Ascending by viewCursor, as MSP guarantees in both directions.
            # No session/contextUsage: it is not durable-sourced, so it never
            # appears in a page -- verified against a real Muse 1.0.3 host.
            return {"events": [
                {"method": "session/tokenUsage",
                 "params": token_usage("cur-8", 300, 60, 300, 60)}],
                "nextCursor": None}
        if SCENARIO == "resolved_ghost":
            # Paged durable history: the terminal record for ap-stale is on
            # backward page FAKE_GHOST_PAGES (default 1); the page after it
            # ends the view.
            pages = int(os.environ.get("FAKE_GHOST_PAGES", "1"))
            cursor = page.get("cursor") or "cur-ghost-0"
            n = int(cursor.rsplit("-", 1)[1]) + 1
            if n > pages:
                return {"events": [], "nextCursor": None}
            events = []
            if n == pages:
                events.append({
                    "method": "approval/resolved",
                    "params": {"sessionId": MSP_SID,
                               "approvalId": "ap-stale",
                               "viewCursor": f"cur-ghost-{n}",
                               "decision": "approved"}})
            return {"events": events, "nextCursor": f"cur-ghost-{n}"}
        # Every other session pages back to nothing usable.
        return {"events": [], "nextCursor": None}
    if method == "session/list":
        params = msg.get("params", {})
        filter_id = ((params.get("filter") or {}).get("sessionId") or {}).get("anyOf")
        if SCENARIO == "session_list_workspace_filter":
            if params.get("workspaceRoot") == "/tmp/unrelated-ws":
                return {"sessions": [], "nextCursor": None}
        if SCENARIO == "session_list_pagination":
            if params.get("cursor") == "page-2":
                return {"sessions": [session_obj("stored-201", "/tmp/page-2")],
                        "nextCursor": None}
            return {"sessions": [
                        session_obj(f"stored-{n}", f"/tmp/session-{n}")
                        for n in range(1, 201)],
                    "nextCursor": "page-2"}
        if filter_id is not None:
            rows = [session_obj(), session_obj("msp-sess-old", "/tmp/old-ws"),
                    session_obj("msp-sess-untitled", "/tmp/untitled-ws"),
                    session_obj("msp-sess-bare", "/tmp/bare-ws")]
            rows = [row for row in rows
                    if row["sessionId"] in filter_id
                    and row["sessionId"] not in DELETED_SESSIONS]
            return {"sessions": rows,
                    "appliedFilter": params.get("filter"),
                    "nextCursor": None}
        live = session_obj()
        old = session_obj("msp-sess-old", "/tmp/old-ws")
        untitled = session_obj("msp-sess-untitled", "/tmp/untitled-ws")
        bare = session_obj("msp-sess-bare", "/tmp/bare-ws")
        old["updatedAt"] = "2026-08-01T00:00:00Z"
        live["updatedAt"] = "2026-09-04T00:00:00Z"
        if SCENARIO == "generated_name":
            # The list surface can change the canonical name but never carries
            # the fold-only generated short title. The adapter must retain the
            # value it learned from the lifecycle/name-change fold.
            live["name"] = "Listed canonical title"
        rows = [live, old, untitled, bare]
        if os.environ.get("FAKE_LIST_NULL_ROOT") == "1":
            rows.append({"sessionId": "msp-sess-noroot", "workspaceRoot": None})
        rows = [row for row in rows if row["sessionId"] not in DELETED_SESSIONS]
        return {"sessions": rows, "nextCursor": None}
    if method == "session/delete":
        params = msg.get("params", {})
        log_input(params)
        return {"commandId": params.get("commandId", ""), "status": "accepted"}
    if method == "session/leave":
        # Muse 1.4.11: an admission-only ack; the release follows as
        # `session/leaveCompleted` (sent after the ack in the main loop).
        params = msg.get("params", {})
        log_input(params)
        return {"commandId": params.get("commandId", ""), "status": "accepted"}
    if method == "feedback/submit":
        params = msg.get("params", {})
        log_input(params)
        outcome = os.environ.get("FAKE_FEEDBACK_OUTCOME", "uploaded")
        result = {
            "bundlePath": "/tmp/fixture-feedback.zip",
            "outcome": outcome,
            "sessionRecordAttached": bool(params.get("attachSessionRecord")),
            "sessionRecordTruncated": False,
        }
        if outcome == "uploaded":
            result["uploadId"] = "fixture-upload-1"
        elif outcome == "rateLimited":
            result["retryAfterMs"] = 5000
        elif outcome in ("dark", "failed", "noCredential", "authRejected"):
            result["cause"] = "fixture cause"
        if os.environ.get("FAKE_FEEDBACK_NOTES") == "1":
            result["sessionNote"] = "Session note from the fixture"
            result["localTracingNote"] = "Tracing note from the fixture"
        return result
    if method == "session/setApprovalMode":
        # The real host applies the selected mode and echoes it back.
        mode = FOLDED_MODE or msg.get("params", {}).get("mode", MODE)
        return {"commandId": "x", "status": "ok", "applyOutcome": "applied",
                "effectiveMode": {"lastCommandId": "x", "mode": mode,
                                  "source": "explicit"}}
    if method == "session/setReasoningEffort":
        return {"commandId": msg.get("params", {}).get("commandId", ""),
                "status": "accepted"}
    if method == "model/list":
        CATALOG_READS[0] += 1
        if SCENARIO == "usage_rates_failure" and CATALOG_READS[0] > 1:
            return {}  # malformed: no models array, so the refresh failed
        if SCENARIO == "catalog_refresh_failure":
            if CATALOG_READS[0] == 2:
                return {}
            if CATALOG_READS[0] == 4:
                return {"models": [], "source": "unresolvedCatalog"}
        models = [{"modelId": "fake-model", "displayLabel": "Fake",
                   "isDefault": True,
                   "variants": ["low", "medium", "high"],
                   "reasoningEffortVariants": [
                       {"tier": "low", "description": "Quick answers"},
                       {"tier": "medium", "description": "Balanced effort"},
                       {"tier": "high", "description": "Deep reasoning"},
                   ],
                   "defaultReasoningEffort": "medium",
                   "cost": {"input": "3.00", "output": "15.00",
                            "cached": "0.30", "currency": "USD"}}]
        if os.environ.get("FAKE_VARIANTS_UNKNOWN") == "1":
            models[0]["variants"] = "unknown"
            models[0].pop("reasoningEffortVariants", None)
        if os.environ.get("FAKE_SECOND_MODEL") == "1":
            models.append({
                "modelId": "second-model", "displayLabel": "Second",
                "variants": ["minimal", "high", "xhigh"],
                "reasoningEffortVariants": [
                    {"tier": "minimal", "description": "Fastest"},
                    {"tier": "xhigh", "description": "Most thorough"},
                ],
                "defaultReasoningEffort": "xhigh",
            })
        if CATALOG_READS[0] > 1:
            if SCENARIO == "usage_rates_dropped":
                models[0]["cost"] = None
            elif SCENARIO == "usage_rates_empty":
                models = []
            elif SCENARIO == "usage_rates_invalid":
                models[0]["cost"]["input"] = "NaN"
        if SCENARIO == "catalog_grows" and CATALOG_READS[0] > 1:
            models.append({"modelId": "second-model", "displayLabel": "Second"})
        return {"models": models, "source": "fakeCatalog"}
    if method == "turn/start":
        params = msg.get("params", {})
        log_input(params)
        return on_turn_start(params)
    if method == "turn/unqueue":
        params = msg.get("params", {})
        log_input(params)
        if SCENARIO == "cancel_request":
            notify("turn/unqueued", {
                "sessionId": MSP_SID,
                "turnId": params.get("turnId", ""),
                "commandId": params.get("turnId", ""),
            })
        return {
            "commandId": params.get("commandId", ""),
            "status": "accepted",
            "turnId": params.get("turnId", ""),
        }
    if method == "session/read":
        read_params = msg.get("params", {})
        log_input(read_params)
        if read_params.get("sessionId") == "child-sess-native":
            return {"session": session_obj("child-sess-native"),
                    "history": {"mode": "inline", "items": [
                        {"itemId": "c-msg-1", "kind": "agentMessage",
                         "status": "completed",
                         "text": "child did the research"},
                        {"itemId": "c-tool-1", "kind": "toolCall",
                         "callId": "c-call-1", "status": "completed",
                         "tool": "read", "args": {"path": "/tmp/c"},
                         "result": "child bytes"},
                    ], "snapshot": None},
                    "viewCursor": "cur-child", "pendingRequests": []}
        # Items carry turnId so fork points can resolve to a completed turn.
        items = history_items() + [
            {"itemId": "msg-fork", "kind": "agentMessage",
             "text": "fork here", "turnId": "turn-1", "status": "completed"},
            {"itemId": "msg-fork-dup", "kind": "agentMessage",
             "text": "fork here", "turnId": "turn-2", "status": "completed"},
            {"itemId": "msg-fork-2", "kind": "agentMessage",
             "text": "later answer", "turnId": "turn-2", "status": "completed"},
            {"itemId": "shell-no-turn", "kind": "userShell",
             "commandText": "git status", "turnId": None,
             "status": "completed"},
        ]
        # A large child transcript keeps the reader busy long enough for the
        # rerun to arrive while it is writing, the window the ordering test
        # needs.
        bulk = os.environ.get("FAKE_SUBAGENT_READ_BULK")
        if bulk and read_params.get("sessionId") == "child-sess-ready-a":
            items += [{"itemId": f"bulk-{n}", "kind": "agentMessage",
                       "status": "completed", "text": "x" * 1024}
                      for n in range(int(bulk))]
        return {"session": session_obj(read_params.get("sessionId")),
                "history": {"mode": "inline", "items": items,
                            "snapshot": None},
                "viewCursor": "cur-read", "pendingRequests": []}
    if method == "approval/decide":
        log_input(msg.get("params", {}))
        if SCENARIO == "status_flags":
            notify("session/statusChanged", {
                "sessionId": MSP_SID, "status": "paused",
                "attention": ["futureAttention"], "viewCursor": None})
            notify("view/gap", {"sessionId": MSP_SID})
            notify("session/statusChanged", {
                "sessionId": MSP_SID, "status": "idle",
                "viewCursor": "cur-status-2"})
        return {"status": "accepted"}
    if method == "session/sideChat":
        params = msg.get("params", {})
        log_input(params)
        SIDE_CHAT_CMD[0] = params.get("commandId", "")
        side = session_obj("msp-sess-side")
        side["sideFrom"] = {
            "sessionId": params.get("sessionId", MSP_SID),
            "commandId": params.get("commandId", ""),
            "cutCursor": "opaque-side-cut",
        }
        return {
            "session": side,
            "history": {"mode": "inline", "items": [], "snapshot": None},
            "viewCursor": "cur-side-1", "pendingRequests": [],
        }
    if method == "session/fork":
        params = msg.get("params", {})
        log_input(params)
        ACTIVE_SESSION[0] = "msp-sess-forked"
        forked = session_obj()
        forked["forkedFrom"] = {
            "sessionId": params.get("sessionId", MSP_SID),
            "commandId": params.get("commandId", ""),
            "cutCursor": "opaque-cut",
            "cutExplicit": "cutPoint" in params,
        }
        if SCENARIO.startswith("fork_history"):
            FORK_ITEMS[:] = [
                {"itemId": "msg-fork", "kind": "agentMessage", "text": "fork here",
                 "turnId": "turn-1", "status": "completed"},
            ]
            if params.get("cutPoint", {}).get("lastTurnId") != "turn-1":
                FORK_ITEMS.append({"itemId": "msg-fork-dup", "kind": "agentMessage",
                                   "text": "second turn", "turnId": "turn-2", "status": "completed"})
            if SCENARIO == "fork_history_cards":
                # #393: the fork path must replay host cards exactly like the
                # load and resume paths, including a finished shell (text card,
                # no terminal) and a still-running backgrounded call.
                FORK_ITEMS.extend([
                    {"itemId": "fork-web", "kind": "webSearch", "status": "completed",
                     "turnId": None, "fallbackText": "Fork searched the web"},
                    {"itemId": "fork-hook", "kind": "hookRun", "status": "completed",
                     "turnId": None, "label": "pre-push", "runStatus": "failed",
                     "reason": "exited 2"},
                    {"itemId": "fork-shell", "kind": "userShell", "status": "completed",
                     "turnId": None, "commandText": "cargo build",
                     "visibleOutput": "built", "exitCode": 0},
                    {"itemId": "fork-dmg", "kind": "damagedRange", "status": "completed",
                     "turnId": None,
                     "damagedRange": {"missingRecords": 1, "unreadableLines": 3}},
                    {"itemId": "fork-future", "kind": "futureForkKind",
                     "status": "completed", "turnId": None,
                     "fallbackText": "Fork future card"},
                    {"itemId": "fork-active", "kind": "toolCall",
                     "callId": "call-fork-active", "status": "inProgress",
                     "tool": "workspace-shell", "args": {"command": "npm watch"},
                     "background": True},
                ])
            if SCENARIO in ("fork_history_inline", "fork_history_cards"):
                history = {"mode": "inline", "items": FORK_ITEMS, "snapshot": None}
            elif SCENARIO == "fork_history_snapshot":
                history = {"mode": "snapshot", "items": None, "snapshot": {
                    "schemaVersion": 1, "viewCursor": "fork-start",
                    "state": {"items": [dict(FORK_ITEMS[0], text="partial")]}}}
            else:
                history = {"mode": "none", "items": None, "snapshot": None}
            # A repeated live completion at the replay boundary must not double
            # render. The cards scenario appends non-message items, so target
            # the last message rather than the last element.
            last_message = next(item for item in reversed(FORK_ITEMS)
                                if item["kind"] == "agentMessage")
            notify("item/completed", {"sessionId": ACTIVE_SESSION[0],
                                      "viewCursor": "fork-head", "item": last_message})
            return {"session": forked, "history": history,
                    "viewCursor": "fork-head", "pendingRequests": []}
        return {"session": forked,
                "history": {"mode": "inline", "items": [], "snapshot": None},
                "viewCursor": "cur-f1", "pendingRequests": []}
    if method == "session/userShell":
        params = msg.get("params", {})
        log_input(params)
        item = {"itemId": "shell-explicit", "kind": "userShell", "turnId": None,
                "commandId": params["commandId"], "commandText": params["commandText"],
                "status": "inProgress", "revision": 1}
        notify("item/started", {"sessionId": params["sessionId"], "item": item})
        if SCENARIO == "user_shell_restart":
            CRASH_AFTER_ACK[0] = True
            return {"commandId": params["commandId"], "status": "accepted"}
        notify("item/completed", {"sessionId": params["sessionId"], "item": {
            **item, "status": "completed", "revision": 2, "exitSignal": 15,
            "visibleOutput": "shell stopped"}})
        return {"commandId": params["commandId"], "status": "accepted"}
    if method == "session/rename":
        params = msg.get("params", {})
        log_input(params)
        name = params.get("name", "")
        notify("session/nameChanged", {
            "sessionId": params.get("sessionId", MSP_SID), "name": name,
            "viewCursor": "cur-rename-1", "sourceRange": {"start": 1, "end": 1},
        })
        return {"commandId": params.get("commandId", ""), "status": "accepted",
                "name": name}
    if method in ("goal/set", "goal/edit", "goal/pause", "goal/resume",
                    "goal/clear"):
        params = msg.get("params", {})
        log_input(params)
        return on_goal_command(method, params)
    if method == "session/compact":
        log_input(msg.get("params", {}))
        if SCENARIO == "compact_noop":
            return {"commandId": msg["params"].get("commandId", ""),
                    "status": "noop", "reason": "no_compactable_history"}
        notify("item/completed", {"sessionId": MSP_SID, "item": {
            "itemId": "it-c1", "kind": "compaction", "status": "completed",
            "revision": 1, "outcome": "compacted",
            "tokensBefore": 12000, "tokensAfter": 8000,
            "trigger": "manual"}, "viewCursor": "cur-c1"})
        return {"commandId": msg["params"].get("commandId", ""),
                "status": "accepted"}
    if method == "task/stop" and SCENARIO == "async_task_stop":
        params = msg.get("params", {})
        notify("item/updated", {"sessionId": MSP_SID, "item": {
            "itemId": "it-bg-stop", "kind": "toolCall", "callId": "call-bg-stop",
            "status": "cancelled", "revision": 2, "tool": "workspace-shell",
            "args": {"command": "npm watch"}, "background": True,
            "backgroundInitiator": "user"}})
        return {"commandId": params.get("commandId", ""),
                "status": "accepted", "taskId": params.get("taskId", "")}
    if method == "task/list":
        log_input(msg.get("params", {}))
        if SCENARIO != "task_list_seed":
            return {"tasks": []}
        return {"tasks": [
            {"taskId": "it-bg-seed", "kind": "tool.workspace-shell",
             "status": "inProgress", "tool": "workspace-shell",
             "startedAt": "2026-10-12T10:00:00Z",
             "backgroundInitiator": "timeout",
             "executionMode": "background"},
            {"taskId": "cron-1", "kind": "cron.run",
             "status": "inProgress", "startedAt": "2026-10-12T09:00:00Z"},
            # Muse 1.4.12 lists foreground work too; it is never an async task.
            {"taskId": "it-fg-seed", "kind": "tool.workspace-shell",
             "status": "inProgress", "tool": "workspace-shell",
             "startedAt": "2026-10-12T10:01:00Z",
             "executionMode": "foreground"},
        ]}
    if method == "computerUseSetup/read":
        params = msg.get("params", {})
        log_input(params)
        if not params.get("sessionId"):
            return {"setup": "dormant", "screenRecording": "missing",
                    "accessibility": "missing", "inputMonitoring": "missing",
                    "message": "Host computer use is not set up."}
        return {"setup": "dormant", "screenRecording": "missing",
                "accessibility": "missing", "inputMonitoring": "unknown",
                "message": "Run /cua on to set up computer use for this session."}
    if method == "computerUseSetup/check":
        params = msg.get("params", {})
        log_input(params)
        state = {"setup": "readyForTarget", "screenRecording": "granted",
                 "accessibility": "granted", "inputMonitoring": "missing",
                 "message": "Host computer-use grants were checked without a prompt."}
        notify("computerUseSetup/changed", {"state": state})
        return state
    if method == "computerUseSetup/start":
        params = msg.get("params", {})
        log_input(params)
        if not params.get("sessionId"):
            return {"setup": "dormant", "screenRecording": "missing",
                    "accessibility": "missing", "inputMonitoring": "missing"}
        state = {"setup": "readyForTarget", "screenRecording": "granted",
                 "accessibility": "granted", "inputMonitoring": "missing",
                 "message": "Computer use is ready; some actions still need "
                            "Input Monitoring."}
        notify("computerUseSetup/changed", {
            "sessionId": params.get("sessionId", MSP_SID), "state": state})
        return state
    if method == "computerUseSettings/read":
        params = msg.get("params", {})
        log_input(params)
        return cua_settings(params)
    if method == "computerUseSettings/update":
        params = msg.get("params", {})
        log_input(params)
        return cua_settings(params)
    if method == "media/upload":
        params = msg.get("params", {})
        # The base64 chunks stay out of the text log; the assembled bytes are
        # appended to <FAKE_LOG>.upload so tests can compare them to the file.
        log_input({key: params.get(key) for key in (
            "commandId", "sessionId", "uploadId", "mediaType",
            "chunkIndex", "chunkCount", "totalBytes")})
        upload_id = params.get("uploadId", "")
        UPLOADS.setdefault(upload_id, []).append(params)
        assembled = params.get("chunkBase64", "")
        try:
            raw = base64.b64decode(assembled)
        except Exception:
            raw = b""
        path = os.environ.get("FAKE_LOG", "") + ".upload"
        if path != ".upload":
            with open(path, "ab") as handle:
                handle.write(raw)
        return {"uploadId": upload_id}
    if method == "plugin/list":
        log_input(msg.get("params", {}))
        plugins = [
            {"id": "threejs", "version": "1.2.0", "enabled": True,
             "source": "curated", "origin": {"marketplace": "acme"}},
            {"id": "local-tools", "version": "0.1.0", "enabled": False,
             "source": "nativeLocal", "origin": {"localPath": "/tmp/plugins/local-tools"}},
        ]
        if PLUGIN_REMOVED[0]:
            plugins = [row for row in plugins if row["id"] != "threejs"]
        return {"plugins": plugins}
    if method == "plugin/install":
        params = msg.get("params", {})
        log_input(params)
        notify("plugin/changed", {
            "sessionId": params.get("sessionId", MSP_SID),
            "id": "threejs", "version": "1.2.0", "enabled": True,
            "source": "curated"})
        return {"commandId": params.get("commandId", ""), "status": "accepted",
                "id": "threejs", "version": "1.2.0", "enabled": True,
                "source": "curated", "warning": "restart the session to load it"}
    if method == "plugin/remove":
        params = msg.get("params", {})
        log_input(params)
        PLUGIN_REMOVED[0] = True
        notify("plugin/removed", {
            "sessionId": params.get("sessionId", MSP_SID),
            "id": params.get("id", "")})
        result = {"commandId": params.get("commandId", ""),
                  "status": "accepted", "id": params.get("id", "")}
        warning = os.environ.get("FAKE_PLUGIN_REMOVE_WARNING", "")
        if warning:
            result["warning"] = warning
        return result
    if method in ("plugin/marketplaceAdd", "plugin/marketplaceUpdate"):
        params = msg.get("params", {})
        log_input(params)
        notify("plugin/marketplaceChanged", {
            "sessionId": params.get("sessionId", MSP_SID),
            "name": params.get("name", ""), "change": "added",
            "pluginCount": 2, "skippedCount": 0})
        return {"commandId": params.get("commandId", ""), "status": "accepted",
                "name": params.get("name", ""),
                "source": {"kind": "ownerRepo", "path": "acme/plugins"},
                "pluginCount": 2, "skipped": []}
    if method == "plugin/marketplaceRemove":
        params = msg.get("params", {})
        log_input(params)
        notify("plugin/marketplaceChanged", {
            "sessionId": params.get("sessionId", MSP_SID),
            "name": params.get("name", ""), "change": "removed"})
        return {"commandId": params.get("commandId", ""), "status": "accepted",
                "name": params.get("name", "")}
    if method == "task/stop" and SCENARIO == "task_list_seed":
        params = msg.get("params", {})
        log_input(params)
        return {"commandId": params.get("commandId", ""),
                "status": "accepted", "taskId": params.get("taskId", "")}
    if method == "task/stopAll" and SCENARIO == "async_task_stop_all":
        for item_id, call_id, command in [
            ("it-bg-all-1", "call-bg-all-1", "npm watch"),
            ("it-bg-all-2", "call-bg-all-2", "cargo watch"),
        ]:
            notify("item/completed", {"sessionId": MSP_SID, "item": {
                "itemId": item_id, "kind": "toolCall", "callId": call_id,
                "status": "cancelled", "revision": 2, "tool": "workspace-shell",
                "args": {"command": command}, "background": True,
                "failureReason": "stopped by user"}})
        params = msg.get("params", {})
        return {"commandId": params.get("commandId", ""), "status": "accepted"}
    if method == "userInput/answer":
        log_input(msg.get("params", {}))
        return {}
    if method == "hook/list":
        # One row per installed handler per event; non-enabled rows stay in
        # the set as `false`.
        params = msg.get("params", {})
        log_input(params)
        return {"hooks": [
            {"key": "fmt-on-save", "event": "postToolUse",
             "handlerKind": "project", "enabled": True},
            {"key": "notify-slack", "event": "notification",
             "handlerKind": "plugin", "enabled": False},
        ]}
    if method == "recap/request":
        params = msg.get("params", {})
        log_input(params)
        settled = {
            "recap": ("completed", "While you were away: the tests pass.",
                      "Away recap"),
            "recap_failed": ("failed", None, None),
            "recap_timeout": ("timedOut", None, None),
        }.get(SCENARIO)
        if settled:
            kind, text, title = settled
            completion = {"sessionId": params.get("sessionId", MSP_SID),
                          "commandId": params.get("commandId", ""),
                          "outcome": kind}
            if text is not None:
                completion["text"] = text
            if title is not None:
                completion["title"] = title
            if kind == "failed":
                completion["reason"] = "providerFailed"
            notify("recap/completed", completion)
        status = "noop" if SCENARIO == "recap_noop" else "accepted"
        return {"commandId": params.get("commandId", ""), "status": status}
    if method == "recap/cancel":
        # In flight -> the recap settles cancelled; the adapter has already
        # settled its held prompt, so the late settlement is a no-op there.
        params = msg.get("params", {})
        log_input(params)
        if SCENARIO == "recap_pending":
            notify("recap/completed", {
                "sessionId": params.get("sessionId", MSP_SID),
                "commandId": params.get("commandId", ""),
                "outcome": "cancelled"})
        return {"commandId": params.get("commandId", ""), "status": "accepted"}
    if method == "userInput/interrupt":
        # The real host settles the open prompt with the confirmed partial
        # answers and stops its turn, all on the interrupt lane.
        params = msg.get("params", {})
        log_input(params)
        notify("userInput/settled", {
            "sessionId": params.get("sessionId", MSP_SID),
            "userInputId": params.get("userInputId", ""),
            "outcome": "interrupted",
            "answers": params.get("answers", []),
            "clarification": None,
            "decidedAt": None,
            "decidedByCommandId": params.get("commandId"),
            "reason": "interrupted by the client",
            "sourceRange": {"start": 0, "end": 1},
            "viewCursor": "cur-ui-interrupt",
        })
        if QUESTION_TURN[0]:
            notify("turn/completed", {
                "sessionId": params.get("sessionId", MSP_SID),
                "turnId": QUESTION_TURN[0], "terminal": "cancelled"})
            QUESTION_TURN[0] = ""
        return {"commandId": params.get("commandId", ""), "status": "accepted",
                "userInputId": params.get("userInputId", "")}
    if method in ("approval/decide", "userInput/clarify"):
        log_input(msg.get("params", {}))
        return {}
    if method == "skill/setActivation":
        params = msg.get("params", {})
        log_input(params)
        selector = params.get("selector", "")
        previous = "userInvocableOnly"
        notify("skill/changed", {"sessionId": params.get("sessionId", MSP_SID)})
        return {
            "commandId": params.get("commandId", ""), "status": "accepted",
            "selector": selector, "scope": params.get("scope", "user"),
            "activation": params.get("activation", "on"),
            "previous": previous,
        }
    if method == "skill/import":
        params = msg.get("params", {})
        log_input(params)
        dry = params.get("dryRun") is True
        if not dry:
            notify("skill/changed", {"sessionId": params.get("sessionId", MSP_SID)})
        return {
            "commandId": params.get("commandId", ""), "status": "accepted",
            "source": params.get("source", "claude"), "dryRun": dry,
            "installed": ["imported-a", "imported-b"],
            "quarantined": [{"id": "imported-c", "reasons": ["unsafe-tools"]}],
            "skipped": ["already-here"],
            "failed": [{"id": None, "reason": "unreadable manifest"}],
            "counts": {"installed": 2, "quarantined": 1,
                       "skipped": 1, "failed": 1},
        }
    if method == "turn/steer":
        params = msg.get("params", {})
        log_input(params)
        # A host may steer into the turn it is running now when the expected
        # turn is gone; FAKE_STEER_ABSORB_TURN replays that ack.
        turn = os.environ.get("FAKE_STEER_ABSORB_TURN") or params.get(
            "expectedTurnId", "")
        return {
            "commandId": params.get("commandId", ""),
            "status": "accepted",
            "turnId": turn,
        }
    if method.startswith("subagent/"):
        params = msg.get("params", {})
        log_input(params)
        return {"commandId": params.get("commandId", ""), "status": "accepted"}
    if method == "workflow/childControl":
        params = msg.get("params", {})
        log_input(params)
        # A retry starts the next attempt; with FAKE_WORKFLOW_SILENT_RETRY the
        # new attempt is not announced, so the adapter's next control is stale
        # (rejected in the dispatch loop).
        if params.get("action") == "retry":
            WORKFLOW_CHILD_ATTEMPT[0] += 1
            if not os.environ.get("FAKE_WORKFLOW_SILENT_RETRY"):
                notify("item/updated", {
                    "sessionId": MSP_SID, "turnId": WORKFLOW_TURN[0], "item": {
                        "itemId": "it-wf-control", "kind": "workflow",
                        "status": "inProgress", "revision": 2 + WORKFLOW_CHILD_ATTEMPT[0],
                        "workflowRunId": "wfr-control", "entryId": "triage-batch",
                        "scriptId": "triage@sha256:aa10",
                        "triggerSource": "modelProposal",
                        "children": [{"childId": "c1",
                                      "attempt": WORKFLOW_CHILD_ATTEMPT[0],
                                      "status": "started", "phase": "triage",
                                      "label": "triage issue #1",
                                      "modelId": "muse-spark-1.3"}]}})
        return {"commandId": params.get("commandId", ""), "status": "accepted"}
    if method == "workflow/pause":
        params = msg.get("params", {})
        log_input(params)
        if SCENARIO == "workflow_control":
            # The pause folds as the workflow item's `paused` member.
            notify("item/updated", {
                "sessionId": MSP_SID, "turnId": WORKFLOW_TURN[0], "item": {
                    "itemId": "it-wf-control", "kind": "workflow",
                    "status": "inProgress", "revision": 3,
                    "workflowRunId": "wfr-control", "paused": True,
                    "entryId": "triage-batch", "scriptId": "triage@sha256:aa10",
                    "triggerSource": "modelProposal",
                    "children": [{"childId": "c1",
                                  "attempt": WORKFLOW_CHILD_ATTEMPT[0],
                                  "status": "started", "phase": "triage",
                                  "label": "triage issue #1"}]}})
        return {"commandId": params.get("commandId", ""), "status": "accepted"}
    if method == "workflow/resume":
        params = msg.get("params", {})
        log_input(params)
        if SCENARIO == "workflow_control":
            # A resumed launch is a new workflow item whose `resumeFromRunId`
            # names the paused run it supersedes; like Muse 1.4.6, the
            # resumed generation reuses the run id and restarts its revision
            # sequence. The reply names the turn the host drove (here the
            # session's busy turn).
            notify("item/updated", {
                "sessionId": MSP_SID, "turnId": WORKFLOW_TURN[0], "item": {
                    "itemId": "it-wf-resumed", "kind": "workflow",
                    "status": "inProgress", "revision": 1,
                    "workflowRunId": "wfr-control",
                    "resumeFromRunId": "wfr-control",
                    "entryId": "triage-batch", "scriptId": "triage@sha256:aa10",
                    "triggerSource": "guidanceAuto",
                    "children": [{"childId": "c1", "attempt": 1,
                                  "status": "started", "phase": "triage",
                                  "label": "triage issue #1"}]}})
        return {"commandId": params.get("commandId", ""), "status": "accepted",
                "turnId": WORKFLOW_TURN[0]}
    if method == "workflow/cancel":
        params = msg.get("params", {})
        log_input(params)
        if SCENARIO == "workflow_control":
            base = {"sessionId": MSP_SID, "turnId": WORKFLOW_TURN[0]}
            item = {
                "itemId": "it-wf-control", "kind": "workflow",
                "status": "cancelled", "revision": 3,
                "workflowRunId": "wfr-control", "entryId": "triage-batch",
                "scriptId": "triage@sha256:aa10",
                "triggerSource": "modelProposal",
                "children": [{"childId": "c1", "attempt": 1,
                              "status": "cancelled", "phase": "triage",
                              "label": "triage issue #1", "terminal": "cancelled"}],
                "message": "Workflow triage-batch cancelled: 0/1 children succeeded",
            }
            notify("item/updated", {**base, "item": item})
            notify("item/completed", {**base, "item": item})
            notify("turn/completed", {**base, "terminal": "cancelled"})
        return {"commandId": params.get("commandId", ""), "status": "accepted"}
    if method in ("turn/cancel", "turn/interrupt"):
        # Like the real host: a cancelled or interrupted turn still reports
        # its terminal. Keep the request in the input log so tests can verify
        # the exact turn and interrupt posture.
        params = msg.get("params", {})
        log_input(params)
        QUESTION_TURN[0] = ""
        if GOAL_TURN[0] and params.get("turnId") == GOAL_TURN[0]:
            # Interrupting a goal turn pauses the goal (host safety rule).
            GOAL_TURN[0] = ""
            goal_changed("paused")
        notify("turn/completed", {"sessionId": MSP_SID,
                                  "turnId": params.get("turnId", ""),
                                  "terminal": "cancelled"})
        return {}
    return {}


def scenario_after_restart():
    """host_exit is a one-shot: the first process creates the marker and
    crashes; the replacement process sees the marker and behaves sanely."""
    marker = os.environ.get("FAKE_RESTART_MARKER", "")
    if SCENARIO in ("host_exit", "host_exit_quiet", "host_exit_relaunch_unavailable", "close_stdin", "stdout_close_stays_alive", "user_shell_restart") and marker:
        if os.path.exists(marker):
            if SCENARIO == "user_shell_restart":
                return "user_shell_recovered"
            if SCENARIO == "host_exit_relaunch_unavailable":
                return "support_exit"
            return "happy"
        with open(marker, "w") as f:
            f.write("crashed")
    return SCENARIO


SCENARIO = scenario_after_restart()


def flood_log():
    """Appends numbered lines to FAKE_LOG alongside other fixture processes,
    as the adapter's main and read-only hosts do."""
    sys.stdout.write("ready\n")
    sys.stdout.flush()
    sys.stdin.readline()
    tag = os.environ.get("FAKE_FLOOD_TAG", "")
    total = int(os.environ["FAKE_LOG_FLOOD"])
    sync_every = int(os.environ.get("FAKE_FLOOD_SYNC_EVERY", "0"))
    for i in range(total):
        log_method("%s-%d" % (tag, i))
        if sync_every and (i + 1) % sync_every == 0 and (i + 1) < total:
            sys.stdout.write("sync\n")
            sys.stdout.flush()
            sys.stdin.readline()


def main():
    if os.environ.get("FAKE_LOG_FLOOD"):
        flood_log()
        return
    if os.environ.get("FAKE_CHECK_HOST_CONFIG") == "1" and sys.argv[1:2] == ["serve"]:
        root = os.environ.get("XDG_CONFIG_HOME") or os.path.expanduser("~/.config")
        with open(os.path.join(root, "muse", "settings.json")) as source:
            settings = json.load(source)
        append_line(LOG + ".config",
                    json.dumps({"root": root, "settings": settings, "args": sys.argv[1:]}))
        if settings.get("permissions", {}).get("default_profile") == ":auto-review":
            os.environ["FAKE_START_ERROR"] = "profile"
    if (os.environ.get("FAKE_REJECT_CONFIG_ARGS") == "1"
            and any(arg in ("-c", "--config") for arg in sys.argv[1:])):
        # Muse before 1.4.4 has no -c/--config flag and refuses the command
        # line, so the adapter must retry the reviewer without it.
        sys.stderr.write("muse serve: unknown option -c\n")
        sys.stderr.flush()
        os._exit(2)
    if SCENARIO == "support_exit":
        message = os.environ.get("FAKE_HOST_STDERR", "serve diagnostic")
        sys.stderr.write(message + ("" if message.endswith("\n") else "\n"))
        sys.stderr.flush()
        os._exit(
            int(
                os.environ.get(
                    "FAKE_RESTART_EXIT_CODE",
                    os.environ.get("FAKE_HOST_EXIT_CODE", "5"),
                )
            )
        )
    pid_path = os.environ.get("FAKE_PID", "")
    if pid_path:
        append_line(pid_path, str(os.getpid()))
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            continue
        method = msg.get("method", "")
        ident = msg.get("id")
        log_method(method or "(response)")
        # Every client->host request frame, method-tagged, for conformance
        # validation against the vendored schema bundle.
        if method and LOG:
            append_line(os.environ.get("FAKE_FRAMES", ""),
                        json.dumps({"method": method,
                                    "params": msg.get("params", {})}))
        if not method and ident == "srv-77":
            # The adapter's reply to the fixture's unknown server request.
            log_method("unknown-request-reply:" + json.dumps(msg))
            continue
        if SCENARIO == "shutdown_pending_command" and method == "session/list":
            log_method("command-stalled")
            time.sleep(60)
            continue
        if method == "initialized":
            if SCENARIO == "malformed_msp":
                sys.stdout.buffer.write(b'{"method":"item/delta","params":{"text":"\xff"}}\n')
                sys.stdout.buffer.flush()
                for invalid in ('{"method":"item/delta","params":', '{"id":99,"method":"approval/request",}', r'{"method":"item/delta","params":{"text":"\u+D4A"}}'):
                    sys.stdout.write(invalid + "\n")
                sys.stdout.flush()
            if SCENARIO == "close_stdin":
                os.close(0)
            if SCENARIO == "unknown_request":
                send({"jsonrpc": "2.0", "id": "srv-77",
                      "method": "future/request",
                      "params": {"sessionId": MSP_SID, "novel": True}})
            continue
        if method:
            if ident is not None:
                if method == "initialize" and SCENARIO == "stderr_flood":
                    sys.stderr.buffer.write(b"fixture stderr flood\n" * 32768)
                    sys.stderr.flush()
                if (os.environ.get("FAKE_DELAY_METHOD", "") == method
                        and os.environ.get("FAKE_DELAY_MS", "")):
                    time.sleep(int(os.environ["FAKE_DELAY_MS"]) / 1000.0)
                if (method == "model/list" and SCENARIO == "catalog_refresh_failure"
                        and CATALOG_READS[0] == 2):
                    CATALOG_READS[0] += 1
                    send({"jsonrpc": "2.0", "id": ident,
                          "error": {"code": -32603, "message": "catalog unavailable"}})
                    continue
                if method == os.environ.get("FAKE_ERROR_METHOD"):
                    send({"jsonrpc": "2.0", "id": ident,
                          "error": {"code": -32603,
                                    "message": os.environ["FAKE_ERROR_MESSAGE"]}})
                    continue
                if (method == "item/readOutput"
                        and SCENARIO == "tool_output_unavailable"):
                    send({"jsonrpc": "2.0", "id": ident,
                          "error": {"code": -32041,
                                    "message": "stored output unavailable",
                                    "data": {"kind": "outputUnavailable",
                                             "availability": "missing",
                                             "itemId": "it-stored",
                                             "outputRef": "out-1"}}})
                    continue
                mcp_servers = ((msg.get("params") or {}).get("config") or {}).get("mcpServers")
                if (SCENARIO == "editor_bridge"
                        and method in ("session/start", "session/resume")):
                    bridge_log({"config": method, "servers": mcp_servers or {}})
                    if mcp_servers and "editor" in mcp_servers:
                        EDITOR[0] = mcp_servers["editor"]
                if method in ("session/start", "session/resume") and mcp_servers:
                    if not SESSION_MCP[0]:
                        # Live 1.4.1 refusal without the grant.
                        send({"jsonrpc": "2.0", "id": ident,
                              "error": {"code": -32010,
                                        "message": "session MCP configuration requires the sessionMcp capability",
                                        "data": {"kind": "capabilityRequired",
                                                 "capability": "sessionMcp",
                                                 "retryable": False}}})
                        continue
                    if (method == "session/resume" and not MCP_CONFLICTED[0]
                            and os.environ.get("FAKE_MCP_CONFLICT") == "1"):
                        MCP_CONFLICTED[0] = True
                        command = msg["params"].get("commandId", "")
                        send({"jsonrpc": "2.0", "id": ident,
                              "error": {"code": -32030,
                                        "message": "command " + command + " rejected: session MCP configuration conflicts with the loaded session runtime",
                                        "data": {"kind": "commandRejected",
                                                 "commandId": command,
                                                 "reason": "session_configuration_conflict",
                                                 "retryable": False}}})
                        continue
                if method == "session/compact" and SCENARIO in (
                        "compact_unavailable", "compact_rejected"):
                    # compaction_unavailable mirrors live 1.3-1.4 hosts on a
                    # session too short to compact; the other is any refusal.
                    log_input(msg.get("params", {}))
                    command = msg["params"].get("commandId", "")
                    reason = ("compaction_unavailable" if SCENARIO == "compact_unavailable"
                              else "turn_in_progress")
                    send({"jsonrpc": "2.0", "id": ident,
                          "error": {"code": -32030,
                                    "message": "session/compact command " + command + " rejected: " + reason,
                                    "data": {"kind": "commandRejected",
                                             "commandId": command,
                                             "reason": reason,
                                             "retryable": False}}})
                    continue
                if (method == "approval/decide"
                        and os.environ.get("FAKE_DECIDE_ERROR", "") == "resolving"):
                    # Muse 1.4.15: a takeover already waiting on the
                    # Computer Use lock broker refuses a further decide.
                    log_input(msg.get("params", {}))
                    send({"jsonrpc": "2.0", "id": ident,
                          "error": {"code": -32059,
                                    "message": "approval is resolving",
                                    "data": {"kind": "approvalResolving",
                                             "retryable": False}}})
                    continue
                if (method == "session/start"
                        and os.environ.get("FAKE_START_ERROR", "") == "profile"):
                    # Mirrors the live 1.2.1 refusal when the user's default
                    # permission profile needs an unavailable reviewer.
                    send({"jsonrpc": "2.0", "id": ident,
                          "error": {"code": -32603,
                                    "message": "internal error: compose session permission profile: permission profile ':auto-review' cannot be used: the automated reviewer is unavailable on this host",
                                    "data": {"kind": "internal"}}})
                    continue
                if method == "turn/start" and SCENARIO == "host_exit_before_ack":
                    message = os.environ.get("FAKE_HOST_STDERR", "")
                    if message:
                        sys.stderr.write(message + ("" if message.endswith("\n") else "\n"))
                        sys.stderr.flush()
                    os._exit(int(os.environ.get("FAKE_HOST_EXIT_CODE", "5")))
                if method == "account/loginStart":
                    # Experimental device-code login (behind experimentalApi).
                    log_input({"loginStart": msg.get("params", {})})
                    send({"jsonrpc": "2.0", "id": ident, "result": {
                        "verificationUrl": "https://login.example.test/device",
                        "userCode": "ABCD-EFGH"}})
                    outcome = os.environ.get("FAKE_LOGIN_OUTCOME", "granted")
                    if outcome != "wait":
                        completed = {"outcome": outcome}
                        if outcome != "granted":
                            completed["message"] = "The code expired"
                        notify("account/loginCompleted", completed)
                    continue
                if method == "account/loginCancel":
                    log_input({"loginCancel": True})
                    send({"jsonrpc": "2.0", "id": ident, "result": {"cancelled": True}})
                    continue
                if method == "account/logout" and SCENARIO.startswith("account_"):
                    log_input({"accountLogout": True})
                    if not EXPERIMENTAL_API[0] or SCENARIO == "account_logged_in":
                        send({"jsonrpc": "2.0", "id": ident,
                              "error": {"code": -32601,
                                        "message": "method not found: account/logout",
                                        "data": {"kind": "methodNotFound"}}})
                        continue
                    if SCENARIO == "account_env_key":
                        # META_API_KEY outranks the stored login, so clearing
                        # the store leaves the environment key in effect.
                        send({"jsonrpc": "2.0", "id": ident,
                              "result": {"state": "envKey",
                                         "credentialRequired": True}})
                        continue
                    ACCOUNT_LOGGED_OUT[0] = True
                    send({"jsonrpc": "2.0", "id": ident,
                          "result": {"state": "loggedOut",
                                     "credentialRequired": True}})
                    continue
                if method == "account/read" and SCENARIO.startswith("account_"):
                    # Live 1.4.0: account/* exists only behind experimentalApi.
                    if not EXPERIMENTAL_API[0]:
                        send({"jsonrpc": "2.0", "id": ident,
                              "error": {"code": -32601,
                                        "message": "method not found: account/read",
                                        "data": {"kind": "methodNotFound"}}})
                        continue
                    state = {
                        "account_logged_out": {"state": "loggedOut",
                                               "credentialRequired": True},
                        "account_keyless": {"state": "loggedOut",
                                            "credentialRequired": False},
                        "account_logged_in": {"state": "accountLogin",
                                              "credentialRequired": True},
                        "account_logout": {"state": "loggedOut"
                                           if ACCOUNT_LOGGED_OUT[0]
                                           else "accountLogin",
                                           "credentialRequired": True},
                        "account_env_key": {"state": "envKey",
                                            "credentialRequired": True},
                    }[SCENARIO]
                    send({"jsonrpc": "2.0", "id": ident, "result": state})
                    continue
                if (method == "session/setReasoningEffort"
                        and SCENARIO == "reasoning_legacy"):
                    send({"jsonrpc": "2.0", "id": ident,
                          "error": {"code": -32601,
                                    "message": "method not found: session/setReasoningEffort",
                                    "data": {"kind": "methodNotFound"}}})
                    continue
                if method == "session/rename" and RENAME_REJECTIONS_LEFT[0] > 0:
                    RENAME_REJECTIONS_LEFT[0] -= 1
                    log_input(msg.get("params", {}))
                    send({"jsonrpc": "2.0", "id": ident,
                          "error": {"code": -32030,
                                    "message": "session/rename command rejected: naming_unavailable",
                                    "data": {"kind": "commandRejected",
                                             "reason": "naming_unavailable",
                                             "retryable": False}}})
                    continue
                if (method == "session/delete"
                        and os.environ.get("FAKE_DELETE_REJECT")):
                    log_input(msg.get("params", {}))
                    reason = os.environ["FAKE_DELETE_REJECT"]
                    if reason == "sessionNotFound":
                        error = {"code": -32020, "message": "session not found",
                                 "data": {"kind": "sessionNotFound"}}
                    else:
                        error = {"code": -32030, "message": reason,
                                 "data": {"kind": "commandRejected",
                                          "reason": reason, "retryable": False}}
                    send({"jsonrpc": "2.0", "id": ident, "error": error})
                    continue
                if method == "plugin/remove":
                    failure = os.environ.get("FAKE_PLUGIN_REMOVE_ERROR", "")
                    if failure == "gate":
                        log_input(msg.get("params", {}))
                        send({"jsonrpc": "2.0", "id": ident,
                              "error": {"code": -32601,
                                        "message": "Method not found",
                                        "data": {"kind": "methodNotFound",
                                                 "gate": "pluginMutations"}}})
                        continue
                    if failure == "missing":
                        params = msg.get("params", {})
                        log_input(params)
                        send({"jsonrpc": "2.0", "id": ident,
                              "error": {"code": -32035,
                                        "message": "plugin not found",
                                        "data": {"kind": "pluginNotFound",
                                                 "id": params.get("id", "")}}})
                        continue
                if (method == "session/list" and os.environ.get("FAKE_LIST_REJECT_CURSOR") == "1"
                        and msg.get("params", {}).get("cursor")):
                    send({"jsonrpc": "2.0", "id": ident,
                          "error": {"code": -32602, "message": "invalid cursor",
                                    "data": {"kind": "invalidParams"}}})
                    continue
                if (method == "session/resume"
                        and os.environ.get("FAKE_RESUME_RECOVERY")):
                    # Muse 1.4.11: a refused recovery-dependent construction
                    # carries its coherent observation. "partial" drops a
                    # required member, which makes it unusable.
                    observation = {
                        "constructionId": "construct-1",
                        "sessionId": msg.get("params", {}).get("sessionId"),
                        "requestedMode": "on", "effectiveMode": "off",
                        "effectiveSource": "hostPolicy",
                        "qualification": "unavailable"}
                    if os.environ["FAKE_RESUME_RECOVERY"] == "partial":
                        del observation["qualification"]
                    send({"jsonrpc": "2.0", "id": ident,
                          "error": {"code": -32603, "message": "recovery unavailable",
                                    "data": {"kind": "internal",
                                             "recoveryObservation": observation}}})
                    continue
                if (method == "session/resume"
                        and os.environ.get("FAKE_RESUME_LOST_RECORD") == "1"):
                    # Verbatim from a Muse 1.4.13 host whose retained record
                    # holds no committed permission authority.
                    send({"jsonrpc": "2.0", "id": ident,
                          "error": {
                              "code": -32603,
                              "message": (
                                  "retained session refused (class c): compose session "
                                  "permission profile: retained durable session has no "
                                  "committed permission authority; start a new session "
                                  "[/state/sessions/2026/10/27/01a17cba/session.jsonl]; "
                                  "remedy: retry with a compatible host that can read the "
                                  "retained permission frame, or start a new session"),
                              "data": {
                                  "kind": "internal",
                                  "reason": "resume_refused_class_c",
                                  "retryable": False,
                                  "details": {
                                      "refusalClass": "c",
                                      "path": "/state/sessions/2026/10/27/01a17cba/session.jsonl",
                                      "detail": ("compose session permission profile: retained "
                                                 "durable session has no committed permission "
                                                 "authority; start a new session"),
                                      "remedy": ("retry with a compatible host that can read the "
                                                 "retained permission frame, or start a new "
                                                 "session")}}}})
                    continue
                if (method == "session/resume"
                        and os.environ.get("FAKE_RESUME_NOT_FOUND") == "1"):
                    send({"jsonrpc": "2.0", "id": ident,
                          "error": {"code": -32020, "message": "session not found",
                                    "data": {"kind": "sessionNotFound",
                                             "sessionId": msg.get("params", {}).get("sessionId")}}})
                    continue
                if method in ("session/start", "turn/start", "turn/steer"):
                    params = msg.get("params", {})
                    roots = params.get("workspaceRoots")
                    if roots is not None:
                        problem = validate_workspace_roots(
                            roots, params.get("workspaceRoot", ACTIVE_WORKSPACE[0]))
                        if problem:
                            log_input(params)
                            send({"jsonrpc": "2.0", "id": ident,
                                  "error": {"code": -32602,
                                            "message": "Invalid params: " + problem,
                                            "data": {"kind": "invalidParams"}}})
                            continue
                if method == "turn/start":
                    # Mirror the real host (tdd SS3.2): `input` is required and
                    # non-empty. Without this the fixture accepted the reviewer
                    # host's old `prompt` shape and hid a wire bug.
                    params = msg.get("params", {})
                    if not isinstance(params.get("input"), list) or not params["input"]:
                        log_input(params)
                        send({"jsonrpc": "2.0", "id": ident,
                              "error": {"code": -32602,
                                        "message": "Invalid params: invalid turn/start params: missing field `input`",
                                        "data": {"kind": "invalidParams",
                                                 "retryable": False}}})
                        continue
                if method == "feedback/submit":
                    params = msg.get("params", {})
                    error = None
                    if not FEEDBACK[0]:
                        error = {"code": -32010,
                                 "message": "feedback/submit requires the feedback capability",
                                 "data": {"kind": "capabilityRequired",
                                          "capability": "feedback", "retryable": False}}
                    elif (params.get("classification") == "bug"
                          and not (params.get("note") or "").strip()):
                        error = {"code": -32602,
                                 "message": "Invalid params: note must be non-empty for bug",
                                 "data": {"kind": "invalidParams"}}
                    elif os.environ.get("FAKE_FEEDBACK_HOST_ERROR") == "1":
                        error = {"code": -32603, "message": "feedback upload failed",
                                 "data": {"kind": "internal"}}
                    if error:
                        log_input(params)
                        send({"jsonrpc": "2.0", "id": ident, "error": error})
                        continue
                if (method == "workflow/childControl"
                        and msg.get("params", {}).get("attempt")
                        != WORKFLOW_CHILD_ATTEMPT[0]):
                    # The host keys child control by (childId, attempt): a
                    # stale attempt is rejected, never re-keyed.
                    log_input(msg.get("params", {}))
                    send({"jsonrpc": "2.0", "id": ident,
                          "error": {"code": -32030,
                                    "message": "stale_attempt: re-read the workflow item",
                                    "data": {"kind": "commandRejected",
                                             "reason": "stale_attempt"}}})
                    continue
                if method == "session/requestDrive" and DRIVE_HANDOVER:
                    if os.environ.get("FAKE_REQUEST_DRIVE_ERROR") == "1":
                        # A host without the experimental method.
                        send({"jsonrpc": "2.0", "id": ident,
                              "error": {"code": -32601, "message": "Method not found",
                                        "data": {"kind": "methodNotFound"}}})
                        continue
                    granted = SCENARIO != "drive_busy"
                    DRIVE_TAKEN[0] = not granted
                    send({"jsonrpc": "2.0", "id": ident,
                          "result": {"status": "granted" if granted else "busy",
                                     "driveHolder": {"name": "muse_acp" if granted else "tbh_tui",
                                                     "version": "1"}}})
                    if granted:
                        notify("session/driveChanged", {
                            "sessionId": msg.get("params", {}).get("sessionId", ""),
                            "reason": "requested", "youDrive": True,
                            "driveHolder": {"name": "muse_acp", "version": "1"},
                            "previousDriveHolder": {"name": "tbh_tui", "version": "1"}})
                    continue
                if DRIVE_TAKEN[0] and method in ("turn/start", "turn/steer"):
                    # Muse 1.4.14's refusal to a client that does not drive.
                    log_input(msg.get("params", {}))
                    sid = msg.get("params", {}).get("sessionId", "")
                    send({"jsonrpc": "2.0", "id": ident,
                          "error": {"code": -32021,
                                    "message": "session " + sid + " is already in use",
                                    "data": {"kind": "sessionInUse", "retryable": False,
                                             "sessionId": sid}}})
                    continue
                if (SCENARIO == "skill_not_found"
                        and method in ("turn/start", "turn/steer")):
                    log_input(msg.get("params", {}))
                    send({"jsonrpc": "2.0", "id": ident,
                          "error": {"code": -32032,
                                    "message": "skill selector was not found",
                                    "data": {"kind": "skillNotFound",
                                             "selector": "stale"}}})
                    continue
                if (SCENARIO == "skill_control"
                        and method == "skill/setActivation"
                        and msg.get("params", {}).get("selector") == "missing"):
                    # The host rejects a selector it does not serve; the
                    # adapter forwards the typed error untouched.
                    log_input(msg.get("params", {}))
                    send({"jsonrpc": "2.0", "id": ident,
                          "error": {"code": -32032,
                                    "message": "skill not found",
                                    "data": {"kind": "skillNotFound",
                                             "selector": "missing"}}})
                    continue
                if SCENARIO == "plugin_control" and method.startswith("plugin/"):
                    params = msg.get("params", {})
                    name = params.get("name", "")
                    serialized = json.dumps(params)
                    error = None
                    if "missing-plugin" in serialized:
                        error = {"code": -32035, "message": "plugin not found",
                                 "data": {"kind": "pluginNotFound",
                                          "plugin": "missing-plugin"}}
                    elif name == "missing":
                        error = {"code": -32034, "message": "marketplace not found",
                                 "data": {"kind": "marketplaceNotFound",
                                          "name": "missing"}}
                    elif name == "taken":
                        error = {"code": -32036,
                                 "message": "marketplace already exists",
                                 "data": {"kind": "marketplaceAlreadyExists",
                                          "name": "taken"}}
                    elif name == "locked":
                        error = {"code": -32037,
                                 "message": "plugin mutations are disabled",
                                 "data": {"kind": "pluginMutationsDisabled"}}
                    if error:
                        log_input(params)
                        send({"jsonrpc": "2.0", "id": ident, "error": error})
                        continue
                if (SCENARIO == "computer_use_unavailable"
                        and method.startswith("computerUse")):
                    log_input(msg.get("params", {}))
                    send({"jsonrpc": "2.0", "id": ident,
                          "error": {"code": -32033,
                                    "message": "computer use is unavailable",
                                    "data": {"kind": "computerUseUnavailable"}}})
                    continue
                if method == "computerUseSettings/update":
                    params = msg.get("params", {})
                    error = cua_app_update_error(params)
                    if error:
                        log_input(params)
                        send({"jsonrpc": "2.0", "id": ident, "error": error})
                        continue
                if method == "session/resume":
                    params = msg.get("params", {})
                    profile = params.get("permissionProfile")
                    reason = {
                        ":missing": "permission_profile_unknown",
                        ":unavailable": "permission_profile_unavailable",
                        ":ephemeral": "permission_profile_ephemeral_fixed",
                    }.get(profile)
                    if reason:
                        log_input(params)
                        send({"jsonrpc": "2.0", "id": ident,
                              "error": {"code": -32030,
                                        "message": f"permission profile {reason}",
                                        "data": {"kind": "commandRejected",
                                                 "reason": reason,
                                                 "profileId": profile,
                                                 "retryable": False}}})
                        continue
                if (method == "computerUseSetup/check"
                        and os.environ.get("FAKE_CUA_HOST_BUSY") == "1"):
                    log_input(msg.get("params", {}))
                    send({"jsonrpc": "2.0", "id": ident,
                          "error": {"code": -32030,
                                    "message": "computerUseSetup/check rejected: runtime_busy",
                                    "data": {"kind": "commandRejected",
                                             "reason": "runtime_busy",
                                             "retryable": False}}})
                    continue
                send({"jsonrpc": "2.0", "id": ident,
                      "result": result_for(method, msg)})
                if method == "session/read" and PENDING_RERUN[0]:
                    base_p, item_p, rerun_p = PENDING_RERUN[0]
                    if ((msg.get("params") or {}).get("sessionId")
                            == item_p.get("childSessionId")):
                        PENDING_RERUN[0] = None
                        delay = os.environ.get(
                            "FAKE_RERUN_AFTER_READ_DELAY_MS")
                        if delay:
                            time.sleep(int(delay) / 1000.0)
                        notify("item/updated", {**base_p, "item": {
                            **item_p, "revision": 5,
                            "controlStatus": "running"}})
                        notify("item/updated", {**base_p, "item": {
                            **item_p, "revision": 6,
                            "controlStatus": "resultReady",
                            "result": rerun_p}})
                if method == "turn/start" and DRIVE_LOST_AFTER_TURN[0]:
                    # The turn was admitted; another client then takes the
                    # drive while it runs.
                    DRIVE_LOST_AFTER_TURN[0] = False
                    DRIVE_TAKEN[0] = True
                    notify("session/driveChanged", {
                        "sessionId": msg.get("params", {}).get("sessionId", ""),
                        "reason": "requested", "youDrive": False,
                        "driveHolder": {"name": "tbh_tui", "version": "1"},
                        "previousDriveHolder": {"name": "muse_acp", "version": "1"}})
                if REVIEW_HOST and method == "turn/start":
                    if os.environ.get("FAKE_REVIEW_HANG"):
                        # The review turn never answers: no item events and
                        # no turn/completed, so the adapter must time out
                        # the review and deny the approval.
                        continue
                    review_sid = msg.get("params", {}).get("sessionId", "")
                    if os.environ.get("FAKE_REVIEW_TERMINAL") == "failed":
                        # The provider rejects the review turn: no reply
                        # text, only a failed terminal with a typed error.
                        notify("turn/completed", {
                            "sessionId": review_sid, "turnId": "review-turn-1",
                            "terminal": "failed",
                            "error": {"kind": "contextWindowExceeded",
                                      "message": "prompt is too long",
                                      "retryable": False}})
                        continue
                    text = os.environ.get(
                        "FAKE_REVIEW_TEXT",
                        'ALLOW: routine action')
                    review_input = json.dumps(msg.get("params", {}).get("input", []))
                    if "Your previous reply had no verdict line" in review_input:
                        log_method("review/verdict-retry")
                        text = os.environ.get("FAKE_REVIEW_RETRY_TEXT", text)
                    if os.environ.get("FAKE_REVIEW_NOISE"):
                        # Streamed-only messages around the decision: an
                        # earlier draft message whose deny would lead the
                        # decision's line if the replies were joined, then a
                        # monitor feed whose text holds a contrary verdict.
                        # Neither is part of the reply.
                        notify("item/delta", {
                            "sessionId": review_sid, "itemId": "review-draft",
                            "field": "text", "delta": "DENY: draft "})
                        notify("item/delta", {
                            "sessionId": review_sid, "itemId": "review-msg",
                            "field": "text", "delta": text})
                        notify("item/started", {
                            "sessionId": review_sid,
                            "item": {"itemId": "review-mon", "kind": "monitorFeed",
                                     "status": "inProgress"}})
                        notify("item/delta", {
                            "sessionId": review_sid, "itemId": "review-mon",
                            "field": "text",
                            "delta": "DENY: monitor"})
                        notify("turn/completed", {
                            "sessionId": review_sid, "turnId": "review-turn-1",
                            "terminal": "completed"})
                        continue
                    notify("item/delta", {
                        "sessionId": review_sid, "itemId": "review-msg",
                        "field": "text", "delta": text})
                    notify("item/completed", {
                        "sessionId": review_sid,
                        "item": {"itemId": "review-msg", "kind": "agentMessage",
                                 "status": "completed", "text": text}})
                    if os.environ.get("FAKE_REVIEW_RETRY"):
                        # A provider backoff inside the review window: the
                        # review still finishes, but the retry must be visible.
                        notify("turn/retryScheduled", {
                            "sessionId": review_sid, "turnId": "review-turn-1",
                            "attempt": 1, "nextAttempt": 2, "maxAttempts": 3,
                            "retryDelayMs": 1500})
                        notify("turn/modelRetryScheduled", {
                            "sessionId": review_sid, "turnId": "review-turn-1",
                            "attempt": 1, "nextAttempt": 2, "maxAttempts": 3,
                            "retryDelayMs": 1500})
                    if os.environ.get("FAKE_REVIEW_FOREGROUND"):
                        # The answer is done while reminder agents hold the
                        # turn open: only a non-terminal foreground notice
                        # arrives, never turn/completed.
                        notify("turn/foregroundCompleted", {
                            "sessionId": review_sid, "turnId": "review-turn-1",
                            "blockingAgents": ["verify-reminder"]})
                        continue
                    notify("turn/completed", {
                        "sessionId": review_sid, "turnId": "review-turn-1",
                        "terminal": "completed"})
                    continue
                if SCENARIO in ("session_list_stream", "session_list_stream_denied") \
                        and method == "session/start":
                    root = msg.get("params", {}).get("workspaceRoot", "/tmp/fake-ws")
                    log_method("session/listChanged-sent")
                    send({"jsonrpc": "2.0", "method": "session/started",
                          "params": {"session": session_obj(workspace_root=root)}})
                    changed = session_obj(workspace_root=root)
                    changed["title"] = ("Renamed elsewhere"
                                        if SCENARIO == "session_list_stream"
                                        else "Should be ignored")
                    if os.environ.get("FAKE_STREAM_METADATA") == "1":
                        changed.update({"name": "Streamed name", "title": "Lower priority",
                                        "branch": {"branch": "live-branch"},
                                        "attention": ["inputPending"]})
                    send({"jsonrpc": "2.0", "method": "session/listChanged",
                          "params": {"session": changed}})
                if SCENARIO == "session_list_stream" and method == "session/list" \
                        and os.environ.get("FAKE_STREAM_METADATA") == "1":
                    send({"jsonrpc": "2.0", "method": "session/listChanged",
                          "params": {"session": {"sessionId": MSP_SID,
                                                 "workspaceRoot": ACTIVE_WORKSPACE[0]}}})
                if SCENARIO == "session_list_stream" and method == "session/list" \
                        and os.environ.get("FAKE_STREAM_METADATA") != "1":
                    log_method("session/closed-sent")
                    # Optional delay between the marker and the notification,
                    # so tests cannot synchronize on the marker by luck.
                    if os.environ.get("FAKE_CLOSE_DELAY_MS"):
                        time.sleep(int(os.environ["FAKE_CLOSE_DELAY_MS"]) / 1000.0)
                    # An idle unload, shaped as SessionClosedParams: the
                    # session is notLoaded, not deleted.
                    send({"jsonrpc": "2.0", "method": "session/closed",
                          "params": {"reason": "idle", "sessionId": MSP_SID,
                                     "viewCursor": "cur-closed"}})
                if method == "session/setReasoningEffort":
                    notify("session/reasoningEffortChanged", {
                        "sessionId": msg.get("params", {}).get("sessionId", MSP_SID),
                        "reasoningEffort": msg.get("params", {}).get("reasoningEffort", ""),
                        "source": "user",
                        "viewCursor": "cur-reasoning-1",
                        "sourceRange": {"start": 1, "end": 1},
                    })
                if method == "session/setModel":
                    model = ((msg.get("params", {}).get("model") or {})
                             .get("modelId", ""))
                    if model:
                        notify("session/modelChanged", {
                            "sessionId": msg.get("params", {}).get("sessionId", MSP_SID),
                            "modelId": model,
                        })
                if SCENARIO == "rename_live" and method == "session/start":
                    notify("session/nameChanged", {
                        "sessionId": MSP_SID,
                        "name": "Renamed elsewhere",
                        "viewCursor": "cur-1",
                        "sourceRange": {"start": 1, "end": 1},
                    })
                if method == "session/list" and SCENARIO == "pipe_stall":
                    log_method("pipe-stall-start")
                    # Stay stalled well past the adapter's 5s write timeout,
                    # however late a slow runner starts that write; the
                    # adapter kills this process when the timeout fires.
                    time.sleep(60)
                if method == "model/list" and SCENARIO == "stdout_close_stays_alive":
                    os.close(1)
                    time.sleep(1.0)
                if method == "session/leave":
                    params = msg.get("params", {})
                    failed = os.environ.get("FAKE_LEAVE_OUTCOME") == "failed"
                    completed = {"commandId": params.get("commandId", ""),
                                 "sessionId": params.get("sessionId", ""),
                                 "outcome": "failed" if failed else "released"}
                    if failed:
                        completed["reason"] = "timeout"
                    notify("session/leaveCompleted", completed)
                    if not failed:
                        notify("session/closed", {
                            "sessionId": params.get("sessionId", ""),
                            "reason": "leave"})
                if method == "session/delete":
                    # The ack is out; now report the outcome as the host's
                    # later terminal notification.
                    params = msg.get("params", {})
                    sid = params.get("sessionId", "")
                    if os.environ.get("FAKE_DELETE_EXIT") == "1":
                        sys.stdout.flush()
                        os._exit(int(os.environ.get("FAKE_DELETE_EXIT_CODE", "1")))
                    if os.environ.get("FAKE_DELETE_DELAY_MS"):
                        time.sleep(int(os.environ["FAKE_DELETE_DELAY_MS"]) / 1000.0)
                    if os.environ.get("FAKE_DELETE_OUTCOME", "completed") == "failed":
                        notify("session/deleteCompleted", {
                            "commandId": params.get("commandId", ""),
                            "sessionId": sid,
                            "outcome": "failed",
                            "reason": os.environ.get("FAKE_DELETE_REASON",
                                                     "ownershipUnavailable"),
                            "physicalChange": os.environ.get("FAKE_DELETE_PHYSICAL",
                                                             "none"),
                        })
                    else:
                        DELETED_SESSIONS.append(sid)
                        notify("session/deleteCompleted", {
                            "commandId": params.get("commandId", ""),
                            "sessionId": sid,
                            "outcome": "completed",
                        })
                if CRASH_AFTER_ACK[0]:
                    sys.stdout.flush()
                    message = os.environ.get("FAKE_HOST_STDERR", "")
                    if message:
                        sys.stderr.write(message + ("" if message.endswith("\n") else "\n"))
                        sys.stderr.flush()
                    default_code = "1" if SCENARIO in ("host_exit", "host_exit_quiet", "user_shell_restart", "host_crash_loop") else "0"
                    os._exit(int(os.environ.get("FAKE_HOST_EXIT_CODE", default_code)))
                if SCENARIO == "skills_changed" and method == "session/start":
                    notify("skill/changed", {"sessionId": MSP_SID})
                if (SCENARIO == "mcp_oauth_completed" and method == "session/start"
                        and EXPERIMENTAL_API[0]):
                    # Delivered to every experimental connection, initiator
                    # or not; never carries the authorization URL or keys.
                    notify("mcpServer/oauthLoginCompleted", {
                        "outcome": "granted", "server": "fixture-mcp",
                        "message": "fixture login detail"})
                if SCENARIO == "questions_resume" and method == "session/resume":
                    # MSP reissues pending requests after the resume response.
                    send({"jsonrpc": "2.0", "id": 9100 + ident,
                          "method": "userInput/request", "params": question_params()})
                    if msg["params"].get("history") == "snapshot":
                        # A stream barrier: both reissues precede this item.
                        notify("item/completed", {"sessionId": MSP_SID, "item": {
                            "itemId": "reissue-barrier", "kind": "agentMessage",
                            "status": "completed", "text": "resume questions delivered"}})
                if SCENARIO == "view_subscribe_gap" and method == "view/subscribe":
                    replay = {"sessionId": MSP_SID, "viewCursor": "cur-1",
                              "item": {"itemId": "view-gap-item",
                                       "kind": "agentMessage", "status": "completed",
                                       "text": "replayed after cursor"}}
                    # A duplicate delivery must not duplicate the editor event.
                    notify("item/completed", replay)
                    notify("item/completed", replay)
                    usage = {"sessionId": MSP_SID, "usedTokens": 42,
                             "windowTokens": 100, "pressure": "warning",
                             "viewCursor": "cur-2"}
                    notify("session/contextUsage", usage)
                    notify("session/contextUsage", usage)

    if SCENARIO == "shutdown_stubborn":
        log_method("shutdown-stubborn")
        time.sleep(60)
    if SCENARIO == "shutdown_flush":
        time.sleep(0.6)
        log_method("shutdown-flushed")


# Tests start the host through `fake_serve_launch.py`, which imports this file
# so Python can reuse its cached bytecode. Running it directly still works.
if __name__ == "__main__":
    main()
