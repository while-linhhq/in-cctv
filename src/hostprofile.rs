//! Host-profile: chọn decode element theo phần cứng (mirror gate_sm `device.py`).
//!
//! Ưu tiên resolve: env `RTSP_DECODE` > config file `decode:` > auto.
//! `Auto` tự dò theo phần cứng — lần này chỉ map theo tên element, probe thực tế
//! bằng `gst::Registry::feature_exists` ở milestone pipeline (cần lib gst).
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

/// Điểm dò hiện tại (chạy host dev CPU, chưa khảo sát máy GPU đích).
/// Khi có lib gst sẽ nâng thành probe plugin thực (feature_exists), giữ nguyên
/// giao diện hàm.
pub fn resolve(pref: DecodePref) -> HwKind {
    match pref {
        DecodePref::Nvmm => HwKind::Nvmm,
        DecodePref::Vaapi => HwKind::Vaapi,
        DecodePref::V4l2 => HwKind::V4l2,
        DecodePref::Sw => HwKind::Software,
        DecodePref::Auto => HwKind::Software, // TODO(M2): dò GPU/caps bằng gst plugin probe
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
    fn auto_falls_back_to_software_on_dev_host() {
        assert_eq!(resolve(DecodePref::Auto), HwKind::Software);
    }

    #[test]
    fn element_names() {
        assert_eq!(decode_element(HwKind::Nvmm), "nvv4l2decoder");
        assert_eq!(decode_element(HwKind::Software), "decodebin");
    }
}
