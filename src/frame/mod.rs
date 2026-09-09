//! Raw decoded frame: kiểu dữ liệu + sink pluggable per transport.
mod cpu_shm;
pub mod sink;

pub use cpu_shm::{CpuShmSink, ShmSnapshot, read_latest};
pub use sink::{DecodedFrame, FrameData, PixelFormat, RawFrameSink, SinkError};
