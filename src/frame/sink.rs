//! Giao diện sink cho raw decoded frame + cấu trúc frame.
//!
//! Producer (pipeline decode) KHÔNG BAO GIỜ block trên sink: sink phải tự
//! drop-oldest khi đầy (mirror bounded queue `FRAME_QUEUE_MAXSIZE` trong
//! gate_sm capture.py). Mất frame ghi nhận qua `SinkError::Dropped` để metrics.
use std::time::SystemTime;

use thiserror::Error;

/// Frame đã decode sẵn sàng cho AI.
#[derive(Debug, Clone)]
pub struct DecodedFrame {
    pub camera_id: String,
    /// Số thứ tự frame tăng đơn điệu (đếm trong sink gửi đi, không phải seq RTSP).
    pub seq: u64,
    /// Thời điểm frame rời decode (đồng hồ gst).
    pub ts: SystemTime,
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub data: FrameData,
}

/// Dạng pixel của payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    /// NV12 planar — output decode hardware phổ biến, AI chuyển BGR nếu cần.
    Nv12,
    /// BGR interleaved (memcpy từ NV12 về sysmem nếu AI cần).
    Bgr,
}

/// Payload frame. Chỉ một variant thực sự chứa byte tại một thời điểm.
#[derive(Debug, Clone)]
pub enum FrameData {
    /// Frame thô (sysmem) theo `PixelFormat`.
    SysMem(Vec<u8>),
    /// Bitstream H264 nén — dùng khi sink cross-node nén trước khi gửi.
    H264(Vec<u8>),
    // GPU handle (NVMM/dmabuf) — bỏ qua cho tới khi chốt AI consumer stack.
}

/// Lỗi sink. `Dropped` = frame bị bỏ vì đầy — KHÔNG phải lỗi fatal, producer
/// tiếp tục. Lỗi khác làm pipeline dừng camera (trigger reconnect). Context
/// camera truyền qua tracing span của caller, không nhét vào lỗi.
#[derive(Debug, Error)]
pub enum SinkError {
    #[error("sink đầy — drop frame seq {seq}")]
    Dropped { seq: u64 },
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Sink phát raw decoded frame — impl per transport (CpuShm, gRPC, ...).
///
/// Callback appsink có thể chạy streaming thread khác runner → trait phải
/// `Send + Sync`; mỗi camera vẫn chỉ gọi `send` tuần tự qua `FramePump` mutex.
pub trait RawFrameSink: Send + Sync {
    fn send(&self, frame: &DecodedFrame) -> Result<(), SinkError>;
}
