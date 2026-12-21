# ESL Game Website — PC Primary / Android Standby Audit

Date: 2026-12-21 | Status: DESIGN ONLY — no implementation, billing activation, DNS/tunnel change or deployment yet.
Target: `rust-server-advanced` in `topgun1111/android-web-server`; companion source: `topgun1111/Ai-Games` (private, main). Rust server reviewed at 6caa0d58929bdf6115d9752242e8402b9a1e6ef9. Ai-Games reviewed at 4a6a95e. Separate from the server speedup audit and the earlier P7.3 remote sync item; reuse their components, not their completion claims.

## 1. Goal, scope and assumptions

PC is the normal production origin. Android is a warm standby running the same verified ESL game build; visitors use one stable HTTPS address and do not change URLs when either device fails. On PC recovery, verify the PC and return traffic to it automatically. No accounts, persistent scores, database, student data, multiplayer, sessions or server-side game state. Browser-local/in-memory game progress is not mirrored; an interrupted HTTP request may retry, and a reload can reset unsaved progress. No claim of zero downtime.

**Security boundary:** this is ONLY the public, stateless ESL game site. Never synchronize the existing school/parent portal, entire htdocs, student records, PHP session files, SQLite, FTP credentials, Cloudflare tokens, app settings or logs. Use a dedicated game document root and preferably a separate public hostname such as games.ufukvatan.com.tr (proposed, not created). The existing /game/ URL can be mapped separately after testing, not by making the entire domain or school portal public. Do not alter the existing site's Cloudflare Access protections.

## 2. Repository baseline

| Area | Current state and gap |
|---|---|
| Android origin | `WebService.java` foreground service with local readiness, process recovery and optional CPU wake lock. `TunnelManager.java` has connector/origin readiness and retries on network/DNS change. `BootReceiver` starts local only; internet is opt-in; service does not silently restart after process kill. |
| Windows origin | `windows/desktop/Hosting.cs` starts a configured tunnel, polls its connector /ready, and stops on process exit; --tray starts local only. `Program.cs`, `Watchdog.cs` manage runner, tray and local retries. No shared cross-device role or failback. |
| Existing sync | `app/src/main/assets/ftp-transfer.php`, `app/src/main/java/dev/localweb/server/GitHubSite.java`, `MainActivity.java`, `windows/desktop/GitHubSite.cs`, `FtpSite.cs`, `Workspace.cs`. The current manual pull resolves a Git commit/tree, verifies Git blob hashes and sizes, stages writes and supports rollback. Manual sync requires the server stopped. Mirror flag clears the tracked previous revision; remote deletion is therefore not reliably represented, and local extras can persist. Do not repurpose it as exact live mirroring or break its existing behavior. |
| Game build | Ai-Games is a private Vite/TypeScript project. `package.json`, `vite.config.ts`, `.github/workflows/engine.yml`, `scripts/package-ski.mjs` build/test and package public content. Compiled dist is ignored in Git; raw source pull is not a deployable website. No production bundle release workflow yet. |
| Live root | `engine/src/http/mod.rs` and `routes.rs` canonicalize the document root at listener startup; Android PRoot binds /site at start. A symlink swap alone cannot be assumed to redirect live static and PHP requests consistently. |
| Existing tests | `tools/smoke.py`, `tools/smoke-windows-desktop.ps1`, `tools/rust-windows-smoke.py`, `tools/ftp-transfer-smoke.py`, game browser tests. No real cross-device failover tests. |

Note: Android port may be configured or fall back; never hardcode a presumed port without probing and verifying the dedicated origin. Existing Advanced update identities/signing and Stable/Legacy behavior remain unchanged.

## 3. Architecture choices

### Recommended first design: warm standby + free edge priority router (subject to load test)

```
                     Public game hostname
                             |
                 Cloudflare Worker (GET / HEAD)
                   PC first; bounded retry
                    /                      \\
   PC tunnel (separate origin)       Android tunnel (separate origin)
       PC verified snapshot          Android verified same snapshot
                    \\                     /
                 immutable release manifest
                    from a single publisher
```

The two nodes each have their own tunnel and private origin hostname. Android keeps its local game server AND dedicated tunnel ready, but the edge sends normal requests to PC, not to Android. Worker fetches the primary origin with a bounded time-to-response-headers; on network error, timeout or eligible 5xx, it retries once against verified standby. No retry on ordinary 4xx (missing files are not outages), no retry after response headers/body are exposed, no POST/PUT or other write traffic. Preserve Range, HEAD, ETag, cache headers and correct MIME, including GLB, KTX2, WASM, audio and modules; preserve query strings only for game routes, rewrite or reject unsafe origin redirects, never forward arbitrary headers/credentials or allow arbitrary destination URLs. Stream bodies, do not buffer large assets. Avoid leaking private origin names or bypassing Cloudflare Access. Disable public-origin caches for readiness checks; use immutable hashed asset cache headers only under the dedicated game route. Verify authenticated Worker-to-origin access (service token secret stored as Worker secret, not in JS or sync packages), origin JWT/access policy as appropriate, no public admin routes. Worker itself must fail closed on origin exposure. Avoid Worker recursion by separate names.

Worker Free currently has 100,000 requests/day per account (each invocation, including assets, counts), 10 ms CPU/request and other limits. Example: 600 game launches/day x 100 requests/launch = 60,000 invocations before other usage. Browser caching helps repeat visits; cache hits in a Worker still count as invocation. Monitor usage with a conservative warning threshold. No paid plan or additional service purchases without owner approval. If measured traffic or limits make this unsuitable, use option B or C instead. Edge failover target: normal outage first-request recovery p95 <= 5 seconds with healthy warm secondary, subsequent requests <= 3 seconds, subject to measurement. Tune deadline against large assets and slow home upload; abort/cancel primary fetch before retry and cap retries. No guarantee of instant handoff or uninterrupted in-flight downloads. Stateless browser games can retry immutable failed assets safely.

Routing freshness: edge should check a cache-bypassed, authenticated, lightweight origin health response containing deployment ID / manifest digest, origin ready and role-eligible (no token or sensitive info in response). Do not serve stale/partial deployment. A small, bounded health cache/circuit breaker may improve outage burst performance; per-isolate cache is optimization only and never exclusive authority. A new version must be present and acknowledged on both nodes before normal activation; retain compatible older asset URLs. Failback only after PC origin has verified current build, PHP/static readiness and tunnel health continuously for 30–60s; enforce eligibility at the origin, not merely a Cloudflare connector health flag. Worker chooses eligible primary when available. Explicit stop disables role/auto-start; --tray/screen-off continues service rather than representing shutdown.

### B. Free low-complexity alternative: standby tunnel activation

One dedicated named tunnel and identical local game port. Only PC connector active normally; Android local server warm and watches authenticated node-specific PC heartbeat (LAN or optional existing Tailscale; verify plan and permissions). PC heartbeat includes lease/sequence, ready, connector health and deployment ID. Three missed 3s checks plus bounded timeout -> suspect; Android checks its verified snapshot and starts standby connector. PC withdraws on local origin/connector failure; returning PC is eligible only after stable health and verified version; Android withdraws after verified PC public-origin availability. In a network partition both may run same tunnel briefly; never assume two-node heartbeat guarantees exclusivity. Identical read-only content tolerates this; display overlap and degraded redundancy clearly. Protect pairing with random scoped secret and authenticated requests, replay protection, least privilege and firewall binding. No public heartbeat/admin port. Common public URL cannot identify which node is serving. This mode has extra tunnel startup delay (measure, expected seconds to tens of seconds) and no absolute priority during partitions. Suitable if free Worker quota is not acceptable.

Running both replicas of one Cloudflare tunnel continuously is simpler availability-only mode but Cloudflare picks replicas by proximity and can use either while both healthy; it does not meet strict PC priority. Do not present replica redundancy as primary/standby steering.

### C. Managed edge load balancing (optional paid)

Separate tunnels + Cloudflare load balancer with ordered primary and standby pools and health monitors (Off–Failover policy). Primary automatically regains traffic once healthy and eligible. Current price from Cloudflare: USD 5/month base up to two origins, first 500k DNS requests included then USD 0.50 per additional 500k DNS requests. Verify current pricing before activation. Owner approval required; no paid configuration now.

### D. Simpler alternative if self-hosting becomes optional

Ai-Games Vite output can be tested as a purely static build on Cloudflare Pages (static requests free/unlimited; Free plan 20,000 files/site and 25 MiB per asset). PHP wrappers must be pre-rendered/replaced with HTML and large 3D assets checked against limits. This eliminates phone/PC uptime dependency, but does not meet the current request that PC is primary; only consider if owner chooses a different hosting model.

## 4. One-direction synchronization and deploy contract

PC is publish authority; GitHub Actions builds/tests Ai-Games once from exact commit, produces public dist/package only, not node_modules, source or private configs. Publish immutable game bundle and manifest via existing release-only distribution conventions in private Ai-Games repo, not persistent Actions artifacts. Scoped read-only release access on PC; Android can get the identical snapshot via authenticated private PC transfer, independently download with separately authorized scoped credential if desired. Never store token inside deployed web root or copy platform encryption keys. Prefer incremental verified transfer of changed files (content-addressed by SHA-256) when useful; full bundle fallback on incompatible manifests. Do not rebuild separately on each device.

Contract manifest (canonical serialization, signed or delivered via authenticated trusted release transport):
- schema version, immutable deployment ID (source commit/build identity), creation time, compatible engine version, sorted relative path/size/SHA-256, total bytes; hash of manifest recorded separately. Verified file count and bytes.
- Reject traversal, absolute paths, Windows aliases/reserved names, case collisions, symlinks/junctions, zip bombs, unlisted entries, private data patterns and executable content outside approved game build. Enforce disk quotas and file/byte limits.
- Stage under dedicated app-controlled game snapshot area (outside currently served files); compare previous manifest, download changed blobs, copy verified unchanged ones, verify every expected file and absence of unexpected files. Deletions are represented by absence from the new manifest, never a recursive overwrite of arbitrary site folders.
- Transfer is resumable, bounded concurrency, cancellable, timeout/retry/backoff. Persist progress metadata, reverify bytes after interruption and before activation. If disk full/corrupt/network lost, keep old verified active version; mark sync failure and never advertise new partially downloaded content.
- Prepare on both nodes, confirm identical manifest digests + engine compatibility. Default to requiring both ready before publishing new landing page; a deliberately approved primary-only publish may mark standby STALE and disable version-incompatible failover; old immutable assets remain available. No automatic conflict overwrite/two-way editing. If PC offline, Android continues serving its last verified build; cannot acquire unpublished PC edits.
- Activate via controlled atomic release mapping inside a dedicated stable root (e.g. immutable /releases/<id>/ paths + small version selector). MVP can use graceful stop/relaunch of one node at a time against verified versioned root; do not assume symlink switch supports live PRoot/PHP. For Vite use content hashes/versioned paths so earlier clients never request mismatched resources. Keep current + previous verified releases and old referenced assets with explicit retention; remove only owned inactive versions after safe interval, never general htdocs.
- Stronger future feature: snapshot-aware game-only Rust static routing, each request pins a generation, atomic selector and graceful drain. Avoid engine rearchitecture until simple staged rollout works. No user-state replication required (RPO applies only to deployed build; target zero loss of activated game version when both ACK).

## 5. Lifecycle, UI and diagnostics

Opt-in High Availability tab on both apps: configure primary vs standby, dedicated game root, local port, origin hostname and pairing (no sharing main tunnel token or automatically exposing protected site). Show role, local HTTP, tunnel, public/edge eligibility, active and staged release IDs/digest, last sync, bytes/files, stale/degraded status, last takeover/failback time, errors and manual controls: Sync now, Verify standby, Activate approved version, Force standby, Return to PC, Pause HA / fully stop. Clearly distinguish standby READY from serving public traffic. Role-aware Android persistent notification and Windows tray summary; don't change existing general server mode. Avoid claiming public URL alone proves PC health.

Android standalone warm service requires granted notification permission, OEM battery/background settings, preferably charger and stable network; optional independent mobile data helps when home internet fails. No automatic foreground launch after force-stop; reboot/login autostart and auto-exposure only explicit persistent opt-in, and only for the dedicated game site. Handle battery/overheat, Wi-Fi to cellular, permission/storage lost. Windows login autostart/close-to-tray, unexpected engine exit and tunnel watchdog support; do not confuse manual exit with failure. PC and phone on same Wi-Fi or same mains are correlated failure domains; both offline -> explicit 503 (or separately approved static host fallback). Never automatically expose the protected school portal.

## 6. Phases and parallel work

| Phase | Scope | Gate / initial status |
|---|---|---|
| HA0 | Confirm origin hostname, routing option, game-only root and compatibility; test static assets and actual public origin health. Measure Worker quota estimate, HEAD/Range, redirects, latency, origin auth. Use disposable hostnames only with owner consent. | PENDING |
| HA1 | Ai-Games deterministic build/release manifest/package, exact version in release metadata. Shared verification and fixture tests, no published credentials. | PENDING |
| HA2 | Implement dedicated stage/verify/activate + storage/recovery and resume; integrate Android and Windows independently, preserve existing FTP/GitHub semantics. | PENDING |
| HA3 | Opt-in HA role, dedicated local readiness, origin supervisor and standby lifecycle; expose status/notification/tray, disable on explicit stop. | PENDING |
| HA4 | Edge routing spike and implementation (A default candidate, B fallback option, C only authorized). Worker unit tests and isolated integration, then validate live route. No DNS change before user approval. | PENDING |
| HA5 | Full PC + Android failover/failback, content integrity and security/traffic tests; tune timing and usage. | PENDING |
| HA6 | Review upgrade/rollback, document 5-minute mobile-first setup, build signed APK/Windows installer with existing partial updates. Publish only after agreed release gates and owner authorization; keep normal server edition untouched. | PENDING |

Agent protocol: lead owns this audit, contract schemas, CI, shared engine edits and branch integration; separate Android lifecycle/notification, Windows lifecycle/tray, deployment manifest/verification, edge worker/test assignments with disjoint path ownership and pinned base. Each agent records date, base SHA, modified files, commands, actual test results, blockers and next action in ledger. Don't invent a completed phase. Batch releases; audit-only commits must not trigger heavy CI.

## 7. Acceptance tests

- Fixture build deployed to both; exact SHA-256 parity including 3D models, JS, sound and fonts; new/changed/deleted files, same-byte file timestamps, large file, malformed archives, path collisions, disk full, transfer interrupted at 25/50/99%, app crash during activation. Old site remains served, no leaked private files or stale deletions. Rollback works offline.
- PC serves all healthy normal-origin requests (tagged synthetic request metrics); close window still serves; real explicit stop, hard power-off, sleep, process kill, PHP unhealthy while connector still alive, WAN only loss while LAN intact, DNS errors; seamless URL, bounded retry and measurable p50/p95 downtime. Test standalone phone as sole origin and verify same digest.
- PC returns healthy with same/stale/missing release; wait stable 30–60s before failback, don't route stale PC. Rapid flapping, peer network partition, both offline -> graceful errors, Android explicitly quits -> no unauthorized restart. User-visible status matches real edge decision.
- Both platforms HTTP GET/HEAD/Range, large in-flight download and resumed byte ranges, 304/ETag, cache/redirect correctness, 404 does not cause failover, 5xx/network failover, no unsafe method replay. Exercise real game browser session and low-power board profile, multiple simultaneous students, 20 Mbit uplink and independent cellular where available. Monitor request count and phone temperature, memory, power and throughput.
- Authenticated origin/coordination only, invalid signatures/credentials rejected, no private portal path, no token or student data logged or copied. Validate local and actual public health separately, verify rollback of origin/DNS configuration using disposable test setup.
- Automated CI and emulator prove component behavior, not physical Vivo or Windows/Cloudflare production availability; record measured real-device failover evidence before declaring production-ready.

## 8. Official references (reviewed 2026-12-21)
- Cloudflare tunnel replicas, availability and traffic steering: https://developers.cloudflare.com/cloudflare-one/networks/connectors/cloudflare-tunnel/configure-tunnels/tunnel-availability/
- Workers request/CPU limits: https://developers.cloudflare.com/workers/platform/limits/
- Service token authentication: https://developers.cloudflare.com/cloudflare-one/access-controls/service-credentials/service-tokens/
- Managed failover pools: https://developers.cloudflare.com/load-balancing/understand-basics/traffic-steering/steering-policies/standard-options/
- Load Balancing pricing: https://www.cloudflare.com/plans/application-services/
- Static Pages pricing and asset limits: https://developers.cloudflare.com/pages/functions/pricing/ and https://developers.cloudflare.com/pages/platform/limits/

## Integration ledger
- 2026-12-21: read-only code audit (separate sync and tunnel agents); inspected current Rust Advanced and Ai-Games source. Verified external Cloudflare documentation; recommendations and target times are design hypotheses, not measured performance. No app code changed, no configuration altered, no payment, no deployment. Next: HA0/HA1, then coordinated implementation after owner direction.

### HA1/HA2 implementation checkpoint — 2026-12-21
Owner clarified ESL is separate from school portal and selected GitHub as the independent source instead of PC-to-phone transfer. No direct peer connection required. HA1 publisher merged via Ai-Games PR #3 (186494ca88731fa7c1c91dc7009f2ff5213d9e8b); PR CI 50867996585 passed browser/build/packaging; main release CI 50868387865 in progress at checkpoint. Protocol schema 1: private published tag game-deploy-<40 hex commit>, game-manifest.json, file-<SHA256> assets; publisher rejects nonstatic/unsafe paths, caps 800 files/512MiB per file/2GiB total, no Actions artifact. Three local Node tests passed. Both clients implement opt-in 60-second checks while app/server/tray alive, manual check, encrypted read-only GitHub token, authenticated API and bounded asset downloads without credential forwarding off GitHub API host, validated content reuse, atomic version-specific landing page. Old versions retained; per-file retry restarts incomplete file but preserves completed verified blobs. Windows mock CI tests added; Android Java syntax and 24 path fixtures passed locally but Android SDK/runtime unavailable. Both clients select dedicated managed game root explicitly while stopped; original site remains intact. HA2 code implemented pending real client CI and private-repository token/end-to-end device test. HA3-HA6 failover routing, coordination and physical availability remain pending. No Cloudflare change or new spend. Version 0.2.15 release candidate.

- Follow-up checkpoint 2026-12-21: Ai-Games main CI 50868387865 completed successfully; verified published (not draft) `game-deploy-186494ca88731fa7c1c91dc7009f2ff5213d9e8b` with 75 release assets and 1,892,375 total listed bytes, including manifest. Advanced HA client commit a317d071cce4da7dce6e4ace70a467cca132dc01 starts release CI 50868763956; runtime/physical device activation remains unverified. No Cloudflare routing implemented.
