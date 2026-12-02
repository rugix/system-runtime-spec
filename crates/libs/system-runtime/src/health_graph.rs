//! Resolve aggregate inputs and list issues in health reports.

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use crate::Records;
use crate::records::Record;
use crate::types::health::{
    AggregationRule, Answer, HealthNode, HealthNodeResult, HealthReport, HealthRule, InputMode,
};

/// Effective inputs keyed by aggregate node ID, in evaluation order within each aggregate.
pub type HealthInputs = BTreeMap<String, Vec<(String, InputMode)>>;

/// Display states, ordered with unhealthy states first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum HealthState {
    /// The node is not usable.
    Unhealthy,
    /// The node is usable, but its health is No or Unknown.
    Degraded,
    /// The node's usability is unknown.
    Unknown,
    /// The node is healthy.
    Healthy,
}

/// A non-healthy check, an aggregate with its own problem, or a node with no result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HealthIssue<'a> {
    /// A check, or an aggregate node with a problem of its own.
    Node(&'a HealthNodeResult),
    /// ID of a node without a result.
    Missing(&'a str),
}

impl HealthIssue<'_> {
    /// Display state of the issue, as defined in section 8.1 of the specification.
    pub fn state(&self) -> HealthState {
        match self {
            Self::Node(result) => state(result),
            Self::Missing(_) => HealthState::Unknown,
        }
    }
}

impl Records {
    /// Resolve effective inputs and modes for every aggregate node.
    ///
    /// Listed inputs come before attachments. Only the first occurrence of an input is kept,
    /// and an unspecified mode means [`InputMode::Counted`]. Empty aggregates have an empty
    /// list. Conflicting definitions have no entry.
    pub fn effective_health_inputs(&self) -> HealthInputs {
        HealthNodes::new(self).resolve_inputs().inputs
    }

    /// List non-healthy checks, aggregates with their own problems, and missing nodes.
    ///
    /// Start at `node` and follow its inputs, or search the entire report when `node` is
    /// `None`. If `node` has no result, return one [`HealthIssue::Missing`] for that ID.
    ///
    /// Use the same records that produced `report`. The definitions distinguish empty
    /// aggregates from checks, since both have an empty input list in the report. Issues
    /// are sorted by state and then by report order. Missing IDs follow reported results
    /// of the same state, in the order their input references first appear among the results
    /// searched.
    pub fn health_issues<'a>(
        &self,
        report: &'a HealthReport,
        node: Option<&'a str>,
    ) -> Vec<HealthIssue<'a>> {
        let by_id: BTreeMap<_, _> = report.results.iter().map(|r| (r.id.as_str(), r)).collect();
        let reachable = match node {
            Some(id) if !by_id.contains_key(id) => return vec![HealthIssue::Missing(id)],
            Some(id) => Some(reachable_ids(id, &by_id)),
            None => None,
        };
        let aggregates: BTreeSet<_> = self
            .health_nodes()
            .filter(|node| matches!(node.rule, Some(HealthRule::Aggregate(_))))
            .map(|node| node.id.as_str())
            .collect();
        let mut issues = Vec::new();
        let mut missing = Vec::new();
        let mut seen_missing = BTreeSet::new();
        for result in &report.results {
            let id = result.id.as_str();
            if reachable.as_ref().is_some_and(|ids| !ids.contains(id)) {
                continue;
            }
            if state(result) != HealthState::Healthy
                && (result.problem.is_some() || !aggregates.contains(id))
            {
                issues.push(HealthIssue::Node(result));
            }
            for input in &result.inputs {
                let input = input.as_str();
                if !by_id.contains_key(input) && seen_missing.insert(input) {
                    missing.push(HealthIssue::Missing(input));
                }
            }
        }
        issues.extend(missing);
        issues.sort_by_key(HealthIssue::state);
        issues
    }
}

/// Collapse the two answers into the specification's display states.
fn state(result: &HealthNodeResult) -> HealthState {
    if result.healthy == Answer::Yes {
        return HealthState::Healthy;
    }
    match result.usable {
        Answer::No => HealthState::Unhealthy,
        Answer::Yes => HealthState::Degraded,
        Answer::Unknown => HealthState::Unknown,
    }
}

/// Follow result edges once even when inputs are shared or on a cycle.
fn reachable_ids<'a>(
    id: &'a str,
    by_id: &BTreeMap<&'a str, &'a HealthNodeResult>,
) -> BTreeSet<&'a str> {
    let mut reached = BTreeSet::new();
    let mut pending = vec![id];
    while let Some(id) = pending.pop() {
        if reached.insert(id)
            && let Some(result) = by_id.get(id)
        {
            pending.extend(result.inputs.iter().map(|input| input.as_str()));
        }
    }
    reached
}

/// Definitions indexed once, excluding conflicting IDs from the set of usable definitions.
pub(crate) struct HealthNodes<'a> {
    pub(crate) order: Vec<String>,
    pub(crate) unique: BTreeMap<String, &'a Record<HealthNode>>,
    pub(crate) conflicts: BTreeSet<String>,
}

/// Resolved edges and definition problems needed by health evaluation.
pub(crate) struct ResolvedInputs {
    pub(crate) inputs: HealthInputs,
    pub(crate) unsupported: BTreeSet<String>,
    pub(crate) missing_input_warnings: Vec<String>,
}

impl<'a> HealthNodes<'a> {
    pub(crate) fn new(records: &'a Records) -> Self {
        let mut order = Vec::new();
        let mut unique = BTreeMap::new();
        let mut conflicts = BTreeSet::new();
        for node in &records.health_nodes {
            let id = &node.value.id.0;
            if conflicts.contains(id) {
                continue;
            }
            match unique.entry(id.clone()) {
                Entry::Vacant(entry) => {
                    entry.insert(node);
                    order.push(id.clone());
                }
                Entry::Occupied(entry) => {
                    entry.remove();
                    conflicts.insert(id.clone());
                }
            }
        }
        Self {
            order,
            unique,
            conflicts,
        }
    }

    /// Resolve listed inputs before attached inputs while preserving definition order.
    pub(crate) fn resolve_inputs(&self) -> ResolvedInputs {
        let mut attached = HealthInputs::new();
        let mut unsupported = BTreeSet::new();
        for id in &self.order {
            let Some(node) = self.unique.get(id) else {
                continue;
            };
            for attachment in node.value.part_of.iter().flatten() {
                let parent = &attachment.node.0;
                if self.aggregate_rule(parent).is_none() {
                    continue;
                }
                if node.unsupported_parents.contains(parent) {
                    unsupported.insert(parent.clone());
                }
                attached
                    .entry(parent.clone())
                    .or_default()
                    .push((id.clone(), attachment.mode.unwrap_or(InputMode::Counted)));
            }
        }
        let mut inputs = HealthInputs::new();
        let mut missing_input_warnings = Vec::new();
        for id in &self.order {
            let Some(rule) = self.aggregate_rule(id) else {
                continue;
            };
            let mut seen = BTreeSet::new();
            let mut children = Vec::new();
            for entry in rule.inputs.iter().flatten() {
                let child = &entry.node.0;
                if !self.unique.contains_key(child) && !self.conflicts.contains(child) {
                    missing_input_warnings
                        .push(format!("input {child:?} of {id:?} does not exist"));
                }
                if seen.insert(child.clone()) {
                    children.push((child.clone(), entry.mode.unwrap_or(InputMode::Counted)));
                }
            }
            for (child, mode) in attached.remove(id).unwrap_or_default() {
                if seen.insert(child.clone()) {
                    children.push((child, mode));
                }
            }
            inputs.insert(id.clone(), children);
        }
        ResolvedInputs {
            inputs,
            unsupported,
            missing_input_warnings,
        }
    }

    fn aggregate_rule(&self, id: &str) -> Option<&AggregationRule> {
        match &self.unique.get(id)?.value.rule {
            Some(HealthRule::Aggregate(rule)) => Some(rule),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::RecordModel;
    use crate::types::health::{HealthContext, HealthProblem, HealthStatus};

    use super::HealthState::{Degraded, Unhealthy, Unknown};
    use super::*;

    /// Resolves rule and attachment precedence, including defaults and missing children.
    #[test]
    fn effective_inputs() {
        let mut records = Records::new();
        add::<HealthNode>(
            &mut records,
            &[
                r#"{"id":"z","partOf":[{"node":"app","mode":"Mandatory"}]}"#,
                r#"{"id":"app","rule":{"type":"Aggregate","inputs":[{"node":"z","mode":"Optional"},{"node":"z"},{"node":"absent"}]}}"#,
                r#"{"id":"b","partOf":[{"node":"app","mode":"Mandatory"},{"node":"app","mode":"Optional"}]}"#,
                r#"{"id":"a","partOf":[{"node":"app"},{"node":"z"}]}"#,
                r#"{"id":"duplicate","partOf":[{"node":"app"}]}"#,
                r#"{"id":"duplicate","rule":{"type":"Aggregate"}}"#,
                r#"{"id":"empty","rule":{"type":"Aggregate"}}"#,
            ],
        );

        let modes = records.effective_health_inputs();
        let children = &modes["app"];
        assert_eq!(
            children
                .iter()
                .map(|(id, mode)| (id.as_str(), *mode))
                .collect::<Vec<_>>(),
            [
                ("z", InputMode::Optional),
                ("absent", InputMode::Counted),
                ("b", InputMode::Mandatory),
                ("a", InputMode::Counted),
            ],
        );
        assert!(modes["empty"].is_empty());
        assert_eq!(modes.len(), 2);

        let report = records.evaluate_health(&HealthContext::new("boot", 10));
        let app = report
            .results
            .iter()
            .find(|r| r.id.as_str() == "app")
            .unwrap();
        assert_eq!(
            app.inputs
                .iter()
                .map(|input| input.as_str())
                .collect::<Vec<_>>(),
            children
                .iter()
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>(),
        );
    }

    /// Lists issues once, ordered by state and report order.
    #[test]
    fn issues() {
        let mut records = Records::new();
        add::<HealthNode>(
            &mut records,
            &[
                r#"{"id":"left","rule":{"type":"Aggregate","inputs":[{"node":"unreported"},{"node":"lost"},{"node":"degraded-z"}]}}"#,
                r#"{"id":"degraded-z"}"#,
                r#"{"id":"unreported"}"#,
                r#"{"id":"down"}"#,
                r#"{"id":"degraded-a"}"#,
                r#"{"id":"right","rule":{"type":"Aggregate","inputs":[{"node":"lost"},{"node":"degraded-z"},{"node":"degraded-a"},{"node":"down"}]}}"#,
                r#"{"id":"app","rule":{"type":"Aggregate","inputs":[{"node":"right"},{"node":"left"},{"node":"impossible"}]}}"#,
                r#"{"id":"impossible","rule":{"type":"Aggregate","minHealthy":1}}"#,
                r#"{"id":"cycle","rule":{"type":"Aggregate","inputs":[{"node":"cycle"}]}}"#,
                r#"{"id":"conflict","rule":{"type":"Aggregate"}}"#,
                r#"{"id":"conflict"}"#,
                r#"{"id":"healthy"}"#,
            ],
        );
        for (id, usable, healthy) in [
            ("degraded-z", Answer::Yes, Answer::No),
            ("degraded-a", Answer::Yes, Answer::Unknown),
            ("down", Answer::No, Answer::No),
            ("healthy", Answer::Yes, Answer::Yes),
        ] {
            records.push(HealthStatus::new(
                id.into(),
                usable,
                healthy,
                "boot",
                0,
                100,
            ));
        }
        let report = records.evaluate_health(&HealthContext::new("boot", 10));
        let summary = |node| {
            records
                .health_issues(&report, node)
                .iter()
                .map(|issue| {
                    let (id, problem) = match issue {
                        HealthIssue::Node(result) => (result.id.to_string(), result.problem),
                        HealthIssue::Missing(id) => (id.to_string(), None),
                    };
                    (id, issue.state(), problem)
                })
                .collect::<Vec<_>>()
        };

        let expected = [
            ("down".into(), Unhealthy, None),
            ("degraded-z".into(), Degraded, None),
            ("degraded-a".into(), Degraded, None),
            ("unreported".into(), Unknown, Some(HealthProblem::Missing)),
            ("lost".into(), Unknown, None),
        ];
        assert_eq!(summary(Some("app")), expected);
        assert_eq!(
            report
                .results
                .iter()
                .find(|r| r.id.as_str() == "impossible")
                .unwrap()
                .healthy,
            Answer::No,
        );
        assert!(summary(Some("impossible")).is_empty());
        assert_eq!(
            records.health_issues(&report, Some("absent")),
            [HealthIssue::Missing("absent")],
        );
        let mut all = expected.to_vec();
        all.splice(
            4..4,
            [
                ("cycle".into(), Unknown, Some(HealthProblem::Cycle)),
                ("conflict".into(), Unknown, Some(HealthProblem::Conflict)),
            ],
        );
        assert_eq!(summary(None), all);
    }

    fn add<T: RecordModel>(records: &mut Records, json: &[&str]) {
        for record in json {
            records.push_json::<T>(sidex::formats::json::from_str(record).unwrap());
        }
        assert!(records.diagnostics().is_empty());
    }
}
