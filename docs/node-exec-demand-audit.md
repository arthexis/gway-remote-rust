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

## Coverage and cost

The interval is start-inclusive and end-exclusive, in UTC, up to 62 days.
The read transaction supplies one consistent snapshot. Keyset pages contain
at most 128 rows; the job refuses a source larger than 512 MiB or 100,000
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
syntax after identified setup. A pipeline is one grouped step with a
pipeline flag. Branches, loops, background work, substitutions, blocks and
heredocs leave step count unknown. Redirections, guards, elevation wrappers
and ambiguous setup block a direct array candidate. Sequential and
stop-on-error array candidates require conservative literal argv shapes.
Environment setup that needs semantic review is counted separately.
No measured shape proves an equivalent transformation.

The parser, steps, sequence, and reducibility maps partition the
legacy-shell candidate denominator. Overlapping features and their
intersections may count one request several times. State and sequence
counts use a fixed ledger vocabulary. Family combinations use closed
taxonomy labels. At most 25 combinations with at least five observations
each are emitted. The omitted_combination_requests counter includes
observations suppressed by these two limits. Native Rust ledger projection
and job registration are separate increments. The multiple-command
proposal remains separate.
