//! Commands that publish the latest observation of a health node or metric.

use std::path::Path;

use clap::{Args, Subcommand, ValueEnum};
use reportify::{Report, ResultExt};
use system_runtime_spec::publish::{publish_metric, publish_status};
use system_runtime_spec::types::health::{Answer, HealthContext, HealthStatus};
use system_runtime_spec::types::metric::MetricSample;

use super::{CliError, Outcome};

#[derive(Subcommand)]
pub enum StatusCommand {
    /// Publish a status record for an observed node.
    Publish {
        /// ID of the observed node.
        id: String,
        /// Whether the minimum criteria are met.
        #[arg(long, value_enum)]
        usable: AnswerArg,
        /// Whether the desired criteria are met.
        #[arg(long, value_enum)]
        healthy: AnswerArg,
        #[command(flatten)]
        evidence: EvidenceArgs,
    },
}

#[derive(Subcommand)]
pub enum MetricCommand {
    /// Publish a sample for a metric.
    Publish {
        /// ID of the metric.
        id: String,
        /// Measured value in the unit of the metric.
        #[arg(long, allow_negative_numbers = true)]
        value: f64,
        #[command(flatten)]
        evidence: EvidenceArgs,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum AnswerArg {
    Yes,
    No,
    Unknown,
}

impl From<AnswerArg> for Answer {
    fn from(value: AnswerArg) -> Self {
        match value {
            AnswerArg::Yes => Self::Yes,
            AnswerArg::No => Self::No,
            AnswerArg::Unknown => Self::Unknown,
        }
    }
}

#[derive(Args)]
pub struct EvidenceArgs {
    /// How long the observation is valid, as a positive integer followed by ms, s, m, h, or d.
    #[arg(long, value_name = "DURATION", value_parser = parse_max_age)]
    max_age: u64,
    /// Owner of the record.
    #[arg(long)]
    owner: Option<String>,
    /// Label identifying the configuration or instance that produced the observation.
    #[arg(long)]
    tag: Option<String>,
    /// Human-readable explanation of the observation.
    #[arg(long)]
    message: Option<String>,
    /// Override the standard destination with an absolute path within --root.
    #[arg(long, value_name = "DIR")]
    directory: Option<String>,
}

pub fn status(command: StatusCommand, root: &Path) -> Result<Outcome, Report<CliError>> {
    let StatusCommand::Publish {
        id,
        usable,
        healthy,
        evidence,
    } = command;
    let context =
        HealthContext::current().whatever("failed to read the boot ID and boot-time clock")?;
    let status = HealthStatus::new(
        id.into(),
        usable.into(),
        healthy.into(),
        context.boot_id,
        context.now_ms,
        evidence.max_age,
    )
    .with_owner(evidence.owner)
    .with_tag(evidence.tag)
    .with_message(evidence.message);
    publish_status(root, evidence.directory.as_deref(), &status)
        .whatever_with(|_| format!("failed to publish status for {:?}", status.id.as_str()))?;
    Ok(Outcome::Positive)
}

pub fn metric(command: MetricCommand, root: &Path) -> Result<Outcome, Report<CliError>> {
    let MetricCommand::Publish {
        id,
        value,
        evidence,
    } = command;
    let context =
        HealthContext::current().whatever("failed to read the boot ID and boot-time clock")?;
    let sample = MetricSample::new(
        id.into(),
        value,
        context.boot_id,
        context.now_ms,
        evidence.max_age,
    )
    .with_owner(evidence.owner)
    .with_tag(evidence.tag)
    .with_message(evidence.message);
    publish_metric(root, evidence.directory.as_deref(), &sample)
        .whatever_with(|_| format!("failed to publish sample for {:?}", sample.id.as_str()))?;
    Ok(Outcome::Positive)
}

/// Parse a positive duration representable in whole milliseconds.
fn parse_max_age(input: &str) -> Result<u64, &'static str> {
    let unit_start = input
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(input.len());
    let (amount, unit) = input.split_at(unit_start);
    let factor = match unit {
        "ms" => 1,
        "s" => 1_000,
        "m" => 60_000,
        "h" => 3_600_000,
        "d" => 86_400_000,
        _ => return Err("expected a positive integer followed by ms, s, m, h, or d"),
    };
    amount
        .parse::<u64>()
        .ok()
        .and_then(|amount| amount.checked_mul(factor))
        .filter(|&millis| millis > 0)
        .ok_or("duration must be positive and fit in a 64-bit millisecond count")
}
