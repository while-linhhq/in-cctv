//! Binary capture-service.
//!
//! M1: skeleton — config + registry + vòng reconcile + graceful shutdown.
//! Pipeline decode thực (M2+) chưa wire; khi reconcile đòi start camera sẽ log
//! rõ là chưa implement thay vì làm ngơ.
use std::path::PathBuf;
use std::time::Duration;

use clap::Parser;
use gstreamer as gst;
use tokio::time::MissedTickBehavior;
use tracing::level_filters::LevelFilter;

use rtsp_service::config::Config;
use rtsp_service::hostprofile;
use rtsp_service::registry::CameraStore;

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

    let mut store = CameraStore::default();
    store.seed(&cfg);

    // Vòng reconcile: desired (config) → start/stop pipeline. Pipeline chưa wire
    // ở M1 nên start sẽ log chưa implement; default config rỗng → im lặng.
    let mut interval =
        tokio::time::interval(Duration::from_secs(cfg.reconcile_interval_sec.max(1)));
    interval.set_missed_tick_behavior(MissedTickBehavior::Delay);

    let shutdown = shutdown_signal();

    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            _ = &mut shutdown => {
                tracing::info!("tín hiệu dừng — thoát");
                break;
            }
            _ = interval.tick() => {
                reconcile(&mut store);
            }
        }
    }
    Ok(())
}

fn reconcile(store: &mut CameraStore) {
    let plan = store.reconcile();
    for id in &plan.to_stop {
        tracing::info!(camera_id = %id, "dừng camera");
        store.mark_stopped(id, false);
    }
    for cam in &plan.to_start {
        // TODO(M2): dựng pipeline gst + gọi store.mark_starting → mark_running.
        // Để lộ rõ skeleton chưa xong chứ không lặng lẽ không làm gì.
        tracing::warn!(camera_id = %cam.id, rtsp_url = %cam.rtsp_url,
            "camera cần start nhưng pipeline chưa wire (milestone M2)");
    }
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
