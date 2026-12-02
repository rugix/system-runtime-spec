//! Compatibility checking, health evaluation, discovery, and evidence publishing for the
//! [System Runtime Specification](https://github.com/rugix/system-runtime-spec/blob/main/SPEC.md).
//!
//! [`Records`] holds the records of a system: component declarations, health nodes, status
//! records, metric definitions, and metric samples, together with the diagnostics about them.
//! The models in [`types`] are generated from the specification's schemas.
//!
//! - [`Records::discover`] reads the records of a Linux system.
//! - [`Records::check_compatibility`] checks the composition, and [`Records::with_update`]
//!   builds the composition after an update.
//! - [`Records::evaluate_health`] evaluates health in a
//!   [`HealthContext`](types::health::HealthContext).
//! - The `publish` module writes status records and metric samples on Linux.
//! - [`Snapshot`] sends records to another system.
//!
//! ```no_run
//! use system_runtime_spec::Records;
//! use system_runtime_spec::types::health::HealthContext;
//!
//! let records = Records::discover("/");
//! let compatibility = records.check_compatibility();
//! let health = records.evaluate_health(&HealthContext::current()?);
//! println!("consistent: {}", compatibility.consistent);
//! for result in &health.results {
//!     println!("{}: usable {:?}, healthy {:?}", result.id, result.usable, result.healthy);
//! }
//! # Ok::<(), std::io::Error>(())
//! ```

mod clock;
mod compatibility;
#[cfg(target_os = "linux")]
mod discovery;
mod evaluation;
mod health_graph;
#[cfg(target_os = "linux")]
pub mod publish;
mod records;
mod snapshot;
/// Models generated from the specification's schemas.
pub mod types;

pub use clock::Evidence;
pub use evaluation::HealthEvaluationOptions;
pub use health_graph::{HealthInputs, HealthIssue, HealthState};
pub use records::{RecordModel, Records, SPEC_VERSION};
pub use snapshot::{Parts, Snapshot, SnapshotError};

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;
