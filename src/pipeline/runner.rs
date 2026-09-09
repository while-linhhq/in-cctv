//! Runner: một thread/camera chạy pipeline decode-once cùng glib MainLoop riêng.
//! ERROR/EOS báo về CameraManager; manager quyết định retry/backoff.
use std::path::Path;
use std::sync::Arc;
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
    /// EOS, nguồn kết thúc bình thường.
    CameraStopped,
    /// Lỗi hạ tầng (mất nguồn RTSP...) cần reconnect.
    Reconnect(String),
}

/// Spawn runner cho camera. Lỗi runtime gửi qua `notify`.
pub fn spawn_runner(
    cam: CameraConfig,
    socket_dir: &Path,
    sink: Arc<dyn RawFrameSink>,
    notify: tokio::sync::mpsc::Sender<(String, RunnerExit)>,
) -> anyhow::Result<()> {
    let socket_dir = socket_dir.to_path_buf();
    std::thread::Builder::new()
        .name(format!("cam-{}", cam.id))
        .spawn(move || run_camera(&cam, &socket_dir, sink, notify))?;
    Ok(())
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
) {
    if let Err(error) = gst::init() {
        send_exit(&notify, &cam.id, RunnerExit::Reconnect(error.to_string()));
        return;
    }

    let context = glib::MainContext::new();
    context.with_thread_default(|| {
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
                send_exit(&notify, &cam.id, RunnerExit::Reconnect(error.to_string()));
                return;
            }
        };
        let pump = Arc::new(std::sync::Mutex::new(FramePump::new(cam.id.clone(), sink)));
        frame_pump::install(pump, &app);

        let main_loop = glib::MainLoop::new(Some(&context), false);
        let loop_on_bus = main_loop.clone();
        let tx = notify.clone();
        let camera_id = cam.id.clone();
        let bus = pipe.bus().expect("pipeline có bus");
        let _watch = match bus.add_watch(move |_bus, message| {
            use gst::message::MessageView;
            match message.view() {
                MessageView::Error(error) => {
                    tracing::error!(camera_id = %camera_id, error = %error.error(), details = ?error.debug(), "pipeline error");
                    send_exit(&tx, &camera_id, RunnerExit::Reconnect(error.error().to_string()));
                    loop_on_bus.quit();
                    glib::ControlFlow::Break
                }
                MessageView::Eos(..) => {
                    tracing::info!(camera_id = %camera_id, "pipeline EOS");
                    send_exit(&tx, &camera_id, RunnerExit::CameraStopped);
                    loop_on_bus.quit();
                    glib::ControlFlow::Break
                }
                _ => glib::ControlFlow::Continue,
            }
        }) {
            Ok(watch) => watch,
            Err(error) => {
                send_exit(&notify, &cam.id, RunnerExit::Reconnect(error.to_string()));
                return;
            }
        };

        if let Err(error) = pipe.set_state(gst::State::Playing) {
            tracing::error!(camera_id = %cam.id, %error, "set Playing thất bại");
            send_exit(&notify, &cam.id, RunnerExit::Reconnect(error.to_string()));
            return;
        }
        tracing::info!(camera_id = %cam.id, "runner started");
        main_loop.run();
        let _ = pipe.set_state(gst::State::Null);
    }).unwrap_or_else(|error| send_exit(&notify, &cam.id, RunnerExit::Reconnect(error.to_string())));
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
