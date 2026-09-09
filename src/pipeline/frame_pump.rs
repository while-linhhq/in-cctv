//! Frame pump: appsink sample → DecodedFrame → RawFrameSink.
use std::sync::Arc;

use anyhow::Context;
use gst_video::VideoInfo;
use gstreamer as gst;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;

use crate::frame::{DecodedFrame, FrameData, PixelFormat, RawFrameSink};

/// Chuyển caps sample thành VideoInfo (width/height/format).
pub fn video_info(sample: &gst::Sample) -> Option<VideoInfo> {
    let caps = sample.caps()?;
    VideoInfo::from_caps(caps).ok()
}

/// Đẩy sample decoded theo thứ tự vào raw sink của một camera.
pub struct FramePump {
    camera_id: String,
    sink: Arc<dyn RawFrameSink>,
    seq: u64,
}

impl FramePump {
    pub fn new(camera_id: impl Into<String>, sink: Arc<dyn RawFrameSink>) -> Self {
        Self {
            camera_id: camera_id.into(),
            sink,
            seq: 0,
        }
    }

    /// Một frame decode tới. Sink drop/lỗi không dừng pipeline.
    pub fn handle_sample(&mut self, sample: &gst::Sample) -> anyhow::Result<()> {
        let info = video_info(sample).context("sample thiếu caps hợp lệ")?;
        let buffer = sample.buffer().context("sample không có buffer")?;
        let map = buffer.map_readable().context("không map được buffer")?;
        let data = map.as_slice().to_vec();
        drop(map);

        self.seq += 1;
        let format = match info.format() {
            gst_video::VideoFormat::Nv12 => PixelFormat::Nv12,
            _ => PixelFormat::Bgr,
        };
        let frame = DecodedFrame {
            camera_id: self.camera_id.clone(),
            seq: self.seq,
            ts: std::time::SystemTime::now(),
            width: info.width(),
            height: info.height(),
            format,
            data: FrameData::SysMem(data),
        };
        if let Err(error) = self.sink.send(&frame) {
            tracing::debug!(camera_id = %self.camera_id, %error, "frame không vào sink (drop/io)");
        }
        Ok(())
    }
}

/// Gắn pump vào callback new-sample (chạy trên GStreamer streaming thread).
pub fn install(pump: Arc<std::sync::Mutex<FramePump>>, sink: &gst_app::AppSink) {
    let callbacks = gst_app::AppSinkCallbacks::builder()
        .new_sample(move |appsink| {
            let sample = match appsink.pull_sample() {
                Ok(sample) => sample,
                Err(_) => return Err(gst::FlowError::Eos),
            };
            let mut pump = match pump.lock() {
                Ok(pump) => pump,
                Err(_) => return Err(gst::FlowError::Error),
            };
            if let Err(error) = pump.handle_sample(&sample) {
                tracing::warn!(%error, "lỗi xử lý sample");
                return Err(gst::FlowError::Error);
            }
            Ok(gst::FlowSuccess::Ok)
        })
        .build();
    sink.set_callbacks(callbacks);
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gst::prelude::*;
    use gstreamer_app as gst_app;

    use super::*;
    use crate::frame::{CpuShmSink, PixelFormat, RawFrameSink, read_latest};

    #[test]
    fn pump_writes_shm_readback() {
        let _ = gst::init();
        let dir = std::env::temp_dir().join(format!("rtsp-pump-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let shm = CpuShmSink::open(&dir, "cam-t").unwrap();
        let sink_arc: Arc<dyn RawFrameSink> = Arc::new(shm);
        let pump = Arc::new(std::sync::Mutex::new(FramePump::new("cam-t", sink_arc)));
        let pipe: gst::Pipeline = gst::parse::launch(
            "videotestsrc num-buffers=5 pattern=ball ! video/x-raw,width=64,height=48,format=NV12 ! appsink name=appsink max-buffers=1 drop=true",
        )
        .unwrap()
        .downcast()
        .unwrap();
        let app: gst_app::AppSink = pipe.by_name("appsink").unwrap().downcast().unwrap();
        install(pump, &app);
        pipe.set_state(gst::State::Playing).unwrap();
        let bus = pipe.bus().unwrap();
        let mut got_eos = false;
        for _ in 0..200 {
            if let Some(msg) = bus.timed_pop(gst::ClockTime::from_mseconds(50)) {
                use gst::message::MessageView;
                match msg.view() {
                    MessageView::Eos(..) => {
                        got_eos = true;
                        break;
                    }
                    MessageView::Error(err) => panic!("gst error: {err}"),
                    _ => {}
                }
            }
        }
        assert!(got_eos, "pipeline không tới EOS");
        let _ = pipe.set_state(gst::State::Null);
        let snap = read_latest(&dir.join("shm-cam-t.dat"))
            .unwrap()
            .expect("phải có frame");
        assert_eq!(snap.width, 64);
        assert_eq!(snap.height, 48);
        assert_eq!(snap.format, PixelFormat::Nv12);
        assert_eq!(snap.data.len(), 64 * 48 * 3 / 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
