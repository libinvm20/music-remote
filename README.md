# Music Remote

A lightweight Rust web server that lets you control the **currently active Windows media session** from a phone browser over your local Wi-Fi.

## Features

- Play/pause, next and previous through Windows Global System Media Transport Controls (GSMTC)
- Current track title, artist, album, playback state and timeline
- Seek when the active media session supports it
- Windows master output volume and mute
- Responsive phone-friendly local website
- No Android app installation required

## Build

Requires Rust stable and the Visual Studio 2022 C++ Build Tools (MSVC workload) on Windows 10.

```powershell
cargo build --release
```

The executable is at `target\release\music-remote.exe`.

## Download a prebuilt EXE

Every push to `main` runs **Actions → Build Windows EXE**. Open the successful workflow run and download the `music-remote-windows-x64` artifact.

## Run

1. Run `music-remote-windows-x64.exe` on your Windows PC.
2. The app starts in the Windows system tray (notification area) with a purple music-note icon.
3. Right-click the tray icon and choose **Open Music Remote** to open the local dashboard in your browser.
4. Choose **Show phone address** to display the PC's LAN URL. Open that address on your phone while connected to the same Wi-Fi.
5. Choose **Exit Music Remote** to stop the web server and close the tray app.

The server listens on port **8080**. The release build runs without a console window and stays in the tray until you exit it.

## Current limitations

- Windows' current GSMTC media session is used; app-level session selection is intentionally omitted.
- Apps must publish a Windows media session for metadata and media commands to work.
- Album artwork is read from the active Windows media session thumbnail when the player supplies one.
- Session position and seek behaviour depend on the player. Some browsers and players do not report a usable timeline.
- Volume controls the Windows default multimedia output device, not an individual app.

## Security

This first version is intended for a trusted home LAN. It binds to all network interfaces and currently has no PIN or authentication. Do not expose port 8080 to the public internet or forward it on your router. Use only on a trusted private network until authentication is added.

## Stack

Rust, Tokio, Axum, WebSocket, Windows GSMTC, Windows Core Audio, Tao, tray-icon, HTML/CSS/JavaScript.
