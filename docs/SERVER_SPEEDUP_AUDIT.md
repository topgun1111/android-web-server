# Rust Server Advanced — server speedup audit and continuation checkpoint

**Last checkpoint:** 2026-12-18 (Europe/Istanbul).
**Repository:** topgun1111/android-web-server, branch `rust-server-advanced`.
**Baseline:** 7a8359f98c09fab9f049424bb1a719ad1d488cc0 (Advanced 0.2.3 reliability work).
**Release gate:** DO NOT publish or request user installation until all seven phases and integrated tests pass. No intermediate APKs requested. Standard and Legacy must remain untouched. Do not modify Cloudflare transport or the separate Gölkent website. Do not cache authenticated school/student data publicly.

## Goal and measurements

Accelerate page delivery from an Android host (e.g. Vivo X Fold 5) and Windows host, especially across a Cloudflare tunnel over 20 Mbit/s home fibre upload via Wi-Fi. 20 Mbit/s is at most 2.5 MB/s before overhead. Latency, PHP execution, file I/O and tunnel reliability are separate from throughput. Local and production tunnel timing must not be conflated. A 502/1033 error is not a speed benchmark.

Record median, p95 and p99 time to response headers and complete body, transferred bytes, PHP timings, concurrent requests, error rate, memory/resource bounds. Use synthetic fixtures only; no credentials/student data in logs. No claims of measured speed gains until comparative measurements exist.

## Phase tracker

Legend: I = implementation staged, V = verified by execution, P = pending. A phase cannot be marked complete until tests pass.

| Phase | Scope | Implementation | Verification |
|---|---|---|---|
| S1 | Timing, metrics, benchmark | I | V — controlled baseline comparison and Android benchmark passed; latency trade-off noted |
| S2 | Safe gzip/Brotli compression | I | V — engine and both packaged runtime checks passed |
| S3 | Conditional caching | I | V — engine and both packaged runtime checks passed |
| S4 | PHP OPcache and worker settings | I | V — real Windows CGI and Android FPM assertions passed |
| S5 | File/storage path optimization | I | V — emulator shared and private storage benchmarks passed |
| S6 | FastCGI streaming, backpressure and memory limits | I | V — engine and packaged runtime tests passed |
| S7 | HTTP byte ranges and HEAD | I | V — engine and both packaged runtime checks passed |
| S8 | Optional Eco/Balanced/Performance profiles | I | V — Android UI, restart semantics and FPM runtime passed |

### S1 — benchmark and telemetry

Files: engine/src/http/mod.rs, tools/bench_http.py, tools/smoke.py, tools/rust-windows-smoke.py.
Track route/header/total time, body bytes emitted, completion and admission. Sample static requests 1/16, all PHP requests; no raw URLs or credentials in new telemetry. Benchmark synthetic CSS, private and explicitly public PHP and PDF; concurrency 1/4/16, p50/p95/p99 and theoretical 20 Mbit/s transfer. Verify values and response integrity. Compare baseline versus candidate under equivalent conditions; collect results, don't claim a percentage without evidence.

### S2 — compression

Files: engine/src/http/compression.rs, static_files.rs, mod.rs, Cargo.toml and Cargo.lock.
Bounded static gzip/Brotli, negotiate Accept-Encoding and Vary, CPU admission limit, threshold and 128 KiB bounded input; never recompress already compressed media. PHP compress only explicitly public, anonymous, eligible textual content, with cookie/auth/CF Access, query and private route defenses; never compress authenticated or sensitive responses. Review duplicate Cache-Control headers and no-transform handling before release. Verify quality values, identity fallback, byte integrity, length, HEAD, range and private PHP bypass.

### S3 — caching

Files: engine/src/http/static_files.rs, mod.rs.
Conditional ETag and Last-Modified, 304 responses for safe static assets; private revalidation, no public cache for school data; private PHP default no-store. Test If-None-Match precedence, If-Modified-Since, header consistency across encodings, and changes to files. No blanket Cloudflare caching rule; authorization remains intact.

### S4 — PHP execution

Files: android-runner/src/engine_mode.rs, app/src/main/java/dev/localweb/server/{RuntimeFiles,WebService,PerformanceProfile,MainActivity}.java, tools/runtime.sh, windows/rust-web-server.ini.
OPcache timestamp revalidation, JIT disabled, safe realpath cache, FPM startup probe confirms actual OPcache. Profile-based workers and memory. Verify actual runtime extension and status, file edits reflect promptly, repeated PHP requests, restart and PHP errors. Windows PHP-CGI OPcache must be checked independently; do not assume same cache behavior as FPM.

### S5 — storage

Files: engine/src/routes.rs, config.rs and existing shared folder smoke.
Canonicalize root once per listener; reuse target metadata; preserve per-target canonicalization and traversal/symlink containment; avoid blocking spawn on health route. Preserve direct shared storage, no forced migration or data deletion. Test both private and shared storage, file edits, containment, concurrency. Benchmark actual shared-storage versus app-private storage on emulator; physical Vivo I/O remains unmeasured unless device access becomes available. If storage is still a bottleneck, propose optional internal staging/caching only without breaking direct editing or FTP sync semantics.

### S6 — PHP streaming and memory

Files: engine/src/php/{mod,fastcgi,pool}.rs, engine/src/http/mod.rs, config.rs, windows/src/main.rs, engine/tests/end_to_end.rs.
Production FastCGI streams bounded records with backpressure; keep worker lease and permits until completion; abort on cancellation, enforce deadline and size limits; drain HEAD/204/304; preserve header semantics. Admission limits: 32 pending PHP requests and 128 MiB queued request-body budget; overload returns 503 with Retry-After. Private PHP remains streamed rather than buffered; opted-in public compression limited to bounded sample. Tests: large body, cancellation, malformed records, timeouts, concurrent requests, pool recovery, content-length and chunked integrity, POST and HEAD, Windows backend path. Verify no deadlock or leaked worker.

### S7 — ranges

Files: engine/src/http/static_files.rs and tests.
Single byte ranges, 206, 416, suffix/open-ended, If-Range, HEAD, accurate Content-Range and length. Streaming bounded reads and no compression of partial bodies. Verify invalid and multi-range behavior, empty files, PDF/video seeking and conditional precedence.

### S8 — profiles (included)

Eco: 2 Tokio workers / 2 PHP workers / 64 MiB OPcache; Balanced default: 2 / 4 / 128 MiB; Performance: 4 / 6 / 128 MiB. Device-local option applied on explicit stop/start. Host Java smoke passed; Android UI and FPM runtime tests pending. Windows conservative settings, not an identical profile picker. Avoid increasing heat/battery consumption by default.

## Checkpoint log (append-only)

- 2026-12-18: Three implementation agents completed code handoffs (static/compression, streaming/Windows PHP, Android PHP/profile); integrator implemented telemetry, admission, storage, benchmark/integration. All phases have code, not proof of successful execution yet.
- Local checks passed: host Java profile smoke, bash syntax, Python byte compilation, git diff --check. No Rust toolchain, Android SDK or PHP runtime in local execution environment; real compilation and emulated runtime verification must occur in GitHub Actions.
- Prior base release 0.2.3 workflow run 50376992388: initial checkout networking failure; retry engine and Windows jobs succeeded, Android runtime.sh network exit 7; no successful full publication established.
- This checkpoint is deliberately NON-PUBLISHING. Candidate changes must be saved alongside this file, not merely described. The workflow marker [perf verify] enables formatting patch output and skips unrelated P1 feasibility probes; normal release gate remains intact.
- Pending: check compile/format and lockfile first, then actual Windows and Android smoke, benchmark comparison, storage comparison, private response/OPcache regression review, signed release packaging and updater verification.

## Resume instructions (for next agent/chat)

1. Read this file and git history on rust-server-advanced; inspect current branch head and CI runs before editing. Never restart all seven phases from scratch.
2. Resume first failed or unverified check. Inspect specific job logs; for transient infrastructure failures rerun only failed jobs, not successful checks. Do not label missing tooling or flaky downloads as successful tests. Verify Cargo.lock with --locked; use emitted formatting patch or cargo fmt if available.
3. Review S2 safety (all Cache-Control values, no-transform, sensitive routes), S3 validators, S5 shared-storage comparison, S6 stream lease/cancellation and HEAD semantics. Complete any needed fixes.
4. Run cargo fmt --all --check, cargo test --workspace --locked, release-mode builds, packaged Windows smoke incl. desktop/LAN/legacy compatibility, Android emulator smoke incl. actual OPcache probe, profile selection/restart, foreground and shared-storage checks. Verify benchmark output and all response-integrity assertions; compare baseline on equivalent fixtures. Report physical Vivo limitations honestly.
5. Append timestamp, commit SHA, workflow/job IDs, test results, remaining gaps and next action to this audit after each meaningful implementation/test checkpoint and before usage/time runs low. Commit audit-only updates separately (docs ignored by push CI), implementation changes with audit updates together. Keep non-publishing commit messages until gates pass. Parallel agents may own disjoint paths; integrator owns final release and audit.
6. Once all acceptance tests pass, bump Advanced version (candidate 0.2.4 if not already used), update release notes, trigger controlled Advanced publication with [publish advanced]; verify actual signed APK, Windows installer/portable and partial update assets, correct version/branch, published release, no changes to Standard. If any gate fails, keep release unpublished and record failure.
7. User should get one final ready-to-install release only, not intermediate builds. If CI or quota prevents completion, leave checkpoint and explicitly state not ready.

## Next action

Push this implementation checkpoint and audit without release marker to Advanced; retrieve exact commit and CI run IDs; append verification state as evidence arrives.

### Remote checkpoint (2026-12-18)

- Implementation commit: `65a2c2ffcaac53fcbca48800ad1b74192bcfb562` — successfully pushed to Advanced.
- Verification workflow: [run 50381010199](https://github.com/topgun1111/android-web-server/actions/runs/50381010199), queued at checkpoint. No release requested.
- Resume by reading that run’s jobs and logs. Fix the first real failure, record evidence in this file, and continue from the existing implementation. All source changes are preserved remotely; no user download or testing is required now.

### Integration checkpoint — first CI findings

- Run 50381010199 Windows job 155433595364: Cargo --locked workspace tests passed (86 executed), release-mode Windows engine compiled; portable packaging and compatibility checks passed up to the first live HTTP startup. Runtime smoke failed because a one-second connection timeout escaped the readiness retry loop (READY logged ~1.15 seconds after STARTING). Fixed the harness to retry TimeoutError/URLError with a bounded 20-second startup deadline, rather than treating timeout as success. Added a real PHP-CGI OPcache status assertion.
- Linux/android-engine job 155433435344: formatting succeeded after workflow canonical formatting step, then Clippy failed on eight warnings (one is_multiple_of and seven ok-expect). Applied the canonical Rust formatting patch emitted by CI and corrected the eight warnings. Rerun still required.
- S2: inspect all Cache-Control headers and refuse malformed/contradictory values; added regression test for multiple fields containing private/no-store/no-cache/no-transform. S5: emulator smoke now executes identical benchmark fixtures in both shared and app-private storage, preserving direct edits.
- Android app job 155433595096 still executing runtime preparation when checked. FTP and release-plan completed successfully; no release requested. Local Python compile and diff whitespace checks passed after fixes.
- Next: push non-publishing second checkpoint, inspect new run, fix any real runtime or lint issue, compare benchmark results with baseline. Windows real HTTP benchmark and Android app/emulator verification remain unverified.
- Second implementation checkpoint: `2e5c095f83c289f1b4e1f242feab797004c8c0ff` pushed successfully. [Verification run 50381691524](https://github.com/topgun1111/android-web-server/actions/runs/50381691524) queued at checkpoint. Use this run for current code; the first run is historical evidence only. No publication marker.


### Third integration checkpoint — comparative benchmark and profile acceptance

- Run 50381691524 android-engine job 155435892269 completed SUCCESS: Cargo fmt, Clippy -D warnings, locked Rust engine/runner/P1 tests (105 executed across the Linux job), and both Android ARM64/x86_64 cross-checks passed. FTP and release-plan jobs succeeded. Android runtime preparation also passed in this run and reached native runner build. Windows packaging smoke still executing at checkpoint.
- S1: Added baseline-compatible benchmark mode and tools/compare_speedup.py. On the same Windows CI machine, compile the fixed baseline, run against the same disposable PHP binary distribution and synthetic workload (using each build's own ini), compare mixed workloads at concurrency 1/4/16, p95 and wire bytes. Candidate remains strictly checked; baseline can serve full PDF when Range is unsupported or send uncompressed text. The added baseline harness passed a synthetic local Python HTTP-server integrity test and Python syntax checks; actual Rust A/B comparison not yet run. This is loopback evidence; transfer time on 20 Mbit/s is theoretical and internet/Vivo measurements remain unavailable.
- S8: Added emulator UI smoke for default Balanced, Eco (2 workers/64 MiB OPcache), changing to Performance while running without restart, restart applying Performance (6 workers/128 MiB), and resetting to Balanced. This checks actual FPM config and PHP ini values. Pending emulator verification.
- Candidate remains 0.2.3 development branch; no release version bumped or published. Claude or any other agent should use the latest checkpoint CI and consult older run logs for failures/results, not rebuild already validated logic unnecessarily.
- Third implementation checkpoint: `9b177f040146001d49ebe1b6cdd92adee9e968fb` pushed successfully. [Verification run 50382165879](https://github.com/topgun1111/android-web-server/actions/runs/50382165879) queued. This run contains the baseline comparison and profile acceptance. The immediately preceding run 50381691524 remains useful for diagnosing packaged Windows and Android tests, but only the latest code should be considered release candidate.

### Actual Windows benchmark evidence (run 50381691524, job 155436009029)

- All 87 Windows Rust workspace tests passed and packaged runtime reached READY. The real PHP-CGI OPcache assertion passed (the benchmark follows it), as did private PHP non-compression, explicit-public PHP gzip and cookie bypass, 304 revalidation, range 206/416, HEAD and response-integrity checks.
- Synthetic CSS 94,500 -> 932 bytes (99.01% reduction); at 20 Mbps theoretical payload-only time 37.8 -> 0.37 ms. Public PHP fixture 60,000 -> 440 bytes. These are intentionally repetitive test fixtures, not production website compression ratios.
- 24 mixed requests at each concurrency:

| Concurrency | Header p50 / p95 ms | Total p50 / p95 / p99 ms | Requests/s | Bytes |
|---|---|---|---|---|
| 1 | 14.86 / 16.16 | 15.13 / 17.20 / 17.47 | 71.98 | 2,355,744 |
| 4 | 2.38 / 22.03 | 3.08 / 22.04 / 22.91 | 654.08 | 2,355,744 |
| 16 | 4.55 / 16.28 | 5.22 / 20.72 / 21.14 | 647.19 | 2,355,744 |

- Observed from live CI logs before the job finished. Windows LAN, legacy mode, desktop and shutdown assertions must still be confirmed from final job conclusion. Latest run 50382165879 adds fixed-baseline measurement. Do not claim the CSS savings translate directly to page-load gains.
- Update: Windows job 155436009029 subsequently completed SUCCESS, including packaged default/LAN/legacy/desktop checks. Actual fixed-baseline comparison and final publication packaging still pending on the third run; Android emulator remains the other blocker.

- Latest status on 2026-12-18: third run 50382165879 Android-engine/FTP/release-plan GREEN; its Windows and Android jobs are still running. Second run 50381691524 Windows GREEN, Android emulator running. Resume by checking these jobs; if no failures, wait for third run comparison and profile checks, then perform release gates. No intermediate download.


### Verification complete — 2026-12-18

- Both [second run 50381691524](https://github.com/topgun1111/android-web-server/actions/runs/50381691524) and [third run 50382165879](https://github.com/topgun1111/android-web-server/actions/runs/50382165879) ended with all five verification jobs SUCCESS (Android engine, Android app/emulator, Windows, FTP, release-plan). Publish skipped intentionally; no new release. Third run: Windows job 155437709301, Android job 155437709192.
- Windows fixed-baseline comparison (48 mixed requests per concurrency): bytes 13,384,768 -> 4,711,488 (64.8% less) at 1 and 4 connections; 13,384,768 -> 4,805,056 (64.1% less) at 16. At 20 Mbps the theoretical aggregate 13.38 MB vs 4.71 MB payload transmission is 5.35 vs 1.88 seconds, excluding overhead. Local p95 total latency actually increased: 14.58 -> 17.25 ms (1), 14.86 -> 26.74 ms (4), 14.61 -> 21.08 ms (16). Local throughput also decreased in this run. Report this trade-off honestly; no blanket speedup claim. Investigate/replicate if low local latency is critical; no actual internet/Vivo test performed.
- Android emulator shared/app-private mixed workload p95 total (ms): 48.32/45.72 (1), 52.10/21.14 (4), 65.15/60.37 (16). Storage comparisons are emulator-only and workload/cache dependent. Compression and byte-range integrity checks passed in both.
- Android profile selector, restart-only behavior and effective FPM settings passed. All seven core verification phases plus S8 now have executed test evidence. Final release-only installer/APK signing, delta asset/publication checks remain. User's most recent request was a status check; do not automatically publish in response to a status check. Resume release gates when continuing implementation, preserve Advanced-only scope.

### Release checkpoint — 0.2.4

User authorized completion and publication. Release notes committed at 3ca7a1a292989c416dd4025c4ef2f39a30d4f2ec; version bumped to 0.2.4 and publication workflow triggered by 13a6d76e1486869b69d014735ff1e452b9bde949. Release remains unpublished until the workflow verifies signed Android ARM64 APK, Windows installer/portable, update manifests/deltas and all dependent tests. Do not publish manually if a check fails.

- Release run 50384655261 for 0.2.4 created its draft but failed strict rustfmt on three test-only formatting differences. Staging had formatted automatically before checking. Applied the exact CI formatting to http/tests.rs, php/fastcgi.rs and php/pool.rs. No logic changes. Draft 0.2.4 remains unpublished. To avoid targeting an incompatible existing draft, initiated 0.2.5 release at 4350fad53a095b5ec630e6398d4728f6484a5a70. Keep all release gates intact.

- Replacement release run [50384810330](https://github.com/topgun1111/android-web-server/actions/runs/50384810330): strict rustfmt, Clippy, Android-engine tests/cross-checks and FTP GREEN. Windows job 155447057320 passed real HTTP benchmark and LAN route checks, but failed during a subsequent worker restart: php-cgi exited before ready (0xc0000005; connection reset). Earlier packaged smoke runs passed. Android emulator still in progress. Attempt to rerun Windows rejected while workflow active (403); retry only failed jobs when run completes, inspect recurrence before publishing. Do not dismiss the access violation as proven network noise.

### Release fix — 0.2.6 (2026-12-19, Claude)

- Root cause of run 50384810330 Windows failure: on the third runner start in the smoke test, a fresh php-cgi crashed with 0xc0000005 before ready. Windows OPcache shares one named memory segment between all php-cgi processes with the same `opcache.cache_id`; a new process re-attaching to a segment left by the previous worker set can crash. Fix in `windows/src/main.rs`: each spawned worker gets a unique `opcache.cache_id` (runner pid + counter) and `opcache.memory_consumption=48`, so nothing is shared or re-attached. OPcache stays enabled per worker (smoke still asserts `enabled`).
- Also fixed two test helpers (android-runner and windows runner) that sent HTTP/1.1 and could not read chunked streamed PHP bodies; they now use HTTP/1.0. These real-PHP tests are skipped in CI (no php-fpm/php-cgi on Linux runners) and failed only where PHP is installed. Local: 108 workspace tests pass with real php-cgi and php-fpm8.3, fmt and Clippy clean.
- Drafts 0.2.4/0.2.5 remain unpublished (their drafts target older commits); release continues as 0.2.6.
- 0.2.6 release run 50390213675: all six jobs SUCCESS (android-engine, android-app emulator, windows incl. repeated restarts with per-worker OPcache, ftp-transfer, release-plan, publish). rust-advanced-v0.2.6 published. Remaining open: physical Vivo background/tunnel stability and real internet latency, not measurable in CI.
