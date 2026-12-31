# system-runtime

`system-runtime` is a command-line tool for the
[System Runtime Specification](https://github.com/rugix/system-runtime-spec). It reads the
records of a Linux system, checks whether its components are compatible, evaluates its
health, and lets services publish the results of their checks. Scripts, such as update hooks,
can use its exit codes to decide whether an update can be installed or committed.

## Installation

Each [release](https://github.com/rugix/system-runtime-spec/releases) has static binaries for
`x86_64`, `aarch64`, `armv7`, and `arm` (ARMv6 with hardware floating point) Linux. To install
the `aarch64` binary of the latest release:

```sh
curl -LO https://github.com/rugix/system-runtime-spec/releases/latest/download/system-runtime-aarch64-unknown-linux-musl.tar.gz
tar -xzf system-runtime-aarch64-unknown-linux-musl.tar.gz
install system-runtime-aarch64-unknown-linux-musl/system-runtime /usr/local/bin/
```

To install a specific release, such as one in an image build, replace `latest/download` with
`download/<release>`.

Each archive also contains `system-runtime.cdx.json`, a software bill of materials (SBOM) in
[CycloneDX](https://cyclonedx.org) format. It lists the Rust crates that the tool is built from,
for example, for vulnerability scanners.

`SHA256SUMS` contains the checksums of the archives. To check a downloaded archive:

```sh
curl -LO https://github.com/rugix/system-runtime-spec/releases/latest/download/SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS
```

Checksums detect corrupted downloads. To verify that the release workflow of this repository
built an archive, check its GitHub build provenance attestation with the
[GitHub CLI](https://cli.github.com):

```sh
gh attestation verify system-runtime-aarch64-unknown-linux-musl.tar.gz \
  --repo rugix/system-runtime-spec
```

Release 2026.11.16 predates both conventions: its asset names include the version, and its
archives have no attestations.

## Components

`system-runtime components list` lists the component declarations:

```console
$ system-runtime components list
ID             VERSION  OWNER                 PROVIDES             REQUIRES
app.telemetry  2.1.0    rugix.apps.telemetry  -                    docker.compose >=2.20,<3
os             2.1      rugix.system          docker.compose 2.24  -
```

`system-runtime components check` checks whether the components are compatible. With
`--update`, it checks the composition after an update: the update's component declarations,
read from the update's root directory, replace those of each `--owner`. The text output shows
the files of the declarations that each problem concerns.

```console
$ system-runtime components check --update /mnt/update --owner rugix.system
The components are inconsistent.
- app.telemetry requires docker.compose >=2.20,<3, which no component provides
  declared in /var/lib/apps/telemetry/v2/components/app.json
```

## Health

`system-runtime health show` shows the health of all nodes, or of one node and its inputs:

```console
$ system-runtime health show
USABLE   HEALTHY  NODE
unknown  no       rugix.apps
yes      no       ├── app.telemetry: queue backlog
unknown  unknown  └── app.db (missing)
```

`system-runtime health check <node>` prints whether a node is healthy, or with `--usable`
whether it is usable, and reports the answer through its exit code.

For a `no` or `unknown` answer, the text output also lists any issues in the checked node and
its inputs. These can be non-healthy checks, aggregates with their own problems such as cycles,
or missing inputs. Each line shows the state and includes the problem and the first line of the
message when available. For example, checking the aggregate from the previous example shows
that the telemetry app is degraded and the database has yet to report.

```console
$ system-runtime health check rugix.apps
no
- degraded app.telemetry: queue backlog
- unknown app.db (missing)
```

Scripts can use the exit code for the answer or `--json` for the checked node's structured
result.

Pass `--default-boot-grace <duration>` to `system-runtime health` to set the boot grace
period for nodes that read a status record or metric sample and omit `bootGraceMs`.
For example, with `system-runtime health --default-boot-grace 30s show`, a node's missing
record or record from another boot appears as `pending` during the first 30 seconds after
boot. JSON reports use the problem `Pending`. The answer remains unknown, so
`health check` exits with 2.

Use a nonnegative integer followed by `ms`, `s`, `m`, `h`, or `d`. Omit the option or set
`--default-boot-grace 0s` to leave the default grace period disabled. Nodes with their own
`bootGraceMs` use that value.

## Publish Health Evidence

An observed health node takes its answers from a service's status record. If the telemetry
service declares an observed node `app.telemetry`, it can run `status publish` immediately
after a check to report that it is still usable while its queue is backed up.

```sh
system-runtime status publish app.telemetry \
  --usable yes --healthy no --max-age 60s --message "queue backlog"
```

Each answer can be `yes`, `no`, or `unknown`. A healthy node must be usable, and an unusable
node must report `--healthy no`. Run `system-runtime health show app.telemetry` to see
the evaluated answers.

A metric definition names a measurement and specifies its unit. If the telemetry service
defines `app.telemetry.queue.depth` as a count of queued items, it can use `metric publish`
to provide the current count for threshold nodes that check queue depth.

```sh
system-runtime metric publish app.telemetry.queue.depth --value 120 --max-age 60s
```

Both commands record the current Linux boot ID and boot-time clock. Set `--max-age` to a
positive integer followed by `ms`, `s`, `m`, `h`, or `d`. To keep evidence fresh, repeat
the check or measurement and publish it before the previous record expires. A node or metric
definition can set a shorter limit. Use `--owner` when the node or metric definition declares an owner and
`--tag` when it requires a particular tag. Use `--message` to explain the observation to
an operator.

By default, the commands write to `/run/system-runtime/health/status` and
`/run/system-runtime/metrics/samples`, respectively. A service with its own writable directory
can use `--directory <dir>` with an absolute path in the target system, resolved below the root.
For example, `--root /mnt/device --directory /run/telemetry/status` writes to
`/mnt/device/run/telemetry/status`. Register the directory under `healthStatuses` or
`metricSamples` in a [directory configuration](../../../SPEC.md#104-directory-configurations)
so readers can find the records.

Both commands succeed silently and atomically replace the file they write for the ID in
that directory. A record for the same ID in another file remains. If you migrate from another
publisher that used a different file, remove the old file so readers find a single record for
the ID.

## Common Options

| Option | Description |
| --- | --- |
| `--root <dir>` | Read or publish records under this directory. Defaults to `/`. |
| `--json` | For read commands, print the report that the specification's schemas define, such as `CompatibilityReport` or `HealthReport`, as JSON. |

Problems with records, such as invalid files, are printed to standard error, unless `--json`
prints a report that includes them.

Set `SYSTEM_RUNTIME_LOG` to a [filter](https://docs.rs/tracing-subscriber/latest/tracing_subscriber/filter/struct.EnvFilter.html)
such as `debug` for log messages on standard error.

## Exit Codes

| Code | `components check` | `health check` | Other commands |
| --- | --- | --- | --- |
| 0 | Consistent | Yes | Success |
| 1 | Inconsistent | No | |
| 2 | | Unknown | |
| 3 | Failure | Failure | Failure |

A failure is an invalid argument, a missing root directory, an unknown node, or a system state
that cannot be read or written.
`health check` reports _unknown_ when the evidence does not determine the answer, for
example, because a service has not yet reported its status after boot. It also reports _unknown_
instead of _yes_ if a health node or directory configuration was skipped because of an error, as
the skipped record could have made the node unhealthy. With `--json`, the printed result keeps the
answers of the evaluated records, so use the exit code for the answer.
