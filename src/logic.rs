//! Pure decision logic (no Windows calls): config, schedule, lockout hours, network matching, lock decision.
use serde_json::Value;

pub const DEFAULT_TZ: &str = "W. Europe Standard Time";
const DEFAULT_TIMES: [&str; 3] = ["14:00", "12:00", "05:00"]; // weekday start, weekend start, end
pub const WARN_MINUTES: i64 = 10;
pub const BSSIDS_NEEDED: usize = 2; // listed home access points that must be in range together

#[derive(Clone, Debug, PartialEq)]
pub struct Schedule {
    pub tz: String,
    pub weekday_start: u32, // seconds after midnight
    pub weekend_start: u32,
    pub end: u32,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub enabled: bool,
    pub targets: Vec<String>,
    pub supporting: Vec<String>,
    pub home_bssids: Vec<String>,
    pub schedule: Schedule,
    pub source: String,
}

/// Wall clock in the configured zone. dow: 0 = Sunday.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Local {
    pub y: i32,
    pub mo: u32,
    pub d: u32,
    pub secs: u32,
    pub dow: u32,
}

impl Local {
    pub fn new(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> Local {
        // Sakamoto's day-of-week
        let t = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
        let yy = if mo < 3 { y - 1 } else { y };
        let dow = (yy + yy / 4 - yy / 100 + yy / 400 + t[(mo - 1) as usize] + d as i32).rem_euclid(7) as u32;
        Local { y, mo, d, secs: h * 3600 + mi * 60 + s, dow }
    }
    /// "2026-11-16 13:59" (test and CLI helper)
    pub fn parse(s: &str) -> Option<Local> {
        let (date, time) = s.trim().split_once(' ')?;
        let mut p = date.split('-').map(|x| x.parse::<u32>().ok());
        let (y, mo, d) = (p.next()??, p.next()??, p.next()??);
        let t = clock(time)?;
        Some(Local::new(y as i32, mo, d, t / 3600, t / 60 % 60, 0))
    }
    pub fn day(&self) -> (i32, u32, u32) {
        (self.y, self.mo, self.d)
    }
    pub fn text(&self) -> String {
        format!("{:04}-{:02}-{:02} {}", self.y, self.mo, self.d, hm(self.secs))
    }
}

pub fn hm(secs: u32) -> String {
    format!("{:02}:{:02}", secs / 3600, secs / 60 % 60)
}

/// "HH:MM" -> seconds after midnight
pub fn clock(s: &str) -> Option<u32> {
    let (h, m) = s.trim().split_once(':')?;
    let digits = |x: &str, n: std::ops::RangeInclusive<usize>| n.contains(&x.len()) && x.bytes().all(|b| b.is_ascii_digit());
    if !digits(h, 1..=2) || !digits(m, 2..=2) {
        return None;
    }
    let (h, m): (u32, u32) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(h * 3600 + m * 60)
}

/// Validated schedule; a missing or bad field falls back to the default. Hours must run overnight (end before both starts).
pub fn schedule(raw: Option<&Value>, tz_exists: &dyn Fn(&str) -> bool) -> Schedule {
    let tz = raw.and_then(|r| r.get("time_zone")).and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty() && tz_exists(t));
    let get = |k: &str, i: usize| raw.and_then(|r| r.get(k)).and_then(Value::as_str).and_then(clock).unwrap_or_else(|| clock(DEFAULT_TIMES[i]).unwrap());
    let mut s = Schedule { tz: tz.unwrap_or(DEFAULT_TZ).to_string(), weekday_start: get("weekday_start", 0), weekend_start: get("weekend_start", 1), end: get("end", 2) };
    if s.end >= s.weekday_start || s.end >= s.weekend_start {
        s.weekday_start = clock(DEFAULT_TIMES[0]).unwrap();
        s.weekend_start = clock(DEFAULT_TIMES[1]).unwrap();
        s.end = clock(DEFAULT_TIMES[2]).unwrap();
    }
    s
}

pub fn norm_bssid(s: &str) -> Option<String> {
    let b = s.trim().replace('-', ":").to_lowercase();
    let ok = b.len() == 17 && b.split(':').all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()));
    ok.then_some(b)
}

/// config.json ({"geofence": {...}}) or a flat file with the same keys. None = unreadable / not JSON.
pub fn parse_config(text: &str, source: &str, tz_exists: &dyn Fn(&str) -> bool) -> Option<Config> {
    let c: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    if !c.is_object() {
        return None;
    }
    let g = c.get("geofence").unwrap_or(&c);
    let list = |k: &str| -> Vec<String> {
        g.get(k).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).filter(|s| !s.trim().is_empty()).map(String::from).collect()).unwrap_or_default()
    };
    let mut bssids: Vec<String> = Vec::new();
    for b in list("home_bssids").iter().filter_map(|b| norm_bssid(b)) {
        if !bssids.contains(&b) {
            bssids.push(b);
        }
    }
    Some(Config {
        enabled: g.get("enabled") == Some(&Value::Bool(true)),
        targets: list("target_ssids"),
        supporting: list("supporting_ssids"),
        home_bssids: bssids,
        schedule: schedule(g.get("schedule"), tz_exists),
        source: source.to_string(),
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub active: bool,
    pub start: u32,
    pub minutes_to_start: i64,
}

/// Active from today's start (weekday / weekend) until `end` the next morning. Before `end` it is still the previous day's hours.
pub fn window(at: &Local, s: &Schedule) -> Window {
    let start = if at.dow == 0 || at.dow == 6 { s.weekend_start } else { s.weekday_start };
    let active = at.secs >= start || at.secs < s.end;
    let minutes_to_start = if active { 0 } else { ((start - at.secs) as i64 + 59) / 60 };
    Window { active, start, minutes_to_start }
}

pub fn format_hours(s: &Schedule) -> String {
    format!("Mon-Fri from {}, Sat-Sun from {}, until {} ({})", hm(s.weekday_start), hm(s.weekend_start), hm(s.end), s.tz)
}

/// Case-insensitive key; apostrophe variants and their cp437/cp1252 mojibake become "'".
/// shortcut: no Unicode NFKC folding (no std support); add the unicode-normalization crate if a listed name needs it.
pub fn key(ssid: &str) -> String {
    let mut s = ssid.to_string();
    for m in ["\u{393}\u{C7}\u{D6}", "\u{393}\u{C7}\u{FF}", "\u{E2}\u{20AC}\u{2122}", "\u{E2}\u{20AC}\u{2DC}"] {
        s = s.replace(m, "'");
    }
    s.replace(['\u{2018}', '\u{2019}', '\u{201B}', '\u{2BC}', '`', '\u{B4}'], "'").trim().to_lowercase()
}

/// Exact match after normalisation (no prefix / substring); returns the listed name.
pub fn match_any(targets: &[String], visible: &[String]) -> Option<String> {
    let keys: Vec<String> = visible.iter().map(|v| key(v)).filter(|k| !k.is_empty()).collect();
    targets.iter().find(|t| !key(t).is_empty() && keys.contains(&key(t))).cloned()
}

#[derive(Clone, Debug, Default)]
pub struct Scan {
    pub ok: bool,
    pub ssids: Vec<String>,
    pub bssids: Vec<String>,
    pub connected: Vec<String>,
    pub error: String,
    pub wifi_off: bool,
}

impl Scan {
    pub fn seen(&self) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for s in self.ssids.iter().chain(&self.connected) {
            if !s.is_empty() && !v.contains(s) {
                v.push(s.clone());
            }
        }
        v
    }
}

/// The listed network that proves "at home", or None. Scanned SSIDs and connected network names both count.
pub fn at_home(cfg: &Config, scan: &Scan) -> Option<String> {
    let seen = scan.seen();
    if let Some(m) = match_any(&cfg.targets, &seen) {
        return Some(m);
    }
    // Building access points (unique MACs, unlike chain-store names): 2 in range = home
    let mut aps: Vec<String> = Vec::new();
    for b in &scan.bssids {
        let b = b.to_lowercase();
        if cfg.home_bssids.contains(&b) && !aps.contains(&b) {
            aps.push(b);
        }
    }
    if aps.len() >= BSSIDS_NEEDED {
        return Some(format!("{} home access points", aps.len()));
    }
    // Neighbours' networks also appear elsewhere: home only when 2+ are in range together
    let sup: Vec<&str> = cfg.supporting.iter().filter(|s| match_any(std::slice::from_ref(s), &seen).is_some()).map(String::as_str).collect();
    (sup.len() >= 2).then(|| sup.join(" + "))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Decision {
    pub should_lock: bool,
    pub matched: String,
    pub reason: String,
    pub visible: Vec<String>,
    pub enabled: bool,
    pub in_window: bool,
    pub targets: Vec<String>,
    pub error: String,
}

pub fn decide(cfg: Option<&Config>, scan: Option<&Scan>, win: Option<&Window>) -> Decision {
    let mut d = Decision { enabled: cfg.is_some_and(|c| c.enabled), in_window: win.is_some_and(|w| w.active), ..Default::default() };
    let Some(cfg) = cfg else {
        d.reason = "Geofence config not readable - not locking (fail open)".into();
        d.error = "config unreadable".into();
        return d;
    };
    d.targets = cfg.targets.clone();
    if !cfg.enabled {
        d.reason = "Geofence disabled in the config".into();
        return d;
    }
    if !d.in_window {
        d.reason = format!("Outside the lockout hours ({})", format_hours(&cfg.schedule));
        return d;
    }
    let Some(scan) = scan else {
        d.reason = "No Wi-Fi check - not locking".into();
        d.error = "no scan".into();
        return d;
    };
    d.visible = scan.seen();
    if let Some(m) = at_home(cfg, scan) {
        d.reason = format!("At home ('{m}' in range) during the lockout hours");
        d.matched = m;
        d.should_lock = true;
        return d;
    }
    // Wi-Fi switched OFF must not unlock the PC (fail closed); any other scan error never locks (fail open)
    if !scan.ok {
        d.error = scan.error.clone();
        if scan.wifi_off {
            d.should_lock = true;
            d.reason = "Wi-Fi is switched off during the lockout hours - locking until it is back on".into();
        } else {
            d.reason = format!("Wi-Fi check failed - not locking: {}", d.error);
        }
        return d;
    }
    if scan.ssids.is_empty() && scan.connected.is_empty() {
        d.error = "the Wi-Fi scan saw no networks (Location services off?)".into();
    }
    d.reason = format!("Not at home: no listed Wi-Fi network in range ({})", cfg.targets.join(", "));
    d
}

#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub id: u32,
    pub user: String,
}

/// Every active session of a standard user; never an Administrator, nothing at all when the admin lookup failed ("*").
pub fn lock_sessions(sessions: &[Session], admins: &[String]) -> Vec<Session> {
    if admins.iter().any(|a| a == "*") {
        return Vec::new();
    }
    sessions.iter().filter(|s| !s.user.is_empty() && !admins.iter().any(|a| a.eq_ignore_ascii_case(&s.user))).cloned().collect()
}

pub fn clamp_simulate(secs: i64) -> u64 {
    secs.clamp(10, 600) as u64
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }
    pub fn tz_any(_: &str) -> bool {
        true
    }
    // Fictional networks only: the real ones live in the local config file
    pub const CFG: &str = r#"{"geofence":{"enabled":true,"target_ssids":["HomeNet","HomeNet-2"],"supporting_ssids":["ShopA","ShopB","ShopC"],
        "home_bssids":["02:00:00:00:0a:01","02-00-00-00-0A-02","02:00:00:00:0a:03","02:00:00:00:0a:04","02:00:00:00:0a:05","02:00:00:00:0a:06","nonsense"],
        "schedule":{"time_zone":"W. Europe Standard Time","weekday_start":"14:00","weekend_start":"12:00","end":"05:00"}}}"#;
    pub fn cfg() -> Config {
        parse_config(CFG, "test", &tz_any).unwrap()
    }
    fn scan(ok: bool, ssids: &[&str], connected: &[&str], bssids: &[&str], error: &str, off: bool) -> Scan {
        Scan { ok, ssids: v(ssids), connected: v(connected), bssids: v(bssids), error: error.into(), wifi_off: off }
    }
    fn inside() -> Window {
        Window { active: true, start: 14 * 3600, minutes_to_start: 0 }
    }
    fn outside() -> Window {
        Window { active: false, start: 14 * 3600, minutes_to_start: 120 }
    }

    #[test]
    fn t01_config_parsed_wrapped_and_flat() {
        let c = cfg();
        assert!(c.enabled && c.targets == v(&["HomeNet", "HomeNet-2"]) && c.supporting == v(&["ShopA", "ShopB", "ShopC"]));
        assert_eq!(c.home_bssids.len(), 6);
        assert!(c.home_bssids.contains(&"02:00:00:00:0a:02".to_string()));
        let flat = parse_config(r#"{"enabled":true,"target_ssids":["X"]}"#, "f", &tz_any).unwrap();
        assert!(flat.enabled && flat.targets == v(&["X"]));
        assert!(parse_config("not json", "x", &tz_any).is_none());
        assert!(!parse_config(r#"{"geofence":{"enabled":"yes"}}"#, "x", &tz_any).unwrap().enabled);
    }

    #[test]
    fn t02_schedule_defaults() {
        let s = cfg().schedule;
        assert_eq!(s, Schedule { tz: DEFAULT_TZ.into(), weekday_start: 14 * 3600, weekend_start: 12 * 3600, end: 5 * 3600 });
    }

    #[test]
    fn t03_hours_boundaries() {
        let s = cfg().schedule;
        let cases = [
            ("2026-11-16 13:59", false), ("2026-11-16 14:00", true), ("2026-11-16 23:30", true), ("2026-11-17 00:30", true),
            ("2026-11-17 04:59", true), ("2026-11-17 05:00", false), ("2026-11-17 12:30", false), ("2026-11-20 13:00", false),
            ("2026-11-20 14:00", true), ("2026-11-21 04:59", true), ("2026-11-21 05:00", false), ("2026-11-21 11:59", false),
            ("2026-11-21 12:00", true), ("2026-11-22 12:00", true), ("2026-11-22 11:00", false), ("2026-11-23 04:00", true),
            ("2026-11-23 12:30", false),
        ];
        let wrong: Vec<_> = cases.iter().filter(|(t, a)| window(&Local::parse(t).unwrap(), &s).active != *a).collect();
        assert!(wrong.is_empty(), "{wrong:?}");
        assert_eq!(Local::parse("2026-11-16 00:00").unwrap().dow, 1); // Monday
    }

    #[test]
    fn t04_minutes_to_start() {
        let w = window(&Local::parse("2026-11-16 13:52").unwrap(), &cfg().schedule);
        assert!(!w.active && w.minutes_to_start == 8);
    }

    #[test]
    fn t05_bad_schedule_falls_back() {
        let only_we = |t: &str| t == DEFAULT_TZ;
        let bad = schedule(Some(&serde_json::json!({"time_zone":"Mars/Olympus","weekday_start":"25:00","weekend_start":"x","end":"05:00"})), &only_we);
        let day = schedule(Some(&serde_json::json!({"weekday_start":"08:00","weekend_start":"09:00","end":"17:00"})), &only_we);
        assert!(bad.tz == DEFAULT_TZ && bad.weekday_start == 14 * 3600 && bad.weekend_start == 12 * 3600);
        assert!(day.weekday_start == 14 * 3600 && day.end == 5 * 3600);
    }

    #[test]
    fn t07_match_exact_case_trim() {
        let t = v(&["HomeNet", "HomeNet-2"]);
        assert_eq!(match_any(&t, &v(&["Other", "homenet"])).as_deref(), Some("HomeNet"));
        assert_eq!(match_any(&t, &v(&["  HOMENET-2 "])).as_deref(), Some("HomeNet-2"));
    }

    #[test]
    fn t08_no_prefix_match() {
        assert_eq!(match_any(&v(&["HomeNet", "HomeNet-2"]), &v(&["HomeNet-5G", "HomeNet2", "Home", "MyHomeNet"])), None);
    }

    #[test]
    fn t09_apostrophes_and_mojibake() {
        let curly = "Flo\u{2019}s WiFi";
        let oem = "Flo\u{393}\u{C7}\u{D6}s WiFi";
        assert!(match_any(&v(&["Flo's WiFi"]), &v(&[curly])).is_some());
        assert!(match_any(&v(&[curly]), &v(&[oem])).is_some());
    }

    #[test]
    fn t10_bssid_normalised() {
        assert_eq!(norm_bssid(" 02-00-00-00-0A-02").as_deref(), Some("02:00:00:00:0a:02"));
        assert_eq!(norm_bssid("02:00:00:00:0a"), None);
        assert_eq!(norm_bssid("zz:00:00:00:0a:02"), None);
    }

    #[test]
    fn t11_home_inside_locks_outside_not() {
        let h = scan(true, &["HomeNet", "Cafe"], &[], &[], "", false);
        assert!(decide(Some(&cfg()), Some(&h), Some(&inside())).should_lock);
        assert!(!decide(Some(&cfg()), Some(&h), Some(&outside())).should_lock);
    }

    #[test]
    fn t12_blind_scan_but_connected_home_locks() {
        let b = scan(true, &[], &["HomeNet"], &[], "", false);
        assert!(decide(Some(&cfg()), Some(&b), Some(&inside())).should_lock);
    }

    #[test]
    fn t13_away_disabled_unreadable_never_lock() {
        let c = cfg();
        let away = scan(true, &["Cafe"], &["Cafe"], &[], "", false);
        let h = scan(true, &["HomeNet"], &[], &[], "", false);
        let off = Config { enabled: false, ..c.clone() };
        assert!(!decide(Some(&c), Some(&away), Some(&inside())).should_lock);
        assert!(!decide(Some(&off), Some(&h), Some(&inside())).should_lock);
        let d = decide(None, Some(&h), Some(&inside()));
        assert!(!d.should_lock && !d.error.is_empty());
    }

    #[test]
    fn t14_scan_error_open_wifi_off_closed() {
        let c = cfg();
        let fail = scan(false, &[], &[], &[], "WlanOpenHandle error 1062 (wlansvc not running)", false);
        let off = scan(false, &[], &[], &[], "no Wi-Fi interface", true);
        let d = decide(Some(&c), Some(&fail), Some(&inside()));
        assert!(!d.should_lock && d.error.contains("wlansvc"));
        assert!(decide(Some(&c), Some(&off), Some(&inside())).should_lock);
        assert!(!decide(Some(&c), Some(&off), Some(&outside())).should_lock);
        assert!(!decide(Some(&c), None, Some(&inside())).should_lock);
    }

    #[test]
    fn t15_two_home_access_points_lock() {
        let hall = scan(true, &["ShopC"], &["Phone hotspot"], &["02:00:00:00:0A:01", "02:00:00:00:0a:05"], "", false);
        let d = decide(Some(&cfg()), Some(&hall), Some(&inside()));
        assert!(d.should_lock && d.matched == "2 home access points");
    }

    #[test]
    fn t16_one_ap_or_one_shop_no_lock_two_shops_lock() {
        let one = scan(true, &["ShopA"], &[], &["02:00:00:00:0a:06", "02:00:00:00:0a:06"], "", false);
        let other_branch = scan(true, &["ShopA", "ShopB", "ShopC"], &[], &["02:00:00:11:22:33", "02:00:00:11:22:34"], "", false);
        assert!(!decide(Some(&cfg()), Some(&one), Some(&inside())).should_lock);
        let d = decide(Some(&cfg()), Some(&other_branch), Some(&inside()));
        assert!(d.should_lock && d.matched == "ShopA + ShopB + ShopC");
    }

    #[test]
    fn t17_empty_scan_reported_no_lock() {
        let d = decide(Some(&cfg()), Some(&scan(true, &[], &[], &[], "", false)), Some(&inside()));
        assert!(!d.should_lock && d.error.contains("no networks"));
    }

    #[test]
    fn t18_lock_sessions_standard_users_only() {
        let s = vec![
            Session { id: 1, user: "daily".into() },
            Session { id: 2, user: "Backup Admin".into() },
            Session { id: 3, user: "".into() },
            Session { id: 4, user: "testuser".into() },
        ];
        let ids: Vec<u32> = lock_sessions(&s, &v(&["Administrator", "backup admin", "Second Admin"])).iter().map(|x| x.id).collect();
        assert_eq!(ids, vec![1, 4]);
    }

    #[test]
    fn t19_admin_lookup_failed_locks_nothing() {
        assert!(lock_sessions(&[Session { id: 1, user: "daily".into() }], &v(&["*"])).is_empty());
    }

    #[test]
    fn t20_simulate_clamped_10_to_600() {
        assert_eq!((clamp_simulate(1), clamp_simulate(30), clamp_simulate(9999)), (10, 30, 600));
    }

    #[test]
    fn t21_clock_parse() {
        assert_eq!(clock("05:00"), Some(5 * 3600));
        assert_eq!(clock(" 9:30 "), Some(9 * 3600 + 1800));
        assert!(clock("24:00").is_none() && clock("12:60").is_none() && clock("x").is_none() && clock("12:000").is_none());
    }
}
