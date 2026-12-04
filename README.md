<p align="center"><img src="assets/icon.png" width="128" alt="Self Geofence icon"></p>

<h1 align="center">Self Geofence</h1>

<p align="center">A Windows home lockout for your own PC. In the evening hours, while your home Wi-Fi is in range, your daily account goes to the lock screen, so the PC stops pulling you in at home.</p>

<p align="center">
  <a href="https://github.com/dataflorian/self-geofence/releases/latest"><img src="https://img.shields.io/github/v/release/dataflorian/self-geofence?label=download" alt="Download"></a>
  <a href="https://github.com/dataflorian/self-geofence/actions/workflows/ci.yml"><img src="https://github.com/dataflorian/self-geofence/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <img src="https://img.shields.io/badge/Windows-10%20%7C%2011-0078d4" alt="Windows 10 | 11">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-green" alt="MIT"></a>
</p>

A single ~560 KB Rust executable with no runtime to install. It runs as a Windows service, shows a status icon in the taskbar corner, and uses almost no resources.

## Install

1. Download `self-geofence-setup.exe` from the [latest release](https://github.com/dataflorian/self-geofence/releases/latest).
2. Double-click it and approve the administrator prompt.
3. Select your home Wi-Fi network(s) in the setup window and click **Install**.

Setup copies itself to `C:\Program Files\SelfGeofence\`, registers the **SelfGeofence** service (starts with Windows, restarts itself after a crash), adds the tray icon for every user and runs a first check.

**Only standard (non-administrator) accounts are locked.** Use a standard account for daily life and keep the administrator account for maintenance. If every account on the PC is an administrator, setup tells you.

Run setup again to change your home networks. To remove it, use Settings > Apps > Self Geofence; this needs an administrator.

## How it works

- **Hours:** Mon-Fri from 14:00, Sat-Sun from 12:00, until 05:00 the next morning, in the time zone chosen at setup. Changing the PC's time zone does not move them.
- **At home:** one of your home networks is in range or connected. Optional extras in the config: 2+ known access points (BSSIDs) or 2+ neighbouring networks also count.
- **Lock:** every active standard-user session is disconnected to the lock screen, re-checked every 2 seconds. Apps keep running; nothing is logged off or closed.
- **Warning:** a message 10 minutes before the hours start, only when you are at home.
- **Wi-Fi off during the hours:** the service switches Wi-Fi, the WLAN service and Location back on. If Wi-Fi stays off on two checks in a row, the session locks.
- **Fail open:** an unreadable config or a Wi-Fi API error never locks.
- **Tray icon:** hover for the current state, click for details. It only shows status.

## Config

Setup writes `C:\Program Files\SelfGeofence\geofence.config.json` (only administrators can change it). The service re-reads it within 30 seconds. See [`geofence.config.example.json`](geofence.config.example.json) for all keys: `target_ssids`, `supporting_ssids`, `home_bssids` and `schedule` (`time_zone`, `weekday_start`, `weekend_start`, `end`).

## Command line

`self-geofence.exe` is the console build of the same program:

```powershell
.\self-geofence.exe --check-now --config .\geofence.config.json
```

Self-test: shows the hours, what Wi-Fi is seen and `OK` or `WOULD LOCK`. It never locks or changes anything. Add `--now "2026-12-07 15:00"` to judge another time.

```powershell
.\self-geofence.exe --simulate 30
```

Rehearsal: locks your own session for 30 seconds (10-600) after a 15-second warning. No administrator needed.

## Resource use

| State | CPU | RAM |
|---|---|---|
| Outside the hours | about 0 | 8 MB |
| Inside the hours, away from home | 0.05 % of one core | 14 MB |

No network traffic and no extra radio scans: it reads Windows' cached Wi-Fi lists.

## Build from source

Needs Rust (stable, MSVC) and the Windows SDK.

```powershell
.\Build-Geofence.ps1
```

Runs the tests and builds `target\release\self-geofence-setup.exe` (no console: setup, service, tray) and `target\release\self-geofence.exe` (console). The script fails if a binary contains a local user path or needs `VCRUNTIME140.dll`.

Releases: pushing a `v*` tag builds both executables on GitHub Actions and attaches them, with SHA-256 checksums, to the release.

## Notes

- On Windows 11 24H2 and later, the Wi-Fi scan needs Location access. The service runs as SYSTEM and switches Location back on during the hours; a connected home network is always recognised either way.
- Your network names stay on your PC. Nothing is sent anywhere.

## License

[MIT](LICENSE)
