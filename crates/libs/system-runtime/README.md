# System Runtime Specification for Rust

`system-runtime-spec` implements the
[System Runtime Specification](https://github.com/rugix/system-runtime-spec/blob/main/SPEC.md)
in Rust. It discovers records and publishes health evidence on Linux, checks the compatibility of
compositions and updates, evaluates health, and sends records to other systems as snapshots.

## Installation

```toml
[dependencies]
system-runtime-spec = "0.4"
sidex = "0.6.2"
```

Import the crate as `system_runtime_spec`. The `sidex` crate provides the JSON values and
functions that some examples use. `Records` holds the records of a system and the
diagnostics about them. The models in `types` are generated from the specification's schemas.

## Read and Check a System

```rust,no_run
use system_runtime_spec::Records;
use system_runtime_spec::types::health::HealthContext;

fn main() -> std::io::Result<()> {
    let records = Records::discover("/");
    let compatibility = records.check_compatibility();
    let health = records.evaluate_health(&HealthContext::current()?);
    println!("consistent: {}", compatibility.consistent);
    for result in &health.results {
        println!("{}: usable {:?}, healthy {:?}", result.id, result.usable, result.healthy);
    }
    Ok(())
}
```

`Records::discover` reads the standard directories and the directories that directory
configurations add, and applies overrides. Files that cannot be read or do not contain a valid
record are skipped and reported as diagnostics. Reports take the diagnostics of their part into
account: an error about component declarations makes a composition inconsistent, and a decision
should not rely on a health report with errors about health nodes or directory configurations.

Nodes that read a status record or metric sample can set `bootGraceMs`. During this period
after boot, an absent record or one from another boot yields the problem `Pending`, with both
answers `Unknown`. Pass
`HealthEvaluationOptions { default_boot_grace_ms: Some(30_000) }` to
`Records::evaluate_health_with_options` to give nodes that omit `bootGraceMs` 30 seconds from
boot. A node can set `bootGraceMs` to zero to disable its grace period.

## Explain a Health Report

Use `Records::health_issues` with the records that produced the report. For example,
`records.health_issues(&report, Some("rugix.apps"))` collects non-healthy checks, aggregates
with their own problems, and missing nodes starting at `rugix.apps`. If the requested ID is
absent from the report, the method returns one `HealthIssue::Missing` for it. Pass `None` to
search the entire report.

Issues appear in severity order from unhealthy to degraded to unknown. Within a state, reported
results keep their report order. Missing IDs follow in the order their references first appear
among the results searched.

To see how inputs contribute to an aggregate's answers, use `Records::effective_health_inputs`.
It returns the input IDs and modes in evaluation order for each aggregate. A rule's first entry
for an input supplies the mode. If the rule omits the input, its first attachment supplies it.

## Publish Health Evidence

An observed health node takes its answers from a status record. Capture a `HealthContext`
when checking the node so the record can carry the boot ID and boot-time timestamp of the check.
For example, if a telemetry service has declared the observed node `app.telemetry`, this
function publishes a status record for a queue backlog.

```rust
use std::io;
use std::path::Path;

use system_runtime_spec::publish::publish_status;
use system_runtime_spec::types::health::{Answer, HealthContext, HealthStatus};

fn report_queue_backlog(root: &Path) -> io::Result<()> {
    let observation = HealthContext::current()?;
    let status = HealthStatus::new(
        "app.telemetry".into(),
        Answer::Yes,
        Answer::No,
        observation.boot_id,
        observation.now_ms,
        60_000,
    )
    .with_message(Some("queue backlog".into()));
    publish_status(root, None, &status)
}
```

Use `publish::publish_metric` the same way with a `MetricSample` for a defined metric.
Pass `None` to use the standard directory or `Some("/run/my-service/status")` to specify an
absolute path in the target system, resolved below the root. Both Linux functions validate the
record and atomically replace the file they write for the ID in that directory. A record for
the same ID in another file remains. Add custom directories to a
[directory configuration](https://github.com/rugix/system-runtime-spec/blob/main/SPEC.md#104-directory-configurations)
so readers discover them.

## Add Records in Code

`push` adds a record given as a model, and `push_json` one given as JSON, such as a record
received from another system. Both validate the record and skip it with an error diagnostic if it
is invalid:

```rust
use sidex::types::JsonValue;
use system_runtime_spec::Records;
use system_runtime_spec::types::component::{CapabilitySelectorDeclaration, ComponentDeclaration};

let mut records = Records::new();
records.push(ComponentDeclaration::new("os").with_version(Some("2.1".into())));
records.push(
    ComponentDeclaration::new("app")
        .with_requires(Some(vec![
            CapabilitySelectorDeclaration::new("os").with_version(Some(">=2".into())),
        ])),
);
records.push_json::<ComponentDeclaration>(JsonValue::from_iter([("id", "tool")]));
assert!(records.check_compatibility().consistent);
```

## Check an Update

`with_update` builds the composition that an update would produce: it replaces all component
declarations of the given owners with those of the update.

```rust,no_run
use system_runtime_spec::Records;
use system_runtime_spec::types::component::ComponentDeclaration;

let records = Records::discover("/");
let mut update = Records::new();
update.push(
    ComponentDeclaration::new("os")
        .with_owner(Some("rugix.system".into()))
        .with_version(Some("2.0".into())),
);
let candidate = records.with_update(&["rugix.system"], &update);
println!("consistent: {}", candidate.check_compatibility().consistent);
```

A tool that installs the update knows which files it replaces. It can use `with_replaced_files`
instead, which selects the declarations to replace by the paths of their files and accepts new
declarations of any owner. An update that replaces an invalid file also removes the diagnostic
about it:

```rust,no_run
# use system_runtime_spec::Records;
# let records = Records::discover("/");
# let update = Records::new();
let candidate = records.with_replaced_files(|path| path.starts_with("/usr"), &update);
```

Problems refer to declarations by their position in `components()`. `Records::path` returns the
path of the file that a declaration was read from, if known, for example, to show where the
declarations of a problem come from. Discovery records the paths, snapshots carry them, and
`push_json_with_path` adds a record with its path.

## Send Records as a Snapshot

A `Snapshot` contains the original records, so the receiving system evaluates them as the sending
system read them. Take the clock sample after reading the records:

```rust,no_run
use system_runtime_spec::types::health::HealthClockSample;
use system_runtime_spec::{Parts, Records, Snapshot};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let records = Records::discover("/");
    let snapshot = Snapshot::new(records, HealthClockSample::now()?, Parts::ALL);
    let json = sidex::formats::json::to_string(&snapshot.to_json())?;

    // On the receiving system:
    let received = Snapshot::from_json(&sidex::formats::json::from_str(&json)?)?;
    let clock = received.clock();
    let report = received.records().evaluate_health(&clock.context);
    for result in &report.results {
        println!("{}: {:?}", result.id, clock.estimate_result_timestamp(result, &clock.context));
    }
    Ok(())
}
```

`Parts` selects whether a snapshot includes component declarations, health records, or both.
`Snapshot::from_json` fails with a `SnapshotError` for snapshots of an unsupported version or with
an invalid structure. Evaluating a snapshot gives health at the time of its clock sample, and
`HealthClockSample::estimate_timestamp` places evidence in wall-clock time for display.
Use `HealthClockSample::estimate_result_timestamp` with a node result and the context in which
it was evaluated.

`Records::discover`, `HealthContext::current`, and `HealthClockSample::now` are available on Linux
only.

## License

Available under either the [MIT License](LICENSE-MIT) or the
[Apache License 2.0](LICENSE-APACHE).
