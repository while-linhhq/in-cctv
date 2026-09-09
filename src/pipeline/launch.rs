//! Sinh launch string decode-once + dựng pipeline. Phần sinh string thuần (test
//! không cần gst chạy); `build`/`app_sink` cần gst đã init (build tự gọi
//! `gst::init()` — idempotent, đảm bảo không dính assert khi lib chưa init).

use std::path::{Path, PathBuf};

// Crate Cargo tên là `gstreamer`/`gstreamer-app` — alias ngắn như hostprofile.rs.
use gst::prelude::*;
use gstreamer as gst;
use gstreamer_app as gst_app;

use crate::config::CameraConfig;
use crate::hostprofile::{HwKind, decode_element};

/// Escape value trong quoted Gst launch property để config không chèn element.
fn escape_launch_value(value: &str) -> String {
    value.replace('\\', "\\\\").replace('\"', "\\\"")
}

/// Giữ `[A-Za-z0-9_-]`, khác thành `_` — dùng cho socket/đường dẫn (giống cpu_shm).
pub fn sanitize_id(id: &str) -> String {
    id.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Socket shmsink nhánh B của camera: `{dir}/{sanitized_id}.sock`.
pub fn relay_socket_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{}.sock", sanitize_id(id)))
}

/// Nhánh A — decode → raw NV12 ra appsink.
///
/// Decode software (decodebin) hay v4l2 M2M xuất system-memory → `videoconvert`;
/// `nvv4l2decoder` xuất NVMM mà `videoconvert` không đọc nổi (cần `nvvideoconvert`).
///
/// Note: caps phải quote kép — `gst_parse_launch` không strip quote đơn quanh giá
/// trị caps (thử nghiệm trên gst 1.24) → single quote giữ nguyên, set property
/// fail. Double-quote là dạng canonical của gst-launch.
fn decode_branch_for(kind: HwKind) -> String {
    let decoder = decode_element(kind);
    let converter = match kind {
        HwKind::Nvmm => "nvvideoconvert",
        _ => "videoconvert",
    };
    format!(
        "t. ! queue ! {decoder} ! {converter} ! capsfilter caps=\"video/x-raw,format=NV12\" ! appsink name=appsink"
    )
}

/// Nhánh A dùng element name cho sẵn (chọn converter theo hệ thống memory).
pub fn decode_branch(decode_elem: &str) -> String {
    format!(
        "t. ! queue ! {decode_elem} ! videoconvert ! capsfilter caps=\"video/x-raw,format=NV12\" ! appsink name=appsink"
    )
}

/// Nhánh B — remux nguyên codec (h264parse + shmsink), không decode/re-encode.
pub fn remux_branch(socket: &Path) -> String {
    format!(
        "t. ! queue ! h264parse config-interval=-1 ! video/x-h264,stream-format=byte-stream,alignment=au ! shmsink socket-path=\"{}\" wait-for-connection=false sync=false",
        escape_launch_value(&socket.to_string_lossy())
    )
}

/// Khóa pad dynamic của rtspsrc về H264 video ngay từ nguồn. Thiếu filter này,
/// pad (vd audio) tới trước sẽ nối nhầm vào rtph264depay và treo reconnect mãi.
fn pad_h264_video() -> &'static str {
    "s. ! application/x-rtp,media=video,encoding-name=H264 ! "
}

fn pipeline_launch_string(cam: &CameraConfig, branch_a: &str, socket: &Path) -> String {
    // Decode-once: tee ở tầng bitstream (sau depay+parse). Nhánh A decode,
    // nhánh B remux nguyên codec — không decode/re-encode lại.
    format!(
        concat!(
            "rtspsrc location=\"{loc}\" latency=200 name=s ",
            "{pad}",
            "rtph264depay ! h264parse ! tee name=t ",
            "{branch_a} ",
            "{branch_b}"
        ),
        loc = escape_launch_value(&cam.rtsp_url),
        pad = pad_h264_video(),
        branch_a = branch_a,
        branch_b = remux_branch(socket),
    )
}

/// Launch string decode-once cho một camera, element name chỉ định bằng tay.
pub fn pipeline_launch(cam: &CameraConfig, decode_elem: &str, socket: &Path) -> String {
    pipeline_launch_string(cam, &decode_branch(decode_elem), socket)
}

/// Launch string decode-once chọn converter theo hệ thống memory của decoder.
fn pipeline_launch_for(cam: &CameraConfig, kind: HwKind, socket: &Path) -> String {
    pipeline_launch_string(cam, &decode_branch_for(kind), socket)
}

/// Dựng pipeline decode-once từ config.
///
/// Tự gọi `gst::init()` trước — 0.23 gộp `init_check` cũ (idempotent, main cũng
/// init rồi vẫn Ok) — để `parse::launch` không dính assert khi lib chưa init.
pub fn build(
    cam: &CameraConfig,
    hw: HwKind,
    socket: &Path,
) -> Result<gst::Pipeline, anyhow::Error> {
    gst::init().map_err(|e| anyhow::anyhow!("gst::init thất bại: {e}"))?;
    let elem = decode_element(hw);
    let launch = pipeline_launch_for(cam, hw, socket);
    tracing::debug!(camera_id = %cam.id, decode_element = elem, "dựng pipeline decode-once");
    let pipe = gst::parse::launch(&launch)?;
    // 0.23.7: `parse::launch` trả `Element` (brief cũ ghi `Pipeline`) → downcast.
    pipe.downcast::<gst::Pipeline>()
        .map_err(|_| anyhow::anyhow!("parse::launch không tạo GstPipeline"))
}

/// Lấy appsink nhánh decode từ pipeline đã dựng.
pub fn app_sink(pipeline: &gst::Pipeline) -> Result<gst_app::AppSink, anyhow::Error> {
    let el = pipeline
        .by_name("appsink")
        .ok_or_else(|| anyhow::anyhow!("pipeline thiếu appsink (codec không h264?)"))?;
    el.downcast::<gst_app::AppSink>()
        .map_err(|_| anyhow::anyhow!("element appsink không phải GstAppSink"))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::config::CameraConfig;
    use crate::hostprofile::HwKind;

    #[test]
    fn launch_has_tee_both_branches() {
        let cam = CameraConfig {
            id: "cam-a".into(),
            rtsp_url: "rtsp://u:p@h:554/101".into(),
            ..Default::default()
        };
        let sock = Path::new("/tmp/rtsp-relay/cam-a.sock");
        let l = pipeline_launch(&cam, "decodebin", sock);
        assert!(l.contains("! tee name=t "));
        assert!(l.contains("t. ! queue ! decodebin ! videoconvert ! capsfilter caps=\"video/x-raw,format=NV12\" ! appsink name=appsink"));
        assert!(l.contains("t. ! queue ! h264parse config-interval=-1 ! video/x-h264,stream-format=byte-stream,alignment=au ! shmsink socket-path=\"/tmp/rtsp-relay/cam-a.sock\" wait-for-connection=false sync=false"));
        // decode-once: không encoder/decoder thừa ở nhánh remux
        assert!(!l.contains("x264enc"));
        assert!(!l.contains("avdec_"));
        assert_eq!(l.matches("decodebin").count(), 1);
    }

    #[test]
    fn launch_escapes_config_values() {
        let camera = CameraConfig {
            id: "cam-a".into(),
            rtsp_url: "rtsp://host/a\" ! fakesink".into(),
            ..Default::default()
        };
        let launch = pipeline_launch(&camera, "decodebin", Path::new("/tmp/a\" ! fakesink"));
        assert!(launch.contains("location=\"rtsp://host/a\\\" ! fakesink\""));
        assert!(launch.contains("socket-path=\"/tmp/a\\\" ! fakesink\""));
    }

    #[test]
    fn remux_branch_is_passthrough_no_decoder() {
        let r = remux_branch(Path::new("/tmp/rtsp-relay/cam-a.sock"));
        assert!(r.contains("h264parse config-interval=-1"));
        assert!(r.contains("video/x-h264,stream-format=byte-stream,alignment=au"));
        assert!(r.contains("shmsink socket-path=\"/tmp/rtsp-relay/cam-a.sock\""));
        // decode-once: nhánh B chỉ remux — không decode/encode lại
        assert!(!r.contains("decode"));
        assert!(!r.contains("enc"));
    }

    #[test]
    fn nvmm_branch_uses_nvmm_converter() {
        let branch = decode_branch_for(HwKind::Nvmm);
        assert!(branch.contains("! nvv4l2decoder ! nvvideoconvert !"));
        assert!(!branch.contains("! nvv4l2decoder ! videoconvert !"));
    }

    #[test]
    fn launch_filters_dynamic_rtsp_pad_to_h264_video() {
        let camera = CameraConfig {
            id: "cam-a".into(),
            rtsp_url: "rtsp://host/stream".into(),
            ..Default::default()
        };
        let launch = pipeline_launch(&camera, "decodebin", Path::new("/tmp/cam-a.sock"));
        assert!(
            launch.contains("s. ! application/x-rtp,media=video,encoding-name=H264 ! rtph264depay")
        );
    }

    #[test]
    fn decode_branch_uses_given_element_and_nv12_caps() {
        let b = decode_branch("nvv4l2decoder");
        assert!(b.contains("! nvv4l2decoder !"));
        assert!(b.contains("video/x-raw,format=NV12"));
        assert!(b.contains("appsink name=appsink"));
    }

    #[test]
    fn sanitize_id_keeps_alnum_dash_underscore() {
        assert_eq!(sanitize_id("cam-gate_01"), "cam-gate_01");
        assert_eq!(sanitize_id("cam gate/01?x"), "cam_gate_01_x");
    }

    #[test]
    fn relay_socket_path_joins_sanitized_id() {
        let dir = Path::new("/tmp/rtsp-relay");
        let got = relay_socket_path(dir, "cam-gate/01");
        assert_eq!(
            got,
            std::path::PathBuf::from("/tmp/rtsp-relay/cam-gate_01.sock")
        );
    }

    #[test]
    fn build_creates_pipeline_with_appsink() {
        // Cần gst plugins + init (Precondition). Test này dựng pipeline nhưng
        // KHÔNG set Playing — chỉ verify parse + appsink downcast thành công.
        let _ = gst::init();
        let cam = CameraConfig {
            id: "cam-b".into(),
            rtsp_url: "rtsp://127.0.0.1:1/nope".into(),
            ..Default::default()
        };
        let dir = std::env::temp_dir().join(format!("rtsp-launch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = relay_socket_path(&dir, "cam-b");
        let pipe = build(&cam, HwKind::Software, &sock).expect("parse_launch phải thành công");
        assert!(app_sink(&pipe).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
