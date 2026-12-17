//! Read-only logic simulation contracts.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SimRequest {
    pub path: PathBuf,
    /// Required for multi-target projects.
    pub target: Option<String>,
    /// External integer heartbeat and local Boolean permission. Defaults require unique candidates.
    pub heartbeat: Option<String>,
    pub permit: Option<String>,
    /// Simulated Ethernet 1 identity at startup. Omit for unknown.
    pub startup_ip: Option<String>,
    /// Constant simulated process inputs and _UserLevel. Internal permissions cannot be overridden.
    #[serde(default)]
    pub inputs: BTreeMap<String, i32>,
    /// Constant quality assumptions for external tags other than the heartbeat. Omitted qualities remain unknown.
    #[serde(default)]
    pub signal_quality: BTreeMap<String, bool>,
    /// Record up to eight internal integer or Boolean tags at the end of each tick.
    #[serde(default)]
    pub watch: Vec<String>,
    /// Optional additional trace. A null sample means bad quality. At most 128 samples.
    pub samples: Option<Vec<Option<i32>>>,
    /// Repeated valid samples before reporting stale permission, default 5. Does not change project logic.
    pub stale_after: Option<u32>,
    /// Optional simulated requests on the custom trace, indexed from tick 1. No write is sent.
    #[serde(default)]
    pub attempts: Vec<SimAttempt>,
    /// Optional state machine, process changes and feedback contracts for the custom samples only.
    pub sequence: Option<SequenceSpec>,
    /// Exhaustive bounded search independent of custom samples.
    pub explore: Option<ExploreSpec>,
    /// Learn equality implications from completed cases and challenge them on an alphabet.
    pub infer: Option<InferSpec>,
    /// Offline causal probes and shadow interlock proposals. No project writes.
    pub diagnose: Option<DiagnosisSpec>,
    /// Replay a second VDZ under identical stimuli and compare gates and signals.
    pub compare: Option<ComparisonSpec>,
    /// Instrument the baseline and search for additional numeric boundary cases.
    pub coverage: Option<CoverageSpec>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SequenceSpec {
    /// Sparse updates before the periodic scripts. Omitted signals hold. Null removes a known value.
    #[serde(default)]
    pub frames: Vec<SequenceFrame>,
    /// Optional finite state contract.
    pub machine: Option<StateMachine>,
    /// Control ID to independent simulated feedback signal.
    #[serde(default)]
    pub feedback: BTreeMap<String, FeedbackSpec>,
    /// Explicitly compare forward and reverse scheduling for same-period global actions.
    #[serde(default)]
    pub compare_order: bool,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SequenceFrame {
    pub tick: u32,
    #[serde(default)]
    pub restart: bool,
    #[serde(default)]
    pub inputs: BTreeMap<String, Option<i32>>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FeedbackSpec {
    pub tag: String,
    pub expected: i32,
    /// Inclusive deadline in subsequent ticks. A pre-existing matching level is insufficient.
    pub within: u32,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StateMachine {
    pub initial: String,
    pub goals: Vec<String>,
    pub states: Vec<StateRule>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StateRule {
    pub name: String,
    /// Conjunction of integer equalities on tags or @quality, @permit, @stale, @pending, @sample, @open, @unknown, @blocked.
    pub when: BTreeMap<String, i32>,
    /// Permitted changes. Staying in the same state is implicit.
    #[serde(default)]
    pub next: Vec<String>,
    pub max_ticks: Option<u32>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct SequenceEvent {
    /// Zero for findings on the declared graph before replay.
    pub tick: u32,
    pub kind: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, JsonSchema, Default)]
pub struct SequenceResult {
    pub events: Vec<SequenceEvent>,
    pub state_trace: Vec<Option<String>>,
    pub pending: Vec<u32>,
    pub unvisited: Vec<String>,
    pub transitions: Vec<SimTransition>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct SimTransition {
    pub from: String,
    pub to: String,
    pub count: u32,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SimAttempt {
    pub tick: u32,
    /// Control ID from controls, for example P510/BtnCerrar.
    pub control: String,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct SimControl {
    pub id: String,
    pub destination: String,
    pub operation: String,
    pub interlock: Option<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct SimTick {
    pub tick: u32,
    pub sample: Option<i32>,
    pub restarted: bool,
    pub repeats: u32,
    pub permit: Option<bool>,
    pub open: u32,
    pub blocked: u32,
    pub unknown: u32,
    pub attempts: Vec<String>,
    pub watched: BTreeMap<String, Option<i32>>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct SimCase {
    pub name: String,
    pub completed: bool,
    pub ticks: Vec<SimTick>,
    pub observations: Vec<String>,
}

#[derive(Debug, Clone, Serialize, JsonSchema, Default)]
pub struct SimReport {
    /// Switches that could not be decoded. Their operations are outside the gate counts.
    pub undecoded_switches: Vec<String>,
    pub exploration: Option<Exploration>,
    pub inference: Option<Inference>,
    pub diagnosis: Option<Diagnosis>,
    pub comparison: Option<Comparison>,
    pub coverage: Option<CoverageReport>,
    /// Observed communication state changes, excluding boundaries between scenarios and across restarts.
    pub transitions: Vec<SimTransition>,
    pub sequence: Option<SequenceResult>,
    /// periodic, interlocks_only or unsupported.
    pub scope: String,
    pub target: String,
    pub heartbeat: Option<String>,
    pub permit: Option<String>,
    pub period_ms: Option<u32>,
    pub stale_after: u32,
    pub controls: Vec<SimControl>,
    pub cases: Vec<SimCase>,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExploreSpec {
    /// 1..12 ticks. Explore all words in length order up to the budget.
    pub depth: u32,
    /// Maximum prefixes evaluated, 1..4096 (default 1024).
    pub budget: Option<u32>,
    /// 1..16 possible steps, freely combined at every tick.
    pub alphabet: Vec<ExploreStep>,
    /// 1..16 invariants or exact-delay implications.
    pub properties: Vec<ExploreProperty>,
}
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExploreStep {
    /// Null denotes bad quality.
    pub sample: Option<i32>,
    #[serde(default)]
    pub restart: bool,
    #[serde(default)]
    pub inputs: BTreeMap<String, Option<i32>>,
}
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ExploreProperty {
    pub name: String,
    /// Conjunction of equalities. Omit for unconditional.
    #[serde(default)]
    pub when: BTreeMap<String, i32>,
    /// Evaluate expect exactly this many ticks later, including across restarts.
    #[serde(default)]
    pub after: u32,
    /// Equalities on watched tags or @quality, @sample, @previous, @restart, @first,
    /// @recovery, @repeats, @stale, @permit, @open, @blocked, @unknown.
    pub expect: BTreeMap<String, i32>,
}
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Exploration {
    pub total_prefixes: u64,
    pub evaluated: u32,
    pub complete_depth: u32,
    pub truncated: bool,
    pub incomplete_replays: u32,
    pub checks: Vec<ExploreCheck>,
}
#[derive(Debug, Clone, Serialize, JsonSchema, Default)]
pub struct ExploreCheck {
    pub name: String,
    pub status: String,
    pub passed: u32,
    pub violated: u32,
    pub unknown: u32,
    pub inactive: u32,
    /// First failing word, zero-based indices into the alphabet.
    pub counterexample: Option<Vec<usize>>,
    pub first_unknown: Option<Vec<usize>>,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InferSpec {
    /// Empty selects all 15 families. See README for keys.
    #[serde(default)]
    pub families: Vec<String>,
    /// Minimum matching training ticks (default 2).
    pub min_support: Option<u32>,
    /// Minimum distinct training cases (default 1).
    pub min_cases: Option<u32>,
    /// Challenge alphabet. Defaults to 1, 2, bad quality and a restart with 1.
    pub alphabet: Option<Vec<ExploreStep>>,
    /// Defaults to five ticks.
    pub depth: Option<u32>,
    /// Maximum prefixes, default 4096.
    pub budget: Option<u32>,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Inference {
    pub training_cases: usize,
    pub training_ticks: usize,
    pub families: Vec<InferenceFamily>,
    pub candidates: Vec<InferredProperty>,
    pub validation: Exploration,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct InferenceFamily {
    pub name: String,
    pub support: usize,
    pub distinct_cases: usize,
    pub uncertain_guards: usize,
    pub unknown_outputs: Vec<String>,
    pub varying_outputs: Vec<String>,
    pub emitted: usize,
}

#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct InferredProperty {
    pub family: String,
    pub property: ExploreProperty,
    pub support: usize,
    pub cases: Vec<String>,
    /// Same output was also constant unconditionally on the training suite.
    pub also_constant: bool,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiagnosisSpec {
    /// Each entry is a separate intervention for the entire run. Defaults to no contrasts.
    #[serde(default)]
    pub contrasts: Vec<Intervention>,
    /// Optional additional policy requirements.
    pub min_user_level: Option<i32>,
    pub authorization: Option<String>,
    #[serde(default)]
    pub require_permit: bool,
}
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Intervention {
    pub tag: String,
    pub value: i32,
}
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Diagnosis {
    pub policy: Vec<String>,
    pub writers: BTreeMap<String, Vec<String>>,
    pub permit_conflicts: u32,
    pub first_permit_conflict: Option<String>,
    pub supervisor_review: Option<String>,
    pub runs: Vec<DiagnosticRun>,
}
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct DiagnosticRun {
    pub intervention: Option<String>,
    pub ticks: u32,
    pub permit_flips: u32,
    pub controls: Vec<ControlEvidence>,
}
#[derive(Debug, Clone, Serialize, JsonSchema, Default)]
pub struct ControlEvidence {
    pub control: String,
    pub dependencies: Vec<String>,
    pub open: u32,
    pub unknown: u32,
    pub opened_by_change: u32,
    pub closed_by_change: u32,
    pub knowledge_changes: u32,
    pub first_flip: Option<String>,
    pub violations: u32,
    pub first_violation: Option<String>,
    pub reasons: BTreeMap<String, u32>,
    pub uncertain_policy_open: u32,
    pub proposed_guard: Option<String>,
    pub shadow_open: u32,
    pub shadow_unknown: u32,
    pub residual_violations: u32,
    pub allowed_openings_lost: u32,
    pub newly_opened: u32,
    pub verdict: String,
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ComparisonSpec {
    /// Candidate VDZ. The outer path is the baseline.
    pub path: PathBuf,
    /// Require every decoded candidate gate to be closed on every replay tick.
    #[serde(default)]
    pub expect_locked: bool,
    /// Explicit candidate expectations using baseline control IDs and 1-based custom ticks.
    #[serde(default)]
    pub expectations: Vec<GateExpectation>,
}
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GateExpectation {
    pub control: String,
    pub tick: u32,
    pub open: bool,
}
#[derive(Debug, Clone, Serialize, JsonSchema, Default)]
pub struct Comparison {
    pub status: String,
    pub candidate_scope: String,
    pub candidate_period_ms: Option<u32>,
    pub candidate_notes: Vec<String>,
    pub candidate_controls: Vec<SimControl>,
    pub cases: usize,
    pub ticks: usize,
    pub controls: Vec<ControlDelta>,
    pub signals: BTreeMap<String, DeltaCounts>,
    pub expectations: Vec<ExpectationResult>,
    pub expect_locked: bool,
    pub candidate_open: usize,
    pub candidate_unknown: usize,
    pub first_open: Option<String>,
    pub first_unknown: Option<String>,
}
#[derive(Debug, Clone, Serialize, JsonSchema, Default)]
pub struct DeltaCounts {
    /// Transition category to count and first scenario/tick.
    pub counts: BTreeMap<String, usize>,
    pub first: BTreeMap<String, String>,
}
#[derive(Debug, Clone, Serialize, JsonSchema, Default)]
pub struct ControlDelta {
    pub baseline: Option<String>,
    pub candidate: Option<String>,
    pub pairing: String,
    pub expression_changed: Option<bool>,
    pub outcomes: DeltaCounts,
    pub closures_on_fault: usize,
    pub closures_outside_fault: usize,
    pub reopened_on_fault: usize,
}
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ExpectationResult {
    pub control: String,
    pub tick: u32,
    pub expected_open: bool,
    pub baseline: Option<bool>,
    pub candidate: Option<bool>,
    pub status: String,
}

#[derive(Debug, Clone, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CoverageSpec {
    /// Omit or leave empty for all 15 generators.
    #[serde(default)]
    pub generators: Vec<String>,
    /// Maximum candidate replays, 1..512, default 256.
    pub budget: Option<usize>,
}
#[derive(Debug, Clone, Serialize, JsonSchema, Default)]
pub struct CoverageReport {
    pub baseline_cases: usize,
    pub evaluated: usize,
    pub incomplete: usize,
    pub truncated: bool,
    pub tried: BTreeMap<String, usize>,
    pub unconditional: Vec<String>,
    pub unsupported: Vec<String>,
    pub points: Vec<CoveragePoint>,
    pub baseline_states: Vec<String>,
    pub states: Vec<String>,
    pub selected: Vec<CoverageCase>,
}
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct CoveragePoint {
    pub id: String,
    pub kind: String,
    /// Executed known outcomes only, false and/or true.
    pub baseline: Vec<bool>,
    pub covered: Vec<bool>,
    pub unknown_seen: bool,
    pub first_false: Option<String>,
    pub first_true: Option<String>,
}
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct CoverageCase {
    pub name: String,
    pub generator: String,
    pub samples: Vec<Option<i32>>,
    /// Apply this external update on tick 1 via sequence.frames.
    pub inputs: BTreeMap<String, i32>,
    pub restart_tick: Option<u32>,
    pub gains: Vec<String>,
}
