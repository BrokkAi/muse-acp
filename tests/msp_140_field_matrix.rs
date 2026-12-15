//! Guards the Muse 1.4.x field-level and vocabulary disposition matrix.
//!
//! Issue #224 closed the gap between the pinned 1.4.6 stable surface and the
//! adapter by deciding, per field (later adoptions, such as #243's 1.4.7
//! `Item.cutOff`, #272's 1.4.9 `Item.displayLabel`, the 1.4.11 re-pin's
//! item kinds, goal timestamps, recovery members, and skill source, the
//! 1.4.12 re-pin's item kinds, approval card facts, recall seed, checkpoint
//! boundary, and task-list members, the 1.4.13 re-pin's approval data facts,
//! replay hints, work id, and queued inputs, the 1.4.14 re-pin's item,
//! approval, session, resume, and error additions, the 1.4.15 re-pin's
//! item kinds, notice and peer facts, takeover holder, background facts,
//! session, read, resume, and snapshot additions, and the 1.4.18 re-pin's
//! body completion, Bash Title, superseded result, notice origin, error
//! kinds, stop refusal, experimental fingerprint, developer prompt, and read
//! additions, the 1.4.20 re-pin's clear flag, and the 1.4.23 re-pin's
//! browser notices, before-anchor, and compatibility epoch, the 1.4.25
//! re-pin's pruned-child identity fields, and the 1.4.26 re-pin's
//! workflow-child model and resume-side pruned-child facts, the 1.4.28
//! re-pin's release cause, image output ref, skill aliases, refusal usage,
//! `setupRequired` sandbox reason, and `package` plugin source, and the
//! 1.4.32 re-pin's summarizer usage, turn finish reason and refusal, and
//! `journalError` closed reason, join the same matrix),
//! whether it earns an ACP mapping or an explicit "Intentionally ignored"
//! disposition. This test keeps that matrix
//! honest in two ways: every addition has exactly one disposition row in
//! `ROADMAP.md` section 9, and every addition is still present (and, where it
//! matters, still nullable) in the vendored schema bundle — so a schema
//! advance cannot silently drop a field the adapter claims to tolerate.

use std::fs;

const START: &str = "<!-- msp-1.4.x-field-matrix:start -->";
const END: &str = "<!-- msp-1.4.x-field-matrix:end -->";

/// Every field or vocabulary addition this matrix covers, as the label used in
/// the ROADMAP row (the second table cell). Kept in the issue's order.
const ADDITIONS: &[&str] = &[
    "ItemKind.webSearch",
    "ItemKind.monitorFeed",
    "ComputerUseSettings.apps",
    "ComputerUseSettings.installedApps",
    "ComputerUseSettingsReadParams.installed",
    "ComputerUseSettingsUpdateParams.apps",
    "TurnErrorKind.mcpLinkError",
    "TurnError.quota",
    "TurnRetryScheduledParams.errorKind",
    "TurnRetryScheduledParams.httpStatus",
    "TurnRetryScheduledParams.system",
    "TurnRetractedParams.outcome",
    "SessionStartParams.permissionProfile",
    "SessionResumeParams.permissionProfile",
    "TurnStartParams.userShell",
    "Session.sideFrom",
    "SessionBranchChangedParams.branch",
    "SessionModelChangedParams.providerId",
    "SessionModelRouteUnservedParams.providerId",
    "SessionTokenUsageParams.modelId",
    "SessionGoalChangedParams.goal",
    "Item.cutOff",
    "Item.monitorId",
    "Item.monitorDescription",
    "InitializeResult.sandboxAvailability",
    "InitializeResult.sandboxUnavailableReason",
    "Item.displayLabel",
    "SkillCatalogEntry.title",
    "Session.nameOrigin",
    "SessionNameChangedParams.nameOrigin",
    "Session.generatedName",
    "SessionNameChangedParams.generatedName",
    "Item.messagePhase",
    "ItemKind.damagedRange",
    "ItemKind.scheduledFire",
    "Item.damagedRange",
    "Item.deliveryNumber",
    "Item.jobId",
    "Item.nextFireAtMs",
    "Item.scheduledFireAtMs",
    "Goal.createdAtMs",
    "Goal.updatedAtMs",
    "SessionClosedReason.leave",
    "SessionResumeParams.recoveryMode",
    "SessionStartParams.recoveryMode",
    "ErrorData.recoveryObservation",
    "SessionReadResult.recoveryObservation",
    "SubagentResult.drained",
    "TurnInputPart.source",
    "ItemKind.backgroundTerminalCompletion",
    "ItemKind.overdueNotice",
    "Item.backgroundTerminalCompletion",
    "ApprovalRequestParams.cuaCardFacts",
    "SessionResumeResult.blockedPrompt",
    "SessionReadResult.blockedPrompt",
    "SessionHistory.checkpointBoundary",
    "TaskListEntry.command",
    "TaskListEntry.executionMode",
    "ApprovalCuaCardFacts.data",
    "Item.replayHint",
    "Item.terminalRowAfterItemId",
    "Item.workId",
    "SessionReadResult.queuedInputs",
    "ApprovalRequestParams.reviewerReason",
    "ItemKind.earlierHistory",
    "Item.earlierHistory",
    "Item.held",
    "Item.heldFor",
    "Item.wakeSourceDescriptions",
    "Session.driveHolder",
    "Session.itemCount",
    "Session.logBytes",
    "Session.resumedByClient",
    "Session.spawnedBy",
    "SessionReadResult.worktree",
    "SessionResumeParams.modelId",
    "SessionStartParams.previousSessionId",
    "SessionStartParams.spawnedBy",
    "TurnError.requestDenied",
    "ViewPageParams.maxBytes",
    "ItemKind.systemNotice",
    "Item.noticeOrigin",
    "Item.noticeSeverity",
    "Item.noticeKind",
    "Item.noticeSubject",
    "ItemKind.peerMessage",
    "Item.peerMessage",
    "ItemKind.subagentInput",
    "Item.inputPhase",
    "Item.deliveredBeforeTurnEnd",
    "ItemKind.subagentResult",
    "Item.resultStatus",
    "Item.parentSubagentId",
    "Item.backgroundTarget",
    "ApprovalSubject.holder",
    "ApprovalResolvedParams.abortReason",
    "BackgroundTerminalCompletion.exitCode",
    "BackgroundTerminalCompletion.reason",
    "ForkProvenance.isRewind",
    "Session.probeDegradedReason",
    "Session.externalWait",
    "SessionReadResult.deliveredInputs",
    "SessionReadResult.prunedSubagents",
    "SessionResumeResult.prunedSubagents",
    "RuntimeWorktree.cleanupReason",
    "RuntimeWorktree.cleanupDiagnostic",
    "SnapshotState.monitorInbox",
    "HistoryNoneReason.projectionRebuildFailed",
    "SessionViewHealth.healthy",
    "ItemKind.bodyCompletion",
    "Item.bodyCompletion",
    "Item.bashTitle",
    "SubagentResult.superseded",
    "NoticeOrigin.continuedChildTools",
    "TurnErrorKind.contextOverflow",
    "TurnErrorKind.reasoningReplayRefused",
    "ErrorData.stopRefusal",
    "SchemaInfo.experimentalFingerprint",
    "SessionConfig.developerPrompt",
    "SessionReadResult.modelTurnRunning",
    "SessionStartParams.clear",
    "ApprovalCuaCardFacts.browser",
    "Item.terminalRowBeforeItemId",
    "SchemaInfo.compatibilityEpoch",
    "PrunedSubagent.parentSubagentId",
    "PrunedSubagent.subagentId",
    "WorkflowChild.modelId",
    "ResumedPrunedSubagent.parentSubagentId",
    "ResumedPrunedSubagent.subagentId",
    "ResumedPrunedSubagent.endedWorkflowRunId",
    "Item.releaseCause",
    "ModelVisibleContent.outputRef",
    "SkillCatalogEntry.aliases",
    "SessionTokenUsageParams.refusal",
    "SandboxUnavailableReason.setupRequired",
    "PluginSource.package",
    "Item.summarizerUsage",
    "LastTurn.finishReason",
    "LastTurn.refusal",
    "TurnCompletedParams.finishReason",
    "TurnCompletedParams.refusal",
    "SessionClosedReason.journalError",
];

fn matrix() -> String {
    let roadmap =
        fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/ROADMAP.md")).expect("ROADMAP.md");
    roadmap
        .split_once(START)
        .and_then(|(_, rest)| rest.split_once(END).map(|(body, _)| body.to_string()))
        .expect("Muse 1.4.x field matrix markers")
}

fn assert_disposition(body: &str, name: &str) {
    let rows: Vec<&str> = body
        .lines()
        .filter(|line| {
            line.starts_with('|')
                && line.split('|').nth(1).map(str::trim) == Some(format!("`{name}`").as_str())
        })
        .collect();
    assert_eq!(
        rows.len(),
        1,
        "expected one matrix row for {name}: {rows:?}"
    );
    let cells: Vec<&str> = rows[0].split('|').map(str::trim).collect();
    assert!(
        cells.len() >= 4,
        "malformed matrix row for {name}: {}",
        rows[0]
    );
    let valid = [
        "Consumed",
        "Mapped to ACP",
        "Internally tracked",
        "Intentionally ignored",
        "Unsupported pending protocol decision",
    ];
    assert!(
        valid.contains(&cells[2]),
        "invalid disposition for {name}: {}",
        cells[2]
    );
    if cells[2] == "Unsupported pending protocol decision" {
        assert!(
            cells[3].contains("https://github.com/BrokkAi/muse-acp/issues/"),
            "unsupported {name} needs a tracking issue: {}",
            cells[3]
        );
    }
}

#[test]
fn every_muse_140_field_addition_has_a_disposition() {
    let body = matrix();
    for name in ADDITIONS {
        assert_disposition(&body, name);
    }
}

#[test]
fn the_field_matrix_covers_no_extra_rows() {
    let body = matrix();
    let rows: Vec<String> = body
        .lines()
        .filter(|line| line.starts_with("| `"))
        .map(|line| {
            line.split('|')
                .nth(1)
                .map(str::trim)
                .unwrap_or("")
                .trim_matches('`')
                .to_string()
        })
        .collect();
    assert_eq!(
        rows.len(),
        ADDITIONS.len(),
        "the matrix must classify every and only its additions: {rows:?}"
    );
    for name in ADDITIONS {
        assert!(
            rows.contains(&name.to_string()),
            "missing matrix row {name}"
        );
    }
}

fn schema() -> serde_json::Value {
    let text = fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/protocol/stable/msp.schema.json"
    ))
    .expect("vendored schema bundle");
    serde_json::from_str(&text).expect("schema bundle JSON")
}

fn has_property(defs: &serde_json::Value, def: &str, member: &str) -> bool {
    defs.get(def)
        .and_then(|d| d.get("properties"))
        .and_then(|p| p.get(member))
        .is_some()
}

fn null_tolerant(defs: &serde_json::Value, def: &str, member: &str) -> bool {
    let Some(member) = defs
        .get(def)
        .and_then(|d| d.get("properties"))
        .and_then(|p| p.get(member))
    else {
        return false;
    };
    if member
        .get("type")
        .and_then(|t| t.as_array())
        .is_some_and(|kinds| kinds.iter().any(|k| k == "null"))
    {
        return true;
    }
    member
        .get("anyOf")
        .and_then(|a| a.as_array())
        .is_some_and(|arms| {
            arms.iter()
                .any(|arm| arm.get("type").and_then(|t| t.as_str()) == Some("null"))
        })
}

#[test]
fn every_field_addition_is_still_in_the_vendored_bundle() {
    let schema = schema();
    let defs = schema.get("$defs").expect("$defs");
    let enum_has = |def: &str, value: &str| {
        defs.get(def)
            .and_then(|d| d.get("enum"))
            .and_then(|e| e.as_array())
            .is_some_and(|values| values.iter().any(|v| v == value))
    };
    assert!(
        enum_has("ItemKind", "webSearch"),
        "ItemKind.webSearch left the stable surface"
    );
    assert!(
        enum_has("ItemKind", "monitorFeed"),
        "ItemKind.monitorFeed left the stable surface"
    );
    assert!(
        enum_has("ItemKind", "damagedRange"),
        "ItemKind.damagedRange left the stable surface"
    );
    assert!(
        enum_has("ItemKind", "scheduledFire"),
        "ItemKind.scheduledFire left the stable surface"
    );
    assert!(
        enum_has("SessionClosedReason", "leave"),
        "SessionClosedReason.leave left the stable surface"
    );
    assert!(
        enum_has("ItemKind", "backgroundTerminalCompletion"),
        "ItemKind.backgroundTerminalCompletion left the stable surface"
    );
    assert!(
        enum_has("ItemKind", "overdueNotice"),
        "ItemKind.overdueNotice left the stable surface"
    );
    assert!(
        enum_has("ItemKind", "earlierHistory"),
        "ItemKind.earlierHistory left the stable surface"
    );
    for kind in [
        "systemNotice",
        "peerMessage",
        "subagentInput",
        "subagentResult",
    ] {
        assert!(
            enum_has("ItemKind", kind),
            "ItemKind.{kind} left the stable surface"
        );
    }
    assert!(
        enum_has("HistoryNoneReason", "projectionRebuildFailed"),
        "HistoryNoneReason.projectionRebuildFailed left the stable surface"
    );
    assert!(
        enum_has("SessionViewHealth", "healthy"),
        "SessionViewHealth.healthy left the stable surface"
    );
    assert!(
        enum_has("TaskExecutionMode", "foreground"),
        "TaskExecutionMode.foreground left the stable surface"
    );
    assert!(
        enum_has("TurnErrorKind", "mcpLinkError"),
        "TurnErrorKind.mcpLinkError left the stable surface"
    );
    for (def, member) in [
        ("TurnError", "quota"),
        ("TurnRetryScheduledParams", "errorKind"),
        ("TurnRetryScheduledParams", "httpStatus"),
        ("TurnRetryScheduledParams", "system"),
        ("TurnRetractedParams", "outcome"),
        ("SessionStartParams", "permissionProfile"),
        ("SessionResumeParams", "permissionProfile"),
        ("TurnStartParams", "userShell"),
        ("Session", "sideFrom"),
        ("SessionBranchChangedParams", "branch"),
        ("SessionModelChangedParams", "providerId"),
        ("SessionModelRouteUnservedParams", "providerId"),
        ("SessionTokenUsageParams", "modelId"),
        ("SessionGoalChangedParams", "goal"),
        ("Item", "cutOff"),
        ("Item", "monitorId"),
        ("Item", "monitorDescription"),
        ("ComputerUseSettings", "apps"),
        ("ComputerUseSettings", "installedApps"),
        ("ComputerUseSettingsReadParams", "installed"),
        ("ComputerUseSettingsUpdateParams", "apps"),
        ("InitializeResult", "sandboxAvailability"),
        ("InitializeResult", "sandboxUnavailableReason"),
        ("Item", "displayLabel"),
        ("SkillCatalogEntry", "title"),
        ("Session", "nameOrigin"),
        ("SessionNameChangedParams", "nameOrigin"),
        ("Session", "generatedName"),
        ("SessionNameChangedParams", "generatedName"),
        ("Item", "messagePhase"),
        ("Item", "damagedRange"),
        ("Item", "deliveryNumber"),
        ("Item", "jobId"),
        ("Item", "nextFireAtMs"),
        ("Item", "scheduledFireAtMs"),
        ("Goal", "createdAtMs"),
        ("Goal", "updatedAtMs"),
        ("SessionResumeParams", "recoveryMode"),
        ("SessionStartParams", "recoveryMode"),
        ("ErrorData", "recoveryObservation"),
        ("SessionReadResult", "recoveryObservation"),
        ("SubagentResult", "drained"),
        ("TurnInputPart", "source"),
        ("Item", "backgroundTerminalCompletion"),
        ("ApprovalRequestParams", "cuaCardFacts"),
        ("SessionResumeResult", "blockedPrompt"),
        ("SessionReadResult", "blockedPrompt"),
        ("SessionHistory", "checkpointBoundary"),
        ("TaskListEntry", "command"),
        ("TaskListEntry", "executionMode"),
        ("ApprovalCuaCardFacts", "data"),
        ("Item", "replayHint"),
        ("Item", "terminalRowAfterItemId"),
        ("Item", "workId"),
        ("SessionReadResult", "queuedInputs"),
        ("ApprovalRequestParams", "reviewerReason"),
        ("Item", "earlierHistory"),
        ("Item", "held"),
        ("Item", "heldFor"),
        ("Item", "wakeSourceDescriptions"),
        ("Session", "driveHolder"),
        ("Session", "itemCount"),
        ("Session", "logBytes"),
        ("Session", "resumedByClient"),
        ("Session", "spawnedBy"),
        ("SessionReadResult", "worktree"),
        ("SessionResumeParams", "modelId"),
        ("SessionStartParams", "previousSessionId"),
        ("SessionStartParams", "spawnedBy"),
        ("TurnError", "requestDenied"),
        ("ViewPageParams", "maxBytes"),
        ("Item", "noticeOrigin"),
        ("Item", "noticeSeverity"),
        ("Item", "noticeKind"),
        ("Item", "noticeSubject"),
        ("Item", "peerMessage"),
        ("Item", "inputPhase"),
        ("Item", "deliveredBeforeTurnEnd"),
        ("Item", "resultStatus"),
        ("Item", "parentSubagentId"),
        ("Item", "backgroundTarget"),
        ("ApprovalSubject", "holder"),
        ("ApprovalResolvedParams", "abortReason"),
        ("BackgroundTerminalCompletion", "exitCode"),
        ("BackgroundTerminalCompletion", "reason"),
        ("ForkProvenance", "isRewind"),
        ("Session", "probeDegradedReason"),
        ("Session", "externalWait"),
        ("SessionReadResult", "deliveredInputs"),
        ("SessionReadResult", "prunedSubagents"),
        ("SessionResumeResult", "prunedSubagents"),
        ("RuntimeWorktree", "cleanupReason"),
        ("RuntimeWorktree", "cleanupDiagnostic"),
        ("SnapshotState", "monitorInbox"),
        ("Item", "bodyCompletion"),
        ("Item", "bashTitle"),
        ("SubagentResult", "superseded"),
        ("ErrorData", "stopRefusal"),
        ("SchemaInfo", "experimentalFingerprint"),
        ("SessionConfig", "developerPrompt"),
        ("SessionReadResult", "modelTurnRunning"),
        ("SessionStartParams", "clear"),
        ("ApprovalCuaCardFacts", "browser"),
        ("ApprovalCuaBrowser", "firstUse"),
        ("ApprovalCuaBrowser", "windowConsent"),
        ("Item", "terminalRowBeforeItemId"),
        ("SchemaInfo", "compatibilityEpoch"),
        ("PrunedSubagent", "parentSubagentId"),
        ("PrunedSubagent", "subagentId"),
        ("WorkflowChild", "modelId"),
        ("ResumedPrunedSubagent", "parentSubagentId"),
        ("ResumedPrunedSubagent", "subagentId"),
        ("ResumedPrunedSubagent", "endedWorkflowRunId"),
        ("Item", "releaseCause"),
        ("ModelVisibleContent", "outputRef"),
        ("SkillCatalogEntry", "aliases"),
        ("SessionTokenUsageParams", "refusal"),
        ("Item", "summarizerUsage"),
        ("LastTurn", "finishReason"),
        ("LastTurn", "refusal"),
        ("TurnCompletedParams", "finishReason"),
        ("TurnCompletedParams", "refusal"),
    ] {
        assert!(
            has_property(defs, def, member),
            "{def}.{member} left the stable surface"
        );
    }
}

#[test]
fn one_4_28_vocabulary_stays_in_the_vendored_bundle() {
    let schema = schema();
    let defs = schema.get("$defs").expect("$defs");
    let enum_has = |def: &str, value: &str| {
        defs.get(def)
            .and_then(|d| d.get("enum"))
            .and_then(|e| e.as_array())
            .is_some_and(|values| values.iter().any(|v| v == value))
    };
    for (def, value) in [
        ("SandboxUnavailableReason", "setupRequired"),
        ("PluginSource", "package"),
        ("ReleaseCause", "automaticYield"),
    ] {
        assert!(
            enum_has(def, value),
            "{def}.{value} left the stable surface"
        );
    }
    assert!(
        defs.get("TokenUsageRefusal").is_some(),
        "TokenUsageRefusal left the stable surface"
    );
}

#[test]
fn one_4_32_vocabulary_stays_in_the_vendored_bundle() {
    let schema = schema();
    let defs = schema.get("$defs").expect("$defs");
    let enum_has = |def: &str, value: &str| {
        defs.get(def)
            .and_then(|d| d.get("enum"))
            .and_then(|e| e.as_array())
            .is_some_and(|values| values.iter().any(|v| v == value))
    };
    assert!(
        enum_has("SessionClosedReason", "journalError"),
        "SessionClosedReason.journalError left the stable surface"
    );
    assert!(
        defs.get("TokenUsageRefusal").is_some(),
        "TokenUsageRefusal left the stable surface"
    );
}

#[test]
fn one_4_26_definitions_stay_in_the_vendored_bundle() {
    let schema = schema();
    let defs = schema.get("$defs").expect("$defs");
    assert!(
        defs.get("ResumedPrunedSubagent").is_some(),
        "ResumedPrunedSubagent left the stable surface"
    );
}

#[test]
fn one_4_18_vocabulary_stays_in_the_vendored_bundle() {
    let schema = schema();
    let defs = schema.get("$defs").expect("$defs");
    let enum_has = |def: &str, value: &str| {
        defs.get(def)
            .and_then(|d| d.get("enum"))
            .and_then(|e| e.as_array())
            .is_some_and(|values| values.iter().any(|v| v == value))
    };
    for (def, value) in [
        ("ItemKind", "bodyCompletion"),
        ("NoticeOrigin", "continuedChildTools"),
        ("TurnErrorKind", "contextOverflow"),
        ("TurnErrorKind", "reasoningReplayRefused"),
        ("BodyCompletionCorrelation", "resolved"),
        ("BodyCompletionCorrelation", "unresolved"),
    ] {
        assert!(
            enum_has(def, value),
            "{def}.{value} left the stable surface"
        );
    }
    assert!(
        defs.get("BodyCompletionMembers").is_some(),
        "BodyCompletionMembers left the stable surface"
    );
    // A developer prompt's explicit null is the documented clear.
    assert!(
        null_tolerant(defs, "SessionConfig", "developerPrompt"),
        "SessionConfig.developerPrompt must stay null-tolerant"
    );
}

#[test]
fn one_4_13_definitions_stay_in_the_vendored_bundle() {
    let schema = schema();
    let defs = schema.get("$defs").expect("$defs");
    for def in [
        "ApprovalCuaDataFact",
        "ApprovalCuaMask",
        "QueuedInput",
        "ReplayHint",
    ] {
        assert!(defs.get(def).is_some(), "{def} left the stable surface");
    }
    let requires = |def: &str, member: &str| {
        defs.get(def)
            .and_then(|d| d.get("required"))
            .and_then(|r| r.as_array())
            .is_some_and(|members| members.iter().any(|m| m == member))
    };
    assert!(
        requires("ApprovalCuaDataFact", "kind"),
        "ApprovalCuaDataFact.kind left the stable surface"
    );
    for member in ["afterItemId", "rowKinds"] {
        assert!(
            requires("ReplayHint", member),
            "ReplayHint.{member} left the stable surface"
        );
    }
    for member in ["sequence", "text"] {
        assert!(
            requires("QueuedInput", member),
            "QueuedInput.{member} left the stable surface"
        );
    }
}

#[test]
fn one_4_14_definitions_stay_in_the_vendored_bundle() {
    let schema = schema();
    let defs = schema.get("$defs").expect("$defs");
    for def in [
        "EarlierHistory",
        "EarlierHistoryMessage",
        "HeldFor",
        "RuntimeWorktree",
        "RuntimeWorktreeCleanupPolicy",
        "RuntimeWorktreeCleanupState",
        "RuntimeWorktreeOwnership",
        "SessionSpawnedBy",
    ] {
        assert!(defs.get(def).is_some(), "{def} left the stable surface");
    }
    let requires = |def: &str, member: &str| {
        defs.get(def)
            .and_then(|d| d.get("required"))
            .and_then(|r| r.as_array())
            .is_some_and(|members| members.iter().any(|m| m == member))
    };
    assert!(
        requires("EarlierHistory", "messages"),
        "EarlierHistory.messages left the stable surface"
    );
    for member in ["role", "text"] {
        assert!(
            requires("EarlierHistoryMessage", member),
            "EarlierHistoryMessage.{member} left the stable surface"
        );
    }
    assert!(
        requires("SessionSpawnedBy", "parentSessionId"),
        "SessionSpawnedBy.parentSessionId left the stable surface"
    );
    for member in [
        "baseCommit",
        "cleanupPolicy",
        "cleanupState",
        "headCommit",
        "ownership",
        "parentDirtyExcluded",
        "worktreeRoot",
    ] {
        assert!(
            requires("RuntimeWorktree", member),
            "RuntimeWorktree.{member} left the stable surface"
        );
    }
    let enum_has = |def: &str, value: &str| {
        defs.get(def)
            .and_then(|d| d.get("enum"))
            .and_then(|e| e.as_array())
            .is_some_and(|values| values.iter().any(|v| v == value))
    };
    for value in ["approval", "hook"] {
        assert!(
            enum_has("HeldFor", value),
            "HeldFor.{value} left the stable surface"
        );
    }
}

#[test]
fn one_4_15_definitions_stay_in_the_vendored_bundle() {
    let schema = schema();
    let defs = schema.get("$defs").expect("$defs");
    for def in [
        "BackgroundTarget",
        "ComputerUseLockHolder",
        "NoticeOrigin",
        "NoticeSeverity",
        "NoticeSubject",
        "PeerMessage",
        "SubagentInputPhase",
        "SubagentResultStatus",
        "TurnModelAttemptStartedParams",
        "ProbeDegradedReason",
        "MonitorInboxSnapshotEntry",
        "ExternalWaitView",
        "DeliveredInput",
        "PrunedSubagent",
        "RuntimeWorktreeCleanupReason",
    ] {
        assert!(defs.get(def).is_some(), "{def} left the stable surface");
    }
    let requires = |def: &str, member: &str| {
        defs.get(def)
            .and_then(|d| d.get("required"))
            .and_then(|r| r.as_array())
            .is_some_and(|members| members.iter().any(|m| m == member))
    };
    for (def, members) in [
        (
            "BackgroundTarget",
            &[
                "backgroundRequested",
                "foregroundWaitActive",
                "manualReleaseAdmissible",
                "toolCallId",
            ][..],
        ),
        (
            "ComputerUseLockHolder",
            &["acquiredAt", "lastActivityAt", "sessionLabel"][..],
        ),
        ("NoticeSubject", &["id"][..]),
        ("PeerMessage", &["body", "remote", "senderLabel"][..]),
        (
            "TurnModelAttemptStartedParams",
            &["sessionId", "sourceRange", "turnId", "viewCursor"][..],
        ),
        (
            "MonitorInboxSnapshotEntry",
            &["itemId", "taskId", "queuedAt"][..],
        ),
    ] {
        for member in members {
            assert!(
                requires(def, member),
                "{def}.{member} left the stable surface"
            );
        }
    }
    let enum_has = |def: &str, value: &str| {
        defs.get(def)
            .and_then(|d| d.get("enum"))
            .and_then(|e| e.as_array())
            .is_some_and(|values| values.iter().any(|v| v == value))
    };
    for (def, values) in [
        ("NoticeSeverity", &["info", "warning", "error"][..]),
        ("SubagentInputPhase", &["queued", "delivered"][..]),
        (
            "SubagentResultStatus",
            &["completed", "failed", "cancelled"][..],
        ),
    ] {
        for value in values {
            assert!(
                enum_has(def, value),
                "{def}.{value} left the stable surface"
            );
        }
    }
    // The two notifications and decide errors the adapter now handles.
    for method in ["turn/modelAttemptStarted", "model/completed"] {
        assert!(
            schema["notifications"].get(method).is_some(),
            "{method} left the stable surface"
        );
    }
    let errors = schema["errors"].as_array().expect("errors");
    for (code, kind) in [
        (-32058, "approvalBrokerUnavailable"),
        (-32059, "approvalResolving"),
    ] {
        assert!(
            errors
                .iter()
                .any(|e| e["code"] == code && e["kind"] == kind),
            "{kind} ({code}) left the stable surface"
        );
    }
}

#[test]
fn computer_use_app_definitions_stay_in_the_vendored_bundle() {
    let schema = schema();
    let defs = schema.get("$defs").expect("$defs");
    for def in [
        "ComputerUseApp",
        "ComputerUseAppChoice",
        "ComputerUseAppLock",
        "ComputerUseAppPatch",
        "ComputerUseInstalledApp",
    ] {
        assert!(defs.get(def).is_some(), "{def} left the stable surface");
    }
    let enum_has = |def: &str, value: &str| {
        defs.get(def)
            .and_then(|d| d.get("enum"))
            .and_then(|e| e.as_array())
            .is_some_and(|values| values.iter().any(|v| v == value))
    };
    for value in ["ask", "alwaysAllow", "blocked"] {
        assert!(
            enum_has("ComputerUseAppChoice", value),
            "ComputerUseAppChoice.{value} left the stable surface"
        );
    }
    for value in ["builtIn", "file"] {
        assert!(
            enum_has("ComputerUseAppLock", value),
            "ComputerUseAppLock.{value} left the stable surface"
        );
    }
}

#[test]
fn the_required_nullable_additions_keep_their_null_arm() {
    let schema = schema();
    let defs = schema.get("$defs").expect("$defs");
    for (def, member) in [
        ("Session", "sideFrom"),
        ("SessionBranchChangedParams", "branch"),
        ("SessionModelChangedParams", "providerId"),
        ("SessionModelRouteUnservedParams", "providerId"),
        ("SessionTokenUsageParams", "modelId"),
        ("SessionGoalChangedParams", "goal"),
    ] {
        assert!(
            null_tolerant(defs, def, member),
            "{def}.{member} must stay null-tolerant"
        );
    }
}

#[test]
#[should_panic(expected = "expected one matrix row")]
fn a_missing_row_cannot_be_masked_by_another_addition() {
    assert_disposition(
        "| `TurnError.quota` | Mapped to ACP | see the quota row |",
        "ItemKind.webSearch",
    );
}
