use std::process::Output;

use system_runtime_spec::Records;
use system_runtime_spec::types::component::{CompatibilityReport, ComponentDeclaration};
use system_runtime_spec::types::health::{
    Answer, HealthContext, HealthNodeResult, HealthProblem, HealthReport,
};

/// A system root below a temporary directory.
struct System {
    root: tempfile::TempDir,
}

impl System {
    /// A system whose app requires a capability that the system image provides, with an
    /// aggregate health node over an unhealthy and an unreported node.
    fn new() -> Self {
        let system = Self {
            root: tempfile::tempdir().unwrap(),
        };
        system.write(
            "usr/lib/system-runtime/components/os.json",
            r#"{"id": "os", "owner": "rugix.system", "version": "2.1",
                "provides": [{"id": "docker.compose", "version": "2.24"}]}"#,
        );
        system.write(
            "usr/lib/system-runtime/components/app.json",
            r#"{"id": "app", "owner": "rugix.apps.app", "version": "1.0",
                "requires": [{"id": "docker.compose", "version": ">=2.20,<3"}]}"#,
        );
        system.write(
            "usr/lib/system-runtime/health/nodes/apps.json",
            r#"{"id": "apps", "rule": {"type": "Aggregate"}}"#,
        );
        system.write(
            "usr/lib/system-runtime/health/nodes/app.json",
            r#"{"id": "app", "partOf": [{"node": "apps"}]}"#,
        );
        system.write(
            "usr/lib/system-runtime/health/nodes/db.json",
            r#"{"id": "db", "partOf": [{"node": "apps"}]}"#,
        );
        let context = HealthContext::current().unwrap();
        system.write(
            "run/system-runtime/health/status/app.json",
            &format!(
                r#"{{"id": "app", "usable": "Yes", "healthy": "No", "bootId": "{}",
                    "observedAtMs": {}, "maxAgeMs": 3600000, "message": "queue backlog"}}"#,
                context.boot_id, context.now_ms
            ),
        );
        system
    }

    fn write(&self, path: &str, content: &str) {
        let path = self.root.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        run(&[&["--root", self.root.path().to_str().unwrap()], args].concat())
    }
}

/// Lists the declarations as a table and as JSON.
#[test]
fn components_list() {
    let system = System::new();
    let output = system.run(&["components", "list"]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let app = stdout
        .lines()
        .find(|line| line.starts_with("app "))
        .unwrap();
    assert!(app.contains("rugix.apps.app") && app.contains("docker.compose >=2.20,<3"));
    let output = system.run(&["components", "list", "--json"]);
    let components: Vec<ComponentDeclaration> = decode(&output);
    assert_eq!(components.len(), 2);
}

/// Accepts the current composition and rejects an update that breaks a requirement, showing
/// where the requiring declaration comes from.
#[test]
fn components_check_with_update() {
    let system = System::new();
    let output = system.run(&["components", "check"]);
    assert_eq!(output.status.code(), Some(0));
    let update = System::new();
    update.write(
        "usr/lib/system-runtime/components/os.json",
        r#"{"id": "os", "owner": "rugix.system", "version": "3.0",
            "provides": [{"id": "docker.compose", "version": "3.1"}]}"#,
    );
    let update_root = update.root.path().to_str().unwrap();
    let args = [
        "components",
        "check",
        "--update",
        update_root,
        "--owner",
        "rugix.system",
    ];
    let output = system.run(&args);
    assert_eq!(output.status.code(), Some(1));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("app requires docker.compose >=2.20,<3, which no component provides"));
    let app = std::fs::canonicalize(system.root.path())
        .unwrap()
        .join("usr/lib/system-runtime/components/app.json");
    assert!(stdout.contains(&format!("\n  declared in {}\n", app.display())));
    let report: CompatibilityReport = decode(&system.run(&[&args[..], &["--json"]].concat()));
    assert!(!report.consistent);
}

/// Reports an invalid record on standard error and the composition as inconsistent.
#[test]
fn components_check_skipped_record() {
    let system = System::new();
    system.write("usr/lib/system-runtime/components/broken.json", "{");
    let output = system.run(&["components", "check"]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.starts_with("error: ") && stderr.contains("broken.json"));
}

/// Reports yes, no, and unknown through the exit code, and an unknown node as a failure.
#[test]
fn health_check_exit_codes() {
    let system = System::new();
    let code = |args: &[&str]| {
        system
            .run(&[&["health", "check"], args].concat())
            .status
            .code()
    };
    let usable = system.run(&["health", "check", "app", "--usable"]);
    assert_eq!(usable.status.code(), Some(0));
    assert_eq!(usable.stdout, b"yes\n");
    assert_eq!(code(&["app"]), Some(1));
    assert_eq!(code(&["db"]), Some(2));
    assert_eq!(code(&["missing"]), Some(3));
}

/// Reports unknown instead of yes if a skipped node could have been an input, and keeps no.
#[test]
fn health_check_skipped_node() {
    let system = System::new();
    system.write("usr/lib/system-runtime/health/nodes/broken.json", "{");
    let usable = system.run(&["health", "check", "app", "--usable"]);
    assert_eq!(usable.status.code(), Some(2));
    assert_eq!(
        String::from_utf8(usable.stdout).unwrap(),
        "unknown\n- records were skipped because of errors\n"
    );
    let healthy = system.run(&["health", "check", "app"]);
    assert_eq!(healthy.status.code(), Some(1));
}

/// Prints issues for no and unknown answers in text and returns the node result in JSON.
#[test]
fn health_check_issues() {
    let system = System::new();
    system.write(
        "usr/lib/system-runtime/health/nodes/apps.json",
        r#"{"id":"apps","rule":{"type":"Aggregate","inputs":[{"node":"undeclared"}]}}"#,
    );
    let app = system.run(&["health", "check", "apps"]);
    assert_eq!(app.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(app.stdout).unwrap(),
        "no\n- degraded app: queue backlog\n- unknown db (missing)\n- unknown undeclared (missing)\n"
    );

    let db = system.run(&["health", "check", "db", "--usable"]);
    assert_eq!(db.status.code(), Some(2));
    assert_eq!(
        String::from_utf8(db.stdout).unwrap(),
        "unknown\n- unknown db (missing)\n"
    );

    let json = system.run(&["health", "check", "apps", "--json"]);
    assert_eq!(json.status.code(), Some(1));
    let result: HealthNodeResult = decode(&json);
    assert_eq!(result.id.as_str(), "apps");
    assert_eq!(result.inputs.len(), 3);
}

/// Shows the health tree as text, and the results of one subtree as JSON.
#[test]
fn health_show() {
    let system = System::new();
    let output = system.run(&["health", "show"]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 4);
    assert!(lines[2].starts_with("yes") && lines[2].ends_with("├── app: queue backlog"));
    assert!(lines[3].ends_with("└── db (missing)"));
    let report: HealthReport = decode(&system.run(&["health", "show", "app", "--json"]));
    assert_eq!(report.results.len(), 1);
}

/// Reports missing evidence as pending during grace, and as missing when grace is disabled.
#[test]
fn health_default_boot_grace() {
    let system = System::new();
    let grace = format!("{}ms", u64::MAX);
    let output = system.run(&["health", "--default-boot-grace", &grace, "show", "db"]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("db (pending)"));

    let output = system.run(&[
        "health",
        "check",
        "db",
        "--json",
        "--default-boot-grace",
        &grace,
    ]);
    assert_eq!(output.status.code(), Some(2));
    let result: HealthNodeResult = decode(&output);
    assert_eq!(result.problem, Some(HealthProblem::Pending));

    let output = system.run(&[
        "health",
        "check",
        "db",
        "--json",
        "--default-boot-grace",
        "0s",
    ]);
    assert_eq!(output.status.code(), Some(2));
    let result: HealthNodeResult = decode(&output);
    assert_eq!(result.problem, Some(HealthProblem::Missing));
}

/// Exits with 3 on invalid arguments, so that they cannot be mistaken for an answer.
#[test]
fn invalid_arguments() {
    assert_eq!(run(&["health", "check"]).status.code(), Some(3));
    let missing_root = ["--root", "/nonexistent", "components", "check"];
    assert_eq!(run(&missing_root).status.code(), Some(3));
    assert_eq!(run(&["--version"]).status.code(), Some(0));
}

fn run(args: &[&str]) -> Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_system-runtime"))
        .args(args)
        .output()
        .unwrap()
}

fn decode<T: sidex::Decode>(output: &Output) -> T {
    sidex::formats::json::from_slice(&output.stdout).unwrap()
}

/// A fresh report replaces the previous status and changes the answer of the health check.
#[test]
fn status_publish() {
    let system = System::new();
    let before = HealthContext::current().unwrap();
    let output = system.run(&[
        "status",
        "publish",
        "app",
        "--usable",
        "yes",
        "--healthy",
        "yes",
        "--max-age",
        "60s",
        "--message",
        "queue drained\nupload complete",
    ]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stdout.is_empty());
    let after = HealthContext::current().unwrap();
    let records = Records::discover(system.root.path());
    let status = records.health_statuses().next().unwrap();
    assert_eq!(records.health_statuses().len(), 1);
    assert_eq!(status.boot_id, before.boot_id);
    assert!((before.now_ms..=after.now_ms).contains(&status.observed_at_ms));
    assert_eq!(status.max_age_ms, 60_000);
    assert_eq!(
        status.message.as_deref(),
        Some("queue drained\nupload complete")
    );
    assert_eq!(
        system.run(&["health", "check", "app"]).status.code(),
        Some(0)
    );
}

/// A metric sample in a configured service directory is discovered below the selected root.
#[test]
fn metric_publish() {
    let system = System::new();
    system.write(
        "etc/system-runtime/directories/sensor.json",
        r#"{"metricSamples":["/run/sensor/samples"]}"#,
    );
    let args = [
        "metric",
        "publish",
        "sensor.temperature",
        "--value",
        "-5.25",
        "--max-age",
        "2m",
        "--owner",
        "sensor",
        "--tag",
        "v2",
        "--message",
        "outside",
    ];
    let output = system.run(&args);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let directory = "run/system-runtime/metrics/samples";
    let standard = system
        .root
        .path()
        .join(directory)
        .join("sensor.temperature.json");
    assert!(standard.is_file());
    std::fs::remove_file(standard).unwrap();

    let output = system.run(&[&args[..], &["--directory", "/run/sensor/samples"]].concat());
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(output.stdout.is_empty());
    let records = Records::discover(system.root.path());
    assert!(records.diagnostics().is_empty());
    let sample = records.metric_samples().next().unwrap();
    assert_eq!(records.metric_samples().len(), 1);
    assert_eq!(sample.id.as_str(), "sensor.temperature");
    assert_eq!(sample.value, -5.25);
    assert_eq!(sample.max_age_ms, 120_000);
    assert_eq!(sample.owner.as_deref(), Some("sensor"));
    assert_eq!(sample.tag.as_deref(), Some("v2"));
    assert_eq!(sample.message.as_deref(), Some("outside"));
}

/// Invalid options and contradictory answers fail and leave the previous record in place.
#[test]
fn publish_errors() {
    let system = System::new();
    let output = system.run(&[
        "status",
        "publish",
        "app",
        "--usable",
        "unknown",
        "--healthy",
        "yes",
        "--max-age",
        "60s",
    ]);
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stderr).contains("healthy is Yes"));

    for (age, error) in [
        ("60", "expected a nonnegative integer followed by"),
        ("s", "expected a nonnegative integer followed by"),
        ("0s", "duration must be positive"),
        (
            "18446744073709551615s",
            "duration must fit in a 64-bit millisecond count",
        ),
    ] {
        let output = system.run(&[
            "metric",
            "publish",
            "metric",
            "--value",
            "3",
            "--max-age",
            age,
        ]);
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(error),
            "{output:?}"
        );
    }
    let records = Records::discover(system.root.path());
    let status = records.health_statuses().next().unwrap();
    assert_eq!(status.message.as_deref(), Some("queue backlog"));
    assert_eq!(status.healthy, Answer::No);
    assert_eq!(records.metric_samples().len(), 0);
}
