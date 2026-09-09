//! CameraManager: reconcile CameraStore và lifecycle runner theo một luồng main.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::mpsc;

use crate::config::{CameraConfig, Config};
use crate::frame::{CpuShmSink, RawFrameSink};
use crate::registry::CameraStore;

use super::runner::{self, RunnerExit};

pub struct CameraManager {
    pub store: CameraStore,
    shm_dir: PathBuf,
    socket_dir: PathBuf,
    /// Spawn gần nhất/camera; giữ sau lỗi để áp backoff trước retry.
    started: HashMap<String, Instant>,
}

impl CameraManager {
    pub fn new(cfg: &Config) -> anyhow::Result<Self> {
        let mut store = CameraStore::default();
        store.seed(cfg);
        std::fs::create_dir_all(&cfg.shm_dir)?;
        std::fs::create_dir_all(&cfg.relay_socket_dir)?;
        Ok(Self {
            store,
            shm_dir: PathBuf::from(&cfg.shm_dir),
            socket_dir: PathBuf::from(&cfg.relay_socket_dir),
            started: HashMap::new(),
        })
    }

    /// Diff desired state và chạy/dừng runner. Gọi từ vòng reconcile main.
    pub fn reconcile(&mut self, notify: mpsc::Sender<(String, RunnerExit)>) {
        let plan = self.store.reconcile();
        for id in plan.to_stop {
            tracing::info!(camera_id = %id, "stop camera");
            self.store.mark_stopping(&id);
            // ponytail: M2 runner chưa có stop handle; M4 thêm cancellation channel.
            self.store.mark_stopped(&id, false);
            self.started.remove(&id);
        }
        for camera in plan.to_start {
            self.try_start(&camera, notify.clone());
        }
    }

    /// Runner kết thúc: cập nhật state; lỗi giữ timestamp để retry phải qua backoff.
    pub fn handle_runner_exit(&mut self, id: &str, exit: RunnerExit) {
        match exit {
            RunnerExit::CameraStopped => {
                self.started.remove(id);
                self.store.mark_stopped(id, false);
            }
            RunnerExit::Reconnect(reason) => {
                tracing::warn!(camera_id = %id, %reason, "runner cần reconnect");
                self.store.mark_stopped(id, true);
            }
        }
    }

    fn try_start(&mut self, camera: &CameraConfig, notify: mpsc::Sender<(String, RunnerExit)>) {
        if let Some(started) = self.started.get(&camera.id) {
            let delay = runner::backoff_delay(self.store.reconnect_count(&camera.id));
            if started.elapsed() < delay {
                return;
            }
        }

        self.started.insert(camera.id.clone(), Instant::now());
        self.store.mark_starting(&camera.id);
        let sink: Arc<dyn RawFrameSink> = match CpuShmSink::open(&self.shm_dir, &camera.id) {
            Ok(sink) => Arc::new(sink),
            Err(error) => {
                tracing::error!(camera_id = %camera.id, %error, "mở shm sink thất bại");
                self.store.mark_stopped(&camera.id, true);
                return;
            }
        };
        if let Err(error) = runner::spawn_runner(camera.clone(), &self.socket_dir, sink, notify) {
            tracing::error!(camera_id = %camera.id, %error, "spawn runner thất bại");
            self.store.mark_stopped(&camera.id, true);
            return;
        }
        self.store.mark_running(&camera.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hostprofile::DecodePref;
    use crate::registry::CameraState;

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
        manager.started.insert("cam-1".into(), Instant::now());
        let (tx, _rx) = mpsc::channel(8);
        manager.reconcile(tx);
        assert_eq!(manager.store.state("cam-1"), CameraState::Stopped);
        let _ = std::fs::remove_dir_all(dir);
    }
}
