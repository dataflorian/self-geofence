// Self Geofence (Wi-Fi geofence). During the lockout hours, while a home Wi-Fi network is in range, every
// standard-user session is sent to the lock screen (WTSDisconnectSession). Runs as SYSTEM (Windows service).
//   (no arguments) / --install  setup window (asks for admin): pick home Wi-Fi, installs service + tray
//   --service               SCM entry point (SYSTEM)       --tray  status icon (each user session)
//   --uninstall             admin only (Settings > Apps)
//   --enforce               same loop as the service, in the foreground, tick every 2 s
//   --check-now / --status  self-test for anyone: prints "WOULD LOCK ..." or "OK ...", never locks, changes nothing
//   --simulate <10..600>    rehearsal on your own session (weekday 14:00, at home), no admin needed
// Options: --config <file>  --status-path <file>  --log-path <file>  --now "YYYY-MM-DD HH:MM" (check-now test hook)
mod app;
mod logic;
mod win;

use logic::*;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const TICK: Duration = Duration::from_secs(2);
const AWAY_SECS: u64 = 10; // inside the hours, while away: full Wi-Fi check every 10 s (a sign-in is checked at once)
const CONFIG_NAME: &str = "geofence.config.json";

fn program_data() -> PathBuf {
    PathBuf::from(std::env::var("ProgramData").unwrap_or_else(|_| r"C:\ProgramData".into()))
}

/// (config next to the exe, public snapshot, log)
fn default_paths() -> (PathBuf, PathBuf, PathBuf) {
    let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)).unwrap_or_default();
    (exe_dir.join(CONFIG_NAME), app::data_dir().join("status.json"), app::data_dir().join("geofence.log"))
}

fn load_config(path: &Path) -> Option<(Config, Option<win::Tz>)> {
    let text = std::fs::read_to_string(path).ok()?;
    let cfg = parse_config(&text, &path.display().to_string(), &|t| win::find_tz(t).is_some())?;
    let tz = win::find_tz(&cfg.schedule.tz);
    Some((cfg, tz))
}

/// Per-tick state of the SYSTEM enforcer (the PowerShell version's $Cache).
struct Engine {
    cfg_path: PathBuf,
    status_path: PathBuf,
    log_path: PathBuf,
    cfg: Option<Config>,
    tz: Option<win::Tz>,
    cfg_stamp: Option<SystemTime>,
    cfg_check: Option<Instant>,
    admins: Vec<String>,
    admins_at: Option<Instant>,
    session_ids: String,
    last_home: bool,
    last_matched: String,
    check_at: Option<Instant>,
    last_decision: Option<Decision>,
    restore_at: Option<Instant>,
    radio_off: bool,
    last_fix: String,
    off_count: u32,
    warned_day: Option<(i32, u32, u32)>,
    last_error: String,
    last_lock: String,
    snap_key: String,
}

impl Engine {
    fn new(cfg_path: PathBuf, status_path: PathBuf, log_path: PathBuf) -> Engine {
        Engine {
            cfg_path, status_path, log_path, cfg: None, tz: None, cfg_stamp: None, cfg_check: None, admins: Vec::new(), admins_at: None,
            session_ids: String::new(), last_home: false, last_matched: String::new(), check_at: None, last_decision: None, restore_at: None,
            radio_off: false, last_fix: String::new(), off_count: 0, warned_day: None, last_error: String::new(), last_lock: String::new(), snap_key: String::new(),
        }
    }

    fn log(&self, line: &str) {
        win::log(&self.log_path, line);
    }

    /// One tick. Outside the hours: a clock check. Inside, nobody signed in: one session list. The Wi-Fi check runs at once
    /// after a sign-in, every tick while at home, every AWAY_SECS while away; Wi-Fi / Location repair only when blind, at most every 30 s.
    fn tick(&mut self, now: Option<Local>) -> Decision {
        // config re-read only when its timestamp changes (looked at every 30 s)
        if self.cfg_check.is_none_or(|t| t.elapsed() >= Duration::from_secs(30)) {
            let stamp = std::fs::metadata(&self.cfg_path).and_then(|m| m.modified()).ok();
            if self.cfg_check.is_none() || stamp != self.cfg_stamp {
                let loaded = load_config(&self.cfg_path);
                self.tz = loaded.as_ref().and_then(|l| l.1);
                self.cfg = loaded.map(|l| l.0);
                self.cfg_stamp = stamp;
            }
            self.cfg_check = Some(Instant::now());
        }
        let local = now.unwrap_or_else(|| win::now_in(self.tz.as_ref()));
        let cfg = self.cfg.clone();
        let enabled = cfg.as_ref().is_some_and(|c| c.enabled);
        let win_ = cfg.as_ref().map(|c| window(&local, &c.schedule));
        let active = win_.as_ref().is_some_and(|w| w.active);
        let warn_due = enabled && win_.as_ref().is_some_and(|w| !w.active && w.minutes_to_start <= WARN_MINUTES) && self.warned_day != Some(local.day());
        let mut targets: Vec<Session> = Vec::new();
        if enabled && (active || warn_due) {
            // the Administrators group changes rarely: cached for 5 minutes
            if self.admins_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(300)) {
                self.admins = win::local_admins();
                self.admins_at = Some(Instant::now());
            }
            targets = lock_sessions(&win::active_sessions(), &self.admins);
        }
        let mut scan: Option<Scan> = None;
        let mut d: Option<Decision> = None;
        if enabled && active {
            let c = cfg.as_ref().unwrap();
            let mut ids: Vec<u32> = targets.iter().map(|s| s.id).collect();
            ids.sort();
            let ids = ids.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
            let signed_in = !ids.is_empty() && ids != self.session_ids; // a sign-in since the last tick: check at once
            self.session_ids = ids;
            let due = signed_in || self.last_home || self.check_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(AWAY_SECS));
            if targets.is_empty() {
                d = Some(Decision {
                    matched: self.last_matched.clone(), reason: "No standard-user session is active - nothing to lock".into(),
                    enabled: true, in_window: true, targets: c.targets.clone(), ..Default::default()
                });
            } else if !due && self.last_decision.is_some() {
                d = self.last_decision.clone(); // away at the last check a few seconds ago
            } else {
                self.check_at = Some(Instant::now());
                let mut s = win::scan(false);
                if s.wifi_off || !s.ok || s.ssids.is_empty() {
                    // blind or off: switch Wi-Fi / Location back on (at most every 30 s), then look again
                    if self.restore_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(30)) {
                        let (fix, still_off) = win::restore_wifi();
                        self.restore_at = Some(Instant::now());
                        self.radio_off = still_off;
                        if !fix.is_empty() && fix != self.last_fix {
                            self.log(&format!("WIFI RESTORE: {fix}"));
                        }
                        self.last_fix = fix;
                        s = win::scan(false);
                    }
                } else {
                    self.radio_off = false;
                }
                // the connected network (COM) only when the scan alone does not prove home
                if at_home(c, &s).is_none() {
                    s.connected = win::connected_networks();
                }
                if self.radio_off && s.ok && s.ssids.is_empty() {
                    s = Scan { ok: false, connected: s.connected, error: "Wi-Fi radio could not be switched on".into(), wifi_off: true, ..Default::default() };
                }
                // Wi-Fi-off lock only after 2 checks in a row, so a radio that is just coming back on never locks
                self.off_count = if s.wifi_off { self.off_count + 1 } else { 0 };
                if s.wifi_off && self.off_count < 2 {
                    s = Scan { ok: false, connected: s.connected, error: format!("{} (waiting for the next check)", s.error), ..Default::default() };
                }
                scan = Some(s);
            }
        } else if warn_due && !targets.is_empty() {
            scan = Some(win::scan(true));
        }
        let d = match d {
            Some(d) => d,
            None => {
                let d = decide(cfg.as_ref(), scan.as_ref(), win_.as_ref());
                if scan.is_some() && active {
                    self.last_decision = Some(d.clone());
                    self.last_home = d.should_lock;
                    self.last_matched = d.matched.clone();
                }
                d
            }
        };
        if let (true, Some(s), Some(c), Some(w)) = (warn_due, &scan, &cfg, &win_) {
            if at_home(c, s).is_some() {
                self.warned_day = Some(local.day());
                let msg = format!(
                    "You are at home. This PC locks in {} minutes ({}) until {} tomorrow morning. Save your work.",
                    w.minutes_to_start, hm(w.start), hm(c.schedule.end)
                );
                for t in &targets {
                    win::notify(t.id, "Self Geofence", &msg, 120);
                }
                self.log(&format!("WARNED: lockout starts in {} min", w.minutes_to_start));
            }
        }
        if d.error != self.last_error {
            if !d.error.is_empty() {
                self.log(&format!("CHECK FAILED ({}): {}", if d.should_lock { "locking" } else { "not locking" }, d.error));
            } else {
                self.log("Check recovered.");
            }
            self.last_error = d.error.clone();
        }
        if d.should_lock {
            for t in &targets {
                match win::disconnect(t.id) {
                    0 => {
                        self.last_lock = win::pc_local_text();
                        self.log(&format!("LOCK session {} ({}): {}", t.id, t.user, d.reason));
                    }
                    e => self.log(&format!("LOCK FAILED session {} ({}): error {e} (WTSDisconnectSession and tsdiscon) - no logoff", t.id, t.user)),
                }
            }
        }
        self.snapshot(&d, &local, cfg.as_ref());
        d
    }

    /// Public snapshot, written only when something changes (and only when its folder exists).
    fn snapshot(&mut self, d: &Decision, local: &Local, cfg: Option<&Config>) {
        let key = format!("{}|{}|{}|{}|{}|{}", d.enabled, d.in_window, d.matched, d.error, self.last_lock, local.day().2);
        if key == self.snap_key || !self.status_path.parent().is_some_and(Path::exists) {
            return;
        }
        let snap = serde_json::json!({
            "generated": win::pc_local_text(), "enabled": d.enabled, "in_window": d.in_window, "local_time": local.text(),
            "hours": cfg.map(|c| format_hours(&c.schedule)).unwrap_or_default(), "target_ssids": d.targets,
            "supporting_ssids": cfg.map(|c| c.supporting.clone()).unwrap_or_default(),
            "at_home": !d.matched.is_empty(), "matched": d.matched, "error": d.error, "last_lock": self.last_lock,
        });
        if std::fs::write(&self.status_path, serde_json::to_string_pretty(&snap).unwrap_or_default()).is_ok() {
            self.snap_key = key;
        }
    }
}

#[cfg_attr(not(test), allow(dead_code))] // decision fields are read by the tests
struct Check {
    decision: Decision,
    at_home: bool,
    source: String,
    lines: Vec<String>,
}

/// Self-test: never locks and never changes Wi-Fi / Location.
fn check_now(paths: &[PathBuf], now: Option<Local>) -> Check {
    let loaded = paths.iter().find_map(|p| load_config(p));
    let (cfg, tz) = match loaded {
        Some((c, t)) => (Some(c), t),
        None => (None, None),
    };
    let local = now.unwrap_or_else(|| win::now_in(tz.as_ref()));
    let w = cfg.as_ref().map(|c| window(&local, &c.schedule));
    let s = win::scan(true);
    let d = decide(cfg.as_ref(), Some(&s), w.as_ref());
    let home = cfg.as_ref().and_then(|c| at_home(c, &s));
    let mut would: Vec<String> = Vec::new();
    if d.should_lock {
        would = lock_sessions(&win::active_sessions(), &win::local_admins()).iter().map(|x| format!("{} ({})", x.id, x.user)).collect();
    }
    let mut l = Vec::new();
    match &cfg {
        Some(c) => {
            l.push(format!("Geofence config:   {} (enabled={})", c.source, c.enabled));
            l.push(format!("Lockout hours:     {}; now {} = {}", format_hours(&c.schedule), local.text(), if w.as_ref().unwrap().active { "INSIDE" } else { "outside" }));
            let sup = if c.supporting.is_empty() { String::new() } else { format!(", or 2 of: {}", c.supporting.join(", ")) };
            l.push(format!("Home networks:     {}  (or {} of {} home access points{sup})", c.targets.join(", "), BSSIDS_NEEDED, c.home_bssids.len()));
            l.push(format!("Home APs in range: {}", s.bssids.iter().filter(|b| c.home_bssids.contains(b)).count()));
        }
        None => l.push("Geofence config:   not readable".into()),
    }
    let err = if s.error.is_empty() { String::new() } else { format!("  [scan: {}]", s.error) };
    l.push(format!("Seen now:          {}{err}", s.seen().join(", ")));
    l.push(format!("At home:           {}", home.as_deref().map(|h| format!("yes ({h})")).unwrap_or("no".into())));
    if d.should_lock {
        let who = if would.is_empty() { "no active standard-user session".into() } else { would.join(", ") };
        l.push(format!("WOULD LOCK: {}. Sessions: {who}", d.reason));
    } else {
        l.push(format!("OK: {}", d.reason));
    }
    Check { decision: d, at_home: home.is_some(), source: cfg.map(|c| c.source).unwrap_or_default(), lines: l }
}

/// Rehearsal: pretends "weekday 14:00, home Wi-Fi in range" and runs the real lock path on the caller's own session every
/// 2 s for `secs`. Ends on its own; apps keep running.
fn simulate(secs: u64) {
    let me = win::own_session();
    println!("SIMULATION: weekday 14:00, home Wi-Fi in range. Session {me} locks in 15 s and stays locked for {secs} seconds.");
    println!("Sign back in during that time to see the re-lock (within ~2 s). Afterwards this window shows a summary.");
    win::notify(me, "Self Geofence (SIMULATION)", &format!("Simulated lockout: this PC locks in 15 seconds and stays locked for {secs} seconds. Your apps keep running."), 15);
    std::thread::sleep(Duration::from_secs(15));
    let until = Instant::now() + Duration::from_secs(secs);
    let (mut locks, mut how) = (0, "");
    while Instant::now() < until {
        let active = win::active_sessions().iter().any(|s| s.id == me);
        if active && how != "lock" {
            how = if win::disconnect(me) == 0 { "disconnect" } else { win::lock_workstation(); "lock" };
            locks += 1;
            println!("[{}] locked ({how})", win::pc_local_text());
        } else if how == "lock" {
            win::lock_workstation(); // fallback path: keep the screen locked
        }
        std::thread::sleep(TICK);
    }
    println!("Simulation over at {}: the session was locked {locks} time(s) via {how}.", win::pc_local_text());
}

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a.eq_ignore_ascii_case(name)).and_then(|i| args.get(i + 1)).cloned()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let has = |n: &str| args.iter().any(|a| a.eq_ignore_ascii_case(n));
    use windows_sys::Win32::System::Console::{AttachConsole, GetConsoleWindow, ATTACH_PARENT_PROCESS};
    // no console = the setup exe (double-clicked): no arguments opens setup; the console exe prints the usage instead
    if (args.is_empty() && unsafe { GetConsoleWindow() }.is_null()) || has("--install") {
        return app::setup();
    } else if has("--service") {
        return app::service();
    } else if has("--tray") {
        return app::tray();
    } else if has("--uninstall") {
        return app::uninstall();
    }
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }; // setup exe run from cmd: print there
    let (def_cfg, def_status, def_log) = default_paths();
    let cfg_arg = arg(&args, "--config").map(PathBuf::from);
    let status_path = arg(&args, "--status-path").map(PathBuf::from).unwrap_or(def_status);
    let log_path = arg(&args, "--log-path").map(PathBuf::from).unwrap_or(def_log);
    let now = arg(&args, "--now").and_then(|t| Local::parse(&t));

    if has("--enforce") {
        if !win::single_instance(r"Global\SelfGeofence") {
            eprintln!("already running");
            std::process::exit(2);
        }
        let mut e = Engine::new(cfg_arg.unwrap_or(def_cfg), status_path, log_path);
        e.log("Enforcer started.");
        loop {
            e.tick(None);
            std::thread::sleep(TICK);
        }
    } else if has("--check-now") || has("--status") {
        // admin-only config when readable, else the SYSTEM snapshot, else the file next to the exe
        let mut paths: Vec<PathBuf> = cfg_arg.into_iter().collect();
        paths.extend([def_cfg, app::install_dir().join(CONFIG_NAME), status_path]);
        for l in check_now(&paths, now).lines {
            println!("{l}");
        }
    } else if let Some(i) = args.iter().position(|a| a.eq_ignore_ascii_case("--simulate")) {
        let secs = args.get(i + 1).and_then(|s| s.parse::<i64>().ok()).unwrap_or(180);
        simulate(clamp_simulate(secs));
    } else {
        println!("self-geofence {}\n  (no arguments) | --install | --uninstall | --enforce | --check-now | --status | --simulate <10..600>\n  [--config <file>] [--status-path <file>] [--log-path <file>] [--now \"YYYY-MM-DD HH:MM\"]", env!("CARGO_PKG_VERSION"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use app::config_json;
    use logic::tests::{cfg, CFG};

    /// Production source only (this test module would match its own search strings)
    fn src() -> String {
        let main = include_str!("main.rs");
        (main[..main.rfind("#[cfg(test)]").unwrap()].to_string() + include_str!("win.rs")).replace("\r\n", "\n")
    }

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("self-geo-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    fn engine(dir: &Path) -> Engine {
        let c = dir.join("config.json");
        std::fs::write(&c, r#"{"geofence":{"enabled":true,"target_ssids":["SelfGeoTestNoSuchSsid-7f3a"]}}"#).unwrap();
        Engine::new(c, dir.join("geofence.json"), dir.join("geofence.log"))
    }

    #[test]
    fn t06_clock_in_configured_zone() {
        let tz = win::find_tz("W. Europe Standard Time").expect("zone exists");
        let st = |mo, h| windows_sys::Win32::Foundation::SYSTEMTIME { wYear: 2026, wMonth: mo, wDayOfWeek: 0, wDay: 15, wHour: h, wMinute: 0, wSecond: 0, wMilliseconds: 0 };
        assert_eq!(win::utc_to(Some(&tz), &st(1, 12)).secs, 13 * 3600); // CET
        assert_eq!(win::utc_to(Some(&tz), &st(7, 12)).secs, 14 * 3600); // CEST
        assert!(win::find_tz("Mars/Olympus").is_none());
        let _ = cfg();
    }

    #[test]
    fn t22_local_admins_by_sid() {
        let a = win::local_admins();
        assert!(!a.is_empty() && !a.contains(&"*".to_string()), "{a:?}");
    }

    #[test]
    fn t23_lock_is_disconnect_with_tsdiscon_fallback_never_logoff() {
        assert!(src().contains("WTSDisconnectSession(") && src().contains("tsdiscon.exe"));
        for bad in ["WTSLogoff", "ExitWindows", "InitiateShutdown", "logoff.exe", "shutdown.exe"] {
            assert!(!src().contains(&format!("{bad}(")) && !src().contains(&format!("\"{bad}")), "{bad}");
        }
    }

    #[test]
    fn t24_restore_covers_location_service_adapter_radio_and_never_scans() {
        for k in ["LetAppsAccessLocation", r"lfsvc\Service\Configuration", "\"WlanSvc\"", "CM_Enable_DevNode", "SetStateAsync"] {
            assert!(src().contains(k), "{k}");
        }
        // repair only when the scan is blind or off, at most every 30 s
        let s = src();
        let blind = s.find("if s.wifi_off || !s.ok || s.ssids.is_empty() {").expect("blind check");
        let fix = &s[blind..blind + 450];
        assert!(fix.contains("Duration::from_secs(30)) {") && fix.contains("win::restore_wifi()"));
        assert!(!src().contains(&format!("{}(", "WlanScan")));
    }

    #[test]
    fn t25_enforce_outside_hours_snapshot() {
        let dir = tmp();
        let mut e = engine(&dir);
        let d = e.tick(Local::parse("2026-11-16 10:00"));
        let s: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("geofence.json")).unwrap()).unwrap();
        assert!(!d.should_lock && s["enabled"] == true && s["in_window"] == false);
        assert!(s["hours"].as_str().unwrap().starts_with("Mon-Fri from 14:00") && s["local_time"] == "2026-11-16 10:00");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn t26_snapshot_only_on_change() {
        let dir = tmp();
        let mut e = engine(&dir);
        e.tick(Local::parse("2026-11-16 10:00"));
        std::fs::remove_file(dir.join("geofence.json")).unwrap();
        e.tick(Local::parse("2026-11-16 10:01"));
        assert!(!dir.join("geofence.json").exists(), "unchanged state must not rewrite the snapshot");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn t27_throttle_away_reuses_last_check() {
        let dir = tmp();
        let mut e = engine(&dir);
        let at = Local::parse("2026-11-16 15:00");
        let d1 = e.tick(at);
        let first = e.check_at;
        let d2 = e.tick(at);
        assert!(!d1.should_lock && !d2.should_lock && d1.in_window && d2.reason == d1.reason);
        // with a standard-user session signed in, the second tick must not have re-scanned
        if !e.session_ids.is_empty() {
            assert!(first.is_some() && e.check_at == first);
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn t28_check_now_inside_hours_away_is_ok() {
        let dir = tmp();
        let e = engine(&dir);
        let r = check_now(std::slice::from_ref(&e.cfg_path), Local::parse("2026-11-16 15:00"));
        assert!(r.source == e.cfg_path.display().to_string() && r.decision.in_window && !r.decision.should_lock && !r.at_home);
        assert!(r.lines.last().unwrap().starts_with("OK: "));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn t29_check_now_unreadable_config_fails_open() {
        let r = check_now(&[PathBuf::from(r"Z:\no\such\file.json")], None);
        assert!(!r.decision.should_lock && r.lines[0].contains("not readable"));
    }

    #[test]
    fn t30_no_personal_values_or_per_user_paths_in_source() {
        for k in ["USERPROFILE", "C:\\Users", "schtasks"] {
            assert!(!src().contains(&format!("{k}\"")) && !src().contains(&format!("\"{k}")), "{k}");
        }
        assert!(CFG.contains("HomeNet"));
    }

    #[test]
    fn t32_setup_config_keeps_existing_settings() {
        let fresh = config_json(None, &["HomeNet".into()], "W. Europe Standard Time");
        let c = parse_config(&fresh, "x", &|_| true).unwrap();
        assert!(c.enabled && c.targets == ["HomeNet"] && c.schedule.weekday_start == 14 * 3600);
        let again: serde_json::Value = serde_json::from_str(&config_json(Some(CFG), &["Other".into()], "UTC")).unwrap();
        assert_eq!(again["geofence"]["target_ssids"], serde_json::json!(["Other"]));
        assert_eq!(again["geofence"]["supporting_ssids"], serde_json::from_str::<serde_json::Value>(CFG).unwrap()["geofence"]["supporting_ssids"]);
    }

    #[test]
    fn t33_tray_text() {
        assert_eq!(app::tray_text(None).0, "Home lockout: starting");
        let s = r#"{"enabled":true,"in_window":true,"at_home":true,"matched":"'HomeNet' in range","hours":"h","local_time":"t","error":"","last_lock":""}"#;
        let (tip, d) = app::tray_text(Some(s));
        assert!(tip == "Home lockout: ACTIVE (at home)" && d.contains("HomeNet") && tip.len() < 128);
        assert_eq!(app::tray_text(Some(&s.replace("\"in_window\":true", "\"in_window\":false"))).0, "Home lockout: outside the hours");
    }

    #[test]
    fn t34_service_tray_and_uninstall_admin_only() {
        let a = include_str!("app.rs").replace("\r\n", "\n"); // CRLF checkouts
        assert!(a.contains("SERVICE_AUTO_START") && a.contains("SC_ACTION_RESTART") && a.contains(r"winsta0\default"));
        assert!(a.contains("pub fn uninstall() {\n    if !elevated() {"), "uninstall must require admin");
        assert!(!a.contains("AppendMenu") && !a.contains("\"Exit") && !a.contains("\"Pause"), "tray has no exit or pause");
    }

    #[test]
    fn t31_simulate_locks_only_own_session() {
        assert!(src().contains("let me = win::own_session();") && src().contains("win::disconnect(me)"));
    }
}
