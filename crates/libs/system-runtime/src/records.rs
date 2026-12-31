use std::collections::BTreeSet;

use anyver::{Version, VersionReq};
use sidex::types::{JsonValue, Map, Str};

use crate::types::common::{Diagnostic, DiagnosticKind, Severity};
use crate::types::component::ComponentDeclaration;
use crate::types::health::{HealthNode, HealthStatus};
use crate::types::metric::{MetricDefinition, MetricSample};

/// Version of the specification that this crate implements.
pub const SPEC_VERSION: &str = "1.0";
pub(crate) const SUPPORTED_MAJOR: u64 = 1;
const SUPPORTED_MINOR: u64 = 0;

const RULE_TYPES: [&str; 3] = ["Observed", "Threshold", "Aggregate"];
const ANSWERS: [&str; 3] = ["Yes", "No", "Unknown"];
const MODES: [&str; 3] = ["Counted", "Mandatory", "Optional"];

/// The records of a system and the diagnostics about them.
///
/// Records are added as typed models or as JSON values. Adding a record decodes and validates
/// it, and an invalid record is skipped with an error diagnostic. Records keep their original
/// JSON, so that snapshots contain them unchanged, including fields of newer minor versions.
///
/// ```
/// use sidex::types::JsonValue;
/// use system_runtime_spec::Records;
/// use system_runtime_spec::types::component::ComponentDeclaration;
///
/// let mut records = Records::new();
/// records.push(ComponentDeclaration::new("os").with_version(Some("2.1".into())));
/// records.push_json::<ComponentDeclaration>(JsonValue::from_iter([("id", "app")]));
/// assert_eq!(records.components().len(), 2);
/// assert!(records.check_compatibility().consistent);
/// ```
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Records {
    pub(crate) components: Vec<Record<ComponentDeclaration>>,
    pub(crate) health_nodes: Vec<Record<HealthNode>>,
    pub(crate) health_statuses: Vec<Record<HealthStatus>>,
    pub(crate) metrics: Vec<Record<MetricDefinition>>,
    pub(crate) metric_samples: Vec<Record<MetricSample>>,
    pub(crate) diagnostics: Vec<Diagnostic>,
}

/// Model of a kind of record that [`Records`] holds.
///
/// Implemented by [`ComponentDeclaration`], [`HealthNode`], [`HealthStatus`],
/// [`MetricDefinition`], and [`MetricSample`].
pub trait RecordModel: sealed::Storage + 'static {
    /// Kind of the record, which diagnostics about it carry.
    const KIND: DiagnosticKind;
}

pub(crate) mod sealed {
    use super::{Record, Records};

    /// Access to the records of one kind; not implementable outside of this crate.
    pub trait Storage: sidex::Encode + sidex::Decode + Sized {
        fn entries(records: &Records) -> &[Record<Self>];
        fn entries_mut(records: &mut Records) -> &mut Vec<Record<Self>>;
        /// ID and owner of a record that overrides records of lower levels.
        fn override_key(&self) -> Option<(&str, Option<&str>)>;
    }
}

macro_rules! record_models {
    ($($model:ident => $field:ident, $key:expr;)*) => {$(
        impl RecordModel for $model {
            const KIND: DiagnosticKind = DiagnosticKind::$model;
        }

        impl sealed::Storage for $model {
            fn entries(records: &Records) -> &[Record<Self>] {
                &records.$field
            }

            fn entries_mut(records: &mut Records) -> &mut Vec<Record<Self>> {
                &mut records.$field
            }

            fn override_key(&self) -> Option<(&str, Option<&str>)> {
                let key: fn(&Self) -> Option<(&str, Option<&str>)> = $key;
                key(self)
            }
        }
    )*};
}

record_models! {
    ComponentDeclaration => components, |r| Some((r.id.as_str(), r.owner.as_deref()));
    HealthNode => health_nodes, |r| Some((r.id.as_str(), r.owner.as_deref()));
    HealthStatus => health_statuses, |_| None;
    MetricDefinition => metrics, |r| Some((r.id.as_str(), r.owner.as_deref()));
    MetricSample => metric_samples, |_| None;
}

impl Records {
    /// Create an empty set of records.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a record given as a typed model.
    pub fn push<T: RecordModel>(&mut self, record: T) {
        self.push_json::<T>(to_json(&record));
    }

    /// Add a record given as a JSON value, such as a record received from another system.
    pub fn push_json<T: RecordModel>(&mut self, record: JsonValue) {
        self.push_json_with_path::<T>(record, None);
    }

    /// Add a record given as a JSON value with the path of the file it was read from.
    ///
    /// The path is informative. Snapshots include it, and the diagnostic about an invalid
    /// record carries it.
    pub fn push_json_with_path<T: RecordModel>(&mut self, record: JsonValue, path: Option<String>) {
        match decode::<T>(T::KIND, record) {
            Ok(mut record) => {
                record.path = path;
                T::entries_mut(self).push(record);
            }
            Err(message) => {
                self.diagnostics
                    .push(Diagnostic::new(Severity::Error, T::KIND, message).with_path(path));
            }
        }
    }

    /// Add a diagnostic, such as one that another reader reported.
    pub fn push_diagnostic(&mut self, diagnostic: Diagnostic) {
        self.diagnostics.push(diagnostic);
    }

    /// Component declarations, in the order in which they were added.
    pub fn components(&self) -> impl ExactSizeIterator<Item = &ComponentDeclaration> {
        values(&self.components)
    }

    /// Health nodes, in the order in which they were added.
    ///
    /// Unknown rule types are removed, and unknown input modes are `Counted`. Evaluation can
    /// report a node with an unknown rule type or input mode as unsupported, and an aggregate
    /// node that a node attaches to with an unknown mode.
    pub fn health_nodes(&self) -> impl ExactSizeIterator<Item = &HealthNode> {
        values(&self.health_nodes)
    }

    /// Status records, in the order in which they were added.
    ///
    /// Unknown states are `Unknown`. Evaluation can report an observed node whose fresh
    /// status record has an unknown state as unsupported.
    pub fn health_statuses(&self) -> impl ExactSizeIterator<Item = &HealthStatus> {
        values(&self.health_statuses)
    }

    /// Metric definitions, in the order in which they were added.
    pub fn metrics(&self) -> impl ExactSizeIterator<Item = &MetricDefinition> {
        values(&self.metrics)
    }

    /// Metric samples, in the order in which they were added.
    pub fn metric_samples(&self) -> impl ExactSizeIterator<Item = &MetricSample> {
        values(&self.metric_samples)
    }

    /// Path of the file from which the record of kind `T` at `index` was read, if known.
    ///
    /// The index is the position of the record in the list of its kind, such as a position in
    /// a compatibility report for component declarations.
    ///
    /// ```
    /// use sidex::types::JsonValue;
    /// use system_runtime_spec::Records;
    /// use system_runtime_spec::types::component::ComponentDeclaration;
    ///
    /// let mut records = Records::new();
    /// let path = "/usr/lib/system-runtime/components/os.json";
    /// let record = JsonValue::from_iter([("id", "os")]);
    /// records.push_json_with_path::<ComponentDeclaration>(record, Some(path.into()));
    /// assert_eq!(records.path::<ComponentDeclaration>(0), Some(path));
    /// ```
    pub fn path<T: RecordModel>(&self, index: usize) -> Option<&str> {
        T::entries(self).get(index)?.path.as_deref()
    }

    /// Diagnostics about the records and about directory configurations.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    pub(crate) fn diagnostics_about(&self, kinds: &[DiagnosticKind]) -> Vec<Diagnostic> {
        self.diagnostics
            .iter()
            .filter(|diagnostic| kinds.contains(&diagnostic.kind))
            .cloned()
            .collect()
    }
}

impl<T: RecordModel> Extend<T> for Records {
    fn extend<I: IntoIterator<Item = T>>(&mut self, records: I) {
        for record in records {
            self.push(record);
        }
    }
}

fn values<T>(records: &[Record<T>]) -> impl ExactSizeIterator<Item = &T> {
    records.iter().map(|record| &record.value)
}

pub(crate) fn to_json<T: sidex::Encode + ?Sized>(value: &T) -> JsonValue {
    sidex::formats::json::to_value(value).expect("models are valid JSON")
}

/// Implement conversions for an ID wrapper, whose generated field is private to the crate.
///
/// Converting does not validate the ID; adding the record to `Records` validates it.
macro_rules! id_conversions {
    ($($id:ty),*) => {$(
        impl $id {
            /// The ID as a string.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl From<String> for $id {
            fn from(id: String) -> Self {
                Self(id)
            }
        }

        impl From<&str> for $id {
            fn from(id: &str) -> Self {
                Self(id.to_owned())
            }
        }

        impl AsRef<str> for $id {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl std::fmt::Display for $id {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
    )*};
}

id_conversions!(
    crate::types::health::HealthNodeId,
    crate::types::metric::MetricId
);

/// A valid record with its original JSON and its model, normalized for evaluation.
///
/// Unknown rule types are removed, and unknown states and modes are replaced; the flags
/// record where the fallbacks apply.
#[derive(Clone, Debug, PartialEq)]
pub struct Record<T> {
    pub(crate) json: JsonValue,
    pub(crate) value: T,
    pub(crate) newer: bool,
    pub(crate) unsupported: bool,
    pub(crate) unsupported_parents: BTreeSet<String>,
    /// Path of the file from which the record was read, if known.
    pub(crate) path: Option<String>,
    /// Level of the directory from which the record was read, or the lowest level.
    pub(crate) level: Level,
}

/// Levels of directories, whose records override those of lower levels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Level {
    /// Directories below `/usr/lib` and those that directory configurations add.
    #[default]
    Lib,
    /// Directories below `/run`.
    Run,
    /// Directories below `/etc`.
    Etc,
}

pub(crate) fn parse_spec_version(text: &str) -> Option<(u64, u64)> {
    let (major, minor) = text.split_once('.')?;
    Some((number(major)?, number(minor)?))
}

fn number(text: &str) -> Option<u64> {
    let valid = !text.is_empty()
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'));
    valid.then(|| text.parse().ok()).flatten()
}

fn object(value: &JsonValue) -> Result<Map<Str, JsonValue>, String> {
    value
        .as_map()
        .cloned()
        .ok_or_else(|| "record is not a JSON object".to_owned())
}

/// Check a record's version; return whether it is a newer minor version.
fn check_version(kind: DiagnosticKind, record: &Map<Str, JsonValue>) -> Result<bool, String> {
    let Some(version) = record.get("specVersion") else {
        return Ok(false);
    };
    let Some((major, minor)) = version.as_str().and_then(parse_spec_version) else {
        return Err(format!("invalid specVersion {version}"));
    };
    if major != SUPPORTED_MAJOR {
        return Err(format!("unsupported specVersion {version}"));
    }
    let newer = minor > SUPPORTED_MINOR;
    if newer && kind == DiagnosticKind::ComponentDeclaration {
        return Err(format!(
            "component declaration of newer specVersion {version}"
        ));
    }
    Ok(newer)
}

fn string<'a>(value: &'a JsonValue, what: &str) -> Result<&'a str, String> {
    value
        .as_str()
        .ok_or_else(|| format!("{what} is not a string"))
}

/// Replace an unknown input mode with `Counted`; return whether it was unknown.
fn apply_mode_fallback(entry: &mut Map<Str, JsonValue>) -> Result<bool, String> {
    let Some(mode) = entry.get("mode") else {
        return Ok(false);
    };
    if MODES.contains(&string(mode, "mode")?) {
        return Ok(false);
    }
    entry.insert("mode".into(), "Counted".into());
    Ok(true)
}

/// Decode a record with fallbacks and validate it.
pub(crate) fn decode<T: sidex::Decode>(
    kind: DiagnosticKind,
    json: JsonValue,
) -> Result<Record<T>, String> {
    let mut record = object(&json)?;
    let newer = check_version(kind, &record)?;
    let mut unsupported = false;
    let mut unsupported_parents = BTreeSet::new();
    match kind {
        DiagnosticKind::HealthNode => {
            if let Some(JsonValue::Map(rule)) = record.get("rule").cloned() {
                let mut rule = rule;
                let rule_type = string(rule.get("type").unwrap_or(&JsonValue::Null), "rule.type")?;
                if !RULE_TYPES.contains(&rule_type) {
                    unsupported = true;
                    record.remove("rule");
                } else if rule_type == "Aggregate" {
                    if let Some(JsonValue::Seq(inputs)) = rule.get("inputs").cloned() {
                        let mut entries = Vec::new();
                        for entry in inputs.iter() {
                            if let JsonValue::Map(entry) = entry {
                                let mut entry = entry.clone();
                                unsupported |= apply_mode_fallback(&mut entry)?;
                                entries.push(JsonValue::Map(entry));
                            } else {
                                entries.push(entry.clone());
                            }
                        }
                        rule.insert("inputs".into(), JsonValue::from(entries));
                    }
                    record.insert("rule".into(), JsonValue::Map(rule));
                }
            }
            if let Some(JsonValue::Seq(attachments)) = record.get("partOf").cloned() {
                let mut entries = Vec::new();
                for entry in attachments.iter() {
                    if let JsonValue::Map(entry) = entry {
                        let mut entry = entry.clone();
                        if apply_mode_fallback(&mut entry)?
                            && let Some(node) = entry.get("node").and_then(JsonValue::as_str)
                        {
                            unsupported_parents.insert(node.to_owned());
                        }
                        entries.push(JsonValue::Map(entry));
                    } else {
                        entries.push(entry.clone());
                    }
                }
                record.insert("partOf".into(), JsonValue::from(entries));
            }
        }
        DiagnosticKind::HealthStatus => {
            for key in ["usable", "healthy"] {
                let answer = string(record.get(key).unwrap_or(&JsonValue::Null), key)?;
                unsupported |= !ANSWERS.contains(&answer);
            }
            if unsupported {
                record.insert("usable".into(), "Unknown".into());
                record.insert("healthy".into(), "Unknown".into());
            }
        }
        _ => {}
    }
    let record = JsonValue::Map(record);
    let value: T = sidex::formats::json::from_value(&record).map_err(|error| error.to_string())?;
    validate(kind, &record)?;
    Ok(Record {
        json,
        value,
        newer,
        unsupported,
        unsupported_parents,
        path: None,
        level: Level::default(),
    })
}

fn get<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    value.get(key)
}

fn items<'a>(value: &'a JsonValue, key: &str) -> &'a [JsonValue] {
    get(value, key)
        .and_then(JsonValue::as_seq)
        .map_or(&[], |items| items.as_slice())
}

fn check_id(value: Option<&JsonValue>, what: &str) -> Result<(), String> {
    let Some(value) = value else {
        return Ok(());
    };
    let id = value.as_str().unwrap_or_default();
    if id.is_empty() || !id.bytes().all(|byte| (b'!'..=b'~').contains(&byte)) {
        return Err(format!("{what} is not a valid ID: {value}"));
    }
    Ok(())
}

fn check_positive(value: &JsonValue, key: &str) -> Result<(), String> {
    if get(value, key).and_then(JsonValue::as_u64) == Some(0) {
        return Err(format!("{key} is zero"));
    }
    Ok(())
}

/// Check that the answers of a status record do not contradict each other.
fn check_answers(record: &JsonValue) -> Result<(), String> {
    let answer = |key: &str| get(record, key).and_then(JsonValue::as_str);
    match (answer("usable"), answer("healthy")) {
        (Some(usable), Some("Yes")) if usable != "Yes" => {
            Err("healthy is Yes but usable is not".to_owned())
        }
        (Some("No"), Some(healthy)) if healthy != "No" => {
            Err("usable is No but healthy is not".to_owned())
        }
        _ => Ok(()),
    }
}

fn finite(value: Option<&JsonValue>, what: &str) -> Result<f64, String> {
    value
        .and_then(JsonValue::as_f64)
        .filter(|value| value.is_finite())
        .ok_or_else(|| format!("{what} is not finite"))
}

fn validate(kind: DiagnosticKind, record: &JsonValue) -> Result<(), String> {
    check_id(get(record, "id"), "id")?;
    check_id(get(record, "owner"), "owner")?;
    for component in items(record, "components") {
        if kind != DiagnosticKind::DirectoryConfig {
            check_id(Some(component), "component ID")?;
        }
    }
    match kind {
        DiagnosticKind::ComponentDeclaration => {
            for capability in items(record, "provides") {
                check_capability(capability, true)?;
            }
            for claim in items(record, "claims") {
                check_id(get(claim, "id"), "claim ID")?;
            }
            for selector in items(record, "requires")
                .iter()
                .chain(items(record, "conflicts"))
            {
                check_capability(selector, false)?;
            }
            if let Some(version) = get(record, "version").and_then(JsonValue::as_str) {
                Version::parse(version).map_err(|error| format!("invalid version: {error}"))?;
            }
        }
        DiagnosticKind::HealthNode => {
            for attachment in items(record, "partOf") {
                check_id(get(attachment, "node"), "attachment node")?;
            }
            if let Some(rule) = get(record, "rule") {
                check_positive(rule, "maxAgeMs")?;
                match get(rule, "type").and_then(JsonValue::as_str) {
                    Some("Threshold") => {
                        check_id(get(rule, "metric"), "metric")?;
                        check_ranges(
                            get(rule, "healthy").expect("decoded"),
                            get(rule, "usable").expect("decoded"),
                        )?;
                    }
                    Some("Aggregate") => {
                        for input in items(rule, "inputs") {
                            check_id(get(input, "node"), "input node")?;
                        }
                    }
                    _ => {}
                }
            }
        }
        DiagnosticKind::HealthStatus => {
            check_positive(record, "maxAgeMs")?;
            check_answers(record)?;
        }
        DiagnosticKind::MetricDefinition => {
            check_positive(record, "maxAgeMs")?;
        }
        DiagnosticKind::MetricSample => {
            finite(get(record, "value"), "value")?;
            check_positive(record, "maxAgeMs")?;
        }
        DiagnosticKind::DirectoryConfig => {
            for key in [
                "components",
                "healthNodes",
                "healthStatuses",
                "metrics",
                "metricSamples",
            ] {
                for path in items(record, key) {
                    check_directory_path(path.as_str().unwrap_or_default())?;
                }
            }
        }
    }
    Ok(())
}

fn check_capability(value: &JsonValue, provided: bool) -> Result<(), String> {
    check_id(get(value, "id"), "capability ID")?;
    let id = get(value, "id").expect("decoded");
    if get(value, "version").is_some() && get(value, "value").is_some() {
        return Err(format!("capability {id} has both version and value"));
    }
    if let Some(text) = get(value, "version").and_then(JsonValue::as_str) {
        if provided {
            Version::parse(text)
                .map_err(|error| format!("invalid version of capability {id}: {error}"))?;
        } else {
            VersionReq::parse(text).map_err(|error| {
                format!("invalid version requirement for capability {id}: {error}")
            })?;
        }
    }
    Ok(())
}

fn check_ranges(healthy: &JsonValue, usable: &JsonValue) -> Result<(), String> {
    for range in [healthy, usable] {
        let lower = get(range, "lower");
        let upper = get(range, "upper");
        for bound in [lower, upper].into_iter().flatten() {
            finite(get(bound, "value"), "range bound")?;
        }
        if let (Some(lower), Some(upper)) = (lower, upper) {
            let (low, high) = (bound_value(lower), bound_value(upper));
            if low > high || (low == high && !(inclusive(lower) && inclusive(upper))) {
                return Err("range is empty".into());
            }
        }
    }
    for (is_lower, key) in [(true, "lower"), (false, "upper")] {
        let Some(outer) = get(usable, key) else {
            continue;
        };
        let Some(inner) = get(healthy, key) else {
            return Err("healthy range is not a subset of the usable range".into());
        };
        let (inner_value, outer_value) = (bound_value(inner), bound_value(outer));
        let beyond = if is_lower {
            inner_value < outer_value
        } else {
            inner_value > outer_value
        };
        if beyond || (inner_value == outer_value && inclusive(inner) && !inclusive(outer)) {
            return Err("healthy range is not a subset of the usable range".into());
        }
    }
    Ok(())
}

fn bound_value(bound: &JsonValue) -> f64 {
    get(bound, "value")
        .and_then(JsonValue::as_f64)
        .unwrap_or(f64::NAN)
}

fn inclusive(bound: &JsonValue) -> bool {
    get(bound, "inclusive").and_then(JsonValue::as_bool) == Some(true)
}

pub(crate) fn check_directory_path(path: &str) -> Result<(), String> {
    if !path.starts_with('/') {
        return Err(format!("path is not absolute: {path:?}"));
    }
    if path.contains('\0') {
        return Err(format!("path contains a NUL character: {path:?}"));
    }
    for segment in path.split('/') {
        if segment == ".." {
            return Err(format!("path contains '..': {path:?}"));
        }
        if segment.contains('*') && segment != "*" {
            return Err(format!("path contains a partial wildcard: {path:?}"));
        }
    }
    Ok(())
}
