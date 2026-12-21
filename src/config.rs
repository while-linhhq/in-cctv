//! Load cấu hình capture-service từ YAML + override env.
//!
//! Schema tệp config:
//! ```yaml
//! relay_rtsp_port: 8554          # port in-process RTSP server (nhánh remux cho MediaMTX pull)
//! relay_rtsp_bind: 0.0.0.0       # địa chỉ bind in-process RTSP server (env RTSP_RELAY_BIND override)
//! relay_socket_dir: /tmp/rtsp-relay  # thư mục chứa unix socket relay (env RTSP_SOCKET_DIR override)
//! shm_dir: /dev/shm/rtsp          # nơi đặt ring buffer raw frame (CpuShmSink)
//! decode: auto                    # mặc định gốc; RTSP_DECODE hợp lệ ghi đè mọi camera
//! reconcile_interval_sec: 15
//! cameras:
//!   - id: cam-gate-01
//!     name: "Cổng chính"
//!     rtsp_url: rtsp://user:pass@10.0.0.5:554/Streaming/Channels/101
//!     enabled: true
//!     decode: auto                # pref riêng; auto kế thừa decode gốc
//!     codec_hint: h264            # hiện chỉ parse; pipeline hỗ trợ H.264
//!     raw_sink:
//!       type: cpu_shm             # grpc chỉ có trong schema, chưa triển khai
//!     remux_enabled: true
//! ```
use std::fs;
use std::path::Path;

use serde::Deserialize;

use crate::hostprofile::DecodePref;
use crate::pipeline::launch::sanitize_id;

/// Decode hiệu lực cho một camera. `RTSP_DECODE` hợp lệ (kể cả `auto`) thắng
/// tất cả; nếu vắng, pref camera khác `auto` thắng root; còn lại kế thừa root
/// (có thể vẫn là `auto`).
pub(crate) fn effective_decode(
    env_override: Option<DecodePref>,
    root: DecodePref,
    camera: DecodePref,
) -> DecodePref {
    match env_override {
        Some(pref) => pref,
        None if camera == DecodePref::Auto => root,
        None => camera,
    }
}

/// Parse giá trị `RTSP_DECODE`; trả `None` nếu không hợp lệ để caller bỏ qua.
pub(crate) fn parse_decode_override(value: &str) -> Option<DecodePref> {
    value.parse().ok()
}

/// Đọc override decode hiện tại từ process environment (không log).
pub(crate) fn env_decode_override() -> Option<DecodePref> {
    std::env::var("RTSP_DECODE")
        .ok()
        .and_then(|value| parse_decode_override(&value))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    pub relay_rtsp_port: u16,
    pub relay_rtsp_bind: String,
    pub relay_socket_dir: String,
    pub shm_dir: String,
    pub decode: DecodePref,
    pub reconcile_interval_sec: u64,
    pub cameras: Vec<CameraConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            relay_rtsp_port: 8554,
            relay_rtsp_bind: "0.0.0.0".into(),
            relay_socket_dir: "/tmp/rtsp-relay".into(),
            shm_dir: "/dev/shm/rtsp".to_string(),
            decode: DecodePref::Auto,
            reconcile_interval_sec: 15,
            cameras: Vec::new(),
        }
    }
}

/// Cấu hình một camera. Dùng làm nguồn "desired state" trong registry.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct CameraConfig {
    pub id: String,
    pub name: String,
    pub rtsp_url: String,
    pub enabled: bool,
    pub decode: DecodePref,
    pub codec_hint: CodecHint,
    pub raw_sink: RawSinkConfig,
    pub remux_enabled: bool,
}

impl Default for CameraConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            rtsp_url: String::new(),
            enabled: false,
            decode: DecodePref::Auto,
            codec_hint: CodecHint::Auto,
            raw_sink: RawSinkConfig::CpuShm,
            remux_enabled: true,
        }
    }
}

impl CameraConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.id.is_empty() {
            return Err("camera.id rỗng".into());
        }
        if self.rtsp_url.is_empty() {
            return Err(format!("camera {}: rtsp_url rỗng", self.id));
        }
        if !self.rtsp_url.starts_with("rtsp://") {
            return Err(format!("camera {}: rtsp_url phải bắt đầu rtsp://", self.id));
        }
        Ok(())
    }
}

/// Gợi ý codec trong schema; pipeline hiện chỉ hỗ trợ H.264 và chưa dùng trường này.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CodecHint {
    H264,
    H265,
    #[default]
    Auto,
}

/// Nơi phát raw decoded frame.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RawSinkConfig {
    /// Shared memory cùng node (AI-server mmap đọc frame mới nhất).
    #[default]
    CpuShm,
    /// Stream cross-node tới AI-server (schema chưa có implementation).
    Grpc { endpoint: String, mode: GrpcPayload },
}

/// Dạng payload gửi qua gRPC cross-node.
///
/// Cảnh báo thiết kế: raw frame full-res qua mạng bất khả thi băng thông
/// (1080p RGB 30fps ≈ 186MB/s/cam) → mặc định nén NVENC H264 low-latency,
/// AI node decode lần 2. Mode `raw` chỉ dành mạng nội bộ tốc độ cao / res thấp.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrpcPayload {
    Raw,
    #[default]
    NvencH264,
}

impl Config {
    /// Đọc + parse YAML rồi resolve decode hiệu lực cho từng camera:
    /// `RTSP_DECODE` hợp lệ > `camera.decode` khác `auto` > `Config.decode` > `auto`.
    pub fn load(path: &Path) -> anyhow::Result<Config> {
        let raw = fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("đọc config {} thất bại: {e}", path.display()))?;
        let mut cfg: Config =
            serde_yaml::from_str(&raw).map_err(|e| anyhow::anyhow!("parse YAML thất bại: {e}"))?;
        cfg.apply_env_overrides();
        cfg.validate()?;
        Ok(cfg)
    }

    /// Áp precedence lên từng camera trước khi registry/runner nhận config.
    /// `env_override` phải là giá trị đã parse hợp lệ; `None` nghĩa là env vắng
    /// hoặc không hợp lệ.
    fn apply_decode_precedence(&mut self, env_override: Option<DecodePref>) {
        let root = self.decode;
        for camera in &mut self.cameras {
            camera.decode = effective_decode(env_override, root, camera.decode);
        }
        if let Some(pref) = env_override {
            self.decode = pref;
        }
    }

    /// Override từ biến môi trường. `RTSP_DECODE` hợp lệ ghi đè root và mọi
    /// camera; giá trị không hợp lệ bị bỏ qua để fallback camera/root.
    fn apply_env_overrides(&mut self) {
        let env_decode = match std::env::var("RTSP_DECODE") {
            Ok(value) => match parse_decode_override(&value) {
                Some(pref) => Some(pref),
                None => {
                    tracing::warn!(value = %value, "RTSP_DECODE không hợp lệ — bỏ qua");
                    None
                }
            },
            Err(_) => None,
        };
        self.apply_decode_precedence(env_decode);
        if let Ok(v) = std::env::var("RTSP_RELAY_PORT")
            && let Ok(p) = v.parse()
        {
            self.relay_rtsp_port = p;
        }
        if let Ok(v) = std::env::var("RTSP_SHM_DIR") {
            self.shm_dir = v;
        }
        if let Ok(v) = std::env::var("RTSP_RELAY_BIND") {
            self.relay_rtsp_bind = v;
        }
        if let Ok(v) = std::env::var("RTSP_SOCKET_DIR") {
            self.relay_socket_dir = v;
        }
    }

    /// Kiểm tra camera id trùng và collision resource filename/socket sau sanitize.
    fn validate(&self) -> Result<(), anyhow::Error> {
        let mut ids = std::collections::HashSet::new();
        let mut resource_ids = std::collections::HashMap::new();
        for cam in &self.cameras {
            cam.validate().map_err(anyhow::Error::msg)?;
            if !ids.insert(cam.id.as_str()) {
                anyhow::bail!("trùng camera id: {}", cam.id);
            }
            let resource_id = sanitize_id(&cam.id);
            if let Some(previous) = resource_ids.insert(resource_id.clone(), &cam.id) {
                anyhow::bail!(
                    "camera id resource collision: {previous:?} và {:?} cùng thành {resource_id:?}",
                    cam.id
                );
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_decode_follows_env_camera_root_precedence() {
        use DecodePref::*;

        assert_eq!(effective_decode(Some(Nvmm), Auto, Sw), Nvmm);
        assert_eq!(effective_decode(Some(Auto), Nvmm, Sw), Auto);
        assert_eq!(effective_decode(None, Nvmm, Sw), Sw);
        assert_eq!(effective_decode(None, Nvmm, Auto), Nvmm);
        assert_eq!(effective_decode(None, Auto, Auto), Auto);
    }

    #[test]
    fn apply_decode_precedence_resolves_loaded_cameras() {
        let mut cfg = Config {
            decode: DecodePref::Sw,
            cameras: vec![
                CameraConfig {
                    decode: DecodePref::Auto,
                    ..Default::default()
                },
                CameraConfig {
                    decode: DecodePref::Nvmm,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        cfg.apply_decode_precedence(None);
        assert_eq!(cfg.cameras[0].decode, DecodePref::Sw);
        assert_eq!(cfg.cameras[1].decode, DecodePref::Nvmm);

        cfg.apply_decode_precedence(Some(DecodePref::Vaapi));
        assert_eq!(cfg.decode, DecodePref::Vaapi);
        assert!(
            cfg.cameras
                .iter()
                .all(|camera| camera.decode == DecodePref::Vaapi)
        );
    }

    #[test]
    fn invalid_decode_env_value_is_ignored() {
        assert_eq!(parse_decode_override("bogus"), None);
        assert_eq!(parse_decode_override("SW"), Some(DecodePref::Sw));
    }

    #[test]
    fn reject_camera_ids_that_collide_after_resource_sanitization() {
        let cfg = Config {
            cameras: vec![
                CameraConfig {
                    id: "cam a".into(),
                    rtsp_url: "rtsp://host/a".into(),
                    ..Default::default()
                },
                CameraConfig {
                    id: "cam/a".into(),
                    rtsp_url: "rtsp://host/b".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        assert!(
            cfg.validate()
                .unwrap_err()
                .to_string()
                .contains("resource collision")
        );
    }

    #[test]
    fn parse_default_sink_is_cpu_shm() {
        let yaml = r#"
cameras:
  - id: cam-1
    name: A
    rtsp_url: rtsp://u:p@h:554/101
    enabled: true
"#;
        let cfg: Config = serde_yaml::from_str(yaml).unwrap();
        assert!(matches!(cfg.cameras[0].raw_sink, RawSinkConfig::CpuShm));
        assert!(matches!(cfg.cameras[0].codec_hint, CodecHint::Auto));
        assert!(cfg.cameras[0].remux_enabled);
    }

    #[test]
    fn parse_grpc_sink() {
        let yaml = r#"
cameras:
  - id: cam-2
    name: B
    rtsp_url: rtsp://u:p@h:554/102
    raw_sink:
      type: grpc
      endpoint: 10.0.0.9:50051
      mode: nvenc_h264
"#;
        let cfg: Config = serde_yaml::from_str(yaml).unwrap();
        match &cfg.cameras[0].raw_sink {
            RawSinkConfig::Grpc { endpoint, mode } => {
                assert_eq!(endpoint, "10.0.0.9:50051");
                assert_eq!(*mode, GrpcPayload::NvencH264);
            }
            other => panic!("sai sink: {other:?}"),
        }
    }

    #[test]
    fn duplicate_id_rejected() {
        let yaml = r#"
cameras:
  - {id: cam-x, rtsp_url: "rtsp://h:554/1"}
  - {id: cam-x, rtsp_url: "rtsp://h:554/2"}
"#;
        let cfg: Result<Config, _> = serde_yaml::from_str(yaml);
        assert!(cfg.is_ok());
        let cfg = Config {
            cameras: cfg.unwrap().cameras,
            ..Config::default()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn relay_defaults_present() {
        let cfg = Config::default();
        assert_eq!(cfg.relay_rtsp_bind, "0.0.0.0");
        assert_eq!(cfg.relay_socket_dir, "/tmp/rtsp-relay");
        assert_eq!(cfg.relay_rtsp_port, 8554);
    }
}
