# Node exec demand audit

The authenticated owner reliability summary on Watchtower measures ledger
outcomes and receipt latency. A request result reads a single owned receipt.
This Rust CLI measures command structure in an authorized legacy SQLite
snapshot and emits a JSON object containing only counts and fixed categories.
It reuses the ledger's offline reader and adds no gateway, scheduler,
remote-ingress or Reports integration.

## Owner job contract

Run on the authorized side of the data boundary. Supply the absolute
path of an operator-prepared, finalized, standalone SQLite backup in a
private directory. Use the existing authorized backup custody process.
Do not offer a user-selected path over MCP or a shell, use the serving
ledger, or send the backup to a report destination. The offline reader
requires rollback mode and rejects SQLite sidecars, symbolic links and,
on Unix, file aliases and broad permissions. Enforce owner-only access
and a protected staging location as part of job configuration. Windows
ACL verification belongs to that configuration. An offline read is not
proof of the backup's identity or completeness. Preserve provenance and
keep the file stable for the entire audit.

    gway-node-exec-demand-audit /protected/authorized-legacy-snapshot.sqlite 2026-10-30 2026-12-29

Bind the source, dates, job identity and private output destination in the
approved owner job. Schedule one audit at a time, apply an external process
timeout, and accept only complete stdout JSON from a successful execution.
No payload, ID, path, argument, principal, node or SQLite error text appears
in the report. Do not publish the aggregate.

Build the executable explicitly with the opt-in Cargo feature.

    cargo build --locked --release -p remote-ledger --features demand-audit --bin gway-node-exec-demand-audit

The broker's normal build leaves the feature disabled. The CI matrix
runs the opt-in audit tests separately from the normal workspace tests.

## Proposed protected offline runner

This is a design for a later authorized owner job.

1. Resolve a configured backup reference in the approved custody service.
   Use a finalized rollback-mode snapshot and its independently recorded
   signed or authenticated manifest. Record the backup completion time,
   source schema family, byte length and content digest there. Verify the
   manifest against the trusted custody identity before checking the copied
   bytes. A matching digest establishes copy integrity. Coverage still
   depends on the source's retention, capture procedure and cutoff.
2. Run a single audit at a time under a dedicated unprivileged identity.
   Give the mounted or staged backup read-only access under that identity,
   with no writable aliases or serving connection. Pin an absolute
   configured path, exact audit artifact revision and digest, and fixed
   destination. Disable network access for the analyzer and give it no
   gateway credentials. Keep the verified snapshot in protected custody
   and hold the same immutable image through analysis. Recheck its identity
   before accepting the result.
3. Bind an explicit interval of UTC calendar dates as [start, end), in a
   maximum 62-day interval. Require the manifest's authorized cutoff to
   cover the end boundary. Preserve precision when normalizing RFC 3339
   offsets and distinguish malformed timestamps, purged history and
   unavailable partitions from observed zero counts. Enforce CPU, memory,
   output-size and wall-clock ceilings outside the analyzer as well as
   its own limits. Treat timeout or SQLite interruption as a failed run.
4. Capture stdout privately. Accept one JSON document with the expected
   schema and classifier, bounded closed-category totals and no unknown
   fields. Publish only that JSON aggregate and reviewed provenance fields,
   such as the opaque backup reference, the verified cutoff, the interval
   and the analyzer's exact revision. Keep paths, payloads, input digest,
   owner identities and low-level errors in custody. Record digest
   verification and reject conflicting re-publication for the same
   snapshot, interval and artifact. Use a private temporary file in the
   destination directory, sync the complete file, perform a same-filesystem
   atomic publish, then sync the directory or use the destination's
   equivalent durable commit. Treat an uncertain commit as requiring
   reconciliation before retry. Never present a partial report as current.

The proposed runner needs approval for its identity, verified source,
private output destination and recovery procedure before registration.

## Coverage and cost

The interval is start-inclusive and end-exclusive, in UTC, up to 62 days.
The read transaction supplies one consistent snapshot. The reader rejects declared SQLite rowid aliases before scanning. Keyset
pages contain at most 128 rows. The job refuses a source larger than 512 MiB or 100,000
rows. SQLite statement progress, lock wait and the parser are bounded. A
15-second sampled deadline and eight million SQLite VM steps bound the
whole scan. A command greater than 64 KiB becomes an unclassified row if
it fits within the broader SQLite limit. A row or statement exceeding that
hard limit fails the whole report. Malformed timestamps are counted without
attributing them to a date window. Any incomplete scan fails without
emitting a partial aggregate.

The census covers extant historical rows in the Python requests table.
It excludes separately stored probes, periodic health and records purged
before the backup. A deployment-shaped prefix is counted and excluded as
ambiguous. It does not establish the true request family. Ledger outcome
is request evidence and does not establish the number of executed commands.

The pinned Bash grammar approximates legacy POSIX shell syntax. The analyzer
does not run or expand input. Step buckets count substantive top-level
syntax after a proven leading literal absolute cwd change in an AND chain.
A pipeline is one grouped step with a pipeline flag. Branches, loops,
background work, substitutions, blocks and heredocs leave step count
unknown. Ambiguous leading setup such as export, set, PWD, assignments or
a conditional cwd change enters setup_unknown and remains in the denominator.
It also has overlapping feature counts and no family combination. Redirections,
guards and elevation wrappers receive manual review. Only conservative literal
argv AND chains contribute stop_candidate. Semicolon and newline lists remain
visible as continuation_list and outside the first stop-on-failure design.
All eligibility counts measure syntactic candidates and require validation
before transformation.

The parser, steps, sequence, and reducibility maps partition the
legacy-shell candidate denominator. Overlapping features and their
intersections may count one request several times. State and sequence
counts use a fixed ledger vocabulary. Family combinations use closed
taxonomy labels. At most 25 combinations with at least five observations
each are emitted. The omitted_combination_requests counter includes
observations suppressed by these two limits. Native Rust ledger projection
and job registration are separate increments. The multiple-command
proposal remains separate.
