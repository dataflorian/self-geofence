//! Windows calls: time zone clock, Wi-Fi scan, connected networks, sessions, admins, lock, Wi-Fi / Location repair, log.
use crate::logic::{Local, Scan, Session};
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{SYSTEMTIME, WIN32_ERROR};
use windows_sys::Win32::System::Time::{EnumDynamicTimeZoneInformation, SystemTimeToTzSpecificLocalTimeEx, DYNAMIC_TIME_ZONE_INFORMATION};

pub fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn from_w(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe {
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
}

// ---------------------------------------------------------------- clock in a fixed Windows time zone

pub type Tz = DYNAMIC_TIME_ZONE_INFORMATION;

/// Looked up once per config load (registry enumeration); converting is then one cheap call per tick.
pub fn find_tz(name: &str) -> Option<Tz> {
    for i in 0.. {
        let mut d: Tz = unsafe { std::mem::zeroed() };
        if unsafe { EnumDynamicTimeZoneInformation(i, &mut d) } != 0 {
            return None;
        }
        let k = &d.TimeZoneKeyName;
        let n = k.iter().position(|&c| c == 0).unwrap_or(k.len());
        if String::from_utf16_lossy(&k[..n]).eq_ignore_ascii_case(name) {
            return Some(d);
        }
    }
    None
}

fn local_of(st: &SYSTEMTIME) -> Local {
    Local::new(st.wYear as i32, st.wMonth as u32, st.wDay as u32, st.wHour as u32, st.wMinute as u32, st.wSecond as u32)
}

/// UTC -> wall clock of the zone (independent of the PC's user-changeable time zone); PC local time if the conversion fails.
pub fn utc_to(tz: Option<&Tz>, utc: &SYSTEMTIME) -> Local {
    let mut out: SYSTEMTIME = unsafe { std::mem::zeroed() };
    if let Some(tz) = tz {
        if unsafe { SystemTimeToTzSpecificLocalTimeEx(tz, utc, &mut out) } != 0 {
            return local_of(&out);
        }
    }
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut out) };
    local_of(&out)
}

pub fn now_in(tz: Option<&Tz>) -> Local {
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetSystemTime(&mut st) };
    utc_to(tz, &st)
}

pub fn pc_local_text() -> String {
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut st) };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond)
}

// ---------------------------------------------------------------- Wi-Fi

/// Native WLAN API, Windows' cached lists only (never WlanScan: no extra radio scans, no effect on the connection).
/// Ok((interfaces, ssids, bssids)) or the API error.
fn wlan() -> Result<(u32, Vec<String>, Vec<String>), String> {
    use windows_sys::Win32::NetworkManagement::WiFi::*;
    let (mut ver, mut h) = (0u32, null_mut());
    let e = unsafe { WlanOpenHandle(2, null(), &mut ver, &mut h) };
    if e != 0 {
        return Err(format!("WlanOpenHandle error {e}"));
    }
    let mut ssids: Vec<String> = Vec::new();
    let mut bssids: Vec<String> = Vec::new();
    let mut il: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
    let e = unsafe { WlanEnumInterfaces(h, null(), &mut il) };
    if e != 0 {
        unsafe { WlanCloseHandle(h, null()) };
        return Err(format!("WlanEnumInterfaces error {e}"));
    }
    let n = unsafe { (*il).dwNumberOfItems };
    for i in 0..n as usize {
        let guid = unsafe { (*(*il).InterfaceInfo.as_ptr().add(i)).InterfaceGuid };
        let mut nl: *mut WLAN_AVAILABLE_NETWORK_LIST = null_mut();
        if unsafe { WlanGetAvailableNetworkList(h, &guid, 0, null(), &mut nl) } == 0 {
            for j in 0..unsafe { (*nl).dwNumberOfItems } as usize {
                let s = unsafe { &(*(*nl).Network.as_ptr().add(j)).dot11Ssid };
                let len = (s.uSSIDLength as usize).min(32);
                let name = String::from_utf8_lossy(&s.ucSSID[..len]).into_owned();
                if len > 0 && !ssids.contains(&name) {
                    ssids.push(name);
                }
            }
            unsafe { WlanFreeMemory(nl as *const c_void) };
        }
        let mut bl: *mut WLAN_BSS_LIST = null_mut();
        if unsafe { WlanGetNetworkBssList(h, &guid, null(), dot11_BSS_type_any, 0, null(), &mut bl) } == 0 {
            for j in 0..unsafe { (*bl).dwNumberOfItems } as usize {
                let m = unsafe { (*(*bl).wlanBssEntries.as_ptr().add(j)).dot11Bssid };
                let mac = m.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(":");
                if !bssids.contains(&mac) {
                    bssids.push(mac);
                }
            }
            unsafe { WlanFreeMemory(bl as *const c_void) };
        }
    }
    unsafe {
        WlanFreeMemory(il as *const c_void);
        WlanCloseHandle(h, null());
    }
    Ok((n, ssids, bssids))
}

/// Saved Wi-Fi profile names (no Location permission needed): lets setup offer home while the scan is blind or away.
pub fn wifi_profiles() -> Vec<String> {
    use windows_sys::Win32::NetworkManagement::WiFi::*;
    let mut out = Vec::new();
    let (mut ver, mut h) = (0u32, null_mut());
    if unsafe { WlanOpenHandle(2, null(), &mut ver, &mut h) } != 0 {
        return out;
    }
    let mut il: *mut WLAN_INTERFACE_INFO_LIST = null_mut();
    if unsafe { WlanEnumInterfaces(h, null(), &mut il) } == 0 {
        for i in 0..unsafe { (*il).dwNumberOfItems } as usize {
            let guid = unsafe { (*(*il).InterfaceInfo.as_ptr().add(i)).InterfaceGuid };
            let mut pl: *mut WLAN_PROFILE_INFO_LIST = null_mut();
            if unsafe { WlanGetProfileList(h, &guid, null(), &mut pl) } == 0 {
                for j in 0..unsafe { (*pl).dwNumberOfItems } as usize {
                    let n = from_w(unsafe { (*(*pl).ProfileInfo.as_ptr().add(j)).strProfileName.as_ptr() });
                    if !n.is_empty() && !out.contains(&n) {
                        out.push(n);
                    }
                }
                unsafe { WlanFreeMemory(pl as *const c_void) };
            }
        }
        unsafe { WlanFreeMemory(il as *const c_void) };
    }
    unsafe { WlanCloseHandle(h, null()) };
    out
}

/// Windows time zone key of this PC (e.g. "W. Europe Standard Time"), written into the config at setup.
pub fn tz_key() -> String {
    let mut d: Tz = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::Time::GetDynamicTimeZoneInformation(&mut d) };
    from_w(d.TimeZoneKeyName.as_ptr())
}

/// Enabled local accounts that are not administrators: the accounts the lock applies to.
pub fn standard_accounts() -> Vec<String> {
    use windows_sys::Win32::NetworkManagement::NetManagement::*;
    let admins = local_admins();
    let mut out = Vec::new();
    let (mut buf, mut read, mut total) = (null_mut(), 0u32, 0u32);
    if unsafe { NetUserEnum(null(), 1, FILTER_NORMAL_ACCOUNT, &mut buf, MAX_PREFERRED_LENGTH, &mut read, &mut total, null_mut()) } != 0 {
        return out;
    }
    for u in unsafe { std::slice::from_raw_parts(buf as *const USER_INFO_1, read as usize) } {
        let name = from_w(u.usri1_name);
        if u.usri1_flags & UF_ACCOUNTDISABLE == 0 && !admins.iter().any(|a| a.eq_ignore_ascii_case(&name)) {
            out.push(name);
        }
    }
    unsafe { NetApiBufferFree(buf as *const c_void) };
    out
}

/// WifiOff = no Wi-Fi interface at all (adapter / service off). An API error is NOT Wi-Fi off (fail open).
pub fn scan(with_connected: bool) -> Scan {
    let connected = if with_connected { connected_networks() } else { Vec::new() };
    match wlan() {
        Ok((n, ssids, bssids)) => Scan { ok: n > 0, ssids, bssids, connected, error: if n > 0 { String::new() } else { "no Wi-Fi interface".into() }, wifi_off: n == 0 },
        Err(e) => Scan { ok: false, connected, error: format!("wlanapi: {e}"), ..Default::default() },
    }
}

/// Names of the connected networks (Network List Manager: what Get-NetConnectionProfile shows). A Wi-Fi profile is named
/// after its SSID; Windows may add " 2" to a re-created profile. Needs no Location permission, so it sees home when the scan is blind.
pub fn connected_networks() -> Vec<String> {
    use windows::Win32::Networking::NetworkListManager::*;
    use windows::Win32::System::Com::*;
    let mut out: Vec<String> = Vec::new();
    com();
    unsafe {
        let Ok(nlm) = CoCreateInstance::<_, INetworkListManager>(&NetworkListManager, None, CLSCTX_ALL) else { return out };
        let Ok(en) = nlm.GetNetworks(NLM_ENUM_NETWORK_CONNECTED) else { return out };
        loop {
            let mut one = [None];
            let mut got = 0u32;
            if en.Next(&mut one, Some(&mut got)).is_err() || got == 0 {
                break;
            }
            let Some(Ok(name)) = one[0].take().map(|n| n.GetName()) else { continue };
            let name = name.to_string();
            if let Some((base, num)) = name.rsplit_once(' ') {
                if !base.trim().is_empty() && !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit()) {
                    out.push(base.trim_end().to_string());
                }
            }
            if !name.is_empty() {
                out.push(name);
            }
        }
    }
    out.dedup();
    out
}

/// Keeps the process MTA alive for good (never released), so every thread is implicitly MTA. Per-thread init/uninit would tear
/// the MTA down and leave the `windows` crate's cached WinRT factories dangling (access violation, seen with Radio + NLM).
fn com() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = unsafe { windows::Win32::System::Com::CoIncrementMTAUsage() };
    });
}

// ---------------------------------------------------------------- sessions, admins, lock

use windows_sys::Win32::System::RemoteDesktop::*;

pub fn active_sessions() -> Vec<Session> {
    let mut out = Vec::new();
    let (mut p, mut c): (*mut WTS_SESSION_INFOW, u32) = (null_mut(), 0);
    if unsafe { WTSEnumerateSessionsW(WTS_CURRENT_SERVER_HANDLE, 0, 1, &mut p, &mut c) } == 0 {
        return out;
    }
    for i in 0..c as usize {
        let si = unsafe { &*p.add(i) };
        if si.State != WTSActive {
            continue;
        }
        let (mut b, mut n): (*mut u16, u32) = (null_mut(), 0);
        let mut user = String::new();
        if unsafe { WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, si.SessionId, WTSUserName, &mut b, &mut n) } != 0 {
            user = from_w(b);
            unsafe { WTSFreeMemory(b as *mut c_void) };
        }
        out.push(Session { id: si.SessionId, user });
    }
    unsafe { WTSFreeMemory(p as *mut c_void) };
    out
}

/// Members of the local Administrators group (S-1-5-32-544, name is localised). ["*"] on error = treat everyone as admin.
pub fn local_admins() -> Vec<String> {
    use windows_sys::Win32::NetworkManagement::NetManagement::*;
    use windows_sys::Win32::Security::*;
    unsafe {
        let mut sid = [0u8; 68];
        let mut sid_len = sid.len() as u32;
        if CreateWellKnownSid(WinBuiltinAdministratorsSid, null_mut(), sid.as_mut_ptr() as *mut c_void, &mut sid_len) == 0 {
            return vec!["*".into()];
        }
        let (mut name, mut dom) = ([0u16; 256], [0u16; 256]);
        let (mut nl, mut dl, mut use_) = (256u32, 256u32, 0);
        if LookupAccountSidW(null(), sid.as_ptr() as *mut c_void, name.as_mut_ptr(), &mut nl, dom.as_mut_ptr(), &mut dl, &mut use_) == 0 {
            return vec!["*".into()];
        }
        let (mut buf, mut read, mut total) = (null_mut(), 0u32, 0u32);
        if NetLocalGroupGetMembers(null(), name.as_ptr(), 1, &mut buf, MAX_PREFERRED_LENGTH, &mut read, &mut total, null_mut()) != 0 {
            return vec!["*".into()];
        }
        let items = std::slice::from_raw_parts(buf as *const LOCALGROUP_MEMBERS_INFO_1, read as usize);
        let out: Vec<String> = items.iter().map(|m| from_w(m.lgrmi1_name)).collect();
        NetApiBufferFree(buf as *const c_void);
        if out.is_empty() { vec!["*".into()] } else { out }
    }
}

/// 0 = done, else the Win32 error. Apps keep running; Windows shows the lock screen. Never a logoff.
pub fn disconnect(id: u32) -> u32 {
    if unsafe { WTSDisconnectSession(WTS_CURRENT_SERVER_HANDLE, id, 0) } != 0 {
        return 0;
    }
    let err = unsafe { windows_sys::Win32::Foundation::GetLastError() };
    // tsdiscon.exe is absent on some Windows Home builds; WTSDisconnectSession is the primary path
    let exe = std::path::Path::new(&std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into())).join(r"System32\tsdiscon.exe");
    if exe.exists() {
        use std::os::windows::process::CommandExt;
        if std::process::Command::new(exe).arg(id.to_string()).creation_flags(0x0800_0000).status().is_ok_and(|s| s.success()) {
            return 0;
        }
    }
    err
}

/// Non-blocking message box in the session (MB_OK | MB_ICONINFORMATION | MB_TOPMOST), closes itself after the timeout.
pub fn notify(id: u32, title: &str, msg: &str, seconds: u32) {
    let (t, m) = (w(title), w(msg));
    let mut r = 0;
    unsafe { WTSSendMessageW(WTS_CURRENT_SERVER_HANDLE, id, t.as_ptr(), ((t.len() - 1) * 2) as u32, m.as_ptr(), ((m.len() - 1) * 2) as u32, 0x40040, seconds, &mut r, 0) };
}

pub fn own_session() -> u32 {
    let mut s = 0;
    unsafe { windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId(std::process::id(), &mut s) };
    s
}

pub fn lock_workstation() -> bool {
    unsafe { windows_sys::Win32::System::Shutdown::LockWorkStation() != 0 }
}

/// One instance per machine of the enforcer (a second scheduled-task start exits).
pub fn single_instance(name: &str) -> bool {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    let n = w(name);
    let h = unsafe { windows_sys::Win32::System::Threading::CreateMutexW(null(), 0, n.as_ptr()) };
    !h.is_null() && unsafe { GetLastError() } != ERROR_ALREADY_EXISTS
}

// ---------------------------------------------------------------- Wi-Fi / Location repair (SYSTEM)

use windows_sys::Win32::System::Registry::*;

const LOC_STORE: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\location";
const LOC_POLICY: &str = r"SOFTWARE\Policies\Microsoft\Windows\AppPrivacy";
const LFSVC_CFG: &str = r"SYSTEM\CurrentControlSet\Services\lfsvc\Service\Configuration";

fn reg_dword(path: &str, name: &str) -> Option<u32> {
    let (p, n) = (w(path), w(name));
    let (mut v, mut len) = (0u32, 4u32);
    (unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, p.as_ptr(), n.as_ptr(), RRF_RT_REG_DWORD, null_mut(), &mut v as *mut u32 as *mut c_void, &mut len) } == 0).then_some(v)
}

fn reg_sz(path: &str, name: &str) -> Option<String> {
    let (p, n) = (w(path), w(name));
    let mut buf = [0u16; 64];
    let mut len = (buf.len() * 2) as u32;
    (unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, p.as_ptr(), n.as_ptr(), RRF_RT_REG_SZ, null_mut(), buf.as_mut_ptr() as *mut c_void, &mut len) } == 0).then(|| from_w(buf.as_ptr()))
}

/// RegSetKeyValueW creates the key when missing.
pub fn reg_set(path: &str, name: &str, kind: u32, data: &[u8]) -> Result<(), String> {
    let (p, n) = (w(path), w(name));
    let e = unsafe { RegSetKeyValueW(HKEY_LOCAL_MACHINE, p.as_ptr(), n.as_ptr(), kind, data.as_ptr() as *const c_void, data.len() as u32) };
    if e == 0 { Ok(()) } else { Err(format!("{name} error {e}")) }
}

mod svc {
    use super::*;
    use windows_sys::Win32::System::Services::*;
    pub struct H(pub SC_HANDLE);
    impl Drop for H {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CloseServiceHandle(self.0) };
            }
        }
    }
    pub fn open(name: &str) -> Result<(H, H), String> {
        let scm = H(unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) });
        if scm.0.is_null() {
            return Err(format!("OpenSCManager error {}", last()));
        }
        let n = w(name);
        let s = H(unsafe { OpenServiceW(scm.0, n.as_ptr(), SERVICE_QUERY_STATUS | SERVICE_QUERY_CONFIG | SERVICE_CHANGE_CONFIG | SERVICE_START | SERVICE_STOP) });
        if s.0.is_null() {
            return Err(format!("OpenService {name} error {}", last()));
        }
        Ok((scm, s))
    }
    pub fn last() -> WIN32_ERROR {
        unsafe { windows_sys::Win32::Foundation::GetLastError() }
    }
    pub fn running(s: &H) -> bool {
        let mut st: SERVICE_STATUS = unsafe { std::mem::zeroed() };
        unsafe { QueryServiceStatus(s.0, &mut st) != 0 && st.dwCurrentState == SERVICE_RUNNING }
    }
    pub fn disabled(s: &H) -> bool {
        let mut buf = vec![0u64; 1024];
        let mut need = 0;
        unsafe { QueryServiceConfigW(s.0, buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW, 8192, &mut need) != 0 && (*(buf.as_ptr() as *const QUERY_SERVICE_CONFIGW)).dwStartType == SERVICE_DISABLED }
    }
    pub fn set_start(s: &H, start: SERVICE_START_TYPE) -> bool {
        unsafe { ChangeServiceConfigW(s.0, SERVICE_NO_CHANGE, start, SERVICE_NO_CHANGE, null(), null(), null_mut(), null(), null(), null(), null()) != 0 }
    }
    pub fn start(s: &H) -> Result<(), String> {
        if unsafe { StartServiceW(s.0, 0, null()) } != 0 || last() == ERROR_SERVICE_ALREADY_RUNNING {
            Ok(())
        } else {
            Err(format!("StartService error {}", last()))
        }
    }
    pub fn restart(s: &H) -> Result<(), String> {
        let mut st: SERVICE_STATUS = unsafe { std::mem::zeroed() };
        unsafe { ControlService(s.0, SERVICE_CONTROL_STOP, &mut st) };
        for _ in 0..30 {
            if unsafe { QueryServiceStatus(s.0, &mut st) } == 0 || st.dwCurrentState == SERVICE_STOPPED {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        start(s)
    }
    use windows_sys::Win32::Foundation::ERROR_SERVICE_ALREADY_RUNNING;
}

/// Disabled physical Wi-Fi adapters (*PhysicalMediaType 9 = native 802.11) are re-enabled.
fn enable_wifi_adapters() -> Result<Vec<String>, String> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
    let mut done = Vec::new();
    unsafe {
        let set = SetupDiGetClassDevsW(&GUID_DEVCLASS_NET, null(), null_mut(), DIGCF_PRESENT);
        if set as isize == -1 {
            return Err("SetupDiGetClassDevs failed".into());
        }
        for i in 0.. {
            let mut info: SP_DEVINFO_DATA = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
            if SetupDiEnumDeviceInfo(set, i, &mut info) == 0 {
                break;
            }
            let (mut status, mut problem) = (0u32, 0u32);
            if CM_Get_DevNode_Status(&mut status, &mut problem, info.DevInst, 0) != CR_SUCCESS || problem != CM_PROB_DISABLED {
                continue;
            }
            let key = SetupDiOpenDevRegKey(set, &info, DICS_FLAG_GLOBAL, 0, DIREG_DRV, KEY_READ);
            if key as isize == -1 {
                continue;
            }
            let (n, mut v, mut len) = (w("*PhysicalMediaType"), 0u32, 4u32);
            let wifi = RegGetValueW(key, null(), n.as_ptr(), RRF_RT_REG_DWORD, null_mut(), &mut v as *mut u32 as *mut c_void, &mut len) == 0 && v == 9;
            RegCloseKey(key);
            if wifi {
                let r = CM_Enable_DevNode(info.DevInst, 0);
                done.push(if r == CR_SUCCESS { "Wi-Fi adapter enabled".to_string() } else { format!("adapter enable error {r}") });
            }
        }
        SetupDiDestroyDeviceInfoList(set);
    }
    Ok(done)
}

/// Software-off Wi-Fi radio (Wi-Fi toggle / airplane mode) back on. Returns (changes, still off).
fn wifi_radio_on() -> Result<(Vec<String>, bool), String> {
    use windows::Devices::Radios::*;
    // WinRT async with a 3 s cap, so a hung radio stack never stalls the tick loop
    com();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let r = (|| -> windows::core::Result<(Vec<String>, bool)> {
            let mut done = Vec::new();
            let mut still_off = false;
            for r in Radio::GetRadiosAsync()?.join()? {
                if r.Kind()? == RadioKind::WiFi && r.State()? != RadioState::On {
                    let res = r.SetStateAsync(RadioState::On)?.join()?;
                    done.push(format!("Wi-Fi radio switched on ({res:?})"));
                    still_off |= res != RadioAccessStatus::Allowed;
                }
            }
            Ok((done, still_off))
        })();
        let _ = tx.send(r.map_err(|e| e.message()));
    });
    rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap_or_else(|_| Err("timeout".into()))
}

/// Wi-Fi may not be switched off to dodge the lockout: Location (24H2+ scans are blind without it), WLAN service, adapter, radio.
/// Returns (what it changed or why it failed, radio still off).
pub fn restore_wifi() -> (String, bool) {
    let mut done: Vec<String> = Vec::new();
    let mut loc = || -> Result<(), String> {
        if reg_sz(LOC_STORE, "Value").as_deref() != Some("Allow") {
            let v: Vec<u8> = w("Allow").iter().flat_map(|c| c.to_le_bytes()).collect();
            reg_set(LOC_STORE, "Value", REG_SZ, &v)?;
            done.push("Location services switched on".into());
        }
        if reg_dword(LOC_POLICY, "LetAppsAccessLocation") != Some(1) {
            reg_set(LOC_POLICY, "LetAppsAccessLocation", REG_DWORD, &1u32.to_le_bytes())?;
            done.push("Location locked on by policy".into());
        }
        let (_scm, lf) = svc::open("lfsvc")?;
        // 24H2+: Settings' device switch is lfsvc Status, not ConsentStore
        if reg_dword(LFSVC_CFG, "Status") != Some(1) {
            reg_set(LFSVC_CFG, "Status", REG_DWORD, &1u32.to_le_bytes())?;
            svc::restart(&lf)?;
            done.push("Location device switch turned on".into());
        }
        if !svc::running(&lf) {
            svc::start(&lf)?;
            done.push("Geolocation service started".into());
        }
        Ok(())
    };
    if let Err(e) = loc() {
        done.push(format!("location: {e}"));
    }
    match svc::open("WlanSvc") {
        Ok((_scm, s)) => {
            if svc::disabled(&s) && svc::set_start(&s, windows_sys::Win32::System::Services::SERVICE_AUTO_START) {
                done.push("WLAN service re-enabled".into());
            }
            if !svc::running(&s) {
                match svc::start(&s) {
                    Ok(()) => done.push("WLAN service started".into()),
                    Err(e) => done.push(format!("WLAN service: {e}")),
                }
            }
        }
        Err(e) => done.push(format!("WLAN service: {e}")),
    }
    match enable_wifi_adapters() {
        Ok(v) => done.extend(v),
        Err(e) => done.push(format!("adapter: {e}")),
    }
    let mut still_off = false;
    match wifi_radio_on() {
        Ok((v, off)) => {
            done.extend(v);
            still_off = off;
        }
        Err(e) => done.push(format!("radio: {e}")),
    }
    (done.join("; "), still_off)
}

// ---------------------------------------------------------------- log

pub fn log(path: &std::path::Path, line: &str) {
    use std::io::Write;
    if std::fs::metadata(path).is_ok_and(|m| m.len() > 1 << 20) {
        let _ = std::fs::rename(path, path.with_extension("log.old"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[{}] {line}", pc_local_text());
    }
}
