use anyhow::Result;
use axum::{
    extract::{ws::{Message, WebSocket, WebSocketUpgrade}, State},
    response::{Html, IntoResponse},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::Duration};
use tokio::sync::broadcast;
use tower_http::cors::CorsLayer;
use windows::{
    Media::Control::{
        GlobalSystemMediaTransportControlsSession,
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
    println!("Music Remote is running: http://{ip}:8080");
    println!("Open this address on your phone while connected to the same Wi-Fi.");
    println!("Press Ctrl+C to stop.");
    axum::serve(listener, app).await?;
    Ok(())
}

async fn index() -> Html<&'static str> {
    Html(include_str!("../web/index.html"))
}
async fn status() -> Json<NowPlaying> {
    Json(tokio::task::spawn_blocking(read_now_playing).await.unwrap_or_default())
}
async fn play_pause() -> impl IntoResponse {
    let _ = tokio::task::spawn_blocking(|| with_session(|s| s.TryTogglePlayPauseAsync()?.get().map(|_| ()))).await;
    "ok"
}
async fn next() -> impl IntoResponse {
    let _ = tokio::task::spawn_blocking(|| with_session(|s| s.TrySkipNextAsync()?.get().map(|_| ()))).await;
    "ok"
}
async fn previous() -> impl IntoResponse {
    let _ = tokio::task::spawn_blocking(|| with_session(|s| s.TrySkipPreviousAsync()?.get().map(|_| ()))).await;
    "ok"
}
async fn seek(Json(req): Json<SeekRequest>) -> impl IntoResponse {
    let _ = tokio::task::spawn_blocking(move || with_session(|s| {
        let ticks = (req.position_seconds.max(0.0) * 10_000_000.0) as i64;
        s.TryChangePlaybackPositionAsync(ticks)?.get().map(|_| ())
    })).await;
    "ok"
}
async fn set_volume(Json(req): Json<VolumeRequest>) -> impl IntoResponse {
    let _ = tokio::task::spawn_blocking(move || set_master_volume(req.volume)).await;
    "ok"
}
async fn toggle_mute() -> impl IntoResponse {
    let _ = tokio::task::spawn_blocking(toggle_master_mute).await;
    "ok"
}
async fn websocket(ws: WebSocketUpgrade, State(state): State<Arc<AppState>>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| websocket_loop(socket, state.updates.subscribe()))
}
async fn websocket_loop(mut socket: WebSocket, mut rx: broadcast::Receiver<String>) {
    while let Ok(message) = rx.recv().await {
        if socket.send(Message::Text(message)).await.is_err() { break; }
    }
}

fn with_session<F>(f: F) -> Result<()>
where F: FnOnce(&GlobalSystemMediaTransportControlsSession) -> windows::core::Result<()> {
    unsafe { let _ = CoInitializeEx(None, COINIT_MULTITHREADED); }
    let manager = GlobalSystemMediaTransportControlsSessionManager::RequestAsync()?.get()?;
    let session = manager.GetCurrentSession()?;
    f(&session)?;
    Ok(())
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

        Ok(NowPlaying {
            title, artist, album, status: status_text,
            artwork: None,
            position_seconds: (current - start).max(0.0),
            duration_seconds: (end - start).max(0.0),
            available: true,
        })
    })();
    result.unwrap_or_default()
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
