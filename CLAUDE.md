# self-geofence

Self Geofence as one Rust exe: in the lockout hours, home Wi-Fi in range = every standard-user session locked (runs as SYSTEM).

## Commands (PowerShell, in this folder)
- Build + test: `.\Build-Geofence.ps1` (static CRT, local paths stripped, binaries checked). Two exes, same code: `self-geofence-setup.exe` (no console, build.rs) and `self-geofence.exe` (console CLI)
- Install (admin prompt, setup window): `.\target\release\self-geofence-setup.exe`
- Tests only: `cargo test`
- Self-test (never locks): `.\target\release\self-geofence.exe --check-now --config .\geofence.config.json`
- Rehearsal on own session: `.\target\release\self-geofence.exe --simulate 30`

## Map
- `src/logic.rs` pure rules: config, schedule, hours, matching, lock decision (most tests)
- `src/win.rs` Windows calls: time zone, wlanapi scan, NLM connected names, WTS sessions/lock, admins, Wi-Fi/Location repair, log
- `src/main.rs` CLI, `Engine::tick` (enforce loop state), check-now, simulate, engine tests; `src/setup_main.rs` includes it for the setup exe
- `src/app.rs` setup window + install (Program Files, service SelfGeofence, HKLM Run tray, Apps entry), service entry, tray, admin-only uninstall
- `assets/` icon (svg source, ico/png rendered), `app.rc` (icon + version, compiled by build.rs with rc.exe)
- `.github/workflows/` ci.yml (test + build), release.yml (`v*` tag: builds, attaches exes + SHA-256)

## Rules
- `geofence.config.json` holds the real networks: git-ignored, never in tests, docs or anything published. Tests use fictional names.
- Never add hints on how to bypass the lock. Removal exists only as the admin-only Settings > Apps entry (public product); the tray has no exit/pause.
- Public repo (github.com/dataflorian/self-geofence): nothing personal in code, docs or tests ; commits use the GitHub noreply address (repo-local git config: the account blocks pushes exposing the private e-mail).
- Keep `com()` (process-wide MTA): per-thread COM init/uninit crashes the cached WinRT Radio factory.
- One commit per item; push only when asked. Update README with user-visible changes. Release = bump version (Cargo.toml + assets/app.rc), push tag `vX.Y.Z`.
