# Shared core, headless access, performance, and observability

Status: Phases 1 to 3 shipped: the shared core and CLI, shared repair, history and restore, and the local stdio MCP server. Phase 4 is in progress; see [Phase 4 migration status](#phase-4-migration-status). Performance budgets (phase 5) are not validated yet.

Date: 2026-09-08.

## Scope

Skill Studio retains its Tauri desktop interface and gains a shared Rust core, a synchronous CLI, and a local stdio MCP interface. All interfaces use the same ownership, diagnosis, mutation, and restore rules.

This specification covers production visibility for the desktop, CLI, existing Hono API, and marketing site. It defines performance measurements and release gates. It preserves the existing user workflows listed in [Workflow contracts](./flows.md).

Hosted MCP, Cloudflare migration, remote laptop control, an always-running daemon, and a new background job service are out of scope. Blank skill creation and plugin installation are also out of scope.

The first headless mutation workflow is the existing narrow frontmatter repair followed by history and restore. Other workflows migrate in later phases. A CLI does not imply immediate support for every desktop feature.

## Architecture

```mermaid
flowchart TD
	UI[React desktop] --> Tauri[Tauri adapter]
	Shell[Human or agent shell] --> CLI[CLI adapter]
	Agent[Local agent] --> MCP[stdio MCP adapter]
	Tauri --> Core[Shared Rust core]
	CLI --> Core
	MCP --> Core
	Conventions[Agent conventions and capabilities] --> Core
	Scope[Explicit runtime scope] --> Core
	Core --> Read[Inventory and diagnosis]
	Core --> Write[Mutation coordination and recovery]
	Read --> Files[(Skills and agent configuration)]
	Write --> Files
	Write --> History[(History and backups)]
	Core --> Processes[Controlled subprocesses]
	Tauri --> Refresh[Desktop refresh lifecycle]
	Refresh --> Core
```

Proposed module boundaries:

| Module                     | Owns                                                                                              | Does not own                                                          |
| -------------------------- | ------------------------------------------------------------------------------------------------- | --------------------------------------------------------------------- |
| `crates/skill-studio-core` | Inventory, diagnostics, agent conventions, guarded operations, history, explicit filesystem scope | Tauri types, React, protocol parsing, global telemetry initialization |
| `apps/cli`                 | Argument parsing, JSON output, exit status, cancellation, local MCP transport                     | Duplicate business rules or hidden desktop startup                    |
| Existing Tauri crate       | Native window operations, IPC, event delivery, desktop worker lifecycle                           | A separate implementation of migrated operations                      |
| `packages/lib`             | Frontend DTO consumption, display labels, UI selectors                                            | A second canonical diagnosis or ownership policy                      |
| Existing Hono app          | Catalogue proxy and API instrumentation                                                           | Local skill mutation or hosted MCP                                    |

The paths above describe proposed modules. Rust workspace configuration and packaging are implementation work.

The desktop calls the core in-process. It does not launch a CLI subprocess for each action. Blocking filesystem and subprocess work runs outside the UI thread with bounded concurrency.

Adapters have separate responsibilities. Interface adapters handle Tauri, CLI, and MCP. Agent conventions describe roots, ownership, configuration formats, and supported actions. Environment scripts handle dependency setup, process launch, and evidence collection for local and cloud machines.

The core owns supported agent facts. Discovery support does not imply runner support or native disable support. A cloud agent operates on its own machine's scope.

## Runtime scope and read behavior

`RuntimeScope` contains the home root, project selection, history root, and auxiliary cache paths. `ProjectSelection` distinguishes explicit projects from discovery. Requests can exclude projects without deleting their skills.

The core normalizes roots before deriving deployment or lock identities. Aliased roots are deduplicated. The home root cannot also be a project. Overlapping project roots require deterministic deduplication or an explicit unsupported result, never duplicate mutation targets.

The CLI resolves default user paths at its boundary and reports the effective scope. The core does not call `dirs::home_dir()` while processing an explicitly scoped request. Scope covers lock files, ownership ledgers, plugin roots, invocation data, run history, update state, and backups.

Fixture mode supplies all roots. It never falls back to the real user's home, caches, history, or agent configuration. Separate history directories cannot bypass coordination for the same physical deployment roots. Live scopes use a shared history and coordination identity. Arbitrary history overrides require isolated fixture roots.

Default `scan` and `doctor` are read-only. They do not create a database, save caches, start watchers, run update checks, expire trials, or reconcile interrupted events. Optional cache writes require an explicit runtime policy. Reading usage data does not itself authorize a cache write.

Read operations report unreadable paths and partial results. A failed scan cannot return a healthy diagnosis. Scan acquires shared read coordination for its physical scope before reading authoritative state. It holds that coordination through snapshot construction, excluding cooperating writers.

Read coordination waits at most two seconds by default. An explicit request can select another finite timeout. Timeout returns `scope_busy`, no authoritative inventory, and CLI exit status 3. An acquired scan with unreadable or externally inconsistent input returns an incomplete result and exit status 4. Adapters preserve this distinction. Read coordination does not change persistent application data.

Tracked projects and exclusions migrate from desktop-only persistence into shared configuration. Migration preserves existing selections and runs once with a version marker. Explicit CLI project selection can override discovery without rewriting saved preferences.

## Core operation contracts

The following method names define responsibilities, not final Rust signatures.
MCP has no tool named `preview_frontmatter_repair` or `apply_frontmatter_repair`;
the MCP `fix` tool covers the two repair rows, with `dry_run: true` for the preview.

| Operation                    | Input                                                   | Output and guarantees                                                                 |
| ---------------------------- | ------------------------------------------------------- | ------------------------------------------------------------------------------------- |
| `scan`                       | Runtime scope, project selection, requested projections | Inventory, effective scope, completeness, observations, and schema version            |
| `diagnose`                   | Complete or explicitly partial inventory                | Stable issue codes, affected deployment IDs, supporting facts, supported next actions |
| `preview_frontmatter_repair` | One exact deployment ID                                 | Original fingerprint, proposal ID, diff, permitted modes, scope identity              |
| `apply_frontmatter_repair`   | Bound preview fields and chosen mode                    | Terminal outcome, affected deployments, event ID when recorded                        |
| `list_events`                | Scope, filters, pagination                              | Recorded events with actual restore capability and drift state                        |
| `restore_event`              | Event ID, scope, explicit force option                  | Guarded inverse result and new event ID                                               |
| `capabilities`               | Scope and selected agent                                | Supported operations and reasons for unavailable actions                              |

Core `diagnose` has its own diagnostic kinds and evidence. The desktop still computes its health issues in TypeScript (`collectDashboardIssues`); moving them into the core is open ([#834](https://github.com/sergical/skill-studio/issues/834)). A parity test covers the header problems only. Normalization excludes transient timestamps when comparing interfaces.

The initial repair supports only the existing unquoted-colon case in one top-level `name` or `description` scalar. It is not a general YAML repair operation. Plugin, linked-root, managed-copy, and fork modes retain their existing restrictions.

## Mutation ownership and recovery

All cooperating desktop, CLI, and MCP writers acquire the same OS-backed mutation lease for the physical scope. In-process mutexes alone are insufficient. The lease identity cannot depend only on a caller-selected data directory.

The lease covers fresh target resolution, ownership checks, history intent, ledger or registry changes, file writes, and event completion. Recovery takes the same lease. Lock acquisition has a bounded wait and returns a structured busy result on timeout.

Read-only startup never changes pending event status. Recovery changes a pending operation only after exclusive ownership establishes that no cooperating live writer owns it. A held lease prevents another process from marking the active operation interrupted.

Application order for the initial repair is:

1. Acquire the scope mutation lease.
2. Recover eligible interrupted operations in that scope.
3. Resolve the exact deployment from fresh state.
4. Revalidate scope, ownership, permitted mode, proposal ID, and original bytes.
5. Create the backup and persist pending intent with an inverse.
6. Apply any required ownership transition and recheck the source fingerprint.
7. Replace the file atomically and mark the event complete.
8. Release the lease and notify affected desktop views.

A stale preview returns a conflict before the new repair changes files or records a repair event. Recovery of a separate prior operation is reported separately.

External editors do not participate in the lease. Fingerprint checks detect observed drift but do not eliminate every external-editor race between a check and rename. The API does not claim a universal filesystem transaction.

History remains authoritative locally when telemetry fails. Recorded events can lack an inverse. Restore is exposed only when the event supports it. Force restore requires an explicit caller choice and preserves current drift before replacement.

Restore acquires the same exclusive mutation lease and resolves the stored inverse against the current scope. It validates affected paths, current ownership restrictions, expected absent targets, and backup paths before writing. Restoring a removed deployment does not require that deployment to exist in the current inventory.

Inverse paths cannot escape the authorized scope through traversal or changed parent symlinks. Backup reads are confined to the event's validated backup storage. The operation checks current fingerprints, persists any required backup and restore intent, claims the event once, applies the inverse, then records completion. The claim comes after the restore intent because recovery releases a claim only through its restore row. A forced replacement starts only after the current drift backup is durable. Failed backup persistence prevents replacement. Recovery handles an interrupted restore under the same lease.

## CLI contract

Run `skill-studio --help` for the public command list and
`skill-studio <command> --help` for that command's flags. The
[CLI contract snapshot](../.gate/snapshots/cli.snap) also records the internal
commands, including `capabilities`, `preview-repair` and `apply-repair`.
Use `events` (alias `history`) to list changes, `restore` to reverse one
and `mcp` to start the local MCP server.

The CLI accepts an explicit project scope and isolated fixture roots. It supports human output and `--json`. JSON mode emits one versioned terminal result to stdout. Logs and progress use stderr. MCP mode reserves stdout for protocol messages.

The result envelope contains `schema_version`, `operation`, `scope`, `status`, `data`, and `errors`. Error entries use stable codes and bounded, sanitized messages. Relevant results include deployment IDs, a correlation ID, and an audit event ID when one exists.

| Exit status | Meaning                                                                 |
| ----------- | ----------------------------------------------------------------------- |
| 0           | Operation completed without findings                                    |
| 1           | Operation completed with findings or all items in a batch update failed |
| 2           | Invalid request, unsupported action, or execution failure               |
| 3           | Busy scope, stale proposal, or drift conflict                           |
| 4           | Partial result                                                          |
| 130         | Caller cancellation                                                     |

Incomplete diagnosis takes precedence over issue status. Consumers use structured error codes for detail. Commands never prompt interactively in JSON mode. A required trust or force choice returns an actionable error when absent.

Commands run synchronously and return terminal results. Existing expiring in-memory install progress is not a durable CLI job API. Cancellation propagates to child processes and leaves persisted state recoverable. Telemetry shutdown has a bounded flush.

## Local MCP contract

The agent client launches `skill-studio mcp` on the machine containing the skills. The process uses the same runtime scope and core methods as the CLI.

See the [MCP contract snapshot](../.gate/snapshots/mcp.snap) for the tools published by default. Tool schemas preserve the CLI's target, conflict, and completeness semantics. Tool descriptions state effects and restrictions. Tool annotations are advisory; the core enforces the actual policy.

Read tools do not run recovery or background maintenance. Write tools require the same bound proposal and lease as CLI and Tauri. A tool cannot substitute an arbitrary path for an exact deployment target. The local server does not expose an unrestricted shell tool.

Repeated calls do not gain authorization through cached UI state. A proposal is valid only while its scope, target, original bytes, and permitted mode still match. Restoring or applying twice returns a defined conflict or already-completed result without repeating the mutation.

CLI access remains available when MCP registration is broken. Hosted MCP is excluded from this specification.

## Desktop behavior

The desktop retains its window, navigation, editing, installation, and agent workflows. Each migrated command becomes a thin adapter over the core. Existing callers migrate before duplicate internal implementations are deleted.

The desktop owns background refresh, update checks, and trial expiry. The first CLI slice does not start those services. Desktop snapshots retain revision ordering and subscribe-before-read behavior.

The UI keeps the last valid inventory visible during refresh. An operation shows accepted, running, committed, failed, or cancelled state. A successful animation or toast cannot precede the backend's committed result.

Confirmed local operations can update affected rows promptly. External filesystem bursts use coalesced refresh. A full-to-delta snapshot change requires measured benefit and consistency tests.

Long transcript streams use bounded rendering work. Any event-buffer change preserves sequence, final text, cancellation, and saved history. Any list virtualization preserves keyboard navigation, selection, accessibility, and scroll position.

Animations are short, interruptible, and respect reduced motion. Animation completion does not block input or backend completion. A background operation must not trigger an animation for every row or every transcript event.

## Performance measurement and budgets

The baseline uses release builds before core extraction. Every artifact records commit, OS, hardware, toolchain, fixture seed, cache state, telemetry mode, and raw samples.

Fixtures contain 100, 1,000, and 10,000 skills. Independent dimensions include deployments, projects, plugin trees, skill bytes, invocation bytes, symlinks, inaccessible paths, and filesystem churn. Mutation runs reset fixtures outside the timed interval.

| Area         | Required measurements                                                                             |
| ------------ | ------------------------------------------------------------------------------------------------- |
| CLI          | Startup, wall time, CPU time, peak memory, output bytes, phase durations                          |
| Core         | Discovery, parsing, diagnosis, assembly, lock wait, backup, database and file writes              |
| Desktop      | First usable inventory, input-to-feedback, snapshot-to-paint, frame times, DOM count              |
| Memory       | Idle footprint, operation peak, retained growth after repeated cycles, child processes separately |
| Agent stream | Event rate, transcript size, render cost, memory growth, cancellation delay                       |
| API          | Request latency, upstream time, throughput, errors, payload bytes                                 |
| Marketing    | LCP, INP, CLS, JavaScript and media bytes, representative mobile behavior                         |
| Telemetry    | CPU, memory, network, and shutdown overhead against the same workload                             |

Fresh CLI process, empty application cache, warm OS cache, and persistent MCP process are separate cases. A process restart does not establish a cold disk cache. Samples report distribution and sample count. Small samples do not establish p99 behavior.

Desktop memory includes the Rust process and relevant webview helpers. Installer and agent children are reported separately. Shared memory is not counted as unique memory by summing RSS without qualification.

Proposed interaction budget: input feedback at p95 below 100 ms on designated reference hardware. Frame work fits the refresh interval, 16.7 ms at 60 Hz and 8.3 ms at 120 Hz. These are targets, not current results.

Absolute scan and RAM budgets remain unset until the baseline exists. Phase 0 must record reference hardware, baseline artifacts, per-fixture budgets, and regression tolerances before performance acceptance can pass. The performance report distinguishes completed work from perceived response time.

## Observability contract

Instrumentation covers desktop React, Rust, CLI, the existing Hono API, and marketing React. No hosted MCP instrumentation is required.

| Component     | Required signals                                                                       |
| ------------- | -------------------------------------------------------------------------------------- |
| Desktop React | Render errors, startup and action spans, IPC duration, input and paint measurements    |
| Rust and CLI  | Structured `tracing` spans and logs, errors and panics, operation counts and durations |
| Hono API      | Route and upstream spans, request logs, failures, latency and throughput metrics       |
| Marketing     | React errors, browser tracing, Web Vitals, bounded workflow outcome events             |
| Release build | Environment and release identity, JS source maps, Rust debug symbols                   |

The core emits tracing and measurements without initializing a global Sentry client. Each executable initializes its own telemetry runtime. SDK configuration is version-pinned and explicit.

Trace context crosses Tauri IPC and background task boundaries explicitly. Operation correlation IDs are distinct from audit event IDs. API trace propagation is limited to intended destinations. Expected cancellation, unsupported actions, and user conflicts do not become duplicate crash issues.

Metrics include scan duration, snapshot bytes, inventory count, cache hits, lock wait, operation outcome, input latency, process memory, API latency, and upstream failures. Units and dimensions are consistent. Paths, skill names, and run IDs are not aggregate metric labels.

Telemetry excludes skill content, prompts, credentials, private repository names, absolute user paths, and complete subprocess output by default. Sanitization applies to errors, logs, traces, and metrics. Desktop Session Replay is disabled for the initial release. Native crash collection is verified separately from Rust panic capture.

Telemetry uses bounded asynchronous queues and measured sampling. Export failure never blocks a scan or save. The CLI has a bounded flush. Local audit history remains available offline.

Sentry acceptance requires a symbolicated error, a correlated trace, a structured log, and an application metric from each applicable release build. Alerts cover crashes, startup without inventory, operation failures, and latency regressions. API and marketing uptime checks are distinct from an upstream catalogue smoke check.

Production configuration requires Sentry project mappings, DSNs, release-upload credentials, deployment environment names, alert destinations, sampling rates, and retention settings. These are deployment inputs, not secrets committed to the specification. Their absence blocks production telemetry verification, not local core implementation.

### Desktop crash path (PR 1)

The desktop's Rust panic path is `skill_studio_host::telemetry`, wrapping the
`sentry` crate directly - no hand-rolled sanitizer or queue. A DSN compiled
in via `SKILL_STUDIO_SENTRY_DSN` wins over the same-named run-time variable;
a missing or malformed value on either side leaves `init` installing
nothing. One `Consent` flag, flipped by Settings and the welcome screen,
gates a `ConsentTransport` that drops every envelope while off. Each event
carries the panic's source location, a stack trace with function names,
file basenames and line numbers (full build-machine paths removed in
`before_send`), the app version/environment, OS/device/CPU context, and a
`surface` tag; `before_send` also strips hostname, user, request, and
breadcrumbs - the panic payload text itself is never read. The panic hook
flushes for at most 2 seconds so a main-thread panic is still reported when
`RunEvent::Exit` never runs; the exit handler flushes for another 2 seconds
on top of the HTTP client's own 2-second timeout, so quit waits at most
about 4 seconds total. The WebView runs the Sentry JS SDK for errors (stack
traces and React component stacks) and screen timings (page load, screen
changes, long tasks, INP). The SDK has no network path of its own: its
transport hands envelope items to one Tauri command, `send_webview_envelope`.
Rust drops them while the switch is off, and otherwise rebuilds each item
from an allowlist (`skill_studio_host::telemetry::webview`) before it sends
them to the `skill-studio-desktop-react` project with a second client. The
exception message, `message`, breadcrumbs, request, user, extra, and tags are
dropped; a frame keeps its function name, file basename, line, and column; a
span keeps its description only when it is an `ipc` span named after a
command. Each `invoke` carries a `sentry-trace` header, so the Rust command
root continues the WebView trace.

### Sentry signals from the desktop, CLI, and MCP

The native client sends the following signals with telemetry consent and a
configured DSN. Look in `skill-studio-desktop-rust` for the desktop. CLI and
MCP use the configured native DSN and set `surface:cli` or `surface:mcp`.
Filter by release (`skill-studio@<version>`) and environment.

In Explore, paste `correlation_id:<id> release:skill-studio@<version>` using the ID from the caller’s answer and the installed version. On failed operations, `operation_error_code` matches that answer. The `error_code` tag can give a more specific I/O cause such as `too_many_open_files`. The native client sends validation failures as `invalid_argument` and edit conflicts as `aborted`. Explore groups both under the error status.

| Signal                                 | Payload and query                                                                                                                                                                                                                                                                                                                                     |
| -------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Command or operation issue             | Error event with a fixed message, `command` (`command.<ipc_name>` or `skill.<operation>`), `error_code`, `surface`, release, environment and the transaction's trace and span IDs. The command and code form the issue fingerprint. In Issues, filter by `command:command.skill_listing error_code:too_many_open_files`, then open the event's trace. |
| Native panic issue                     | The source location and redacted stack described above. In Issues, filter by `level:fatal` and surface.                                                                                                                                                                                                                                               |
| Native command or core operation trace | The named transaction, timestamps, trace and parent IDs, release, environment, `surface`, `outcome` and `error_code` on failure. Core transactions can have operation and timed step spans named from code. In Explore, filter by transaction name and `outcome:error`. Automatic refresh errors follow the background trace sample rate.             |
| WebView error and timing               | The allowlisted error, screen transaction and span data described above. Look in `skill-studio-desktop-react` for errors and `view.<screen>` timings, or use the trace ID from a related native event.                                                                                                                                                |

Core validation, ambiguous targets, unsupported operations, expired
backups, scope contention, stale proposals, content or ownership
conflicts, already reverted changes, and cancellations stay in traces.
Execution failures, I/O failures, pending recovery, incomplete errors
and unclassified legacy command failures can open issues. A retained
I/O cause, including a wrapped OS error, supplies one of
`too_many_open_files`, `permission_denied`, `not_found`, `timed_out`, or
`other_io`. A legacy string with an OS error number uses the same codes.
Other legacy strings use `unknown`.

In **Explore → Logs**, filter by message and attributes such as
`step:snapshot_refresh.full` or `error_code:too_many_open_files`.

| Log message                 | Attributes beyond surface and SDK metadata                                                                               |
| --------------------------- | ------------------------------------------------------------------------------------------------------------------------ |
| Desktop data folder checked | `status` (ready or blocked), `event_store` (open or unavailable)                                                         |
| Desktop inventory loaded    | Numeric `skills`, `agents` with observed non-shared deployments, `projects`                                              |
| Desktop update checked      | `trigger` (manual or background), `outcome` (up_to_date, checking, downloading, ready_to_install, error or check_failed) |
| MCP tool finished           | `tool`, `ok`                                                                                                             |
| Screen opened               | `screen`, with `surface` webview                                                                                         |
| Snapshot refresh finished   | `step`, `elapsed_ms`, `outcome` (ok or error)                                                                            |
| Command failed              | `command`, `error_code`                                                                                                  |

In **Explore → Metrics**, choose the metric by name and filter by
`surface` or the applicable command or step. Chart p95 for duration, sum
for failures, and max for file descriptors. Refresh completion logs, refresh
duration and scan counts inside a refresh follow the background trace sample.
The failure counter includes every reportable refresh failure. The file
descriptor gauge measures completed commands outside the refresh loop.

| Metric                                       | Type and dimensions beyond surface and SDK metadata                                                                               |
| -------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------- |
| `skill_studio.command.duration`              | Millisecond distribution by `command`                                                                                             |
| `skill_studio.command.failures`              | Counter of reportable failures by `command` and `error_code`                                                                      |
| `skill_studio.command.open_file_descriptors` | Gauge by `command`, measured at completion on macOS and when procfs is readable on Linux                                          |
| `skill_studio.scan.skills`                   | Distribution of the number of distinct skills returned by a core scan                                                             |
| `skill_studio.snapshot_refresh.duration`     | Millisecond distribution by refresh `step`                                                                                        |
| `skill_studio.invocation.duration`           | Millisecond distribution of each CLI command and MCP tool call by `operation` (`cli.command` or `mcp.tool`), `name` and `outcome` |
| `skill_studio.invocation.failures`           | Counter of failed CLI commands and MCP tool calls by `operation` and `name`                                                       |
| `skill_studio.mcp.answer_bytes`              | Byte distribution of each encoded MCP tool answer by `tool`                                                                       |
| `skill_studio.startup.duration`              | Millisecond distribution of the desktop's first inventory load                                                                    |
| `skill_studio.update.failures`               | Counter of failed desktop app update checks by `outcome` (error or check_failed)                                                  |
| `skill_studio.view.opened`                   | WebView counter of opened screens by `screen`                                                                                     |

`skill_studio.startup.duration` and `skill_studio.mcp.answer_bytes` feed the
launch dashboard ([observability.md](observability.md)).

The native SDK adds release, environment and SDK name and version to
logs and metrics, the constant server address `skill-studio`, and OS
name and version to logs when available. Command and refresh logs and
scan counts carry the native trace ID and span ID when a trace is sampled.
Rust checks consent before recording the signals and the transport checks it again
when a batch is sent. React SDK 11 supports logs and metrics, as does Rust
SDK 0.49.5 with its `logs` and `metrics` features. The WebView bridge accepts errors, timings and fixed screen-open records. See the [launch signal inventory](observability.md) for the metrics and dashboard. [Rust logs](https://docs.sentry.io/platforms/rust/logs/),
[Rust metrics](https://docs.sentry.io/platforms/rust/metrics/),
[React logs](https://docs.sentry.io/platforms/javascript/guides/react/logs/),
[React metrics](https://docs.sentry.io/platforms/javascript/guides/react/metrics/).

### Proxy and website signals

The Worker records a distribution named `skill_studio.proxy.request.duration`
in milliseconds. Filter by the route category and HTTP status. The sample
count is request volume and p95 is the proxy response time. A 5xx response
adds one `Skills proxy request failed` log with the same dimensions and
duration. The metrics and logs exclude URLs, queries, client headers and
upstream error text. A staging Worker can set `SENTRY_ENVIRONMENT` to
separate its events from the default production environment. The local Node proxy writes its structured terminal
log. The marketing site uses its browser SDK for Web Vitals and errors, and records
`skill_studio.site.dom_ready` (milliseconds to DOMContentLoaded),
and uploads its Vite source maps when Workers Builds has the upload credential.
[Cloudflare logs](https://docs.sentry.io/platforms/javascript/guides/cloudflare/logs/) ·
[Cloudflare metrics](https://docs.sentry.io/platforms/javascript/guides/cloudflare/metrics/)

### Debug files, source maps, and profiling

Desktop and CLI builds produce one dSYM per macOS architecture. The release
job verifies each dSYM UUID against its executable and uploads it to
`skill-studio-desktop-rust`. The CLI executable also runs the MCP server.
Native error events retain the shipped executable's image ID and addresses
for symbolization.

The release job injects Sentry debug IDs into the desktop JavaScript before
packaging, uploads its maps to `skill-studio-desktop-react`, and removes
the maps from the app bundle. Rust builds WebView error annotations from
the build manifest for frames that belong to those assets. The Worker
workflow uploads source maps to `skill-studio-api` and deploys the exact
injected JavaScript. Both workflows use the GitHub Actions secret
`SENTRY_AUTH_TOKEN` with an organization token for `sergtech`. For the
Worker, a missing secret emits a workflow warning and skips the upload; for
the desktop release it stops the release. With the secret set, an upload
failure stops the release or Worker deployment.

Before the desktop release goes public, `scripts/release/sentry-release.sh`
sets the release's commits and declares code mappings for both desktop
projects, then reads them back: the release must list commits, and
Sentry's stack-trace link for a known Rust path and a known WebView path
must point to `sergical/skill-studio` at the tagged commit. The link lookup
needs `project:read`, which an organization token lacks, so it uses the
`SENTRY_READ_TOKEN` secret when set. A failed check stops the release. Source maps name files by repo path (`apps/desktop/…`).
Rust frames keep the CI runner's absolute path, because remapping it drops
our own crates from the packed dSYM, so the Rust mapping starts at the
runner's checkout. After publication the release is finalized and gets a
`production` deploy.

Debug files provide names and source lines for native addresses. CPU
sampling on macOS uses the [local performance tools](perf/README.md).
Sentry's JavaScript browser profiler depends on Chromium's self-profiling
API and does not collect from the macOS WebKit WebView.
[Debug files](https://docs.sentry.io/cli/dif/) ·
[JavaScript source maps](https://docs.sentry.io/platforms/javascript/sourcemaps/uploading/cli/) ·
[Browser profiling](https://docs.sentry.io/platforms/javascript/guides/react/profiling/)

## Delivery phases and exit criteria

| Phase | Deliverable                                                | Exit criteria                                                                                       |
| ----- | ---------------------------------------------------------- | --------------------------------------------------------------------------------------------------- |
| 0     | Workflow fixtures, instrumentation and baseline            | Measured release artifacts; reference hardware and budgets recorded; staging telemetry verified     |
| 1     | Explicit scan core and CLI                                 | No Tauri dependency in core; fixture isolation; canonical diagnostics; desktop scan parity          |
| 2     | Shared repair, history, restore and mutation coordination  | Desktop and CLI share implementation; round trip, conflicts, concurrency and recovery pass          |
| 3     | Local stdio MCP                                            | Tool contract tests and normalized result parity; no stdout logging; bounded lifecycle              |
| 4     | [Remaining workflow migrations](#phase-4-migration-status) | Each group's workflow contract and desktop regression checks pass before legacy deletion            |
| 5     | Measured UI optimization and production readiness          | Performance budgets, soak tests, native UI tests, telemetry delivery and release-symbol checks pass |

Phases 1 and 2 can begin while production telemetry inputs are being supplied. Performance claims require the baseline. Hosted MCP and cloud deployment changes do not enter these phases.

### Phase 4 migration status

| Operation                                                            | Status  | Current owner or remaining desktop work                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |
| -------------------------------------------------------------------- | ------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Install, update, remove, split, park, unpark, turn off for one agent | Shared  | The desktop calls the [core lifecycle operations](../crates/skill-studio-core/src/ops.rs) and [per-agent switch](../crates/skill-studio-core/src/ops_agent_off.rs).                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                   |
| History and Undo                                                     | Shared  | Activity and Undo run in the core for the desktop, CLI and MCP: [desktop history commands](../apps/desktop/src-tauri/src/skills/event_commands.rs) list rows through the core history store, decide Undo with `ops_undo_move::undo_capability`, and call `restore_event` for every row. The [host history adapter](../crates/skill-studio-host/src/history.rs) owns the events schema, migrations and park-time query. The [desktop event store](../apps/desktop/src-tauri/src/skills/event_store.rs) still writes and recovers its own frontmatter repair rows.                                                                                                                                                                                                                                                                                      |
| Materialize a root or repair a broken link                           | Shared  | The desktop calls the [core materialize operations](../crates/skill-studio-core/src/ops_materialize.rs), which record Activity, undo through the core `restore_event` and finish interrupted conversions on the next write.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                           |
| Make an independent copy                                             | Shared  | The desktop calls the [core copy operation](../crates/skill-studio-core/src/ops_independent_copy.rs), which records Activity, converts a whole-folder link first, undoes through the core `restore_event` and finishes an interrupted copy or Undo on the next write.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                 |
| Fork and registry preferences                                        | Shared  | The desktop calls the [core fork operations](../crates/skill-studio-core/src/ops_fork.rs). Its [typed settings](../apps/desktop/src-tauri/src/skills/skill_fork_registry.rs) save through the [core registry writer](../crates/skill-studio-core/src/registry.rs), which also persists CLI and MCP edits.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| Edit an installed skill file                                         | Desktop | The [desktop file editor](../apps/desktop/src-tauri/src/skills/skill_md_write.rs) checks the expected content and replaces the file under the shared write lease.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| Frontmatter repair                                                   | Partial | Desktop, CLI and MCP use the [core writer](../crates/skill-studio-core/src/ops.rs) for in-place fixes. The [desktop repair dialog](../apps/desktop/src-tauri/src/skills/skill_frontmatter_repair.rs) still owns fork-and-fix and recovery of old desktop repairs.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                     |
| Restore a folder moved aside by an older desktop version             | Shared  | The [core restore operation](../crates/skill-studio-core/src/ops_restore_moved.rs) checks the original location, moves the selected copy and records Activity. The [desktop Restore action](../apps/desktop/src-tauri/src/skills/skill_harness_disable.rs) refreshes the selected row.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                |
| Check for updates                                                    | Shared  | All three surfaces use the [core currency checks](../crates/skill-studio-core/src/skill_update_check.rs). CLI and MCP `outdated` return one row per skill name; the [desktop check](../apps/desktop/src-tauri/src/skills/skill_update_check.rs) asks `ops::outdated_by_owner` for one row per installed copy and saves them for Home. MCP `overview`'s Updates count runs that same per-copy check on the scan it already has. Claude Code plugin releases, local and hosted, go through the [shared release check](../crates/skill-studio-core/src/plugin_release.rs) and its [hosted marketplace reader](../crates/skill-studio-core/src/plugin_release/hosted.rs) ([#904](https://github.com/sergical/skill-studio/pull/904)); the desktop keeps their results in its [plugin cache](../apps/desktop/src-tauri/src/skills/skill_plugin_update.rs). |
| Disable, enable, update or uninstall a Claude Code plugin            | Desktop | Only the desktop offers these. Its [plugin actions](../apps/desktop/src-tauri/src/skills/skill_plugin_lifecycle.rs) run `claude plugin`; there is no core operation, CLI command or MCP tool.                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                                         |
| Local caches, helper scripts and diagnostic output                   | Desktop | The desktop writes its [install count cache](../apps/desktop/src-tauri/src/skills/skill_install_counts.rs), [editor launcher](../apps/desktop/src-tauri/src/skills/skill_editor.rs), [process output](../apps/desktop/src-tauri/src/skills/skill_process.rs) and [timing log](../apps/desktop/src-tauri/src/timing_log.rs). The refresh also owns its invocation cache.                                                                                                                                                                                                                                                                                                                                                                                                                                                                               |

The [state ownership audit](https://github.com/sergical/skill-studio/issues/572) tracks the remaining migrations. Update this table when a desktop command switches to its shared owner.

## Acceptance matrix

| ID  | Required proof                                                                                     |
| --- | -------------------------------------------------------------------------------------------------- |
| A01 | An isolated fixture scan never reads or writes real user state                                     |
| A02 | Read commands start no watcher, maintenance loop, cache write, database migration, or recovery     |
| A03 | CLI and desktop return equivalent inventory and diagnostics for the same fixture                   |
| A04 | Inaccessible paths produce incomplete results, not a healthy result                                |
| A05 | Scan malformed skill → preview → apply → clean scan → history → restore reproduces original bytes  |
| A06 | Stale proposal, changed ownership, wrong scope, or ambiguous target refuses the requested mutation |
| A07 | A competing writer cannot bypass coordination through another state-directory argument             |
| A08 | Starting another interface does not interrupt a live pending operation                             |
| A09 | Crash recovery recognizes completed writes, unchanged input, and drift without blind overwrite     |
| A10 | Optional restore capability remains accurate; force restore preserves current drift                |
| A11 | Local MCP and CLI preserve the same results, conflicts, and unsupported actions                    |
| A12 | CLI JSON and MCP stdout contain no logs or progress text                                           |
| A13 | Native Tauri tests verify real backend snapshots and an actual fixture mutation                    |
| A14 | UI input remains responsive during scans, installs, and long agent transcripts                     |
| A15 | Repeated workflows have measured memory growth within the recorded budget                          |
| A16 | Cancellation terminates owned child processes and preserves recoverable state                      |
| A17 | Local workflows work with network and telemetry unavailable                                        |
| A18 | Production-build telemetry is delivered, correlated, sanitized, and symbolicated                   |
| A19 | Every migrated workflow preserves its ownership, scope, and file/link effects                      |

No item passes from a screenshot of the Vite shell alone. Evidence includes fixture assertions, terminal outcomes, native UI checks where required, and performance artifacts. Existing code checks remain required for implementation changes.

## Decisions still requiring evidence

The selected architecture and hosted-MCP exclusion are fixed for this draft. The following details remain implementation or release gates:

- Absolute scan and memory budgets after baseline measurement.
- Exact lock storage and lease implementation, proven against aliased roots and crash fixtures.
- Final Rust DTO and public CLI schema review before version 1 is published.
- Native webview driver and crash-capture integration proven on supported operating systems.
- Sentry deployment inputs and measured sampling overhead.

These gates do not permit an implementation to claim unmeasured speed or verified production visibility.
