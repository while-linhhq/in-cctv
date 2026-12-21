//! CameraManager: reconcile CameraStore và lifecycle runner theo một luồng main.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::mpsc;

use crate::config::{self, CameraConfig, Config};
use crate::frame::{CpuShmSink, RawFrameSink};
use crate::hostprofile::DecodePref;
use crate::registry::CameraStore;

use super::runner::{self, RunnerExit, RunnerHandle};

pub struct CameraManager {
    pub store: CameraStore,
    shm_dir: PathBuf,
    socket_dir: PathBuf,
    /// `RTSP_DECODE` đã capture lúc tạo manager; dùng lại cho camera động.
    decode_override: Option<DecodePref>,
    /// Decode gốc fallback cho camera động có decode `auto`.
    decode_root: DecodePref,
    /// Runner gần nhất spawn hoặc exit/camera — anchor backoff. Giữ nguyên khi
    /// runner còn sống; set lại lúc exit để reconcile kế phải chờ đủ backoff mới
    /// spawn runner mới (tránh hai producer chồng lên một shm/socket).
    last_action: HashMap<String, Instant>,
    runners: HashMap<String, RunnerHandle>,
}

impl CameraManager {
    pub fn new(cfg: &Config) -> anyhow::Result<Self> {
        Self::new_with_decode_override(cfg, config::env_decode_override())
    }

    fn new_with_decode_override(
        cfg: &Config,
        decode_override: Option<DecodePref>,
    ) -> anyhow::Result<Self> {
        let mut resolved = cfg.clone();
        for camera in &mut resolved.cameras {
            camera.decode = config::effective_decode(decode_override, cfg.decode, camera.decode);
        }
        let mut store = CameraStore::default();
        store.seed(&resolved);
        std::fs::create_dir_all(&cfg.shm_dir)?;
        std::fs::create_dir_all(&cfg.relay_socket_dir)?;
        Ok(Self {
            store,
            shm_dir: PathBuf::from(&cfg.shm_dir),
            socket_dir: PathBuf::from(&cfg.relay_socket_dir),
            decode_override,
            decode_root: cfg.decode,
            last_action: HashMap::new(),
            runners: HashMap::new(),
        })
    }

    /// Config camera hiệu lực được giao cho runner; decode đã resolve cả env,
    /// root và preference riêng của camera.
    fn runner_camera(&self, camera: &CameraConfig) -> CameraConfig {
        let mut runner_camera = camera.clone();
        runner_camera.decode =
            config::effective_decode(self.decode_override, self.decode_root, camera.decode);
        runner_camera
    }

    /// Diff desired state và chạy/dừng runner. Gọi từ vòng reconcile main.
    pub fn reconcile(&mut self, notify: mpsc::Sender<(String, RunnerExit)>) {
        let plan = self.store.reconcile();
        for id in plan.to_stop {
            tracing::info!(camera_id = %id, "stop camera");
            self.store.mark_stopping(&id);
            if let Some(runner) = self.runners.get(&id) {
                runner.request_stop();
            }
            // Giữ Stopping tới khi RunnerExit::StopRequested sau Null; không mở
            // producer/socket mới khi runner cũ vẫn shutdown.
            self.last_action.remove(&id);
        }
        for camera in plan.to_start {
            self.try_start(&camera, notify.clone());
        }
    }

    /// Runner kết thúc: set anchor backoff = bây giờ rồi quay Stopped. Cả EOS lẫn
    /// ERROR đều đi qua reconnect (camera lại enabled) — quay ngay không phải thêm
    /// lỗi vô hạn mỗi tick reconcile. Timestamp mới đảm bảo retry đầu chờ đủ delay.
    pub fn handle_runner_exit(&mut self, id: &str, exit: RunnerExit) {
        self.runners.remove(id);
        self.last_action.insert(id.to_owned(), Instant::now());
        match exit {
            RunnerExit::StopRequested => {
                self.last_action.remove(id);
                self.store.mark_stopped(id, false);
            }
            RunnerExit::CameraStopped => {
                let reconnect = self.store.is_wanted(id);
                tracing::info!(camera_id = %id, reconnect, "runner kết thúc (EOS)");
                self.store.mark_stopped(id, reconnect);
            }
            RunnerExit::Reconnect(reason) => {
                let reconnect = self.store.is_wanted(id);
                tracing::warn!(camera_id = %id, %reason, reconnect, "runner kết thúc lỗi");
                self.store.mark_stopped(id, reconnect);
            }
        }
    }

    fn try_start(&mut self, camera: &CameraConfig, notify: mpsc::Sender<(String, RunnerExit)>) {
        if let Some(last) = self.last_action.get(&camera.id) {
            let delay = runner::backoff_delay(self.store.reconnect_count(&camera.id));
            if last.elapsed() < delay {
                return;
            }
        }

        self.last_action.insert(camera.id.clone(), Instant::now());
        self.store.mark_starting(&camera.id);
        let sink: Arc<dyn RawFrameSink> = match CpuShmSink::open(&self.shm_dir, &camera.id) {
            Ok(sink) => Arc::new(sink),
            Err(error) => {
                tracing::error!(camera_id = %camera.id, %error, "mở shm sink thất bại");
                self.store.mark_stopped(&camera.id, true);
                return;
            }
        };
        let runner_camera = self.runner_camera(camera);
        match runner::spawn_runner(runner_camera, &self.socket_dir, sink, notify) {
            Ok(runner) => {
                self.runners.insert(camera.id.clone(), runner);
                self.store.mark_running(&camera.id);
            }
            Err(error) => {
                tracing::error!(camera_id = %camera.id, %error, "spawn runner thất bại");
                self.store.mark_stopped(&camera.id, true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hostprofile::DecodePref;
    use crate::registry::CameraState;
    use std::time::Duration;

    fn cfg_one(shm_dir: &str, socket_dir: &str) -> Config {
        Config {
            shm_dir: shm_dir.into(),
            relay_socket_dir: socket_dir.into(),
            cameras: vec![CameraConfig {
                id: "cam-1".into(),
                rtsp_url: "rtsp://127.0.0.1:1/nope".into(),
                enabled: true,
                decode: DecodePref::Sw,
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn manager_new_resolves_configured_camera_decode_precedence() {
        let dir = std::env::temp_dir().join(format!("mgr-decode-static-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = cfg_one(
            &dir.join("shm").display().to_string(),
            &dir.join("sock").display().to_string(),
        );
        cfg.decode = DecodePref::Nvmm;
        cfg.cameras = vec![
            CameraConfig {
                id: "cam-auto".into(),
                rtsp_url: "rtsp://127.0.0.1:1/auto".into(),
                enabled: true,
                decode: DecodePref::Auto,
                ..Default::default()
            },
            CameraConfig {
                id: "cam-explicit".into(),
                rtsp_url: "rtsp://127.0.0.1:1/explicit".into(),
                enabled: true,
                decode: DecodePref::Vaapi,
                ..Default::default()
            },
        ];

        let manager = CameraManager::new_with_decode_override(&cfg, None).unwrap();
        assert_eq!(
            manager.store.desired("cam-auto").unwrap().decode,
            DecodePref::Nvmm
        );
        assert_eq!(
            manager.store.desired("cam-explicit").unwrap().decode,
            DecodePref::Vaapi
        );

        let env_manager =
            CameraManager::new_with_decode_override(&cfg, Some(DecodePref::Sw)).unwrap();
        assert_eq!(
            env_manager.store.desired("cam-auto").unwrap().decode,
            DecodePref::Sw
        );
        assert_eq!(
            env_manager.store.desired("cam-explicit").unwrap().decode,
            DecodePref::Sw
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn dynamic_camera_decode_precedence_is_resolved_before_start() {
        let dir = std::env::temp_dir().join(format!("mgr-decode-dynamic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = cfg_one(
            &dir.join("shm").display().to_string(),
            &dir.join("sock").display().to_string(),
        );
        cfg.decode = DecodePref::Nvmm;
        cfg.cameras.clear();

        let manager = CameraManager::new_with_decode_override(&cfg, None).unwrap();
        let dynamic_auto = CameraConfig {
            id: "dynamic-auto".into(),
            rtsp_url: "rtsp://127.0.0.1:1/auto".into(),
            enabled: true,
            decode: DecodePref::Auto,
            ..Default::default()
        };
        let dynamic_explicit = CameraConfig {
            id: "dynamic-explicit".into(),
            rtsp_url: "rtsp://127.0.0.1:1/explicit".into(),
            enabled: true,
            decode: DecodePref::Vaapi,
            ..Default::default()
        };
        assert_eq!(
            manager.runner_camera(&dynamic_auto).decode,
            DecodePref::Nvmm
        );
        assert_eq!(
            manager.runner_camera(&dynamic_explicit).decode,
            DecodePref::Vaapi
        );

        let env_manager =
            CameraManager::new_with_decode_override(&cfg, Some(DecodePref::Sw)).unwrap();
        assert_eq!(
            env_manager.runner_camera(&dynamic_auto).decode,
            DecodePref::Sw
        );
        assert_eq!(
            env_manager.runner_camera(&dynamic_explicit).decode,
            DecodePref::Sw
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn handle_exit_updates_state() {
        let dir = std::env::temp_dir().join(format!("mgr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut manager = CameraManager::new(&cfg_one(
            &dir.join("shm").display().to_string(),
            &dir.join("sock").display().to_string(),
        ))
        .unwrap();
        manager.store.mark_running("cam-1");
        manager.handle_runner_exit("cam-1", RunnerExit::Reconnect("test lỗi".into()));
        assert_eq!(manager.store.state("cam-1"), CameraState::Stopped);
        assert_eq!(manager.store.reconnect_count("cam-1"), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    #[ignore = "cần gst + rtspsrc nối cổng chết; chạy tay: cargo test -- --ignored"]
    async fn runner_error_marks_stopped() {
        let dir = std::env::temp_dir().join(format!("mgr-int-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = cfg_one(
            &dir.join("shm").display().to_string(),
            &dir.join("sock").display().to_string(),
        );
        let mut manager = CameraManager::new(&cfg).unwrap();
        let (tx, mut rx) = mpsc::channel(16);
        manager.reconcile(tx);
        assert_eq!(manager.store.state("cam-1"), CameraState::Running);
        let result = tokio::time::timeout(std::time::Duration::from_secs(15), rx.recv()).await;
        match result {
            Ok(Some((id, RunnerExit::Reconnect(_)))) => {
                manager.handle_runner_exit(&id, RunnerExit::Reconnect("test".into()));
                assert_eq!(manager.store.state("cam-1"), CameraState::Stopped);
            }
            other => panic!("mong đợi Reconnect, có: {other:?}"),
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn disabling_running_camera_keeps_state_stopping_until_runner_exit() {
        let dir = std::env::temp_dir().join(format!("mgr-stop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut manager = CameraManager::new(&cfg_one(
            &dir.join("shm").display().to_string(),
            &dir.join("sock").display().to_string(),
        ))
        .unwrap();
        manager.store.mark_running("cam-1");
        manager.store.set_desired(CameraConfig {
            id: "cam-1".into(),
            rtsp_url: "rtsp://127.0.0.1:1/nope".into(),
            enabled: false,
            ..Default::default()
        });
        let (tx, _rx) = mpsc::channel(1);
        manager.reconcile(tx);
        assert_eq!(manager.store.state("cam-1"), CameraState::Stopping);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn disabled_runner_exit_does_not_leave_camera_stopping() {
        let dir = std::env::temp_dir().join(format!("mgr-disabled-exit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut manager = CameraManager::new(&cfg_one(
            &dir.join("shm").display().to_string(),
            &dir.join("sock").display().to_string(),
        ))
        .unwrap();
        manager.store.mark_running("cam-1");
        manager.store.set_desired(CameraConfig {
            id: "cam-1".into(),
            rtsp_url: "rtsp://127.0.0.1:1/nope".into(),
            enabled: false,
            ..Default::default()
        });

        manager.handle_runner_exit("cam-1", RunnerExit::Reconnect("source lost".into()));
        let (tx, _rx) = mpsc::channel(1);
        manager.reconcile(tx);

        assert_eq!(manager.store.state("cam-1"), CameraState::Stopped);
        assert!(manager.store.reconcile().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn requested_stop_does_not_increment_reconnect_count() {
        let dir = std::env::temp_dir().join(format!("mgr-stop-exit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut manager = CameraManager::new(&cfg_one(
            &dir.join("shm").display().to_string(),
            &dir.join("sock").display().to_string(),
        ))
        .unwrap();
        manager.store.mark_running("cam-1");
        manager.handle_runner_exit("cam-1", RunnerExit::StopRequested);
        assert_eq!(manager.store.state("cam-1"), CameraState::Stopped);
        assert_eq!(manager.store.reconnect_count("cam-1"), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn eos_records_reconnect_and_keeps_backoff_timestamp() {
        let dir = std::env::temp_dir().join(format!("mgr-eos-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut manager = CameraManager::new(&cfg_one(
            &dir.join("shm").display().to_string(),
            &dir.join("sock").display().to_string(),
        ))
        .unwrap();
        manager.store.mark_running("cam-1");
        manager.last_action.insert("cam-1".into(), Instant::now());
        manager.handle_runner_exit("cam-1", RunnerExit::CameraStopped);
        assert_eq!(manager.store.state("cam-1"), CameraState::Stopped);
        assert_eq!(manager.store.reconnect_count("cam-1"), 1);
        assert!(manager.last_action["cam-1"].elapsed() < Duration::from_secs(1));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn reconnect_backoff_starts_when_runner_exits() {
        let dir = std::env::temp_dir().join(format!("mgr-exit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut manager = CameraManager::new(&cfg_one(
            &dir.join("shm").display().to_string(),
            &dir.join("sock").display().to_string(),
        ))
        .unwrap();
        manager.store.mark_running("cam-1");
        manager
            .last_action
            .insert("cam-1".into(), Instant::now() - Duration::from_secs(10));
        manager.handle_runner_exit("cam-1", RunnerExit::Reconnect("lost source".into()));
        assert!(manager.last_action["cam-1"].elapsed() < Duration::from_secs(1));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn backoff_gate_blocks_restart() {
        let dir = std::env::temp_dir().join(format!("mgr-gate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut manager = CameraManager::new(&cfg_one(
            &dir.join("shm").display().to_string(),
            &dir.join("sock").display().to_string(),
        ))
        .unwrap();
        manager.store.mark_starting("cam-1");
        manager.store.mark_stopped("cam-1", true);
        manager.last_action.insert("cam-1".into(), Instant::now());
        let (tx, _rx) = mpsc::channel(8);
        manager.reconcile(tx);
        assert_eq!(manager.store.state("cam-1"), CameraState::Stopped);
        let _ = std::fs::remove_dir_all(dir);
    }
}
