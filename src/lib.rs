//! capture-service (tên crate: rtsp-service) — đọc N camera RTSP, decode một
//! lần, phát raw frame (AI) + bitstream remux (relay). Xem `../docs` + plan.

pub mod config;
pub mod frame;
pub mod hostprofile;
pub mod pipeline;
pub mod registry;

pub mod remux;
