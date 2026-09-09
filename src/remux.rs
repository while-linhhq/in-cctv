//! Nhánh remux: bitstream H264 (nhánh B tee) → in-proc RTSP server per camera.
//! Media chỉ dựng khi client (MediaMTX) kéo → shmsrc đọc ring shmsink.
//! KHÔNG decode/re-encode nhánh này (decode-once).
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use gst_rtsp_server::prelude::*;
use gstreamer as gst;
use gstreamer_rtsp_server as gst_rtsp_server;

/// Escape chuỗi property trong launch syntax (quote/backslash không được thoát
/// sẽ kết thúc `socket-path` và có thể chèn element khác vào pipeline).
fn escape_launch_value(value: &str) -> String {
    value.replace('\\', "\\\\").replace('\"', "\\\"")
}

/// Launch media factory đọc bitstream H264 từ shmsink branch B.
pub fn factory_launch(socket: &Path) -> String {
    let socket = escape_launch_value(&socket.to_string_lossy());
    format!(
        "( shmsrc socket-path=\"{socket}\" is-live=true do-timestamp=true ! video/x-h264,stream-format=byte-stream,alignment=au ! h264parse ! rtph264pay name=pay0 pt=96 config-interval=1 )"
    )
}

/// RTSP relay in-process. Thread glib sống tới khi process kết thúc.
pub struct RemuxServer {
    server: gst_rtsp_server::RTSPServer,
    #[allow(dead_code)]
    thread: std::thread::JoinHandle<()>,
}

impl RemuxServer {
    /// Dựng server và mount các camera vào `/cam/{id}` trước khi accept client.
    pub fn start(bind: &str, port: u16, cameras: &[(String, PathBuf)]) -> anyhow::Result<Self> {
        gst::init().map_err(|error| anyhow::anyhow!("gst::init thất bại: {error}"))?;

        let server = gst_rtsp_server::RTSPServer::new();
        server.set_service(&port.to_string());
        server.set_address(bind);
        for (camera_id, socket) in cameras {
            Self::mount_on(&server, camera_id, socket)?;
        }

        let server_thread = server.clone();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let thread = std::thread::Builder::new()
            .name("rtsp-relay".into())
            .spawn(move || {
                let context = glib::MainContext::new();
                let result = context.with_thread_default(|| {
                    let main_loop = glib::MainLoop::new(Some(&context), false);
                    match server_thread.attach(Some(&context)) {
                        Ok(_) => {
                            let port = server_thread.bound_port();
                            let _ = ready_tx.send(Ok(port));
                            tracing::info!(port, "in-proc RTSP server sẵn sàng (MediaMTX kéo)");
                            main_loop.run();
                        }
                        Err(error) => {
                            let _ = ready_tx.send(Err(error.to_string()));
                            tracing::error!(%error, "rtsp server attach thất bại");
                        }
                    }
                });
                if let Err(error) = result {
                    let _ = ready_tx.send(Err(error.to_string()));
                    tracing::error!(%error, "không gắn được RTSP server vào main context");
                }
            })?;

        match ready_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(_)) => Ok(Self { server, thread }),
            Ok(Err(error)) => anyhow::bail!("rtsp server attach thất bại: {error}"),
            Err(error) => anyhow::bail!("rtsp server không sẵn sàng: {error}"),
        }
    }

    /// Mount một camera mới. M2 chỉ gọi trước start; API giữ cho control-plane M4.
    pub fn mount_camera(&self, camera_id: &str, socket: &Path) -> anyhow::Result<()> {
        Self::mount_on(&self.server, camera_id, socket)
    }

    fn mount_on(
        server: &gst_rtsp_server::RTSPServer,
        camera_id: &str,
        socket: &Path,
    ) -> anyhow::Result<()> {
        let mounts = server
            .mount_points()
            .ok_or_else(|| anyhow::anyhow!("rtsp server thiếu mount points"))?;
        let factory = gst_rtsp_server::RTSPMediaFactory::new();
        factory.set_launch(&factory_launch(socket));
        factory.set_shared(true);
        let mount = format!("/cam/{camera_id}");
        mounts.add_factory(&mount, factory);
        tracing::info!(camera_id, %mount, "mount rtsp relay");
        Ok(())
    }

    #[cfg(test)]
    fn bound_port(&self) -> i32 {
        self.server.bound_port()
    }

    #[cfg(test)]
    fn thread_is_finished(&self) -> bool {
        self.thread.is_finished()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::pipeline::launch::{relay_socket_path, sanitize_id};

    use super::*;

    #[test]
    fn factory_launch_has_pay0_and_no_decode() {
        let socket = Path::new("/tmp/rtsp-relay/cam-a.sock");
        let launch = factory_launch(socket);
        assert!(launch.contains("shmsrc socket-path=\"/tmp/rtsp-relay/cam-a.sock\""));
        assert!(launch.contains("video/x-h264,stream-format=byte-stream,alignment=au"));
        assert!(launch.contains("rtph264pay name=pay0 pt=96 config-interval=1"));
        assert!(!launch.contains("decodebin") && !launch.contains("x264enc"));
    }

    #[test]
    fn factory_launch_escapes_quotes_and_backslashes() {
        gst::init().unwrap();
        let launch = factory_launch(Path::new("/tmp/a\\b\" ! x264enc ! sink"));
        assert!(launch.contains("socket-path=\"/tmp/a\\\\b\\\" ! x264enc ! sink\""));
        assert!(gst::parse::launch(&launch).is_ok());
    }

    #[test]
    fn sanitize_id_and_socket_path() {
        assert_eq!(sanitize_id("cam-gate 01/α"), "cam-gate_01__");
        assert_eq!(
            relay_socket_path(Path::new("/tmp"), "cam-a"),
            Path::new("/tmp/cam-a.sock")
        );
    }

    #[test]
    fn server_starts_and_mounts() {
        let _ = gst::init();
        let directory = std::env::temp_dir().join(format!("rtsp-remux-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let socket = directory.join("cam-a.sock");
        let server = RemuxServer::start("127.0.0.1", 0, &[("cam-a".into(), socket)]).unwrap();
        assert!(server.bound_port() > 0);
        let mounts = server.server.mount_points().unwrap();
        let (_, matched) = mounts.match_("/cam/cam-a");
        assert_eq!(matched, "/cam/cam-a".len() as i32);
        std::thread::sleep(Duration::from_millis(100));
        assert!(!server.thread_is_finished());
        let _ = std::fs::remove_dir_all(&directory);
    }
}
