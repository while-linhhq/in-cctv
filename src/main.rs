//! Binary capture-service.
//!
//! Capture-service: config, relay RTSP và lifecycle pipeline decode-once.
use std::path::{Path, PathBuf};
use std::time::Duration;

use clap::Parser;
use gstreamer as gst;
use tokio::time::MissedTickBehavior;
use tracing::level_filters::LevelFilter;

use rtsp_service::config::Config;
use rtsp_service::hostprofile;
use rtsp_service::pipeline::launch::relay_socket_path;
use rtsp_service::pipeline::manager::CameraManager;
use rtsp_service::remux::RemuxServer;

#[derive(Debug, Parser)]
#[command(
    name = "rtsp-service",
    version,
    about = "Capture-service: RTSP decode-once, phát raw frame + bitstream remux"
)]
struct Cli {
    /// Tệp config YAML (danh sách camera + relay).
    #[arg(long, default_value = "config/cameras.yaml")]
    config: PathBuf,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    init_tracing();
    init_gst()?;

    let cfg = Config::load(&cli.config)?;
    let hw = hostprofile::resolve(cfg.decode);
    tracing::info!(
        camera_count = cfg.cameras.len(),
        decode_profile = ?hw,
        relay_rtsp_port = cfg.relay_rtsp_port,
        shm_dir = %cfg.shm_dir,
        "config đã nạp"
    );

    let remux_cameras: Vec<(String, PathBuf)> = cfg
        .cameras
        .iter()
        .filter(|camera| camera.enabled && camera.remux_enabled)
        .map(|camera| {
            (
                camera.id.clone(),
                relay_socket_path(Path::new(&cfg.relay_socket_dir), &camera.id),
            )
        })
        .collect();
    let _remux_server = if remux_cameras.is_empty() {
        tracing::info!("không có camera remux — bỏ qua RTSP relay server");
        None
    } else {
        match RemuxServer::start(&cfg.relay_rtsp_bind, cfg.relay_rtsp_port, &remux_cameras) {
            Ok(server) => Some(server),
            Err(error) => {
                // Raw decode vẫn hoạt động nếu relay không bind được.
                tracing::warn!(%error, "RTSP relay server không start được — camera remux sẽ không xuất hiện");
                None
            }
        }
    };

    let mut manager = CameraManager::new(&cfg)?;
    let (runner_tx, mut runner_rx) = tokio::sync::mpsc::channel(64);
    let mut interval =
        tokio::time::interval(Duration::from_secs(cfg.reconcile_interval_sec.max(1)));
    interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let shutdown = shutdown_signal();

    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            _ = &mut shutdown => {
                // ponytail: M2 runner là daemon thread; M4 thêm cancellation và drain Null.
                tracing::info!("tín hiệu dừng — thoát");
                break;
            }
            _ = interval.tick() => manager.reconcile(runner_tx.clone()),
            exit = runner_rx.recv() => {
                if let Some((id, reason)) = exit {
                    tracing::info!(camera_id = %id, exit = ?reason, "runner thoát");
                    manager.handle_runner_exit(&id, reason);
                }
            }
        }
    }
    Ok(())
}

/// Chờ SIGINT/SIGTERM → graceful shutdown (drain camera, giải phóng sink).
async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    let mut term = signal(SignalKind::terminate()).expect("đăng ký SIGTERM");
    let mut int = signal(SignalKind::interrupt()).expect("đăng ký SIGINT");
    tokio::select! {
        _ = term.recv() => {}
        _ = int.recv() => {}
    }
}

fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::builder()
        .with_default_directive(LevelFilter::INFO.into())
        .from_env_lossy();
    tracing_subscriber::fmt().with_env_filter(filter).init();
}

/// Khởi tạo gstreamer đúng một lần cho toàn process; các runner thread sau chỉ
/// dùng, không gọi lại. gstreamer-rs 0.23 gộp `init_check` vào `init()` — bản
/// thân idempotent nên không cần nhánh `init_check` như bản cũ.
fn init_gst() -> anyhow::Result<()> {
    if gst::init().is_err() {
        anyhow::bail!("gst::init thất bại — lib gstreamer chưa cài? (xem Global Constraints)");
    }
    Ok(())
}
