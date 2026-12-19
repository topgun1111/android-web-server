# Rust Web Server Advanced — engineering audit and execution roadmap

**Codename:** Rust Server Advanced (RSA)
**Development branch:** `rust-server-advanced`
**Baseline:** `rust-engine` @ `011f02f9be346c58414f0a0a868e7acdd4692297` (source version 0.5.23, 2026-12-17).
**Scope:** Android + Windows; shared Rust core; small private/self-hosted PHP websites, including Gölkent.
**Status:** Source audit and implementation contract. No new server features have been implemented by this document. All acceptance items are initially pending unless explicitly recorded with evidence.

## 1. Executive summary

The project already offers useful site management (FTP/FTPS and GitHub pull/sync, backups, local folders, signed release updates, Cloudflare integration). The main gap is the serving layer: the current Rust crate supervises the PHP CLI development HTTP server rather than parsing/dispatching HTTP itself. On Windows the worker environment is explicitly removed; Android requests four PHP CLI workers. The PHP manual explicitly warns the development server is not for public networks. A Cloudflare tunnel is a transport, not a replacement for a robust origin or authorization.

**Decision:** Retain Rust as the shared production HTTP, request routing, process supervision, configuration and telemetry core. Use mature Rust ecosystem libraries for HTTP and asynchronous I/O; do not hand-roll HTTP parsing, TLS or compression. Keep the existing Java Android and C# Windows interfaces initially; PHP remains the PHP execution runtime. Avoid a full rewrite of UI, FTP, import or updater. No recurring paid dependency is required by this plan. Platform packaging, memory/CPU and open-source license obligations must be verified before adopting new dependencies.

**Non-goals:** enterprise clustering, Kubernetes, a hosting reseller panel, a general-purpose WAF, replacing PHP with Rust, irreversible migration of customer data, or opening student data to the public. Do not assume Cloudflare Access alone has been configured correctly. No production performance, security or uptime claims until tests exist.

## 2. Evidence and baseline inventory

| Capability | Android baseline | Windows baseline | Evidence / gap |
|---|---|---|---|
| Rust core | Process supervisor | Process supervisor | `engine/src/lib.rs`, `android-runner/src/main.rs`, `windows/src/main.rs`; no Rust HTTP listener |
| PHP 8.4 HTTP | PRoot, localhost, CLI server; 4 workers requested | PHP CLI server, one worker | `WebService.java`, `engine/src/lib.rs` |
| Static serving | Limited MIME map via PHP | Same | `app/src/main/assets/router.php`; no explicit conditional/range/compression implementation |
| Site routes and access rules | Hard-coded Gölkent rewrites, canonical-path containment, selected sensitive path denies | Same, extra Windows path restrictions | `router.php`; preserve exact compatibility while generalizing |
| LAN | Loopback only | Opt-in IPv4 LAN | `WebService.java`, `windows/desktop/Hosting.cs` |
| HTTPS | Cloudflare named tunnel, manual policy | Same | `TunnelManager.java`, `Hosting.cs`; no native origin TLS in shared engine |
| Diagnostics | 150 recent events in RAM, local checks | GUI diagnostics and health | `Diagnostics.java`, `ConnectionCheck.java`, `Workspace.cs`; no durable structured access logs |
| Crash recovery | Foreground service, manual start; tunnel reconnect support | Tray, login startup, basic health | `WebService.java`, `Hosting.cs`, `Program.cs`; no full supervisor, restart budgets or persistent health history |
| Database | Current packaged PHP extensions omit SQL drivers | SQLite/MySQL client extensions enabled | `tools/runtime.sh`, `windows/rust-web-server.ini`; no bundled database service |
| Sites | One active root; local folder selection | One active root, folder picker | `MainActivity.java`, `RuntimeFiles.java`, `Program.cs`; no simultaneous vhosts |
| Deployment/content | ZIP, FTP/FTPS, GitHub sync, progress, backup/restore | Same | `ftp-transfer.php`, `FtpScreen.java`, `GitHubSite.java`, `windows/desktop/FtpSite.cs`, `GitHubSite.cs`, `Workspace.cs` |
| App updates | Signed APK, digest-verified delta/full fallback | Partial installer with runtime manifest/full fallback | `Updates.java`, `windows/desktop/Updates.cs`, `tools/delta.py`, `tools/generate-windows-partial.ps1`; retain compatibility; latest runtime not independently exercised |
| Tests | CI emulator and Rust runner smoke | Rust tests, Windows CLI and desktop smoke, installer | `.github/workflows/rust-engine.yml`, `tools/smoke.py`, `tools/rust-windows-smoke.py`, `tools/smoke-windows-desktop.ps1`, `tools/ftp-transfer-smoke.py`; no new production load/security suite |

Reference documentation: [PHP CLI built-in web server](https://www.php.net/manual/en/features.commandline.webserver.php), [PHP-FPM](https://www.php.net/manual/en/install.fpm.php), [Hyper](https://hyper.rs/), [Tokio](https://tokio.rs/), [Caddy baseline comparison](https://caddyserver.com/docs/caddyfile/patterns), [Apache logs](https://httpd.apache.org/docs/2.4/logs.html). Verify current versions, supported targets, licensing and security advisories when implementing.

## 3. Execution order and dependency graph

Original phase numbering is deliberately preserved; delivery order is **1 → 2 → 3 → 6 → 4 → 5 → 7**. Phases **4, 5, 7 are explicitly deferred** until 1, 2, 3 and 6 have passed their gates; do not start their implementation in parallel with core phases. Each ID is durable and should appear in implementation commits and status updates.

| Order | Phase | Prerequisite | State |
|---|---|---|---|
| 1 | P1 Rust HTTP foundation | Baseline captured | REVIEW — released in Advanced 0.2.0; emulator/CI evidence only, physical ARM64 and baseline p50/p95/RSS comparison outstanding |
| 2 | P2 Reliability, security and hosting | P1 | IN PROGRESS — P2.1–P2.4 code released (0.2.x); P2.QA not done (see ledger 2026-12-19) |
| 3 | P3 Observability and dashboard | P2 | IN PROGRESS — started out of order on owner instruction 2026-12-19 while P2.QA is open; P3.1 counters/snapshot in engine, no endpoint, no UI, no log files yet |
| 4 | P6 Performance and protocol efficiency | P3 | REVIEW — implemented early as S1–S8 in `docs/SERVER_SPEEDUP_AUDIT.md` (owner-authorized, out of order); released in 0.2.6 |
| 5 | P4 Databases | P6 | DEFERRED |
| 6 | P5 Multi-site | P4 | DEFERRED |
| 7 | P7 Automation | P5 | DEFERRED |

### Agent coordination contract (read before implementing)

- Lead/integration agent owns this roadmap, cross-platform contracts, dependency lockfile, shared configuration schema, CI, commits/pushes, versions/releases and merge decisions. Assign two narrowly scoped independent agents initially; add reviewers when useful. Report actual delegation and results.
- Each worker reads repository `AGENTS.md` and this file, records exact base SHA, task ID, scope, read/write files, dependencies, commands and outcomes. Use independent worktrees/branches for parallel edits, no shared checkout mutation. No credential access; use synthetic fixtures only.
- Before a batch starts, lead publishes contracts and file ownership; conflicting edits (especially `engine/src/lib.rs`, `Cargo.toml`, `Cargo.lock`, router, workflow) are serialized or integrated by lead. Worker proposes dependency changes; lead applies them once. No independent publishing, tagging, pushing to integration branch, destructive branch operations or redeployment.
- A worker returns: task ID; summary; exact changed paths; commit/diff; tests + actual output; unresolved risks; migration/rollback impact; recommended next task. No blanket claims that unsupported platform tests passed.
- Each phase opens with a baseline test and closes with code review, regression evidence, documentation updates and an explicit gate. Use local deterministic tests first; batch CI to avoid quota waste. Check GitHub Actions runs and real platform smoke tests separately. If blocked, record reason and next action; do not silently mark complete.
- The owner approved independent Advanced identities: Android `dev.localweb.server.rust.advanced`, distinct Windows installer/settings/data/shortcut identity, purple logo, default port 8090, independent `rust-advanced-v*` releases. Preserve these identities and signing lineage; do not modify Stable's package/keys/tags. Keep GitHub/FTP behavior, backups and privacy defaults intact. Release is opt-in on the Advanced branch via `[publish advanced]`.
- No real school data in logs, fixtures, screenshots or CI. Strip secrets, tokens, cookies, authorization fields, query values and student identifiers; access logs disabled or minimized by default for sensitive deployments. Explicit opt-in for LAN/internet, enforce authorized access before publishing.

### Definition of done for every task

1. Scope and acceptance tests met; unit/integration tests pass or precise environment blocker documented.
2. Android emulator and Windows smoke CI pass for platform-affecting changes; actual physical device testing explicitly listed if outstanding.
3. Existing Gölkent URLs, sessions, PHP forms, file import/sync, backup/restore and updates pass regression fixtures; no data loss, no anonymous sensitive data access.
4. Test artifacts and benchmark samples use synthetic data; negative tests cover traversal, malformed requests, oversize input and dependency failure as applicable.
5. Lead records evidence, updates current task states, integrates changes with a meaningful task-ID commit. Never publish unverified builds.

### Parallel work with the current release branch

Other work (including partial updates) may continue on `rust-engine`. Do not rewrite, force-push or delete that branch. The baseline already includes the 0.5.23 update improvements; before beginning each advanced phase, review newer commits and bring relevant fixes across by a reviewed merge or cherry-pick, then update this document's integration ledger. Avoid sharing version bumps, release tags or installer package identity between simultaneous release jobs. Preserve full-update fallback and runtime checksum validation.

## 4. Active phases — task contracts

### P1 — Production Rust HTTP and PHP execution foundation

**Goal:** Rust owns the listener, HTTP routing, static content and dispatch to PHP. UI and data remain intact. Keep the old PHP CLI server only as an explicitly selected, loopback-only development fallback, never as an automatic/public fallback. Use a small test-first prototype before changing production behavior.

| Task | Assigned role / proposed ownership | Output |
|---|---|---|
| P1.0 | Lead + runtime spike agent; Cargo manifests and lockfile reserved for lead | Pinned viable HTTP/FastCGI dependencies, working Windows and Android PHP probe |
| P1.1 | Rust HTTP agent; new `engine/src/http/`, `paths/`, `static_files/` | Listener, validated config, routing, static streaming, API contract |
| P1.2 | Rust backend agent; new `engine/src/php/`, `process/` | Bounded PHP worker interface, backend dispatch, graceful shutdown |
| P1.3 | Android adapter agent; `android-runner/`, `WebService.java`, `RuntimeFiles.java`, `tools/runtime.sh`, `tools/rust-android.sh` | Native listener packaging, PRoot PHP workers, service lifecycle |
| P1.4 | Windows adapter agent; `windows/src/`, `Program.cs`, `Hosting.cs`, PHP INI, Windows packaging | Native PHP worker launcher, tray/start/stop and installer compatibility |
| P1.QA | Independent QA; Rust tests and existing smoke scripts | Compatibility, request concurrency and lifecycle matrix |

**P1.0 decision gate.** Evaluate pinned Tokio + Hyper 1.x (hyper-util/http-body-util) or Axum/Tower on top of Hyper; prefer maintained FastCGI library or proven bounded adapter, MIME/HTTP date helpers. Verify crate MSRV/license/advisories and builds for arm64-v8a/x86_64 Android with existing NDK and x64 Windows. First verify PHP FastCGI end to end using Windows `php-cgi.exe -b` (managed bounded processes; not PHP-FPM on Windows) and Android Alpine `php84-fpm` within PRoot (socket, absolute host/backend paths, permissions, session persistence). Measure package size and RAM; no new paid service. Document fallback decision if the spike fails; do not silently replace the core plan or expose development mode. Lead freezes config/process contracts before parallel adapters start.

**P1.1 HTTP engine.** One bounded async listener with explicit bind/port, keep-alive, read/write cancellation and graceful drain. Preserve Advanced Android 8090 preference/fallback (Stable remains 8080) and Windows selected port. Introduce validated config for document root, runtime-visible root, bind/port, runtime policy and limits. Use streamed bodies/static files (no whole-file allocation), correct status/HEAD/MIME and 404/405/413/503/504 responses. Implement baseline conditional and single-range correctness or document P6 gate for nonessential refinements. Preserve route rewrites `/api/save`, homework token routes, index resolution and blocked paths from `router.php`; generic rules must support the old defaults. Decode once, reject ambiguous URL paths, ensure segment-based canonical containment and handle case/Windows junctions; forbid exposure of PHP sources, backups, private files and directory listings.

**P1.2 PHP.** Maintain bounded FastCGI worker pool, backend queue and cancellation; no externally reachable worker port. Forward original method/URI/query, validated SCRIPT_NAME/SCRIPT_FILENAME, body and permitted CGI headers; support repeated Set-Cookie, redirects, form/multipart uploads and correct status. Limit backend time/body/queue, surface errors generically. Windows uses actual absolute paths; Android maps site root to /site when using PRoot. Preserve session and extension behavior, same data paths, existing PHP error visibility policy. Worker count configurable with conservative platform defaults (initial target four or fewer, subject to device baseline). Separate PHP slow requests from static delivery.

**P1.3 Android.** Retain existing foreground service, ABIs, private process group and cleanup, storage/folder permissions and Cloudflare local target. Readiness means actual listener + PHP probe; remove dependency on parsing development server log line. Verify selected external directories, system denial/revocation, rotate/fold/unfold, stop/start, screen-off, child tree cleanup.

**P1.4 Windows.** Preserve user settings, explicit LAN enablement, tray/launch at login, update/runtime paths and installed data. Use owned Windows Job Object or verified equivalent for process-tree cleanup. Keep CLI compatibility or formally version the adapter contract and migrate every launcher. Package PHP CGI correctly and test portable and installed versions.

**P1.QA / gate:** Rust actually owns listening socket; no PHP -S in normal hosting mode. Synthetic Gölkent routes, sessions, login POST and cookies, upload, static GET/HEAD, empty files, redirects, malformed requests and invalid paths; independently slow PHP and fast CSS complete without HTTP head-of-line blocking; at least two independent PHP sessions; backend unavailable yields bounded error; repeated stop/start no orphan ports or processes. Tests on Windows packaged/portable and Android emulator. Compare p50/p95/RSS under same workload against baseline. Actual Vivo/physical Android tests separately marked. Gate: normal runtime compatibility suite green and no data/update/signing regression.

### P2 — Reliability, safe networking and production hardening

**Dependency:** P1 accepted. Scope private-by-default continuous small-server operation. Do not claim public readiness solely because Rust is memory safe. The detailed dashboard/log persistence is owned by P3; P2 defines health and redacted operational event contracts first.

| Task | Owner / proposed paths | Output |
|---|---|---|
| P2.1 | Rust supervisor agent, `engine/src/supervisor/` and state tests | State machine, health, recovery/backoff, owned worker lifecycle |
| P2.2 | Security agent, distinct `engine/src/security/` and config extensions coordinated by lead | Validated limits, route/host/auth policy, trusted-proxy rules |
| P2.3 | Android adapter agent, foreground service/settings/boot lifecycle | OS-compliant restart, optional boot behavior and notifications |
| P2.4 | Windows adapter agent, hosting/service/tray settings | Startup/tray, bounded recovery and process cleanup |
| P2.QA | Independent QA/security reviewer | Recovery, negative tests, actual access verification checklist |

**P2.1:** Implement STARTING/READY/DEGRADED/STOPPING/STOPPED state machine with generation ownership. Persistent intended-running flag; explicit stop disables restart. Separate TCP/HTTP/PHP health and tunnel/origin status. Consecutive failure thresholds, backoff+jitter, retry budgets/circuit breaker distinguish bind conflict, revoked permission, disk full, dead PHP worker and network loss. Graceful drain then kill owned children only; replace worker without terminating whole server when practical. No duplicate listeners/restart storms. Document recovery budget and measure it.

**P2.2:** Default localhost; explicit opt-in LAN binding with clear warning about plaintext; optional configurable private authentication/rate limit. Limit headers, request size/upload, active connections, queue, timeouts and PHP execution. Reject malformed/framing-conflicting HTTP, traversal, encoded separators/null, ambiguous Windows ADS/aliases, symlink/junction escapes; rely on proven parser not custom protocol parsing. Protected files (`.env`, dotdirs, config/data/session files, backups) denied by default, source disclosure never allowed, generic error responses. Trusted proxy mode explicitly allowlists verified proxy and ignores spoofed forwarding headers otherwise. Keep cookies/query/credentials out of logs; use no-sniff and compatible security headers, never enforce breaking global HSTS/CSP without migration. Cloudflare HTTPS is available but native TLS/ACME and certificate lifecycle require separate approved design/spike; origin modes must never bypass authorized access. Add explicit checklists for Cloudflare Access and origin JWT validation before any school deployment. Reverse proxy/HTTP2/IPv6 optional only after testing; HTTP3 not an entry-level gate.

**P2.3/P2.4:** Respect Android permissions, battery optimizations and background/boot service restrictions; no bypass. Auto-start after reboot only with opt-in and eligible platform configuration; manual recovery available. Windows startup/tray remains; watchdog must not respawn manually stopped service. Never auto-expose internet from boot preference. Tunnel and local server have independent health; reconnect if configured. Preserve prior defaults and data. Use redacted operational events for UI.

**P2.QA / gate:** Kill worker/frontend, recover within declared budget, manual stop stays stopped, port collision, invalid config, low disk, revoked storage, connection/tunnel outage, slow clients/oversize/queue saturation, malformed paths, denied private files and spoofed forwarding headers; no unbounded memory/CPU, no orphan listeners. Android emulation + physical screen-off/Vivo follow-up; Windows tray/login tests. Test actual Cloudflare approved identity and anonymous denial with dummy site; real student data stays offline until verified. Update preservation/rollback checks. Gate: documented recovery and bounded-resource evidence, security reviewer signs off; remaining real device/access tests explicitly listed, not marked passed.

### P3 — Observability, logs and monitoring dashboard

**Dependency:** P2 accepted; consumes stable event/state and request lifecycle contract.

| Task | Owner / proposed paths | Output |
|---|---|---|
| P3.1 | Rust telemetry agent, `engine/src/telemetry/` | Versioned events, counters and health snapshots |
| P3.2 | Rust log agent, `engine/src/logging/` | Durable rotating access/error/service logs and local query/export |
| P3.3 | Android UI agent, new monitor screen + adapter | Metrics, filters, export, battery-safe polling |
| P3.4 | Windows UI agent, new monitor component + adapter | Same metrics, nonblocking refresh, tray continuity |
| P3.QA | QA agent, tests/fixtures separate from source agents | Counts, rotation, privacy, stress and UI parity |

**Metrics:** request ID, UTC timestamp, site ID placeholder, sanitized route category, method/status, response bytes (label payload vs wire), monotonic duration, generation; uptime, active requests, requests/min, error classes, traffic, worker utilization, restart reasons, rolling p50/p95, independent HTTP/PHP/tunnel health, optional CPU/RAM/disk if measured. Bounded counters/histograms, backpressure-safe event queue with dropped count; telemetry must never stall serving. Local control endpoint or IPC only, authenticated/loopback restricted and not a public website route; lead freezes DTO/transport before UI work.

**Logs:** rotating by age/size, configurable conservative retention (initial proposed 7 days/50 MB pending measurement), separate PHP and access/operational categories, quota and low disk behavior, paginated filter/export/clear with confirmation. Outside docroot. No raw query, credentials, cookies, request bodies, student names or tokens. Optional client IP tracking opt-in only; verified proxy policy; do not call IP counts unique people. Preserve existing FTP file-by-file logs and diagnostic copy.

**P3.QA / gate:** deterministic 2xx/4xx/5xx/slow/aborted request fixture; counters correct, zero negative active requests, bytes semantics documented; restart retains logs but resets uptime; rotate concurrent and low disk; export redaction tested with fake secrets; UI distinguishes missing data from zero; 10k synthetic requests show bounded queue/memory and responsiveness. Android hidden UI stops polling, Windows tray remains active. Report device caveats.

### P6 — HTTP performance and protocol efficiency

**Dependency:** P3 accepted. This phase optimizes and verifies the functional P1/P2 engine; do not duplicate its baseline correctness.

| Task | Owner / paths | Output |
|---|---|---|
| P6.1 | Static agent, `engine/src/static_files/` | Streaming, validators/ranges and configurable cache policy |
| P6.2 | Protocol agent, `engine/src/http/` and approved backend tuning | Connection reuse, compression, budgets, optional supported protocol upgrades |
| P6.3 | Benchmark agent, `tools/bench-*` and fixtures | Reproducible baseline/comparison report |
| P6.QA | Reviewer | HTTP correctness, resource bounds, security/caching regression |

**P6.1:** GET/HEAD, appropriate MIME and nosniff, ETag/Last-Modified conditional 304, single byte range 206/416 + If-Range, safe Cache-Control. Static serving bypasses PHP. No private path exposure; invalidate correctly after FTP/GitHub/atomic replacement. Sensitive/dynamic pages no-store by default; no global caching of sessions.

**P6.2:** library-native timeouts, keep-alive, bounded connections/in-flight/queues; negotiate supported compression for suitable text (Gzip, optional Brotli subject to CPU cost); skip compressed binary/range/sensitive responses, Vary and representation-correct ETags. Avoid overheating Android. Evaluate IPv6 and HTTP/2 with supported TLS/config; HTTP/3/WebSocket and reverse proxy are optional scoped follow-ups, not required by core gate. PHP opcache/worker tuning only after profiling; shared PHP session locks may still serialize same-user traffic.

**P6.3 / gate:** same hardware/build/workload/warmup; static/PHP/mixed/slow requests at concurrency 1/4/16/32; p50/p95/p99, throughput, error rate, peak RSS, CPU, startup time. Stream synthetic 512 MB file without file-size RAM allocation; disconnect midstream; HEAD/304/Range invalid/open-ended and binary checksum; verify updated files not stale and secrets not cached; distinguish origin vs tunnel. Establish budgets from measured baseline, not speculative percentage improvements. Gate: correct results, demonstrable independent request concurrency, bounded resources, documented measurements and CI green.

## 5. Deferred phases — no implementation until P1, P2, P3, P6 pass

### P4 — Database support (deferred, first after core)

- **P4.1 runtime agent:** add SQLite/PDO on Android and test existing Windows drivers; test external MySQL/MariaDB connectors. Optional bundled MariaDB only after ABI/runtime/license, size/memory/storage/power and user approval. No reimplementation of SQL or mandatory new daemon.
- **P4.2 Rust DB agent:** `engine/src/database/` lifecycle, config/health, local socket/loopback-only, unique credentials via OS-protected storage, files outside webroot. No automatic migration of Gölkent JSON or live data.
- **P4.3/P4.4 UI agents:** platform management, create/test/export/restore, optional mature local-only admin interface disabled by default. Lead owns shared DTO.
- **P4.QA gate:** CRUD/PDO both OS, concurrent SQLite writers/busy retry, restart persistence, consistent backup/restore, unauthorized remote access rejected, disk full, version upgrade/rollback with dummy data.

### P5 — Multiple simultaneous websites (deferred, after P4)

- **P5.1 Rust configuration agent:** `engine/src/sites/` stable site IDs, versioned atomic configuration, host/port validation, migrate one current selected site without moving data. One listener with vhosts or explicit ports; unknown Host rejected, default only explicit.
- **P5.2 runtime agent:** fair per-site budget, distinct roots/sessions/logs/runtime settings, stop/restart isolated; map independent tunnels and DB settings. Same OS user is not secure tenancy for untrusted executable PHP.
- **P5.3/P5.4 UI agents:** website list, start/stop/edit, per-site URL/status/settings; preserve folder picker, FTP/GitHub target review.
- **P5.QA gate:** at least two concurrent sites, persisted profile, port conflict actionable, no cookie/session/data/log leakage, stop/crash A leaves B served, route/Host mismatch denied, resource measurements and exact old-data migration verification.

### P7 — Scheduling, backups and automation (deferred, last)

- **P7.1 scheduler agent:** `engine/src/scheduler/` versioned per-site opt-in jobs, timezone/DST, locks, missed-run/retry/backoff/cancellation policy and idempotency; Android scheduling compliant with power and storage rules, Windows service/task scheduler optional. No promised exact Android clock/survival after force-stop.
- **P7.2 backup agent:** `engine/src/backup/` reuse ZIP helpers, quiesce or consistent DB snapshot, atomic staging, checksums/manifests, quotas/retention and separate destination. Optional encrypted export after review, skip temporary/session/log data. Restore rehearsal before destructive automation.
- **P7.3 sync agent:** reuse FTP/GitHub reviewed staging logic, default read-only source, verify modified remote snapshot; explicit opt-in for scheduled deletion/overwrite; preserve protected records, no incomplete live site.
- **P7.4/P7.5 UI agents:** per-platform schedule, progress/notifications, history, cancel/retry and manual override.
- **P7.QA gate:** deterministic fake clock/network, disk full/interruption/resume, duplicate jobs, target mismatch, corrupted archive and staged restore reproducing known fixture, retention only owned files, no credential leakage, no unauthorized cloud service or new fees.

## 6. Test matrix and release gates

| Gate | Standard |
|---|---|
| Shared Rust | `cargo fmt --all -- --check`, `cargo test --workspace --locked`, `cargo clippy --workspace --all-targets --locked` with applicable target-specific exclusions documented; dependency/advisory review |
| Android | existing Gradle/NDK ABIs and packaged runtime checks; emulator test script; physical phone background and network tests explicitly separate |
| Windows | native Cargo build, portable packaging, CLI/desktop smoke, installer upgrade and partial/full fallback tests |
| Compatibility | legacy installed app coexistence fixture, Rust same-signature upgrade, PHP route and cookie behavior, selected site data and sync/backup/restore |
| Security | local-only default, unauthorized request denial, path/host/proxy/limits/redaction tests; no production secrets |
| Release | CI green, QA evidence and owner authorization; keep release tags/version unique; no publish marker before approval |

Use existing `.github/workflows/rust-engine.yml` and test tools rather than inventing a second pipeline. Advanced branch now has its own release channel, with test-only ordinary commits and explicit `[publish advanced]` release commits. Keep prior stable artifacts available; rollback means restore previous compatible signed version/build and verified data snapshot (Android downgrade may be restricted; prefer forward repair preserving user data). Do not delete compatibility fixtures/releases during branch cleanup. The retired Legacy tip 1639de30d8970d03ab515eb260ce3067bc7297c0 remains reachable through the advanced audit commit’s historical parent for this CI fixture; no Legacy source is merged into the active tree.

### Integration ledger (append per completed task)

| Date | Task | Agent/owner | Base SHA | Result SHA | Status | Evidence / tests / unresolved |
|---|---|---|---|---|---|---|
| 2026-12-17 | AUDIT | Lead + two review agents | 011f02f | This document commit | AUDITED | Read-only source review, no new runtime tests; requirements/gates defined |
| 2026-12-18 | P1.0 | Lead + Android/Windows spike agents | 686667c | 627d780 | REVIEW | Test-only Rust prototype; CI 67: initial Android-engine and FTP tests pass; Windows synthetic TCP reset and Android baseline diagnostic stop before real PHP probes. No Standard changes. |
| 2026-12-18 | P1.0 follow-up | Lead | 627d780 | baeb5a0 | REVIEW | Replaced faulty FastCGI crate with bounded fixed-fixture probe adapter; seven local probe tests pass; corrected Android baseline lookup; revised platform CI pending. |
| 2026-12-18 | P1.0 hygiene | Lead | baeb5a0 | This commit | REVIEW | Section 6 shared-Rust gate now enforced in CI (fmt check, clippy -D warnings, engine tests); fixed rustfmt drift and two probe clippy lints; six engine unit tests for `native_php` command building and `Server` stop. No runtime behaviour change. |
| 2026-12-18 | P1.0 Android probe fixes | Lead | 24f783c | 1cac9a5 | REVIEW | Probe-only fixes: `env` parsed `==` in nativeLibraryDir as an assignment (seed exec 127); PHP-FPM `error_log=/proc/self/fd/2` denied inside PRoot, now a private file. CI run 50339475927 all jobs green: Windows `php-cgi -b` and Android x86_64 emulator `php-fpm84` probes pass (Rust FastCGI client, POST, CLI→FPM session, site session, 4 requests on 2 workers, restart, group cleanup). x86_64 rootfs +5.16 MB compressed with php84-fpm. Not run: physical ARM64 device. RSS sampler only matches runner/PRoot names, so FPM worker memory is not yet counted. |
| 2026-12-18 | P1.1 + P1.2 engine | Lead + HTTP agent + PHP agent (separate worktrees) | e71716f | see branch | REVIEW | Engine library only, runners/apps unchanged (still PHP CLI). `routes.rs` ports router.php (blocked paths, rewrites, index, canonical containment, MIME map), checked against real router.php on 24 URLs. `http/` hyper HTTP/1 listener: streamed static files, connection limit, header timeout, graceful drain, `X-Android-Web-Server`, `[AWS]` log lines; 413/502/504 mapping. `php/` FastCGI client + bounded pool + worker supervision (own process group on Unix). Linux: 56 engine tests incl. real php-cgi and php-fpm8.3 suites and Rust HTTP→php-cgi end-to-end (session, POST rewrite, Set-Cookie, 302, blocked data/). Deliberate differences: `/_android_server_check` answered by Rust (listener up, not PHP health); non-GET/HEAD to static files now 405. Deferred to P6.1: 304/Range. Not yet verified: Windows build/run (CI pending), Android php-fpm84 via engine, Windows Job Object cleanup and PHP_FCGI_CHILDREN behaviour (P1.4). |
| 2026-12-18 | P1.3 + P1.4 adapters | Lead + Android agent + Windows agent (separate worktrees) | 8a2ef6d | 756cd64 | REVIEW | Engine is now the default in both apps; old `php -S` kept as fallback (Android prefs `server/legacyPhpServer`, auto when php-fpm84 missing; Windows `--legacy`/`RWS_LEGACY_PHP=1`). Android: rootfs ships php84-fpm, one-time staged runtime upgrade for old installs (sessions + cloudflared kept), runner `--engine` mode, ready on `AWS_RUST_HTTP=ready`. Found in CI: php-fpm calls setsid() and escaped the Java group kill; fixed with FPM pid file checked against /proc cmdline (Java + runner). Windows: 4 single-process php-cgi.exe workers on private loopback ports, PHP_FCGI_MAX_REQUESTS=0 (lone php-cgi exits at the limit), runner in KILL_ON_JOB_CLOSE Job Object. CI run 50348822130 all green: Windows engine smoke incl. worker cleanup on stop/kill + legacy smoke + installer/partial update; Android emulator smoke on engine (static/HEAD/blocked paths, portal login POST ~195 ms vs ~230 ms before, Stable/Advanced side by side, external folder). Not verified: physical ARM64 phone (Vivo screen-off/background), runtime upgrade from a real older install, Windows LAN firewall prompt (program changed to runner exe), p50/p95/RSS baseline comparison. |
| 2026-12-18 | P2.1–P2.4 (FROZEN) | Lead + engine/Android/Windows agents | 69e363c | cdf4b88 | IN PROGRESS | Owner froze Advanced development here. Done: runner state/exit contract (`engine/src/status.rs`), supervisor with backoff + budget (5/5 min) and hung-worker probe, HTTP hardening (414/431, TRACE/CONNECT 405, idle/stall timeouts, security headers, forwarded-header stripping, per-IP cap), Android states/retry/opt-in boot start, Windows watchdog/states/LAN warning, per-version release notes files. Evidence: 92 local tests incl. real php-cgi/php-fpm crash recovery; CI run on be8b57a: Android emulator (incl. FPM kill recovery) green, Windows failed one timing-only test fixed in cdf4b88 (CI result pending at freeze). Resume: check CI for cdf4b88, then P2.QA real-device + Cloudflare Access checks, add release-notes/advanced/0.3.0.md, bump rust-release-version.txt to 0.3.0 and commit with [publish advanced]. Field note: 0.2.0 runs on owner's phone; tunnel 502 was Cloudflare route pointing to 8080 instead of Advanced's 8090. |
| 2026-12-18 | Out-of-order perf work S1–S8 (= P6.1–P6.3 scope) | Other AI model + integrator (tracked in `docs/SERVER_SPEEDUP_AUDIT.md`) | 7a8359f | 65a2c2f … 13a6d76 | REVIEW | Not in this roadmap's order (P6 before P3). Gzip/Brotli, ETag/304, ranges/HEAD, FastCGI streaming + admission limits, OPcache, storage path cleanup, Eco/Balanced/Performance profiles (Android). CI runs 50381691524 and 50382165879 all five jobs green. Windows fixed-baseline A/B: 64–65% fewer bytes on synthetic mixed workload, but local p95 latency higher (14.6→17.3 ms at c=1; 14.9→26.7 ms at c=4). No internet or Vivo measurement. No independent P6.QA. |
| 2026-12-18 | Advanced 0.2.1–0.2.3 releases | Lead / other AI model | f5b9e2f | 59ad738, 0b18575, 7a8359f | REVIEW | 0.2.1 prefers port 8080, falls back to 8090. 0.2.2 OPcache, path resolution off network thread, 2 runtime threads on Android. 0.2.3 Android tunnel recovery after origin/network failure, optional wake lock, persistent diagnostics (P2.3 scope). Physical-device behavior not tested. |
| 2026-12-19 | Advanced 0.2.4–0.2.6 releases | Other AI model | 13a6d76 | 6c32521 (0f12cef docs) | REVIEW | 0.2.4 draft failed strict rustfmt; 0.2.5 failed Windows: php-cgi 0xc0000005 on worker restart (shared OPcache segment). 0.2.6 gives each worker a unique `opcache.cache_id` + 48 MB; CI green, release published 00:26. Windows restart crash is fixed only as far as that CI run shows; no long-run soak. |
| 2026-12-19 | Ledger reconciliation | Lead | 0f12cef | this commit | DOCS ONLY | Roadmap doc was two days of work behind the branch. Remaining P2.QA items with NO evidence: physical Vivo screen-off/background and boot-start; Cloudflare Access approved-identity and anonymous-denial test with dummy site; low disk and revoked-storage recovery; port-collision and slow-client/queue saturation under load on device; Windows tray/login restart test; update preservation/rollback check. Security reviewer sign-off not recorded. P2 gate therefore NOT passed. Release numbering is 0.2.x; the planned 0.3.0 bump is still unused and should wait for P2 gate. |
| 2026-12-19 | P2.QA CI-scriptable items | Lead | da79e18 | 840d73a | REVIEW | Added `site_folder_vanishing_is_survived_and_recovers` (site folder removed while running: no panic, no host-path leak, health endpoint stays up, recovers when folder returns) and a 10-cycle Windows start/stop soak in `tools/rust-windows-smoke.py` (each cycle: READY, 4 workers, exit 0, no orphan worker, port closed). CI run 50398838768: windows, android-engine, ftp-transfer, release-plan green; android-app (emulator) also green; publish skipped (no release). Already covered by earlier tests, not re-added: port collision, slow-header/idle/non-reading clients, per-IP cap, PHP admission overload, 413, spoofed forwarded headers, worker crash recovery. Still no automated test for low disk. Soak is 10 cycles, not a long soak. |
| 2026-12-19 | Site A/B (`tools/site_speedtest.py`) | Lead | 840d73a | this commit | EVIDENCE | Owner's real site code, loopback, Linux sandbox, synthetic login session. See chat report; private-page compression is intentionally off, so page sizes were unchanged. |

#### P2.QA manual checklist (owner, real phone + Cloudflare) — record results in the ledger

Phone (Vivo, Advanced app, synthetic site only): 1) start server, lock screen 30 min, open site from another device through the tunnel; 2) kill the app from recents, check state/restart behaviour; 3) enable boot start, reboot, confirm server returns only if enabled and tunnel stays opt-in; 4) revoke storage permission while running, confirm a clear message and no crash loop, grant again and confirm recovery; 5) airplane mode 2 min, confirm tunnel reconnects; 6) update from the previous Advanced build, confirm site, sessions and settings kept.
Cloudflare (dummy site, never student data): 7) approved identity opens the page; 8) anonymous/incognito request is denied by Access; 9) direct hit on origin port from another LAN device fails unless LAN is opted in; 10) route points at one address on port 8080.
Windows: 11) tray start/stop, launch at login, kill php-cgi and confirm recovery within budget, stop stays stopped.
Gate: P2 closes when items 1–11 have dated evidence, a reviewer signs off, and the ledger shows no open P2.QA item.
| 2026-12-19 | P3.1 telemetry core (out of order, owner-authorized) | Lead | 279acab | this commit | IN PROGRESS | `engine/src/telemetry/`: lock-free counters (status class, route kind, aborted, slow >=1 s, body bytes handed to hyper = after compression, not TCP-confirmed), RAII active-request guard (cannot go negative), fixed-bucket latency histogram, 60 s rolling p50/p95 (bucket upper bounds), versioned JSON snapshot (schema 1) with `null` = no data. Wired into `http::handle` and `BodyMeasurement`; `serve_listener_with_telemetry` is the public entry. No request path/query/cookie/IP stored. Tests: 4 unit (incl. 10k concurrent synthetic requests, bounded memory by construction) + fixed 8-request HTTP fixture. NOT done: control endpoint/IPC (lead must freeze transport; security-sensitive), worker utilization, restart reasons, log files (P3.2), Android/Windows UI (P3.3/P3.4), RSS measurement under 10k real requests, CI results. |

Status vocabulary: NOT STARTED, IN PROGRESS, BLOCKED, REVIEW, VERIFIED, DEFERRED. Update only with actual evidence. Add new discoveries to the relevant phase and ledger rather than creating competing plans. The independent Advanced edition starts at 0.1.0 and now runs on the Rust engine (0.2.x). Next action: **close P2.QA** (list in the 2026-12-19 ledger row), then P3. Treat `docs/SERVER_SPEEDUP_AUDIT.md` as the detailed record of the early P6 work, not a competing plan. The P1.0 evidence section below is historical.

#### P1.0 feasibility evidence (2026-12-18)

- **Scope:** Advanced only, ordinary test commit; no `[publish advanced]` marker or version bump. Existing server still uses PHP CLI. The Standard branch and released apps are excluded from implementation; existing read-only coexistence fixtures remain regression checks. No site data, FTP/Cloudflare credentials, settings or updater behavior changed.
- **Candidate:** standalone, unpublished `p1-fastcgi-probe` workspace package, not linked into either production runner. Exact pins: Tokio 1.54.2 (MIT, declared MSRV 1.85), Hyper 1.13.1 (MIT, 1.63), hyper-util 0.1.22 (MIT, 1.85), http-body-util 0.1.5 (MIT, 1.61), fastcgi-client 0.12.0 (Apache-2.0, edition 2024, MSRV not declared). Lockfile transitive licenses reviewed; permissive MIT/Apache-2.0/Unlicense/Unicode terms. Built using Rust 1.100.1; effective minimum toolchain not yet tested. RustSec advisory-db snapshot `d1dd20eee77ca1ca60ed63d7bc9c0d1db691e284`: manual comparison of locked crate versions with non-withdrawn advisories found all listed affected ranges avoided; not a guarantee or substitute for continuous audit before shipping.
- **Critical library limitation:** fastcgi-client 0.12.0's public streaming examples import its private `response::Content` and `io` modules; they are inaccessible to downstream consumers as published. Its buffered API does work and is acceptable for the tiny synthetic fixture with timeout and 128 KiB transport cap. It is **not approved as a production streaming PHP adapter**. Run 67 subsequently failed the Windows synthetic TCP test with WSAECONNRESET (10054). Source inspection showed the library sends two empty STDIN records for an empty request (also present in 0.11.1). The Windows reset is consistent with unread surplus bytes when the responder closes. The revised spike removes this dependency and sends exactly one terminator. P1.2 must select a maintained corrected version or a small independently tested, bounded FastCGI record adapter; do not copy the fixed-fixture probe into the live server. Choose after platform results; no fallback to public PHP development server.
- **Lead tests:** three Rust tests passed locally (fixture path/loopback restrictions, Windows path with spaces, Hyper HTTP -> synthetic FastCGI TCP). Unix mock test was blocked by local execution sandbox's Unix socket permission and must run on CI. `cargo check --locked -p p1-fastcgi-probe` passed for Android arm64/x86_64 and Windows x64 targets. These checks are not linking or real PHP runtime tests. Rust source uses single ephemeral loopback listener, fixed GET fixture, strict expected status/content/body and deadline; do not expose it publicly.
- **Windows agent:** `tools/p1-windows-fastcgi.py` tests the actual portable PHP 8.4 CGI executable, configured extensions and SQLite, two owned loopback workers, headers and status, duplicate cookies, independent sessions and session continuity across worker replacement, multipart uploads, process ownership and cleanup, latency/RSS/runtime size. Python self-test 4/4 passed; actual Windows CI pending.
- **Android agent:** `tools/p1-android-runtime.sh` adds only php84-fpm to the exact x86_64 debug runtime and measures compressed delta; restoration is automatic even on failed ordinary CI runs. `tools/p1-android-fastcgi.py` verifies an app-private 0600 Unix socket, Rust runner/PRoot/FPM (two workers), CLI-to-FPM synthetic session continuity, POST, host/guest paths, restart sessions, process group teardown, RSS/CPU/startup. Python self-test and shell syntax passed; actual emulator CI pending. Rust probe is packaged only in test APK as an extracted native executable, which mirrors current runner packaging. No candidate runtime or test executable enters a signed release. ARM64 native link check is in CI; ARM64 FPM runtime size and physical-device execution remain unverified.
- **Constraints for implementation:** Android socket host pathname must fit `sun_path` (108 bytes); guest paths map to /site, actual socket owned by non-root app UID. Tested debug run-as does not prove production service SELinux/lifecycle or physical device behavior. P1.3 must stage a runtime upgrade safely, preserve /tmp/sessions and external site paths, and verify foreground start/stop. Windows should use a Job Object or tested equivalent, bounded worker ownership and loopback only. No app-level behavior change until gate accepted.
- **Initial CI:** run [67](https://github.com/topgun1111/android-web-server/actions/runs/50313065004) Android-engine and FTP transfer jobs passed; Windows synthetic TCP test failed (see above). Android FPM candidate and both NDK-linked binaries built; existing Android smoke tests passed, including site login, external storage, settings controls, coexistence and offline tunnel client. The new probe stopped at a diagnostic process lookup (no FPM launch); byte-exact original rootfs restoration succeeded. The revised probe identifies the runner by Advanced UID and tolerant process name; if no unique baseline can be measured, logs this as unavailable and continues into FPM functional tests. FPM RAM must still be measured and CLI baseline recorded or repeated before performance claims. Measured x86_64 compressed rootfs 19,972,104 -> 25,135,615 bytes (+5,163,511 bytes, ~4.92 MiB); not a release APK size or ARM64 estimate.
- **Revised spike:** Hyper/Tokio pins retained; eliminated the problematic FastCGI dependency. A small FastCGI v1 fixture-only adapter bounds wire response to 128 KiB, checks version/request ID/types, verifies END_REQUEST status and caps time. Tests check exact empty STDIN terminator, variable-length encoding, truncated records, oversize responses, wrong request ID and PHP 8.4 END_REQUEST without empty STDOUT. Six local tests passed; Unix mock needs CI. No production implementation approved.
- **Next evidence:** Actions jobs `windows`, `android-engine`, `android-app` on this test commit; record real platform results, measured sizes/RSS and any failures in this ledger. P1.1–P1.4 and P1.QA remain NOT STARTED. P2, P3, P6 remain NOT STARTED; P4/P5/P7 remain DEFERRED.

References: [Hyper](https://docs.rs/hyper/1.13.1/hyper/), [Tokio](https://docs.rs/tokio/1.54.2/tokio/), [FastCGI client](https://docs.rs/fastcgi-client/0.12.0/fastcgi_client/), [RustSec](https://github.com/RustSec/advisory-db), [PHP CGI options](https://www.php.net/manual/en/features.commandline.options.php), [PHP-FPM configuration](https://www.php.net/manual/en/install.fpm.configuration.php), [PRoot](https://proot-me.github.io/), [Windows Job Object](https://learn.microsoft.com/en-us/windows/win32/api/winnt/ns-winnt-jobobject_basic_limit_information).
