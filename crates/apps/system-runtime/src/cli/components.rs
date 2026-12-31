//! The `components` commands, which list component declarations and check their
//! compatibility.

use std::path::PathBuf;

use clap::{Args, Subcommand};
use reportify::Report;
use system_runtime_spec::Records;
use system_runtime_spec::types::common::{DiagnosticKind, Severity};
use system_runtime_spec::types::component::{
    CapabilityDeclaration, CapabilitySelectorDeclaration, CompatibilityProblem,
    ComponentDeclaration,
};

use super::output::{print, print_diagnostics, print_json, table};
use super::{CliError, Options, Outcome, discover};

#[derive(Subcommand)]
pub enum Command {
    /// List the component declarations.
    List,
    /// Check the compatibility of the components; exits with 1 if they are inconsistent.
    Check(CheckArgs),
}

#[derive(Args)]
pub struct CheckArgs {
    /// Check the composition after an update with the records below this root directory.
    #[arg(long, value_name = "DIR", requires = "owners")]
    update: Option<PathBuf>,
    /// Owner whose component declarations the update replaces; can be repeated.
    #[arg(long = "owner", value_name = "OWNER", requires = "update")]
    owners: Vec<String>,
}

/// Run a `components` command on the records below the root directory.
#[tracing::instrument(level = "debug", skip_all, fields(root = %options.root.display()))]
pub fn run(command: Command, options: &Options) -> Result<Outcome, Report<CliError>> {
    let records = discover(&options.root)?;
    match command {
        Command::List => list(&records, options),
        Command::Check(args) => {
            let composition = match &args.update {
                Some(update) => {
                    let owners: Vec<&str> = args.owners.iter().map(String::as_str).collect();
                    records.with_update(&owners, &discover(update)?)
                }
                None => records,
            };
            check(&composition, options)
        }
    }
}

fn list(records: &Records, options: &Options) -> Result<Outcome, Report<CliError>> {
    print_diagnostics(records.diagnostics().iter().filter(|diagnostic| {
        matches!(
            diagnostic.kind,
            DiagnosticKind::ComponentDeclaration | DiagnosticKind::DirectoryConfig
        )
    }));
    let components: Vec<ComponentDeclaration> = records.components().cloned().collect();
    if options.json {
        print_json(&components)?;
    } else {
        let rows: Vec<[String; 5]> = components.iter().map(row).collect();
        print(&table(
            ["ID", "VERSION", "OWNER", "PROVIDES", "REQUIRES"],
            &rows,
        ))?;
    }
    Ok(Outcome::Positive)
}

fn check(composition: &Records, options: &Options) -> Result<Outcome, Report<CliError>> {
    let report = composition.check_compatibility();
    if options.json {
        print_json(&report)?;
    } else {
        print_diagnostics(&report.diagnostics);
        let mut text = String::from(if report.consistent {
            "The components are consistent.\n"
        } else {
            "The components are inconsistent.\n"
        });
        for problem in &report.problems {
            text.push_str(&format!("- {}\n", describe(problem)));
            for path in paths(composition, problem) {
                text.push_str(&format!("  declared in {path}\n"));
            }
        }
        if report
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == Severity::Error)
        {
            text.push_str("- records were skipped because of errors\n");
        }
        print(&text)?;
    }
    Ok(if report.consistent {
        Outcome::Positive
    } else {
        Outcome::Negative
    })
}

/// Columns of a component in the list.
fn row(component: &ComponentDeclaration) -> [String; 5] {
    let list = |items: Vec<String>| {
        if items.is_empty() {
            "-".to_owned()
        } else {
            items.join(", ")
        }
    };
    [
        component.id.clone(),
        component.version.clone().unwrap_or_else(|| "-".to_owned()),
        component.owner.clone().unwrap_or_else(|| "-".to_owned()),
        list(
            component
                .provides
                .iter()
                .flatten()
                .map(capability)
                .collect(),
        ),
        list(component.requires.iter().flatten().map(selector).collect()),
    ]
}

fn describe(problem: &CompatibilityProblem) -> String {
    match problem {
        CompatibilityProblem::DuplicateComponent(problem) => {
            format!("more than one component has the ID {}", problem.id)
        }
        CompatibilityProblem::DuplicateClaim(problem) => format!(
            "more than one component claims {}: {}",
            problem.id,
            problem.components.join(", ")
        ),
        CompatibilityProblem::UnsatisfiedRequirement(problem) => format!(
            "{} requires {}, which no component provides",
            problem.component,
            selector(&problem.selector)
        ),
        CompatibilityProblem::Conflict(problem) => format!(
            "{} conflicts with {}, which {} provides as {}",
            problem.component,
            selector(&problem.selector),
            problem.provider,
            capability(&problem.capability)
        ),
    }
}

/// Paths of the declarations that a problem refers to, without duplicates.
fn paths<'r>(composition: &'r Records, problem: &CompatibilityProblem) -> Vec<&'r str> {
    let positions = match problem {
        CompatibilityProblem::DuplicateComponent(problem) => problem.declarations.clone(),
        CompatibilityProblem::DuplicateClaim(problem) => problem.declarations.clone(),
        CompatibilityProblem::UnsatisfiedRequirement(problem) => vec![problem.declaration],
        CompatibilityProblem::Conflict(problem) => {
            vec![problem.declaration, problem.provider_declaration]
        }
    };
    let mut paths = Vec::new();
    for position in positions {
        if let Some(path) = composition.path::<ComponentDeclaration>(position)
            && !paths.contains(&path)
        {
            paths.push(path);
        }
    }
    paths
}

fn capability(capability: &CapabilityDeclaration) -> String {
    qualified(&capability.id, &capability.version, &capability.value)
}

fn selector(selector: &CapabilitySelectorDeclaration) -> String {
    qualified(&selector.id, &selector.version, &selector.value)
}

/// Format a capability or selector as `id version`, `id=value`, or `id`.
fn qualified(id: &str, version: &Option<String>, value: &Option<String>) -> String {
    match (version, value) {
        (Some(version), _) => format!("{id} {version}"),
        (None, Some(value)) => format!("{id}={value}"),
        (None, None) => id.to_owned(),
    }
}
