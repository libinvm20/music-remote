#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use anyhow::Result;
use axum::{
    extract::{ws::{Message, WebSocket, WebSocketUpgrade}, State},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    http::StatusCode,
    Json, Router,
};
use serde::{Deserialize, Serialize};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::{sync::Arc, time::Duration, process::Command};
use tokio::sync::broadcast;
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tray_icon::{menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem}, Icon, TrayIconBuilder};
use tower_http::cors::CorsLayer;
use windows::{
    Media::Control::{
        GlobalSystemMediaTransportControlsSessionManager,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus,
        GlobalSystemMediaTransportControlsSessionMediaProperties,
    },
    Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED, CLSCTX_ALL},
    Win32::Media::Audio::{
        eRender, eMultimedia, IMMDeviceEnumerator, MMDeviceEnumerator,
    },
    Win32::Media::Audio::Endpoints::IAudioEndpointVolume,
    Win32::System::Com::CoCreateInstance,
    Storage::Streams::DataReader,
};

#[derive(Clone)]
struct AppState {
    updates: broadcast::Sender<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
struct NowPlaying {
    title: String,
    artist: String,
    album: String,
    status: String,
    artwork: Option<String>,
    position_seconds: f64,
    duration_seconds: f64,
    available: bool,
}

#[derive(Deserialize)]
struct VolumeRequest { volume: f32 }

#[derive(Deserialize)]
struct SeekRequest { position_seconds: f64 }

#[tokio::main]
async fn main() -> Result<()> {
    let (tx, _) = broadcast::channel(32);
    let state = AppState { updates: tx.clone() };

    tokio::spawn(async move {
        loop {
            let info = tokio::task::spawn_blocking(read_now_playing).await
                .unwrap_or_default();
            if let Ok(json) = serde_json::to_string(&info) {
                let _ = tx.send(json);
            }
            tokio::time::sleep(Duration::from_millis(900)).await;
        }
    });

    let app = Router::new()
        .route("/", get(index))
        .route("/api/status", get(status))
        .route("/api/play-pause", post(play_pause))
        .route("/api/next", post(next))
        .route("/api/previous", post(previous))
        .route("/api/seek", post(seek))
        .route("/api/volume", post(set_volume))
        .route("/api/mute", post(toggle_mute))
        .route("/ws", get(websocket))
        .with_state(Arc::new(state))
        .layer(CorsLayer::permissive());

    let listener = tokio::net::TcpListener::bind("0.0.0.0:8080").await?;
    let ip = local_ip_address::local_ip().unwrap_or("127.0.0.1".parse()?);
    let local_url = format!("http://{ip}:8080");
    let desktop_url = "http://127.0.0.1:8080".to_string();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    run_tray(local_url, desktop_url)?;
    Ok(())
}


fn make_tray_icon() -> Result<Icon> {
    let mut rgba = vec![0u8; 32 * 32 * 4];
    for y in 0..32 {
        for x in 0..32 {
            let dx = x as i32 - 16;
            let dy = y as i32 - 16;
            let offset = (y * 32 + x) * 4;
            if dx * dx + dy * dy <= 15 * 15 {
                rgba[offset..offset + 4].copy_from_slice(&[139, 92, 246, 255]);
            }
        }
    }
    // Small white music-note glyph.
    let mut pixel = |x: usize, y: usize| {
        let i = (y * 32 + x) * 4;
        rgba[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
    };
    for y in 7..23 { for x in 19..22 { pixel(x, y); } }
    for y in 7..10 { for x in 19..27 { pixel(x, y); } }
    for y in 10..13 { for x in 22..27 { pixel(x, y); } }
    for y in 19..23 { for x in 11..14 { pixel(x, y); } }
    for y in 17..21 { for x in 11..18 { pixel(x, y); } }
    Ok(Icon::from_rgba(rgba, 32, 32)?)
}

fn run_tray(phone_url: String, desktop_url: String) -> Result<()> {
    let event_loop = EventLoopBuilder::new().build();

    let menu = Menu::new();
    let open_item = MenuItem::new("Open Music Remote", true, None);
    let phone_item = MenuItem::new("Show phone address", true, None);
    let quit_item = MenuItem::new("Exit Music Remote", true, None);
    menu.append_items(&[
        &open_item,
        &phone_item,
        &PredefinedMenuItem::separator(),
        &quit_item,
    ])?;

    let open_id = open_item.id().clone();
    let phone_id = phone_item.id().clone();
    let quit_id = quit_item.id().clone();

    let _tray = TrayIconBuilder::new()
        .with_icon(make_tray_icon()?)
        .with_tooltip("Music Remote — running in background")
        .with_menu(Box::new(menu))
        .build()?;

    event_loop.run(move |_event, _target, control_flow| {
        *control_flow = ControlFlow::Wait;
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if event.id == open_id {
                let _ = Command::new("cmd")
                    .args(["/C", "start", "", &desktop_url])
                    .spawn();
            } else if event.id == phone_id {
                let message = format!("Open this address on your phone (same Wi-Fi):\\n{phone_url}");
                let _ = Command::new("powershell")
                    .args(["-NoProfile", "-Command", &format!(
                        "Add-Type -AssemblyName PresentationFramework; [System.Windows.MessageBox]::Show('{}','Music Remote')",
                        message.replace("'", "''")
                    )])
                    .spawn();
            } else if event.id == quit_id {
                std::process::exit(0);
            }
        }
    });
}

async fn index() -> Html<&'static str> {
    Html(include_str!("../web/index.html"))
}
async fn status() -> Json<NowPlaying> {
    Json(tokio::task::spawn_blocking(read_now_playing).await.unwrap_or_default())
}
async fn play_pause() -> Response {
    run_media_command("play_pause").await
}
async fn next() -> Response {
    run_media_command("next").await
}
async fn previous() -> Response {
    run_media_command("previous").await
}
async fn set_volume(Json(req): Json<VolumeRequest>) -> Response {
    if !req.volume.is_finite() {
        return (StatusCode::BAD_REQUEST, "Volume must be a finite number between 0 and 1").into_response();
    }
    match tokio::task::spawn_blocking(move || set_master_volume(req.volume)).await {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(e)) => (StatusCode::INTERNAL_SERVER_ERROR, format!("Could not set Windows master volume: {e}")).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}
async fn toggle_mute() -> Response {
    match tokio::task::spawn_blocking(toggle_master_mute).await {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(e)) => (StatusCode::INTERNAL_SERVER_ERROR, format!("Could not toggle Windows mute: {e}")).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}
async fn seek(Json(req): Json<SeekRequest>) -> Response {
    match tokio::task::spawn_blocking(move || {
        unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
        let manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()?.get()?;
        let session = manager.GetCurrentSession()?;
        let ticks = (req.position_seconds.max(0.0) * 10_000_000.0) as i64;
        let accepted = session.TryChangePlaybackPositionAsync(ticks)?.get()?;
        if accepted { Ok(()) } else { anyhow::bail!("The active player does not support seeking") }
    }).await {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}
async fn run_media_command(command: &'static str) -> Response {
    match tokio::task::spawn_blocking(move || media_command(command)).await {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(e)) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}
fn media_command(command: &str) -> Result<()> {
    unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
    let manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()?.get()?;
    let session = manager.GetCurrentSession()
        .map_err(|_| anyhow::anyhow!("Windows did not report an active media session. Start playback in Spotify, Firefox, VLC, or another media app first."))?;
    let accepted = match command {
        "play_pause" => session.TryTogglePlayPauseAsync()?.get()?,
        "next" => session.TrySkipNextAsync()?.get()?,
        "previous" => session.TrySkipPreviousAsync()?.get()?,
        _ => anyhow::bail!("Unknown media command"),
    };
    if !accepted {
        anyhow::bail!("The active media player does not support this command");
    }
    Ok(())
}
async fn websocket(ws: WebSocketUpgrade, State(state): State<Arc<AppState>>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| websocket_loop(socket, state.updates.subscribe()))
}
async fn websocket_loop(mut socket: WebSocket, mut rx: broadcast::Receiver<String>) {
    loop {
        match rx.recv().await {
            Ok(message) => {
                if socket.send(Message::Text(message)).await.is_err() { break; }
            }
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => break,
        }
    }
}

fn read_now_playing() -> NowPlaying {
    unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
    let result = (|| -> windows::core::Result<NowPlaying> {
        let manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()?.get()?;
        let session = manager.GetCurrentSession()?;
        let props: GlobalSystemMediaTransportControlsSessionMediaProperties =
            session.TryGetMediaPropertiesAsync()?.get()?;
        let playback = session.GetPlaybackInfo()?;
        let timeline = session.GetTimelineProperties()?;
        let status = playback.PlaybackStatus()?;
        let status_text = match status {
            GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing => "Playing",
            GlobalSystemMediaTransportControlsSessionPlaybackStatus::Paused => "Paused",
            GlobalSystemMediaTransportControlsSessionPlaybackStatus::Stopped => "Stopped",
            _ => "Unknown",
        }.to_string();

        let title = props.Title()?.to_string();
        let artist = props.Artist()?.to_string();
        let album = props.AlbumTitle()?.to_string();
        let start = timeline.StartTime()?.Duration as f64 / 10_000_000.0;
        let end = timeline.EndTime()?.Duration as f64 / 10_000_000.0;
        let current = timeline.Position()?.Duration as f64 / 10_000_000.0;

        let artwork = read_artwork(&props);
        Ok(NowPlaying {
            title, artist, album, status: status_text,
            artwork,
            position_seconds: (current - start).max(0.0),
            duration_seconds: (end - start).max(0.0),
            available: true,
        })
    })();
    result.unwrap_or_default()
}


fn read_artwork(
    props: &GlobalSystemMediaTransportControlsSessionMediaProperties
) -> Option<String> {
    let thumbnail = props.Thumbnail().ok()?;
    let stream = thumbnail.OpenReadAsync().ok()?.get().ok()?;
    let size = stream.Size().ok()?;
    if size == 0 || size > 8 * 1024 * 1024 { return None; }
    let input = stream.GetInputStreamAt(0).ok()?;
    let reader = DataReader::CreateDataReader(&input).ok()?;
    reader.LoadAsync(size as u32).ok()?.get().ok()?;
    let mut bytes = vec![0u8; size as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    let mime = stream.ContentType().ok().map(|v| v.to_string())
        .filter(|v| v.starts_with("image/"))
        .unwrap_or_else(|| "image/jpeg".to_string());
    Some(format!("data:{mime};base64,{}", STANDARD.encode(bytes)))
}

fn endpoint_volume() -> windows::core::Result<IAudioEndpointVolume> {
    unsafe {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(
            &MMDeviceEnumerator, None, CLSCTX_ALL
        )?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
        device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
    }
}
fn set_master_volume(value: f32) -> windows::core::Result<()> {
    unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
    unsafe { endpoint_volume()?.SetMasterVolumeLevelScalar(value.clamp(0.0, 1.0), std::ptr::null()) }
}
fn toggle_master_mute() -> windows::core::Result<()> {
    unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
    unsafe {
        let endpoint = endpoint_volume()?;
        let muted = endpoint.GetMute()?.as_bool();
        endpoint.SetMute(!muted, std::ptr::null())
    }
}
