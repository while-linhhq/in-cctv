//! Registry camera: nguồn "desired state" (config seed + dynamic API) so với
//! trạng thái chạy thực tế, sinh plan reconcile — mirror `syncRunningCameras`
//! gate_sm (DB `isActive` làm nguồn sự thật, so status → start/stop).
//!
//! Vòng đời camera: `Stopped → Starting → Running → Stopping → Stopped`.
//! Lỗi trong lúc chạy do pipeline runner báo → quay về `Stopped` (chờ vòng
//! reconcile sau reconnect), không giữ nửa chừng.
use std::collections::HashMap;
use std::time::SystemTime;

use crate::config::{CameraConfig, Config};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CameraState {
    #[default]
    Stopped,
    Starting,
    Running,
    Stopping,
}

impl CameraState {
    pub fn label(&self) -> &'static str {
        match self {
            CameraState::Stopped => "stopped",
            CameraState::Starting => "starting",
            CameraState::Running => "running",
            CameraState::Stopping => "stopping",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RunningCamera {
    pub id: String,
    pub state: CameraState,
    pub started_at: Option<SystemTime>,
    /// Số lần reconnect (tăng mỗi lần pipeline tự dựng lại sau lỗi).
    pub reconnect_count: u64,
}

impl RunningCamera {
    fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            state: CameraState::Stopped,
            started_at: None,
            reconnect_count: 0,
        }
    }
}

/// Việc cần làm để desired == thực tế.
#[derive(Debug, Default)]
pub struct ReconcilePlan {
    pub to_start: Vec<CameraConfig>,
    pub to_stop: Vec<String>,
}

impl ReconcilePlan {
    pub fn is_empty(&self) -> bool {
        self.to_start.is_empty() && self.to_stop.is_empty()
    }
}

#[derive(Default)]
pub struct CameraStore {
    desired: HashMap<String, CameraConfig>,
    running: HashMap<String, RunningCamera>,
}

impl CameraStore {
    pub fn seed(&mut self, cfg: &Config) {
        for cam in &cfg.cameras {
            self.desired.insert(cam.id.clone(), cam.clone());
        }
    }

    pub fn set_desired(&mut self, cam: CameraConfig) {
        self.desired.insert(cam.id.clone(), cam);
    }

    /// Thêm camera dynamic qua API (M4). Trả id mới.
    pub fn register(&mut self, cam: CameraConfig) -> String {
        let id = cam.id.clone();
        self.desired.insert(id.clone(), cam);
        self.running
            .entry(id.clone())
            .or_insert_with(|| RunningCamera::new(id.clone()));
        id
    }

    pub fn unregister(&mut self, id: &str) -> Option<CameraConfig> {
        let camera = self.desired.remove(id);
        if self.state(id) == CameraState::Stopped {
            self.running.remove(id);
        }
        camera
    }

    pub fn desired(&self, id: &str) -> Option<&CameraConfig> {
        self.desired.get(id)
    }

    pub fn is_wanted(&self, id: &str) -> bool {
        self.desired.get(id).is_some_and(|c| c.enabled)
    }

    pub fn desired_ids(&self) -> Vec<String> {
        self.desired.keys().cloned().collect()
    }

    pub fn state(&self, id: &str) -> CameraState {
        self.running
            .get(id)
            .map(|r| r.state)
            .unwrap_or(CameraState::Stopped)
    }

    pub fn reconnect_count(&self, id: &str) -> u64 {
        self.running
            .get(id)
            .map_or(0, |camera| camera.reconnect_count)
    }

    pub fn status(&self) -> Vec<RunningCamera> {
        let mut v: Vec<RunningCamera> = self.running.values().cloned().collect();
        v.sort_by(|a, b| a.id.cmp(&b.id));
        v
    }

    /// Diff desired (enabled) với running → việc cần làm.
    pub fn reconcile(&self) -> ReconcilePlan {
        let mut plan = ReconcilePlan::default();
        for (id, cam) in &self.desired {
            if !cam.enabled {
                if matches!(
                    self.running.get(id).map(|camera| camera.state),
                    Some(CameraState::Starting | CameraState::Running)
                ) {
                    plan.to_stop.push(id.clone());
                }
                continue;
            }
            match self.running.get(id).map(|r| r.state) {
                Some(CameraState::Running)
                | Some(CameraState::Starting)
                | Some(CameraState::Stopping) => {}
                _ => plan.to_start.push(cam.clone()),
            }
        }
        for (id, camera) in &self.running {
            if !self.is_wanted(id)
                && matches!(camera.state, CameraState::Starting | CameraState::Running)
            {
                plan.to_stop.push(id.clone());
            }
        }
        plan.to_stop.sort();
        plan.to_stop.dedup();
        plan
    }

    pub fn mark_starting(&mut self, id: &str) {
        let cam_state = self
            .running
            .entry(id.to_string())
            .or_insert_with(|| RunningCamera::new(id));
        cam_state.state = CameraState::Starting;
        cam_state.started_at = None;
    }

    pub fn mark_running(&mut self, id: &str) {
        let cam_state = self
            .running
            .entry(id.to_string())
            .or_insert_with(|| RunningCamera::new(id));
        cam_state.state = CameraState::Running;
        if cam_state.started_at.is_none() {
            cam_state.started_at = Some(SystemTime::now());
        }
    }

    pub fn mark_stopping(&mut self, id: &str) {
        if let Some(cam_state) = self.running.get_mut(id) {
            cam_state.state = CameraState::Stopping;
        }
    }

    /// Về dừng hẳn (sau lỗi/lệnh stop). Tăng reconnect nếu `reconnect`.
    pub fn mark_stopped(&mut self, id: &str, reconnect: bool) {
        if let Some(cam_state) = self.running.get_mut(id) {
            cam_state.state = CameraState::Stopped;
            cam_state.started_at = None;
            if reconnect {
                cam_state.reconnect_count += 1;
            }
        }
        if !self.desired.contains_key(id) {
            self.running.remove(id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cam(id: &str, enabled: bool) -> CameraConfig {
        CameraConfig {
            id: id.to_string(),
            name: id.to_string(),
            rtsp_url: format!("rtsp://h:554/{id}"),
            enabled,
            ..Default::default()
        }
    }

    #[test]
    fn seed_then_start_enabled_only() {
        let mut store = CameraStore::default();
        let cfg = Config {
            cameras: vec![cam("a", true), cam("b", false)],
            ..Default::default()
        };
        store.seed(&cfg);
        let plan = store.reconcile();
        assert_eq!(plan.to_start.len(), 1);
        assert_eq!(plan.to_start[0].id, "a");
        assert!(plan.to_stop.is_empty());
    }

    #[test]
    fn stop_orphan_running() {
        let mut store = CameraStore::default();
        store.set_desired(cam("a", false));
        store.mark_running("a"); // từ config cũ enabled, giờ tắt
        let plan = store.reconcile();
        assert_eq!(plan.to_stop, vec!["a".to_string()]);
    }

    #[test]
    fn running_camera_not_restarted() {
        let mut store = CameraStore::default();
        store.set_desired(cam("a", true));
        store.mark_starting("a");
        store.mark_running("a");
        assert!(store.reconcile().is_empty());
    }

    #[test]
    fn stopped_enabled_restarts_after_error() {
        let mut store = CameraStore::default();
        store.set_desired(cam("a", true));
        store.mark_running("a");
        store.mark_stopped("a", true); // pipeline chết
        let plan = store.reconcile();
        assert_eq!(plan.to_start.len(), 1);
        assert_eq!(store.state("a"), CameraState::Stopped);
        assert_eq!(store.status()[0].reconnect_count, 1);
    }

    #[test]
    fn unregister_then_register_keeps_running_record_until_runner_stops() {
        let mut store = CameraStore::default();
        store.set_desired(cam("a", true));
        store.mark_running("a");

        assert!(store.unregister("a").is_some());
        store.register(cam("a", true));

        assert_eq!(store.state("a"), CameraState::Running);
        assert!(store.reconcile().to_start.is_empty());
    }

    #[test]
    fn unregister_keeps_live_runner_until_it_stops() {
        let mut store = CameraStore::default();
        store.set_desired(cam("a", true));
        store.mark_running("a");
        assert!(store.unregister("a").is_some());
        assert_eq!(store.reconcile().to_stop, vec!["a"]);
        store.mark_stopped("a", false);
        assert!(store.status().is_empty());
    }
}
