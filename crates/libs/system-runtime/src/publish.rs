//! Publish Linux health evidence as JSON files.
//!
//! Use [`publish_status`] for an observed node's answers and [`publish_metric`] for a metric's
//! current sample. Use [`HealthContext::current`](crate::types::health::HealthContext::current)
//! when taking the observation to obtain its boot ID and boot-time timestamp.

use std::fs::{self, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use crate::discovery::{SAMPLE_DIRECTORY, STATUS_DIRECTORY};
use crate::records::{RecordModel, check_directory_path, decode};
use crate::types::health::HealthStatus;
use crate::types::metric::MetricSample;

/// Publish a status record below an existing system root.
///
/// With `directory: None`, writes to `/run/system-runtime/health/status` under `root`.
/// Otherwise, supply an absolute path in the target system, resolved below the root.
/// The path must have no wildcards or `..` segments. The directory is created if needed.
/// Publishing atomically replaces the file this function writes for the ID in that directory.
/// A record for the same ID in another file remains.
/// Record validation errors use [`io::ErrorKind::InvalidInput`].
pub fn publish_status(
    root: &Path,
    directory: Option<&str>,
    status: &HealthStatus,
) -> io::Result<()> {
    publish(
        root,
        directory.unwrap_or(STATUS_DIRECTORY),
        status.id.as_str(),
        status,
    )
}

/// Publish a metric sample below an existing system root.
///
/// Uses `/run/system-runtime/metrics/samples` by default. See [`publish_status`] for the
/// directory, replacement, and validation rules.
pub fn publish_metric(
    root: &Path,
    directory: Option<&str>,
    sample: &MetricSample,
) -> io::Result<()> {
    publish(
        root,
        directory.unwrap_or(SAMPLE_DIRECTORY),
        sample.id.as_str(),
        sample,
    )
}

/// Validate and serialize before creating any files, then replace the record in one rename.
#[tracing::instrument(level = "debug", skip(record))]
fn publish<T: RecordModel>(root: &Path, directory: &str, id: &str, record: &T) -> io::Result<()> {
    let json = sidex::formats::json::to_value(record).map_err(invalid_input)?;
    let record = decode::<T>(T::KIND, json).map_err(invalid_input)?;
    let json = sidex::formats::json::to_string(&record.json).map_err(invalid_input)?;

    check_directory_path(directory).map_err(invalid_input)?;
    if directory.contains('*') {
        return Err(invalid_input(
            "publishing requires a directory path without wildcards",
        ));
    }
    let metadata = fs::metadata(root).map_err(|error| io_context("read root", root, error))?;
    if !metadata.is_dir() {
        return Err(invalid_input(format!(
            "root {} is not a directory",
            root.display()
        )));
    }

    let directory = root.join(directory.trim_start_matches('/'));
    fs::create_dir_all(&directory)
        .map_err(|error| io_context("create directory", &directory, error))?;
    let directory = fs::canonicalize(&directory)
        .map_err(|error| io_context("resolve directory", &directory, error))?;
    let mut file = tempfile::Builder::new()
        .prefix(".publish-")
        .permissions(Permissions::from_mode(0o644))
        .tempfile_in(&directory)
        .map_err(|error| io_context("create temporary file in", &directory, error))?;
    file.write_all(json.as_bytes())
        .map_err(|error| io_context("write temporary file", file.path(), error))?;
    let destination = directory.join(filename(id));
    file.persist(&destination)
        .map_err(|error| io_context("replace destination file", &destination, error.error))?;
    Ok(())
}

/// Escape the path separator, the escape marker, and a leading dot. IDs may contain all three.
fn filename(id: &str) -> String {
    let escaped = id.replace('%', "%25").replace('/', "%2F");
    match escaped.strip_prefix('.') {
        Some(suffix) => format!("%2E{suffix}.json"),
        None => format!("{escaped}.json"),
    }
}

fn invalid_input(message: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_string())
}

/// Attach filesystem context while preserving the original error and its kind.
fn io_context(operation: &'static str, path: &Path, source: io::Error) -> io::Error {
    #[derive(Debug, thiserror::Error)]
    #[error("failed to {operation} {path}: {source}")]
    struct FilesystemError {
        operation: &'static str,
        path: PathBuf,
        source: io::Error,
    }

    io::Error::new(
        source.kind(),
        FilesystemError {
            operation,
            path: path.to_owned(),
            source,
        },
    )
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use crate::Records;
    use crate::types::health::{Answer, HealthContext};

    use super::*;

    /// Republishing replaces the inode and leaves an existing reader with the original record.
    #[test]
    fn replace_status() {
        let root = tempfile::tempdir().unwrap();
        let context = HealthContext::current().unwrap();
        let mut status = HealthStatus::new(
            "./node%2F".into(),
            Answer::Yes,
            Answer::No,
            context.boot_id,
            context.now_ms,
            1_000,
        );
        publish_status(root.path(), None, &status).unwrap();
        let directory = root.path().join(STATUS_DIRECTORY.trim_start_matches('/'));
        let mut original = fs::File::open(directory.join("%2E%2Fnode%252F.json")).unwrap();

        status.healthy = Answer::Yes;
        publish_status(root.path(), None, &status).unwrap();

        let mut json = String::new();
        original.read_to_string(&mut json).unwrap();
        let first: HealthStatus = sidex::formats::json::from_str(&json).unwrap();
        assert_eq!(first.healthy, Answer::No);
        let records = Records::discover(root.path());
        assert_eq!(records.health_statuses().collect::<Vec<_>>(), vec![&status]);
        assert!(records.diagnostics().is_empty());
        assert_eq!(fs::read_dir(directory).unwrap().count(), 1);
    }

    /// Rejects invalid evidence and paths before creating any files or directories.
    #[test]
    fn reject_invalid_publications() {
        let root = tempfile::tempdir().unwrap();
        let context = HealthContext::current().unwrap();
        let mut status = HealthStatus::new(
            "node".into(),
            Answer::Unknown,
            Answer::Yes,
            context.boot_id.clone(),
            context.now_ms,
            1_000,
        );
        let mut sample = MetricSample::new(
            "temperature".into(),
            f64::NAN,
            context.boot_id,
            context.now_ms,
            1_000,
        );
        let assert_invalid = |result: io::Result<()>| {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        };
        assert_invalid(publish_status(root.path(), None, &status));
        assert_invalid(publish_metric(root.path(), None, &sample));

        status.healthy = Answer::Unknown;
        status.owner = Some("invalid owner".into());
        assert_invalid(publish_status(root.path(), None, &status));
        sample.value = 25.0;
        sample.max_age_ms = 0;
        assert_invalid(publish_metric(root.path(), None, &sample));

        sample.max_age_ms = 1_000;
        for directory in ["relative", "/run/../elsewhere", "/run/*", "/run/\0"] {
            assert_invalid(publish_metric(root.path(), Some(directory), &sample));
        }
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 0);
    }

    /// Cleans up the temporary file when the destination cannot be replaced.
    #[test]
    fn cleanup_after_failed_replace() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("samples/temperature.json");
        fs::create_dir_all(&target).unwrap();
        let context = HealthContext::current().unwrap();
        let sample = MetricSample::new(
            "temperature".into(),
            25.0,
            context.boot_id,
            context.now_ms,
            1_000,
        );

        let error = publish_metric(root.path(), Some("/samples"), &sample).unwrap_err();
        assert!(error.to_string().contains(&format!(
            "failed to replace destination file {}",
            target.display()
        )));
        let source = std::error::Error::source(&error)
            .unwrap()
            .downcast_ref::<io::Error>()
            .unwrap();
        assert_eq!(error.kind(), source.kind());
        assert!(source.raw_os_error().is_some());
        assert!(target.is_dir());
        assert_eq!(fs::read_dir(target.parent().unwrap()).unwrap().count(), 1);
    }
}
