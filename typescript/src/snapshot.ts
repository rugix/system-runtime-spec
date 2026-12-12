import { builtins } from "@sidex/types";

import { KINDS, type RecordModelKind, SPEC_VERSION, SUPPORTED_MAJOR, isObject, parseSpecVersion } from "./decoding.js";
import { Diagnostic } from "./generated/common.js";
import { RecordPath, type RuntimeSnapshot } from "./generated/filesystem.js";
import { HealthClockSample } from "./generated/health.js";
import { Records } from "./records.js";

const LISTS: readonly [keyof RuntimeSnapshot, RecordModelKind][] = [
  ["components", "ComponentDeclaration"],
  ["healthNodes", "HealthNode"],
  ["healthStatuses", "HealthStatus"],
  ["metrics", "MetricDefinition"],
  ["metricSamples", "MetricSample"],
];
const HEALTH_FIELDS = ["healthNodes", "healthStatuses", "metrics", "metricSamples"] as const;

/** Parts of the specification whose records a snapshot includes. */
export type Parts = {
  /** Whether the snapshot includes component declarations. */
  components: boolean;
  /** Whether the snapshot includes health nodes, status records, and metrics. */
  health: boolean;
};

/** Error thrown by `Snapshot.fromJSON` for a snapshot that cannot be read. */
export class SnapshotError extends Error {
  override name = "SnapshotError";
}

/**
 * Records of a system with a clock sample, for sending them to another system.
 *
 * A snapshot contains the original records, so that the receiving system evaluates them as the
 * sending system read them, including fields of newer minor versions. It also contains the paths
 * of the records' files, if known, as informative data. `JSON.stringify` encodes it as a
 * `RuntimeSnapshot`.
 */
export class Snapshot {
  /** Records of the snapshot; the lists of parts it does not include are empty. */
  readonly records: Records;
  /** Correlation of the boot-time clock with wall-clock time. */
  readonly clock: HealthClockSample;
  /** Parts whose records the snapshot includes. */
  readonly parts: Readonly<Parts>;

  /**
   * Create a snapshot of the records of the given parts and their diagnostics.
   *
   * Take the clock sample after reading the records.
   */
  constructor(records: Records, clock: HealthClockSample, parts: Partial<Parts> = {}) {
    this.parts = { components: parts.components ?? true, health: parts.health ?? true };
    this.records = records.only(this.parts);
    this.clock = clock;
  }

  /** Encode the snapshot as a `RuntimeSnapshot`. */
  toJSON(): RuntimeSnapshot {
    const snapshot: { [key: string]: unknown } = { specVersion: SPEC_VERSION, clock: this.clock };
    const paths: RecordPath[] = [];
    for (const [name, kind] of LISTS) {
      if (name === "components" ? this.parts.components : this.parts.health) {
        const originals = this.records.originals(kind);
        snapshot[name] = originals;
        for (let index = 0; index < originals.length; index++) {
          const path = this.records.path(kind, index);
          if (path !== undefined) paths.push({ kind, index: builtins.Idx.fromNumber(index), path });
        }
      }
    }
    if (this.records.diagnostics.length > 0) snapshot.diagnostics = [...this.records.diagnostics];
    if (paths.length > 0) snapshot.paths = paths;
    return snapshot as RuntimeSnapshot;
  }

  /**
   * Decode a `RuntimeSnapshot`, applying the fallbacks to its diagnostics.
   *
   * Throw a `SnapshotError` for snapshots of an unsupported version or with an invalid structure.
   * Invalid records are skipped with an error diagnostic, as when they are read from files.
   * Invalid paths and paths that refer to no record are ignored.
   */
  static fromJSON(value: unknown): Snapshot {
    if (!isObject(value)) throw new SnapshotError("snapshot is not an object");
    const version = parseSpecVersion(value.specVersion);
    if (version === undefined || version[0] !== SUPPORTED_MAJOR) {
      throw new SnapshotError(`unsupported snapshot version ${JSON.stringify(value.specVersion)}`);
    }
    const clock = value.clock;
    const check = HealthClockSample.check(clock);
    if (check.isErr()) throw new SnapshotError(`invalid clock sample: ${check}`);
    const present = HEALTH_FIELDS.map((field) => value[field] !== undefined);
    const health = present.every(Boolean);
    if (present.some(Boolean) && !health) {
      throw new SnapshotError("snapshot includes only some lists of the health part");
    }
    const list = (field: string): unknown[] => {
      if (value[field] === undefined) return [];
      if (!Array.isArray(value[field])) throw new SnapshotError(`${field} is not a list`);
      return value[field];
    };
    const records = new Records();
    for (const item of list("diagnostics")) records.pushDiagnostic(readDiagnostic(item));
    const paths = readPaths(list("paths"));
    for (const [name, kind] of LISTS) {
      for (const [index, item] of list(name).entries()) {
        records.pushJson(kind, item, paths.get(`${kind}/${index}`));
      }
    }
    const snapshot = new Snapshot(records, clock as HealthClockSample);
    // Keep all received diagnostics, also those about parts the snapshot omits.
    return Object.assign(snapshot, {
      records, parts: { components: value.components !== undefined, health },
    });
  }
}

/** Decode the paths of a snapshot, keeping the first path of each record and ignoring invalid entries. */
function readPaths(items: unknown[]): Map<string, string> {
  const paths = new Map<string, string>();
  for (const item of items) {
    if (RecordPath.check(item).isErr()) continue;
    const { kind, index, path } = item as RecordPath;
    const key = `${kind}/${index}`;
    if (!paths.has(key)) paths.set(key, path);
  }
  return paths;
}

/** Decode a diagnostic, treating unknown kinds as `DirectoryConfig` and unknown severities as `Error`. */
function readDiagnostic(item: unknown): Diagnostic {
  if (!isObject(item)) throw new SnapshotError("diagnostic is not an object");
  const { kind, severity } = item;
  for (const [name, value] of [["kind", kind], ["severity", severity]]) {
    if (typeof value !== "string") throw new SnapshotError(`diagnostic ${name} is not a string`);
  }
  const diagnostic = {
    ...item,
    kind: KINDS.includes(kind as Diagnostic["kind"]) ? kind : "DirectoryConfig",
    severity: severity === "Warning" ? "Warning" : "Error",
  };
  const report = Diagnostic.check(diagnostic);
  if (report.isErr()) throw new SnapshotError(`invalid diagnostic: ${report}`);
  return diagnostic as Diagnostic;
}
