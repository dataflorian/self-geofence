//! Install / service / tray. One exe: `--install` (setup window, admin), `--service` (SYSTEM enforcer under the SCM),
//! `--tray` (status icon in each user session, display only), `--uninstall` (admin, from Settings > Apps).
use crate::win::{self, w};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Services::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub const SERVICE: &str = "SelfGeofence";
const DISPLAY: &str = "Self Geofence (home lockout)";
const RUN_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
const UNINSTALL_KEY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\SelfGeofence";
const EXE: &str = "SelfGeofence.exe"; // installed name of self-geofence-setup.exe

pub fn install_dir() -> PathBuf {
    PathBuf::from(std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into())).join("SelfGeofence")
}
pub fn data_dir() -> PathBuf {
    crate::program_data().join("SelfGeofence")
}

/// The embedded icon (assets/app.rc, id 1) at the small (tray) or large size of this display.
fn app_icon(small: bool) -> HICON {
    unsafe {
        let hi = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(null());
        let (cx, cy) = if small { (SM_CXSMICON, SM_CYSMICON) } else { (SM_CXICON, SM_CYICON) };
        LoadImageW(hi, 1 as windows_sys::core::PCWSTR, IMAGE_ICON, GetSystemMetrics(cx), GetSystemMetrics(cy), LR_DEFAULTCOLOR) as HICON
    }
}

fn msg(text: &str, flags: u32) -> i32 {
    let (t, c) = (w(text), w("Self Geofence"));
    unsafe { MessageBoxW(null_mut(), t.as_ptr(), c.as_ptr(), flags) }
}

// ---------------------------------------------------------------- elevation

fn elevated() -> bool {
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut t = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut t) == 0 {
            return false;
        }
        let mut e = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut len = 0;
        let ok = GetTokenInformation(t, TokenElevation, &mut e as *mut _ as *mut c_void, size_of::<TOKEN_ELEVATION>() as u32, &mut len) != 0;
        CloseHandle(t);
        ok && e.TokenIsElevated != 0
    }
}

/// Re-runs this exe with `arg` through the UAC prompt. False if the prompt was cancelled.
fn relaunch_elevated(arg: &str) -> bool {
    use windows_sys::Win32::UI::Shell::*;
    let exe = w(&std::env::current_exe().unwrap_or_default().display().to_string());
    let (verb, params) = (w("runas"), w(arg));
    let mut i: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    i.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    i.lpVerb = verb.as_ptr();
    i.lpFile = exe.as_ptr();
    i.lpParameters = params.as_ptr();
    i.nShow = SW_SHOWNORMAL;
    unsafe { ShellExecuteExW(&mut i) != 0 }
}

// ---------------------------------------------------------------- service control

struct Sc(SC_HANDLE);
impl Drop for Sc {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseServiceHandle(self.0) };
        }
    }
}

fn stop_service(s: &Sc) {
    let mut st: SERVICE_STATUS = unsafe { std::mem::zeroed() };
    unsafe { ControlService(s.0, SERVICE_CONTROL_STOP, &mut st) };
    for _ in 0..50 {
        if unsafe { QueryServiceStatus(s.0, &mut st) } == 0 || st.dwCurrentState == SERVICE_STOPPED {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Creates (or updates) the auto-start LocalSystem service with restart-on-failure, then starts it.
fn install_service(exe: &Path) -> Result<(), String> {
    let scm = Sc(unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_ALL_ACCESS) });
    if scm.0.is_null() {
        return Err(format!("OpenSCManager error {}", unsafe { GetLastError() }));
    }
    let (name, disp, bin) = (w(SERVICE), w(DISPLAY), w(&format!("\"{}\" --service", exe.display())));
    let mut s = Sc(unsafe { OpenServiceW(scm.0, name.as_ptr(), SERVICE_ALL_ACCESS) });
    if s.0.is_null() {
        s = Sc(unsafe {
            CreateServiceW(scm.0, name.as_ptr(), disp.as_ptr(), SERVICE_ALL_ACCESS, SERVICE_WIN32_OWN_PROCESS, SERVICE_AUTO_START, SERVICE_ERROR_NORMAL, bin.as_ptr(), null(), null_mut(), null(), null(), null())
        });
        if s.0.is_null() {
            return Err(format!("CreateService error {}", unsafe { GetLastError() }));
        }
    } else {
        stop_service(&s);
        unsafe { ChangeServiceConfigW(s.0, SERVICE_NO_CHANGE, SERVICE_AUTO_START, SERVICE_NO_CHANGE, bin.as_ptr(), null(), null_mut(), null(), null(), null(), disp.as_ptr()) };
    }
    let mut desc = w("During the lockout hours, while a home Wi-Fi network is in range, standard-user sessions are sent to the lock screen.");
    let d = SERVICE_DESCRIPTIONW { lpDescription: desc.as_mut_ptr() };
    let mut acts = [SC_ACTION { Type: SC_ACTION_RESTART, Delay: 5000 }, SC_ACTION { Type: SC_ACTION_RESTART, Delay: 5000 }, SC_ACTION { Type: SC_ACTION_RESTART, Delay: 30000 }];
    let fa = SERVICE_FAILURE_ACTIONSW { dwResetPeriod: 86400, lpRebootMsg: null_mut(), lpCommand: null_mut(), cActions: acts.len() as u32, lpsaActions: acts.as_mut_ptr() };
    unsafe {
        ChangeServiceConfig2W(s.0, SERVICE_CONFIG_DESCRIPTION, &d as *const _ as *const c_void);
        ChangeServiceConfig2W(s.0, SERVICE_CONFIG_FAILURE_ACTIONS, &fa as *const _ as *const c_void);
        if StartServiceW(s.0, 0, null()) == 0 && GetLastError() != ERROR_SERVICE_ALREADY_RUNNING {
            return Err(format!("StartService error {}", GetLastError()));
        }
    }
    Ok(())
}

fn service_exists() -> bool {
    let scm = Sc(unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_CONNECT) });
    if scm.0.is_null() {
        return true; // unknown: keep the tray
    }
    let n = w(SERVICE);
    let s = Sc(unsafe { OpenServiceW(scm.0, n.as_ptr(), SERVICE_QUERY_STATUS) });
    !s.0.is_null() || unsafe { GetLastError() } != ERROR_SERVICE_DOES_NOT_EXIST
}

// ---------------------------------------------------------------- service process (SYSTEM)

static STOP: AtomicBool = AtomicBool::new(false);
static STATUS_H: AtomicPtr<c_void> = AtomicPtr::new(null_mut());

fn set_state(state: SERVICE_STATUS_CURRENT_STATE) {
    let st = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS, dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING { SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN } else { 0 },
        dwWin32ExitCode: 0, dwServiceSpecificExitCode: 0, dwCheckPoint: 0, dwWaitHint: if state == SERVICE_STOP_PENDING { 5000 } else { 0 },
    };
    unsafe { SetServiceStatus(STATUS_H.load(Ordering::SeqCst), &st) };
}

unsafe extern "system" fn handler(ctrl: u32, _: u32, _: *mut c_void, _: *mut c_void) -> u32 {
    if ctrl == SERVICE_CONTROL_STOP || ctrl == SERVICE_CONTROL_SHUTDOWN {
        STOP.store(true, Ordering::SeqCst);
        set_state(SERVICE_STOP_PENDING);
    }
    NO_ERROR
}

unsafe extern "system" fn service_main(_: u32, _: *mut windows_sys::core::PWSTR) {
    let n = w(SERVICE);
    STATUS_H.store(RegisterServiceCtrlHandlerExW(n.as_ptr(), Some(handler), null_mut()), Ordering::SeqCst);
    set_state(SERVICE_RUNNING);
    launch_trays();
    let (cfg, status, log) = crate::default_paths();
    if win::single_instance(r"Global\SelfGeofence") {
        let mut e = crate::Engine::new(cfg, status, log);
        e.log("Service started.");
        while !STOP.load(Ordering::SeqCst) {
            e.tick(None);
            for _ in 0..10 {
                if STOP.load(Ordering::SeqCst) {
                    break;
                }
                std::thread::sleep(crate::TICK / 10);
            }
        }
        e.log("Service stopped.");
    }
    set_state(SERVICE_STOPPED);
}

pub fn service() {
    let mut n = w(SERVICE);
    let table = [SERVICE_TABLE_ENTRYW { lpServiceName: n.as_mut_ptr(), lpServiceProc: Some(service_main) }, SERVICE_TABLE_ENTRYW { lpServiceName: null_mut(), lpServiceProc: None }];
    unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
}

/// The tray in every signed-in session right after install / service start (later sign-ins: the HKLM Run value).
fn launch_trays() {
    use windows_sys::Win32::System::RemoteDesktop::WTSQueryUserToken;
    use windows_sys::Win32::System::Threading::*;
    let exe = std::env::current_exe().unwrap_or_default().display().to_string();
    for s in win::active_sessions() {
        let mut tok = null_mut();
        if unsafe { WTSQueryUserToken(s.id, &mut tok) } == 0 {
            continue;
        }
        let mut cmd = w(&format!("\"{exe}\" --tray"));
        let mut desk = w(r"winsta0\default");
        let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
        si.cb = size_of::<STARTUPINFOW>() as u32;
        si.lpDesktop = desk.as_mut_ptr();
        let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        unsafe {
            if CreateProcessAsUserW(tok, null(), cmd.as_mut_ptr(), null(), null(), 0, 0, null(), null(), &si, &mut pi) != 0 {
                CloseHandle(pi.hProcess);
                CloseHandle(pi.hThread);
            }
            CloseHandle(tok);
        }
    }
}

// ---------------------------------------------------------------- install / uninstall (admin)

/// Config with the ticked networks; an existing config keeps everything else (schedule, supporting networks, access points).
pub fn config_json(existing: Option<&str>, targets: &[String], tz: &str) -> String {
    let mut c: serde_json::Value = existing.and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok()).filter(|v: &serde_json::Value| v.get("geofence").is_some()).unwrap_or_else(|| {
        serde_json::json!({ "schema_version": 1, "geofence": { "enabled": true, "target_ssids": [], "supporting_ssids": [], "home_bssids": [],
            "schedule": { "time_zone": tz, "weekday_start": "14:00", "weekend_start": "12:00", "end": "05:00" } } })
    });
    c["geofence"]["target_ssids"] = serde_json::json!(targets);
    c["geofence"]["enabled"] = serde_json::json!(true);
    serde_json::to_string_pretty(&c).unwrap_or_default()
}

fn install(targets: &[String]) -> Result<String, String> {
    let dir = install_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    std::fs::create_dir_all(data_dir()).map_err(|e| format!("{}: {e}", data_dir().display()))?;
    let exe = dir.join(EXE);
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    if !me.eq(&exe) {
        let scm = Sc(unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_ALL_ACCESS) });
        let n = w(SERVICE);
        let s = Sc(if scm.0.is_null() { null_mut() } else { unsafe { OpenServiceW(scm.0, n.as_ptr(), SERVICE_ALL_ACCESS) } });
        if !s.0.is_null() {
            stop_service(&s);
        }
        // a running tray keeps the old exe open: move it aside (allowed while running), delete it at the next restart
        if exe.exists() {
            let old = dir.join("SelfGeofence.old.exe");
            let _ = std::fs::remove_file(&old);
            std::fs::rename(&exe, &old).map_err(|e| format!("replace {}: {e}", exe.display()))?;
            delete_at_reboot(&old);
        }
        std::fs::copy(&me, &exe).map_err(|e| format!("copy to {}: {e}", exe.display()))?;
    }
    let cfg = dir.join(crate::CONFIG_NAME);
    std::fs::write(&cfg, config_json(std::fs::read_to_string(&cfg).ok().as_deref(), targets, &win::tz_key())).map_err(|e| format!("{}: {e}", cfg.display()))?;
    let q = format!("\"{}\"", exe.display());
    win::reg_set(RUN_KEY, SERVICE, REG_SZ, &wbytes(&format!("{q} --tray")))?;
    for (k, v) in [("DisplayName", DISPLAY.to_string()), ("DisplayIcon", exe.display().to_string()), ("DisplayVersion", env!("CARGO_PKG_VERSION").into()), ("Publisher", "Self Geofence".into()), ("InstallLocation", dir.display().to_string()), ("UninstallString", format!("{q} --uninstall"))] {
        win::reg_set(UNINSTALL_KEY, k, REG_SZ, &wbytes(&v))?;
    }
    for k in ["NoModify", "NoRepair"] {
        win::reg_set(UNINSTALL_KEY, k, REG_DWORD, &1u32.to_le_bytes())?;
    }
    install_service(&exe)?;
    Ok(crate::check_now(&[cfg], None).lines.join("\n"))
}

fn wbytes(s: &str) -> Vec<u8> {
    w(s).iter().flat_map(|c| c.to_le_bytes()).collect()
}

fn delete_at_reboot(p: &Path) {
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_DELAY_UNTIL_REBOOT};
    let n = w(&p.display().to_string());
    unsafe { MoveFileExW(n.as_ptr(), null(), MOVEFILE_DELAY_UNTIL_REBOOT) };
}

pub fn uninstall() {
    if !elevated() {
        relaunch_elevated("--uninstall");
        return;
    }
    if msg("Remove Self Geofence? The home lockout stops and its settings are deleted.", MB_YESNO | MB_ICONQUESTION) != IDYES {
        return;
    }
    let scm = Sc(unsafe { OpenSCManagerW(null(), null(), SC_MANAGER_ALL_ACCESS) });
    let n = w(SERVICE);
    let s = Sc(if scm.0.is_null() { null_mut() } else { unsafe { OpenServiceW(scm.0, n.as_ptr(), SERVICE_ALL_ACCESS) } });
    if !s.0.is_null() {
        stop_service(&s);
        unsafe { DeleteService(s.0) };
    }
    let (run, val, un) = (w(RUN_KEY), w(SERVICE), w(UNINSTALL_KEY));
    unsafe {
        RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, run.as_ptr(), val.as_ptr());
        RegDeleteTreeW(HKEY_LOCAL_MACHINE, un.as_ptr());
    }
    let _ = std::fs::remove_dir_all(data_dir());
    let dir = install_dir();
    let _ = std::fs::remove_file(dir.join(crate::CONFIG_NAME));
    // the running exe (and trays, which exit within 15 s of the service going) is removed at the next restart
    for f in [dir.join(EXE), dir.join("SelfGeofence.old.exe")] {
        if f.exists() && std::fs::remove_file(&f).is_err() {
            delete_at_reboot(&f);
        }
    }
    if std::fs::remove_dir(&dir).is_err() {
        delete_at_reboot(&dir);
    }
    msg("Self Geofence was removed.", MB_OK | MB_ICONINFORMATION);
}

// ---------------------------------------------------------------- setup window

const ID_LIST: usize = 101;
const ID_INSTALL: usize = 102;
const ID_CANCEL: usize = 103;

struct Setup {
    list: HWND,
    networks: Vec<String>,
    accounts: Vec<String>,
}
static mut SETUP: Option<Setup> = None;

pub fn setup() {
    // debug builds only: show the window without admin to check the layout (Install then fails on Program Files)
    let preview = cfg!(debug_assertions) && std::env::var_os("SELF_GEOFENCE_PREVIEW").is_some();
    if !elevated() && !preview {
        if !relaunch_elevated("--install") {
            msg("Setup needs an administrator's approval.", MB_OK | MB_ICONWARNING);
        }
        return;
    }
    if !win::single_instance(r"Local\SelfGeofenceSetup") {
        return;
    }
    // connected first (pre-ticked), then networks in range, then saved profiles
    let connected = win::connected_networks();
    let mut networks = connected.clone();
    for n in win::scan(false).ssids.into_iter().chain(win::wifi_profiles()) {
        if !networks.contains(&n) {
            networks.push(n);
        }
    }
    let accounts = win::standard_accounts();
    unsafe {
        SetProcessDPIAware();
        let dpi = windows_sys::Win32::UI::HiDpi::GetDpiForSystem() as i32;
        let px = |v: i32| v * dpi / 96;
        let hi = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(null());
        let cls = w("SelfGeofenceSetup");
        let wc = WNDCLASSW {
            style: 0, lpfnWndProc: Some(setup_proc), cbClsExtra: 0, cbWndExtra: 0, hInstance: hi, hIcon: app_icon(false),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW), hbrBackground: windows_sys::Win32::Graphics::Gdi::GetSysColorBrush(15 /* COLOR_BTNFACE */), lpszMenuName: null(), lpszClassName: cls.as_ptr(),
        };
        RegisterClassW(&wc);
        let title = w("Self Geofence setup");
        let (ww, wh) = (px(480), px(520));
        let main = CreateWindowExW(0, cls.as_ptr(), title.as_ptr(), WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX, CW_USEDEFAULT, CW_USEDEFAULT, ww, wh, null_mut(), null_mut(), hi, null());
        let mut ncm: NONCLIENTMETRICSW = std::mem::zeroed();
        ncm.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
        SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, ncm.cbSize, &mut ncm as *mut _ as *mut c_void, 0);
        let font = windows_sys::Win32::Graphics::Gdi::CreateFontIndirectW(&ncm.lfMessageFont);
        let child = |class: &str, text: &str, style: u32, x: i32, y: i32, cw: i32, ch: i32, id: usize| -> HWND {
            let (c, t) = (w(class), w(text));
            let h = CreateWindowExW(if class == "LISTBOX" { WS_EX_CLIENTEDGE } else { 0 }, c.as_ptr(), t.as_ptr(), WS_CHILD | WS_VISIBLE | style, px(x), px(y), px(cw), px(ch), main, id as HMENU, hi, null());
            SendMessageW(h, WM_SETFONT, font as WPARAM, 1);
            h
        };
        let who = if accounts.is_empty() {
            "No standard account found: every account on this PC is an administrator, and administrators are never locked. Create a standard account for daily use (Settings > Accounts), then run setup again.".to_string()
        } else {
            format!("Accounts that will be locked: {}. Administrators are never locked.", accounts.join(", "))
        };
        child("STATIC", "During the lockout hours, while one of your home Wi-Fi networks is in range, standard accounts are sent to the lock screen. Apps keep running.", 0, 16, 12, 440, 48, 0);
        child("STATIC", &who, 0, 16, 64, 440, 52, 0);
        child("STATIC", "Your home Wi-Fi (click to select one or more):", 0, 16, 122, 440, 20, 0);
        let list = child("LISTBOX", "", LBS_MULTIPLESEL as u32 | LBS_NOTIFY as u32 | WS_VSCROLL | WS_TABSTOP, 16, 144, 440, 230, ID_LIST);
        for n in &networks {
            let t = w(&if connected.contains(n) { format!("{n}   (connected now)") } else { n.clone() });
            let i = SendMessageW(list, LB_ADDSTRING, 0, t.as_ptr() as LPARAM);
            if connected.contains(n) {
                SendMessageW(list, LB_SETSEL, 1, i);
            }
        }
        child("STATIC", &format!("Hours: Mon-Fri from 14:00, Sat-Sun from 12:00, until 05:00 ({}). A warning appears 10 minutes before.", win::tz_key()), 0, 16, 382, 440, 36, 0);
        child("BUTTON", "Install", BS_DEFPUSHBUTTON as u32 | WS_TABSTOP, 256, 430, 96, 30, ID_INSTALL);
        child("BUTTON", "Cancel", BS_PUSHBUTTON as u32 | WS_TABSTOP, 360, 430, 96, 30, ID_CANCEL);
        SETUP = Some(Setup { list, networks, accounts });
        ShowWindow(main, SW_SHOWNORMAL);
        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            if IsDialogMessageW(main, &m) == 0 {
                TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
    }
}

#[allow(static_mut_refs)] // single UI thread
unsafe extern "system" fn setup_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_COMMAND if wp & 0xffff == ID_CANCEL => {
            DestroyWindow(h);
            0
        }
        WM_COMMAND if wp & 0xffff == ID_INSTALL => {
            let Some(s) = SETUP.as_ref() else { return 0 };
            let picked: Vec<String> = (0..s.networks.len()).filter(|&i| SendMessageW(s.list, LB_GETSEL, i, 0) > 0).map(|i| s.networks[i].clone()).collect();
            if picked.is_empty() {
                msg("Select at least one home Wi-Fi network.", MB_OK | MB_ICONWARNING);
                return 0;
            }
            if s.accounts.is_empty() && msg("No standard account exists yet, so nothing will be locked until you create one. Install anyway?", MB_YESNO | MB_ICONWARNING) != IDYES {
                return 0;
            }
            match install(&picked) {
                Ok(check) => {
                    msg(&format!("Installed. The home lockout runs as a Windows service and its icon is in the taskbar corner.\n\n{check}"), MB_OK | MB_ICONINFORMATION);
                    DestroyWindow(h);
                }
                Err(e) => {
                    msg(&format!("Setup failed: {e}"), MB_OK | MB_ICONERROR);
                }
            }
            0
        }
        WM_CLOSE => {
            DestroyWindow(h);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

// ---------------------------------------------------------------- tray (each user session, display only)

const WM_TRAY: u32 = WM_APP + 1;
static TASKBAR_CREATED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// (tooltip, details) from the SYSTEM snapshot.
pub fn tray_text(snapshot: Option<&str>) -> (String, String) {
    let Some(v) = snapshot.and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok()) else {
        return ("Home lockout: starting".into(), "No status yet. The service writes it within a few seconds of starting.".into());
    };
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let tip = if v["enabled"] != true {
        "Home lockout: off".into()
    } else if v["in_window"] == true && v["at_home"] == true {
        "Home lockout: ACTIVE (at home)".into()
    } else if v["in_window"] == true {
        "Home lockout: hours running, away from home".into()
    } else {
        "Home lockout: outside the hours".into()
    };
    let mut d = format!("{tip}\n\nHours: {}\nChecked: {}", s("hours"), s("local_time"));
    if v["at_home"] == true {
        d += &format!("\nHome network seen: {}", s("matched"));
    }
    if !s("last_lock").is_empty() {
        d += &format!("\nLast lock: {}", s("last_lock"));
    }
    if !s("error").is_empty() {
        d += &format!("\nCheck problem: {}", s("error"));
    }
    (tip, d)
}

fn snapshot_text() -> Option<String> {
    std::fs::read_to_string(data_dir().join("status.json")).ok()
}

unsafe fn tray_icon(h: HWND, op: u32) {
    use windows_sys::Win32::UI::Shell::*;
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = h;
    nid.uID = 1;
    nid.uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE;
    nid.uCallbackMessage = WM_TRAY;
    static ICON: AtomicPtr<c_void> = AtomicPtr::new(null_mut()); // loaded once, not every 15 s
    if ICON.load(Ordering::SeqCst).is_null() {
        ICON.store(app_icon(true), Ordering::SeqCst);
    }
    nid.hIcon = ICON.load(Ordering::SeqCst);
    let tip: Vec<u16> = tray_text(snapshot_text().as_deref()).0.encode_utf16().take(127).collect();
    nid.szTip[..tip.len()].copy_from_slice(&tip);
    Shell_NotifyIconW(op, &nid);
}

pub fn tray() {
    use windows_sys::Win32::UI::Shell::{NIM_ADD, NIM_DELETE};
    if !win::single_instance(&format!(r"Local\SelfGeofenceTray{}", win::own_session())) {
        return;
    }
    unsafe {
        let hi = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(null());
        let cls = w("SelfGeofenceTray");
        let wc = WNDCLASSW {
            style: 0, lpfnWndProc: Some(tray_proc), cbClsExtra: 0, cbWndExtra: 0, hInstance: hi, hIcon: null_mut(), hCursor: null_mut(),
            hbrBackground: null_mut(), lpszMenuName: null(), lpszClassName: cls.as_ptr(),
        };
        RegisterClassW(&wc);
        let tc = w("TaskbarCreated");
        TASKBAR_CREATED.store(RegisterWindowMessageW(tc.as_ptr()), Ordering::SeqCst);
        // a hidden top-level window (not message-only) so the TaskbarCreated broadcast arrives after an Explorer restart
        let h = CreateWindowExW(0, cls.as_ptr(), cls.as_ptr(), WS_OVERLAPPED, 0, 0, 0, 0, null_mut(), null_mut(), hi, null());
        tray_icon(h, NIM_ADD);
        SetTimer(h, 1, 15_000, None);
        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        tray_icon(h, NIM_DELETE);
    }
}

unsafe extern "system" fn tray_proc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    use windows_sys::Win32::UI::Shell::{NIM_ADD, NIM_MODIFY};
    if m == TASKBAR_CREATED.load(Ordering::SeqCst) && m != 0 {
        tray_icon(h, NIM_ADD);
        return 0;
    }
    match m {
        WM_TIMER => {
            if !service_exists() {
                PostQuitMessage(0); // uninstalled
            } else {
                tray_icon(h, NIM_MODIFY);
            }
            0
        }
        WM_TRAY if (lp as u32 & 0xffff) == WM_LBUTTONUP || (lp as u32 & 0xffff) == WM_RBUTTONUP => {
            msg(&tray_text(snapshot_text().as_deref()).1, MB_OK | MB_ICONINFORMATION);
            0
        }
        _ => DefWindowProcW(h, m, wp, lp),
    }
}
