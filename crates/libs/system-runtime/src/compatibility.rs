use std::collections::BTreeMap;
use std::path::Path;

use anyver::{Version, VersionReq};

use crate::Records;
use crate::records::sealed::Storage;
use crate::records::{Level, Record};
use crate::types::common::{Diagnostic, DiagnosticKind, Severity};
use crate::types::component::*;

/// Kinds of the diagnostics that affect whether a composition is consistent.
const COMPOSITION_KINDS: [DiagnosticKind; 2] = [
    DiagnosticKind::ComponentDeclaration,
    DiagnosticKind::DirectoryConfig,
];

impl Records {
    /// Check the composition of the component declarations.
    ///
    /// The report contains the diagnostics about component declarations and directory
    /// configurations. The composition is consistent if there are no problems and none of
    /// these diagnostics has the severity `Error`. Positions in problems are indices of
    /// [`Records::components`]; [`Records::path`] gives the paths of the declarations.
    #[tracing::instrument(level = "debug", skip_all, fields(components = self.components.len()))]
    pub fn check_compatibility(&self) -> CompatibilityReport {
        let diagnostics = self.diagnostics_about(&COMPOSITION_KINDS);
        let declarations: Vec<&ComponentDeclaration> = self.components().collect();
        check(&declarations, diagnostics)
    }

    /// Build the candidate composition of an update that replaces the declarations of owners.
    ///
    /// The update replaces all component declarations of `owners` with the component
    /// declarations of `update`. A new declaration without a replaced owner is skipped with an
    /// error diagnostic. The candidate has the current records and diagnostics, and the
    /// diagnostics of `update` about component declarations.
    ///
    /// ```
    /// use system_runtime_spec::Records;
    /// use system_runtime_spec::types::component::ComponentDeclaration;
    ///
    /// let os = |version: &str| {
    ///     ComponentDeclaration::new("os")
    ///         .with_owner(Some("rugix.system".into()))
    ///         .with_version(Some(version.into()))
    /// };
    /// let mut records = Records::new();
    /// records.push(os("1.0"));
    /// let mut update = Records::new();
    /// update.push(os("2.0"));
    /// let candidate = records.with_update(&["rugix.system"], &update);
    /// assert_eq!(candidate.components().next().unwrap().version.as_deref(), Some("2.0"));
    /// ```
    pub fn with_update(&self, owners: &[&str], update: &Records) -> Records {
        let replaced = |declaration: &ComponentDeclaration| {
            declaration
                .owner
                .as_deref()
                .is_some_and(|owner| owners.contains(&owner))
        };
        let mut candidate = self.clone();
        candidate
            .components
            .retain(|record| !replaced(&record.value));
        candidate
            .diagnostics
            .extend(update.diagnostics_about(&[DiagnosticKind::ComponentDeclaration]));
        for record in &update.components {
            if replaced(&record.value) {
                candidate.components.push(record.clone());
            } else {
                candidate.diagnostics.push(Diagnostic::new(
                    Severity::Error,
                    DiagnosticKind::ComponentDeclaration,
                    format!(
                        "new declaration {:?} does not have a replaced owner",
                        record.value.id
                    ),
                ));
            }
        }
        candidate
    }

    /// Build the candidate composition of an update that replaces files.
    ///
    /// Use it to check an update on the system that installs it. `replaced` states for the
    /// path of a file or directory whether the update replaces or removes it. The candidate
    /// has the current records and diagnostics, except for the component declarations from
    /// replaced files and the diagnostics about these files. It also has the component
    /// declarations of `update` and the diagnostics about them. New declarations have the
    /// lowest level, so a remaining declaration from `/etc` or `/run` overrides a new one
    /// with the same ID and owner.
    ///
    /// ```
    /// use system_runtime_spec::Records;
    /// use system_runtime_spec::types::component::ComponentDeclaration;
    ///
    /// let records = Records::discover("/");
    /// let mut update = Records::new();
    /// update.push(ComponentDeclaration::new("os").with_version(Some("2.0".into())));
    /// let candidate = records.with_replaced_files(|path| path.starts_with("/usr"), &update);
    /// # assert_eq!(candidate.components().last().unwrap().version.as_deref(), Some("2.0"));
    /// ```
    pub fn with_replaced_files(
        &self,
        replaced: impl Fn(&Path) -> bool,
        update: &Records,
    ) -> Records {
        let remains = |path: &Option<String>| {
            path.as_deref()
                .is_none_or(|path| !replaced(Path::new(path)))
        };
        let mut candidate = self.clone();
        candidate.components.retain(|record| remains(&record.path));
        candidate.diagnostics.retain(|diagnostic| {
            !COMPOSITION_KINDS.contains(&diagnostic.kind) || remains(&diagnostic.path)
        });
        candidate
            .diagnostics
            .extend(update.diagnostics_about(&[DiagnosticKind::ComponentDeclaration]));
        let new = update.components.iter().filter(|record| {
            !candidate.components.iter().any(|remaining| {
                remaining.level > Level::default()
                    && remaining.value.override_key() == record.value.override_key()
            })
        });
        let new: Vec<_> = new
            .map(|record| Record {
                level: Level::default(),
                ..record.clone()
            })
            .collect();
        candidate.components.extend(new);
        candidate
    }
}

fn check(
    declarations: &[&ComponentDeclaration],
    diagnostics: Vec<Diagnostic>,
) -> CompatibilityReport {
    let mut capabilities = Vec::new();
    let mut selectors = Vec::new();
    let mut ids = BTreeMap::<&[u8], (&str, Vec<usize>)>::new();
    let mut claims = BTreeMap::<&[u8], (&str, Vec<String>, Vec<usize>)>::new();
    for (position, component) in declarations.iter().enumerate() {
        ids.entry(component.id.as_bytes())
            .or_insert((&component.id, Vec::new()))
            .1
            .push(position);
        let implicit = CapabilityDeclaration {
            id: component.id.clone(),
            version: component.version.clone(),
            value: None,
        };
        for capability in std::iter::once(&implicit).chain(component.provides.iter().flatten()) {
            let version = capability
                .version
                .as_deref()
                .map(|version| Version::parse(version).expect("validated"));
            capabilities.push((&component.id, position, capability.clone(), version));
        }
        let mut own_claims = Vec::new();
        for claim in component.claims.iter().flatten() {
            if !own_claims.contains(&claim.id.as_str()) {
                own_claims.push(claim.id.as_str());
            }
        }
        for id in own_claims {
            let entry = claims
                .entry(id.as_bytes())
                .or_insert((id, Vec::new(), Vec::new()));
            entry.1.push(component.id.clone());
            entry.2.push(position);
        }
        for (conflict, declarations) in [(false, &component.requires), (true, &component.conflicts)]
        {
            for selector in declarations.iter().flatten() {
                let requirement = selector
                    .version
                    .as_deref()
                    .map(|version| VersionReq::parse(version).expect("validated"));
                selectors.push((&component.id, position, conflict, selector, requirement));
            }
        }
    }
    let mut problems = Vec::new();
    for (id, positions) in ids.into_values() {
        if positions.len() > 1 {
            problems.push(CompatibilityProblem::DuplicateComponent(
                ComponentIdProblem {
                    id: id.into(),
                    declarations: positions,
                },
            ));
        }
    }
    for (id, components, positions) in claims.into_values() {
        if components.len() > 1 {
            problems.push(CompatibilityProblem::DuplicateClaim(ClaimProblem {
                id: id.into(),
                components,
                declarations: positions,
            }));
        }
    }
    for (component, position, conflict, selector, requirement) in selectors {
        let matches: Vec<_> = capabilities
            .iter()
            .filter(|(_, _, capability, version)| {
                capability.id == selector.id
                    && selector
                        .value
                        .as_ref()
                        .is_none_or(|value| capability.value.as_ref() == Some(value))
                    && requirement.as_ref().is_none_or(|requirement| {
                        version
                            .as_ref()
                            .is_some_and(|version| requirement.matches(version))
                    })
            })
            .collect();
        if conflict {
            for (provider, provider_position, capability, _) in matches {
                problems.push(CompatibilityProblem::Conflict(ConflictProblem {
                    component: component.clone(),
                    declaration: position,
                    selector: selector.clone(),
                    provider: (*provider).clone(),
                    provider_declaration: *provider_position,
                    capability: capability.clone(),
                }));
            }
        } else if matches.is_empty() {
            problems.push(CompatibilityProblem::UnsatisfiedRequirement(
                SelectorProblem {
                    component: component.clone(),
                    declaration: position,
                    selector: selector.clone(),
                },
            ));
        }
    }
    let consistent = problems.is_empty()
        && diagnostics
            .iter()
            .all(|diagnostic| diagnostic.severity != Severity::Error);
    CompatibilityReport {
        consistent,
        problems,
        diagnostics,
    }
}
