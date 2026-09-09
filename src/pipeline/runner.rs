//! Runner: một thread/camera chạy pipeline decode-once cùng glib MainLoop riêng.
//! ERROR/EOS báo về CameraManager; manager quyết định retry/backoff.
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gst::prelude::*;
use gstreamer as gst;

use crate::config::CameraConfig;
use crate::frame::RawFrameSink;
use crate::hostprofile;

use super::frame_pump::{self, FramePump};
use super::launch;

/// Backoff giữa các lần start lại: `min(fails × 1s, 10s)`.
pub fn backoff_delay(attempts: u64) -> Duration {
    Duration::from_secs(attempts.min(10))
}

/// Lý do runner kết thúc.
#[derive(Debug)]
pub enum RunnerExit {
    /// Manager yêu cầu dừng; không reconnect.
    StopRequested,
    /// EOS, nguồn kết thúc bình thường.
    CameraStopped,
    /// Lỗi hạ tầng (mất nguồn RTSP...) cần reconnect.
    Reconnect(String),
}

/// Handle cancellation hợp tác. Runner kiểm tra cờ trong glib context và chỉ
/// báo `StopRequested` sau khi pipeline chuyển Null, nên manager không spawn
/// producer mới chồng socket/shared-memory cũ.
#[derive(Clone)]
pub struct RunnerHandle {
    stop_requested: Arc<AtomicBool>,
}

impl RunnerHandle {
    pub fn request_stop(&self) {
        self.stop_requested.store(true, Ordering::Release);
    }
}

/// Spawn runner cho camera. Lỗi runtime gửi qua `notify`.
pub fn spawn_runner(
    cam: CameraConfig,
    socket_dir: &Path,
    sink: Arc<dyn RawFrameSink>,
    notify: tokio::sync::mpsc::Sender<(String, RunnerExit)>,
) -> anyhow::Result<RunnerHandle> {
    let socket_dir = socket_dir.to_path_buf();
    let stop_requested = Arc::new(AtomicBool::new(false));
    let runner_stop = stop_requested.clone();
    std::thread::Builder::new()
        .name(format!("cam-{}", cam.id))
        .spawn(move || {
            let camera_id = cam.id.clone();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_camera(&cam, &socket_dir, sink, notify.clone(), runner_stop)
            }));
            if result.is_err() {
                tracing::error!(camera_id = %camera_id, "runner panic");
                send_exit(
                    &notify,
                    &camera_id,
                    RunnerExit::Reconnect("runner panic".into()),
                );
            }
        })?;
    Ok(RunnerHandle { stop_requested })
}

fn send_exit(notify: &tokio::sync::mpsc::Sender<(String, RunnerExit)>, id: &str, exit: RunnerExit) {
    if notify.blocking_send((id.to_owned(), exit)).is_err() {
        tracing::warn!(camera_id = %id, "runner exit channel đóng");
    }
}

fn run_camera(
    cam: &CameraConfig,
    socket_dir: &Path,
    sink: Arc<dyn RawFrameSink>,
    notify: tokio::sync::mpsc::Sender<(String, RunnerExit)>,
    stop_requested: Arc<AtomicBool>,
) {
    if let Err(error) = gst::init() {
        send_exit(&notify, &cam.id, RunnerExit::Reconnect(error.to_string()));
        return;
    }

    let context = glib::MainContext::new();
    if let Err(error) = context.with_thread_default(|| {
        let socket = launch::relay_socket_path(socket_dir, &cam.id);
        let hw = hostprofile::resolve(cam.decode);
        let pipe = match launch::build(cam, hw, &socket) {
            Ok(pipe) => pipe,
            Err(error) => {
                send_exit(&notify, &cam.id, RunnerExit::Reconnect(error.to_string()));
                return;
            }
        };
        let app = match launch::app_sink(&pipe) {
            Ok(app) => app,
            Err(error) => {
                let _ = pipe.set_state(gst::State::Null);
                send_exit(&notify, &cam.id, RunnerExit::Reconnect(error.to_string()));
                return;
            }
        };
        let pump = Arc::new(std::sync::Mutex::new(FramePump::new(cam.id.clone(), sink)));
        frame_pump::install(pump, &app);

        // Bus watch chỉ lưu outcome + quit. Publish exit CHỈ sau `Null`, vì manager
        // có thể spawn lại ngay sau channel receive; publish sớm tạo hai producer
        // cùng mmap/socket path.
        let outcome = Arc::new(std::sync::Mutex::new(None));
        let main_loop = glib::MainLoop::new(Some(&context), false);
        let loop_on_stop = main_loop.clone();
        let outcome_on_stop = outcome.clone();
        glib::timeout_add_local(Duration::from_millis(50), move || {
            if stop_requested.load(Ordering::Acquire) {
                if let Ok(mut outcome) = outcome_on_stop.lock() {
                    *outcome = Some(RunnerExit::StopRequested);
                }
                loop_on_stop.quit();
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        });
        let loop_on_bus = main_loop.clone();
        let outcome_on_bus = outcome.clone();
        let camera_id = cam.id.clone();
        let bus = match pipe.bus() {
            Some(bus) => bus,
            None => {
                let _ = pipe.set_state(gst::State::Null);
                send_exit(&notify, &cam.id, RunnerExit::Reconnect("pipeline thiếu bus".into()));
                return;
            }
        };
        let _watch = match bus.add_watch(move |_bus, message| {
            use gst::message::MessageView;
            let exit = match message.view() {
                MessageView::Error(error) => {
                    tracing::error!(camera_id = %camera_id, error = %error.error(), details = ?error.debug(), "pipeline error");
                    Some(RunnerExit::Reconnect(error.error().to_string()))
                }
                MessageView::Eos(..) => {
                    tracing::info!(camera_id = %camera_id, "pipeline EOS");
                    Some(RunnerExit::CameraStopped)
                }
                _ => None,
            };
            if let Some(exit) = exit {
                if let Ok(mut outcome) = outcome_on_bus.lock() {
                    *outcome = Some(exit);
                }
                loop_on_bus.quit();
                glib::ControlFlow::Break
            } else {
                glib::ControlFlow::Continue
            }
        }) {
            Ok(watch) => watch,
            Err(error) => {
                let _ = pipe.set_state(gst::State::Null);
                send_exit(&notify, &cam.id, RunnerExit::Reconnect(error.to_string()));
                return;
            }
        };

        if let Err(error) = pipe.set_state(gst::State::Playing) {
            tracing::error!(camera_id = %cam.id, %error, "set Playing thất bại");
            let _ = pipe.set_state(gst::State::Null);
            send_exit(&notify, &cam.id, RunnerExit::Reconnect(error.to_string()));
            return;
        }
        tracing::info!(camera_id = %cam.id, "runner started");
        main_loop.run();
        let _ = pipe.set_state(gst::State::Null);
        let exit = outcome
            .lock()
            .ok()
            .and_then(|mut outcome| outcome.take())
            .unwrap_or_else(|| RunnerExit::Reconnect("main loop dừng không có bus outcome".into()));
        send_exit(&notify, &cam.id, exit);
    }) {
        send_exit(&notify, &cam.id, RunnerExit::Reconnect(error.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_caps_at_10s() {
        assert_eq!(backoff_delay(0), Duration::ZERO);
        assert_eq!(backoff_delay(3), Duration::from_secs(3));
        assert_eq!(backoff_delay(99), Duration::from_secs(10));
    }
}
