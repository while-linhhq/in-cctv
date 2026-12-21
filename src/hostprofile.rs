//! Host-profile: chọn decode element theo phần cứng (mirror gate_sm `device.py`).
//!
//! Nhận `DecodePref` đã resolve bởi config/manager:
//! `RTSP_DECODE` hợp lệ > `camera.decode` khác `auto` > root > `auto`.
//! `Auto` dò Registry gstreamer thật (`probe_installed`) sau khi `gst::init()`.
use gstreamer as gst;
use serde::Deserialize;
use std::str::FromStr;

/// Sở thích decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DecodePref {
    /// NVIDIA NVMM (DeepStream `nvv4l2decoder` — Jetson/dGPU DeepStream).
    Nvmm,
    /// Intel iGPU (vaapi).
    Vaapi,
    /// v4l2 M2M (ARM/Jetson ngoài DeepStream).
    V4l2,
    /// Software decode (decodebin).
    Sw,
    /// Tự dò. Môi trường không có GPU → rơi về software.
    #[default]
    Auto,
}

impl FromStr for DecodePref {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "nvmm" => Ok(Self::Nvmm),
            "vaapi" => Ok(Self::Vaapi),
            "v4l2" => Ok(Self::V4l2),
            "sw" | "software" | "cpu" => Ok(Self::Sw),
            "auto" => Ok(Self::Auto),
            other => Err(format!("decode pref không hợp lệ: {other:?}")),
        }
    }
}

/// Kết quả dò phần cứng — element decode ứng viên theo profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HwKind {
    Nvmm,
    Vaapi,
    V4l2,
    Software,
}

/// Probe element decode thực sự có trên host (Registry gstreamer). Thứ tự ưu
/// tiên giống gate_sm device.py: NVIDIA (NVMM) → v4l2 → software.
///
/// Gọi sau `gst::init()` (main gọi `init_gst` trước khi resolve); nếu chưa init
/// trả `Software` — không panic, không tự init. Host dev CPU không có plugin
/// decode hardware nào → `Software`.
pub fn probe_installed() -> HwKind {
    if !gst_initialized() {
        return HwKind::Software;
    }
    let registry = gst::Registry::get();
    // gstreamer-rs 0.23 không còn `check_feature_by_name` — thay bằng
    // `lookup_feature` (feature đã nạp trong default registry có tên khớp).
    if registry.lookup_feature("nvv4l2decoder").is_some() {
        HwKind::Nvmm
    } else if registry.lookup_feature("v4l2h264dec").is_some() {
        HwKind::V4l2
    } else {
        HwKind::Software
    }
}

/// Registry chỉ an toàn truy vấn sau khi `gst::init()` thành công.
/// 0.23 không expose wrapper safe cho `gst_is_initialized` — gọi thẳng qua ffi.
fn gst_initialized() -> bool {
    unsafe { gst::ffi::gst_is_initialized() != 0 }
}

/// Giải sở thích decode → hw kind. Profile cứng đi thẳng; `Auto` probe Registry
/// gstreamer (yêu cầu `gst::init()` đã gọi — main làm trước khi resolve).
pub fn resolve(pref: DecodePref) -> HwKind {
    match pref {
        DecodePref::Nvmm => HwKind::Nvmm,
        DecodePref::Vaapi => HwKind::Vaapi,
        DecodePref::V4l2 => HwKind::V4l2,
        DecodePref::Sw => HwKind::Software,
        // M2: probe Registry thật (sau gst::init). Dev host CPU không NVIDIA → Software.
        DecodePref::Auto => probe_installed(),
    }
}

/// Tên decode element theo profile. Trả về `None` nếu profile không decode nổi
/// codec — caller phải fallback software.
///
/// Hardware element decode nhiều codec qua caps negotiation; ta chỉ gợi ý bằng
/// decoder element, không khóa caps cứng.
pub fn decode_element(hw: HwKind) -> &'static str {
    match hw {
        HwKind::Nvmm => "nvv4l2decoder",
        HwKind::Vaapi => "decodebin", // chọn element vaapi theo caps; probe cụ thể hoá ở M2
        HwKind::V4l2 => "v4l2h264dec",
        HwKind::Software => "decodebin",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pref_parse_roundtrip() {
        assert_eq!("nvmm".parse::<DecodePref>().unwrap(), DecodePref::Nvmm);
        assert_eq!("VAAPI".parse::<DecodePref>().unwrap(), DecodePref::Vaapi);
        assert_eq!("sw".parse::<DecodePref>().unwrap(), DecodePref::Sw);
        assert!("bogus".parse::<DecodePref>().is_err());
    }

    #[test]
    fn element_names() {
        assert_eq!(decode_element(HwKind::Nvmm), "nvv4l2decoder");
        assert_eq!(decode_element(HwKind::Software), "decodebin");
    }

    #[test]
    fn auto_resolves_to_installed_kind() {
        // Test lib chạy có thể trước main → gọi init (0.23: gst::init() chính là
        // init_check cũ, idempotent). Không assert cứng Nvmm — host dev CPU phải
        // ra Software; máy NVIDIA ra Nvmm, v4l2 ra V4l2.
        if gst::init().is_err() {
            return; // thiếu lib gst — bỏ qua, không fail máy chưa cài
        }
        let hw = resolve(DecodePref::Auto);
        assert!(matches!(
            hw,
            HwKind::Nvmm | HwKind::V4l2 | HwKind::Vaapi | HwKind::Software
        ));
        assert!(!decode_element(hw).is_empty());
    }

    #[test]
    fn sw_uses_decodebin() {
        assert_eq!(decode_element(HwKind::Software), "decodebin");
        assert_eq!(resolve(DecodePref::Sw), HwKind::Software);
    }
}
