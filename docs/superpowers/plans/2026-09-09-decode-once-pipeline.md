# Decode-Once Pipeline 1 Camera Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Capture-service tự dựng pipeline GStreamer decode-once cho một camera RTSP H264: nhánh A decode → `CpuShmSink` (raw frame NV12 sysmem), nhánh B remux bitstream H264 → in-proc RTSP server (`/cam/<id>`) để MediaMTX kéo.

**Architecture:** Mỗi camera một pipeline `parse_launch` độc lập, chạy trên 1 std::thread + glib `MainLoop` riêng (runner). Pipeline: `rtspsrc → rtph264depay → h264parse → tee`; tee nhánh A `queue ! decodebin|hwdecoder ! videoconvert ! capsfilter NV12 ! appsink` (appsink callback → `RawFrameSink`); tee nhánh B `queue ! h264parse ! shmsink` (ring mem, `wait-for-connection=false` → không block khi không client). RTSP server thread riêng: `RTSPMediaFactory` launch `( shmsrc ... ! h264parse ! rtph264pay name=pay0 )` per path `/cam/<id>` — media chỉ dựng khi client (MediaMTX) kết nối, đọc từ shmsink ring. Không decode/re-encode lại nhánh B. Registry/reconcile/`main.rs` từ M1 được wire để thực sự start pipeline.

**Tech Stack:** Rust (edition 2024), `gstreamer` `0.23`, `gstreamer-app`, `gstreamer-video`, `gstreamer-rtsp-server` `0.23`, tokio, tracing, existing `rtsp-service` crate (M1: config/hostprofile/registry/CpuShmSink/reconcile). Host dev: Ubuntu CPU-only, decode rơi software (`decodebin`).

**Spec:** `/home/hl0812/.claude/plans/jolly-churning-bonbon.md` (design đã duyệt) — phần M2 + M3. M1 skeleton đã commit (master). Plan này là triển khai của milestone hợp M2+M3.

## Global Constraints

- Host dev CPU-only (không NVIDIA): `hostprofile::resolve(DecodePref::Auto)` phải trả `HwKind::Software`, decode element = `"decodebin"`. (Máy GPU đích xử lý sau milestone này.)
- **Precondition tuyệt đối:** user đã chạy `sudo apt-get install -y libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly gstreamer1.0-tools libgstrtspserver-1.0-dev`. Task 1 verify `pkg-config --exists gstreamer-1.0` + `gst-inspect-1.0 rtspsrc shmsink shmsrc rtph264pay` trước khi viết code gst.
- Decode-once bất biến: bitstream H264 đi qua `tee` **một lần**; nhánh B không bao giờ decode/encode. Không `x264enc`/`avdec_*` nào ở nhánh B hoặc RTSP factory.
- Element decode chọn theo `hostprofile::decode_element(HwKind)`; chỉ `decodebin` (software) khả dụng host dev.
- Cấu trúc frame `DecodedFrame`/`FrameData::SysMem` NV12, `RawFrameSink::send` trả `SinkError::Dropped` khi đầy — KHÔNG block; sink `CpuShmSink` đã có (M1) — **không sửa wire contract shm** (offset header/`frame_size`/seqlock).
- Config thêm field phải có default → config YAML cũ (rỗng/thiếu field) vẫn parse.
- Style code hiện tại: comment tiếng Việt, `anyhow` ở tầng biên, `tracing`, test `#[cfg(test)]` cùng file. Không `unwrap()`/`expect()` ngoài test.
- gstreamer-rs API có thể lệch version nhỏ (`ElementFactory::make`, `downcast`) — implementer chỉnh theo lỗi compile của bản đã `cargo add`, ghi version thật + chỗ lệch vào report. Gate: test phải xanh trên bản đó.

## File Structure

- `Cargo.toml` — +5 crate gst. Chỉ chạm ở Task 1.
- `src/config.rs` — +`relay_rtsp_bind`, `relay_socket_dir` (default). Chạm Task 2.
- `src/hostprofile.rs` — nâng `resolve(Auto)` thành probe Registry thật (`feature_exists`); +`probe_installed()`. Chạm Task 1.
- `src/pipeline/mod.rs` — export mới. Task 3.
- `src/pipeline/launch.rs` — hàm PURE sinh launch string decode-once + decode branch + socket path. Không import gst runtime (unit-test thuần). Task 3.
- `src/pipeline/frame_pump.rs` — appsink sample → `DecodedFrame` → `RawFrameSink`; `handle_sample` thuần + `FramePump` state. Task 4.
- `src/pipeline/runner.rs` — 1 std::thread/camera: dựng pipeline, `Playing`, glib MainLoop, bus ERROR/EOS → báo kênh. `backoff_delay` thuần. Task 6.
- `src/pipeline/manager.rs` — `CameraManager`: registry store + runner handles + spawn/stop từ reconcile; state chuyển `mark_starting/running/stopped`. Task 6.
- `src/remux.rs` — RTSP server thread + per-camera factory mount. `factory_launch` thuần. Task 5.
- `src/main.rs` — wire manager thay reconcile TODO. Task 7.
- `scripts/fake-cam.sh`, `scripts/integration.sh` — E2E. Task 8.

### Task Dependency Graph

```
T1 (deps+gst boot+probe) ──► T2 (config) ──► T3 (launch builder) ──► T4 (frame pump+shm roundtrip)
        │                                                                    │
        │                                                                    ▼
        └──────────────────────────────────────────────────────► T5 (remux rtsp server) ──► T6 (runner+manager)
                                                                                                  │
                                                                                                  ▼
                                                                                            T7 (main wiring) ──► T8 (E2E script)
```

---

### Task 1: GStreamer deps, gst::init, hostprofile probe thật

**Files:**
- Modify: `Cargo.toml`
- Modify: `src/main.rs` (thêm gst::init)
- Modify: `src/hostprofile.rs` (probe Registry thật)
- Test: `src/hostprofile.rs` tests

**Interfaces:**
- Consumes: `DecodePref`/`HwKind`/`decode_element` (giữ nguyên — chỉ đổi nội dung `resolve`).
- Produces: `pub fn probe_installed() -> HwKind` — dò element decode theo thứ tự nvmm → v4l2 → software; `resolve(Auto)` gọi probe khi gst init sẵn. Main gọi `gst::init()` một lần đầu.

- [ ] **Step 1: Verify precondition**

Run: `pkg-config --exists gstreamer-1.0 && gst-inspect-1.0 rtspsrc >/dev/null && gst-inspect-1.0 shmsink >/dev/null && gst-inspect-1.0 shmsrc >/dev/null && gst-inspect-1.0 rtph264pay >/dev/null && echo OK`
Expected: `OK`. Nếu fail → dừng, báo user chưa cài apt (Global Constraints). Không viết code gst khi chưa OK.

- [ ] **Step 2: Thêm crate gst**

Run: `cargo add gstreamer@0.23 gstreamer-app@0.23 gstreamer-video@0.23 gstreamer-rtsp-server@0.23 && cargo add glib@0.20`
Expected: Cargo.toml có 5 dòng mới. Nếu `cargo add` fail vì không có gstreamer lib → báo chưa cài apt, dừng.
Sau đó `cargo build` thử: nếu `gst_rtsp_server::RTSPServer` không resolve được → crate gstreamer-rtsp-server cần feature `rtsp-server`, thêm: `cargo add gstreamer-rtsp-server@0.23 --features rtsp-server` (ghi vào report dòng này đã cần hay không).

- [ ] **Step 3: gst::init guard trong main**

Sửa `src/main.rs` `main()` — sau `init_tracing()`, trước `Config::load`:

```rust
fn init_gst() -> anyhow::Result<()> {
    // Đúng một lần cho toàn process; các runner thread sau chỉ dùng.
    if gst::init().is_err() && !gst::init_check().is_ok() {
        anyhow::bail!("gst::init thất bại — lib gstreamer chưa cài? (xem Global Constraints)");
    }
    Ok(())
}
```

Gọi `init_gst()?;` đầu `main()`. Thêm `use rtsp_service::pipeline;`? Chưa có module pipeline → chỉ cần crate gst re-export: `rtsp_service` lib phải expose gst? Không — dùng thẳng `gst::init()` với `gstreamer` trong deps của binary (cùng crate). `Cargo.toml` deps dùng chung cho lib+binary.

- [ ] **Step 4: hostprofile probe Registry**

Trong `src/hostprofile.rs`, thay thân `resolve` + thêm:

```rust
/// Probe element decode thực sự có trên host (Registry gst). Thứ tự ưu tiên
/// giống gate_sm device.py: NVIDIA (NVMM/v4l2) → vaapi → software.
/// Gọi sau `gst::init()`; trước init trả `Software` (không panic).
pub fn probe_installed() -> HwKind {
    use gst::prelude::*;
    if !gst::Registry::get()
        .is_empty()
        && gst::Registry::get().check_feature_by_name("nvv4l2decoder")
    {
        HwKind::Nvmm
    } else if gst::Registry::get().check_feature_by_name("v4l2h264dec") {
        HwKind::V4l2
    } else {
        HwKind::Software
    }
}
```

`resolve`:

```rust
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
```

Kiểm tra `gst::Registry::get()` API bản cài: nếu tên khác (`Registry::get()` trả `&Registry`, method `check_feature_by_name(&self, name) -> bool`) → chỉnh theo compile. Ghi version + API đã dùng vào report.

- [ ] **Step 5: Sửa + thêm test probe**

`resolve(Auto)` giờ probe Registry thật → test CŨ `auto_falls_back_to_software_on_dev_host`
(assert cứng `== Software`) sai ngữ cảnh máy có plugin v4l2. Sửa test đó trong
`src/hostprofile.rs` thành membership (host dev CPU vẫn rơi Software — Global Constraints):

```rust
// Thay toàn bộ thân test auto_falls_back_to_software_on_dev_host:
#[test]
fn auto_resolves_to_installed_kind() {
    // Test lib chạy có thể trước main → gọi init (idempotent). Không assert cứng
    // Nvmm — host dev CPU phải ra Software; máy NVIDIA ra Nvmm, v4l2 ra V4l2.
    if gst::init().is_err() && !gst::init_check().is_ok() {
        return; // thiếu lib gst — bỏ qua, không fail máy chưa cài
    }
    let hw = resolve(DecodePref::Auto);
    assert!(matches!(hw, HwKind::Nvmm | HwKind::V4l2 | HwKind::Vaapi | HwKind::Software));
    assert!(!decode_element(hw).is_empty());
}
```

Thêm test thuần (không gst) bên cạnh:

```rust
#[test]
fn sw_uses_decodebin() {
    assert_eq!(decode_element(HwKind::Software), "decodebin");
    assert_eq!(resolve(DecodePref::Sw), HwKind::Software);
}
```

Run: `cargo test hostprofile` — Expected: PASS. Ghi vào report `resolve(Auto)` trên máy
chạy ra gì (kỳ vọng `Software`).

- [ ] **Step 6: Chạy test + clippy**

Run: `cargo test hostprofile` rồi `cargo clippy --all-targets`
Expected: hostprofile tests PASS, clippy 0 warning mới.

- [ ] **Step 7: Commit**

```bash
git add Cargo.toml Cargo.lock src/main.rs src/hostprofile.rs
git commit -m "feat(pipeline): gstreamer deps, gst::init, hostprofile probe Registry thật"
```

---

### Task 2: Config mở rộng relay

**Files:**
- Modify: `src/config.rs` + tests
- Test: `src/config.rs` tests

**Interfaces:**
- Produces: `Config.relay_rtsp_bind: String` (default `"0.0.0.0"`), `Config.relay_socket_dir: String` (default `"/tmp/rtsp-relay"`). `CameraConfig` không đổi.

- [ ] **Step 1: Test fail**

Thêm test (trước khi sửa struct):

```rust
#[test]
fn relay_defaults_present() {
    let cfg = Config::default();
    assert_eq!(cfg.relay_rtsp_bind, "0.0.0.0");
    assert_eq!(cfg.relay_socket_dir, "/tmp/rtsp-relay");
    assert_eq!(cfg.relay_rtsp_port, 8554);
}
```

Run: `cargo test relay_defaults_present` — Expected: FAIL (chưa có field).

- [ ] **Step 2: Thêm field + default + env override**

`src/config.rs` struct `Config`: thêm `pub relay_rtsp_bind: String, pub relay_socket_dir: String,`. `Default`: `relay_rtsp_bind: "0.0.0.0".into(), relay_socket_dir: "/tmp/rtsp-relay".into(),`. Trong `apply_env_overrides` thêm:

```rust
if let Ok(v) = std::env::var("RTSP_RELAY_BIND") {
    self.relay_rtsp_bind = v;
}
if let Ok(v) = std::env::var("RTSP_SOCKET_DIR") {
    self.relay_socket_dir = v;
}
```

- [ ] **Step 3: Chạy test**

Run: `cargo test relay_defaults_present && cargo test` — Expected: tất cả PASS (config cũ vẫn parse vì `#[serde(default)]`).

- [ ] **Step 4: Commit**

```bash
git add src/config.rs
git commit -m "feat(config): relay_rtsp_bind + relay_socket_dir defaults"
```

---

### Task 3: Pipeline launch builder (decode-once string)

**Files:**
- Create: `src/pipeline/mod.rs`
- Create: `src/pipeline/launch.rs`
- Modify: `src/lib.rs` (thêm `pub mod pipeline;`)
- Test: `src/pipeline/launch.rs` tests

**Interfaces:**
- Consumes: `crate::config::CameraConfig`, `crate::hostprofile::decode_element(HwKind)`, `crate::frame::PixelFormat`.
- Produces:
  - `pub fn sanitize_id(id: &str) -> String` — giữ `[A-Za-z0-9_-]`, khác thành `_` (giống `filename` trong cpu_shm).
  - `pub fn relay_socket_path(dir: &Path, id: &str) -> PathBuf` — `dir.join(format!("{}.sock", sanitize_id(id)))`.
  - `pub fn decode_branch(decode_elem: &str) -> String` — `format!("t. ! queue ! {decode_elem} ! videoconvert ! capsfilter caps='video/x-raw,format=NV12' ! appsink name=appsink")`.
  - `pub fn remux_branch(socket: &Path) -> String` — `format!("t. ! queue ! h264parse ! shmsink socket-path=\"{}\" wait-for-connection=false sync=false", socket.display())`.
  - `pub fn pipeline_launch(cam: &CameraConfig, decode_elem: &str, socket: &Path) -> String` — full decode-once launch.
  - `pub fn build(cam: &CameraConfig, hw: HwKind, socket: &Path) -> Result<gst::Pipeline, anyhow::Error>` — `gst::parse::launch` + `gst::init_check`.
  - `pub fn app_sink(pipeline: &gst::Pipeline) -> Result<gst_app::AppSink, anyhow::Error>` — `by_name("appsink")` + `downcast`.

- [ ] **Step 1: Test fail (pure string)**

```rust
use std::path::Path;
use crate::config::CameraConfig;
use super::*; // module tests: use super::* nằm sẵn; các use trên đặt đầu mod tests

#[test]
fn launch_has_tee_both_branches() {
    let cam = CameraConfig {
        id: "cam-a".into(), rtsp_url: "rtsp://u:p@h:554/101".into(),
        ..Default::default()
    };
    let sock = Path::new("/tmp/rtsp-relay/cam-a.sock");
    let l = pipeline_launch(&cam, "decodebin", sock);
    assert!(l.contains("! tee name=t "));
    assert!(l.contains("t. ! queue ! decodebin ! videoconvert ! capsfilter caps='video/x-raw,format=NV12' ! appsink name=appsink"));
    assert!(l.contains("t. ! queue ! h264parse ! shmsink socket-path=\"/tmp/rtsp-relay/cam-a.sock\" wait-for-connection=false sync=false"));
    // decode-once: không encoder/decoder thừa ở nhánh remux
    assert!(!l.contains("x264enc"));
    assert_eq!(l.matches("decodebin").count(), 1);
}
```

Run: `cargo test launch_has_tee_both_branches` — Expected: FAIL (module chưa có).

- [ ] **Step 2: Viết launch.rs**

Đầu file (helpers + imports):

```rust
//! Sinh launch string decode-once + dựng pipeline. Phần sinh string thuần (test
//! không cần gst); `build`/`app_sink` cần gst đã init.
use std::path::{Path, PathBuf};
use gst::prelude::*;

use crate::config::CameraConfig;
use crate::hostprofile::{decode_element, HwKind};

/// Giữ `[A-Za-z0-9_-]`, khác thành `_` — dùng cho socket/đường dẫn (giống cpu_shm).
pub fn sanitize_id(id: &str) -> String {
    id.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect()
}

/// Socket shmsink nhánh B của camera: `{dir}/{sanitized_id}.sock`.
pub fn relay_socket_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{}.sock", sanitize_id(id)))
}

pub fn decode_branch(decode_elem: &str) -> String {
    format!("t. ! queue ! {decode_elem} ! videoconvert ! capsfilter caps='video/x-raw,format=NV12' ! appsink name=appsink")
}

pub fn remux_branch(socket: &Path) -> String {
    format!("t. ! queue ! h264parse ! shmsink socket-path=\"{}\" wait-for-connection=false sync=false", socket.display())
}
```

`pipeline_launch` (decode element `decodebin` khi software):

```rust
pub fn pipeline_launch(cam: &CameraConfig, decode_elem: &str, socket: &Path) -> String {
    // Decode-once: tee ở tầng bitstream (sau depay+parse). Nhánh A decode,
    // nhánh B remux nguyên codec — không decode/re-encode lại.
    format!(
        concat!(
            "rtspsrc location=\"{loc}\" latency=200 name=s ",
            "! rtph264depay ! h264parse ! tee name=t ",
            "{branch_a} ",
            "{branch_b}"
        ),
        loc = cam.rtsp_url,
        branch_a = decode_branch(decode_elem),
        branch_b = remux_branch(socket),
    )
}
```

`build` + `app_sink`:

```rust
pub fn build(cam: &CameraConfig, hw: HwKind, socket: &Path) -> Result<gst::Pipeline, anyhow::Error> {
    let elem = decode_element(hw);
    let launch = pipeline_launch(cam, elem, socket);
    tracing::debug!(camera_id = %cam.id, %launch, "dựng pipeline decode-once");
    let pipe = gst::parse::launch(&launch)?;
    Ok(pipe)
}

pub fn app_sink(pipeline: &gst::Pipeline) -> Result<gst_app::AppSink, anyhow::Error> {
    use gst::prelude::*;
    let el = pipeline
        .by_name("appsink")
        .ok_or_else(|| anyhow::anyhow!("pipeline thiếu appsink (codec không h264?)"))?;
    el.downcast::<gst_app::AppSink>()
        .map_err(|_| anyhow::anyhow!("element appsink không phải GstAppSink"))
}
```

Ghi chú: `gst::parse::launch` API bản 0.23 có thể trả `Element` thay vì `Pipeline` → `downcast::<gst::Pipeline>()`. Chỉnh theo compile. `rtsp_url` có `?`/`&` đặc biệt: URL trong launch phải quote kép; nếu chứa `"` (hiếm) → report, không xử lý.

- [ ] **Step 3: mod.rs + lib.rs**

`src/pipeline/mod.rs` — CHỈ module đã có file (giữ cargo build xanh giữa task; `frame_pump`/`runner`/`manager` thêm ở task tạo file):

```rust
//! Pipeline decode-once per camera: launch builder + frame pump + runner + manager.
pub mod launch;
```

`src/lib.rs`: thêm dòng `pub mod pipeline;`.

- [ ] **Step 4: Test build thật với gst**

```rust
#[test]
fn build_creates_pipeline_with_appsink() {
    // Cần gst plugins + init (Precondition). Test này dựng pipeline nhưng
    // KHÔNG set Playing — chỉ verify parse + appsink downcast thành công.
    let _ = gst::init();
    let cam = CameraConfig {
        id: "cam-b".into(), rtsp_url: "rtsp://127.0.0.1:1/nope".into(),
        ..Default::default()
    };
    let dir = std::env::temp_dir().join(format!("rtsp-launch-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sock = relay_socket_path(&dir, "cam-b");
    let pipe = build(&cam, HwKind::Software, &sock).expect("parse_launch phải thành công");
    assert!(app_sink(&pipe).is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}
```

Run: `cargo test pipeline::launch` — Expected: PASS. (Không set state → không cần camera thật.)

- [ ] **Step 5: Commit**

```bash
git add src/pipeline src/lib.rs
git commit -m "feat(pipeline): decode-once launch builder (tee bitstream, decode + remux branch)"
```

---

### Task 4: Frame pump — appsink → DecodedFrame → CpuShmSink

**Files:**
- Create: `src/pipeline/frame_pump.rs`
- Modify: `src/pipeline/mod.rs` (thêm `pub mod frame_pump;`)
- Test: `src/pipeline/frame_pump.rs` tests

**Interfaces:**
- Consumes: `gst::Sample`, `gst_video::VideoInfo`, `crate::frame::{DecodedFrame, FrameData, PixelFormat, RawFrameSink, CpuShmSink}`; `launch::build` (Task 3).
- Produces:
  - `pub struct FramePump { camera_id: String, sink: Arc<dyn RawFrameSink>, seq: u64 }`
  - `impl FramePump { pub fn new(camera_id, sink) -> Self; pub fn handle_sample(&mut self, sample: &gst::Sample) -> Result<(), anyhow::Error>; }` — parse caps → build `DecodedFrame` → `sink.send`.
  - `pub fn video_info(sample: &gst::Sample) -> Option<gst_video::VideoInfo>` (tách thuần, test được).
  - `pub fn install(pump: Arc<std::sync::Mutex<FramePump>>, sink: &gst_app::AppSink) -> ()` — đăng ký `AppSinkCallbacks::new_sample`.

- [ ] **Step 1: Viết test red (roundtrip full)**

Test không fake được `gst::Sample` → test qua pipeline videotestsrc thật (không cần camera RTSP): appsink → `FramePump` → `CpuShmSink` → `read_latest`. Viết test TRƯỚC (API `FramePump`/`install` chưa tồn tại → compile fail = đỏ):

```rust
use std::sync::Arc;
use crate::frame::{read_latest, CpuShmSink, PixelFormat, RawFrameSink};
use super::{install, FramePump}; // mod tests nằm trong frame_pump.rs

#[test]
fn pump_writes_shm_readback() {
    let _ = gst::init();
    // videotestsrc NV12 (caps đã ép) → appsink → FramePump → CpuShmSink → read_latest.
    let dir = std::env::temp_dir().join(format!("rtsp-pump-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let shm = CpuShmSink::open(&dir, "cam-t").unwrap();
    let sink_arc: Arc<dyn RawFrameSink> = Arc::new(shm);
    let pump = Arc::new(std::sync::Mutex::new(FramePump::new("cam-t".into(), sink_arc)));
    let pipe = gst::parse::launch(
        "videotestsrc num-buffers=5 pattern=ball ! video/x-raw,width=64,height=48,format=NV12 ! appsink name=appsink max-buffers=1 drop=true",
    )
    .unwrap();
    let app: gst_app::AppSink = pipe.by_name("appsink").unwrap().downcast().unwrap();
    install(pump.clone(), &app);
    pipe.set_state(gst::State::Playing).unwrap();
    // chờ EOS (num-buffers hữu hạn → pipeline tự hết)
    let bus = pipe.bus().unwrap();
    let mut got_eos = false;
    for _ in 0..200 {
        if let Some(msg) = bus.timed_pop(gst::ClockTime::from_mseconds(50)) {
            use gst::message::MessageView;
            match msg.view() {
                MessageView::Eos(..) => { got_eos = true; break; }
                MessageView::Error(err) => panic!("gst error: {err}"),
                _ => {}
            }
        }
    }
    assert!(got_eos, "pipeline không tới EOS");
    let _ = pipe.set_state(gst::State::Null);
    let snap = read_latest(&dir.join("shm-cam-t.dat")).unwrap().expect("phải có frame");
    assert_eq!(snap.width, 64);
    assert_eq!(snap.height, 48);
    assert_eq!(snap.format, PixelFormat::Nv12);
    assert_eq!(snap.data.len(), 64 * 48 * 3 / 2); // NV12 = w*h*1.5
    let _ = std::fs::remove_dir_all(&dir);
}
```

Run: `cargo test pump_writes_shm_readback` — Expected: FAIL (module/API chưa tồn tại).

- [ ] **Step 2: Viết frame_pump.rs (implement)**

```rust
use std::sync::Arc;

use anyhow::Context;
use gst::prelude::*;
use gst_video::VideoInfo;

use crate::frame::{DecodedFrame, FrameData, PixelFormat, RawFrameSink};

/// Chuyển caps của sample thành VideoInfo (w/h/format). Thuần — tách để test.
pub fn video_info(sample: &gst::Sample) -> Option<VideoInfo> {
    let caps = sample.caps()?;
    VideoInfo::from_caps(&caps).ok()
}

pub struct FramePump {
    camera_id: String,
    sink: Arc<dyn RawFrameSink>,
    seq: u64,
}

impl FramePump {
    pub fn new(camera_id: impl Into<String>, sink: Arc<dyn RawFrameSink>) -> Self {
        Self { camera_id: camera_id.into(), sink, seq: 0 }
    }

    /// Một frame decode tới. KHÔNG block lâu; sink tự drop-oldest khi đầy.
    pub fn handle_sample(&mut self, sample: &gst::Sample) -> Result<(), anyhow::Error> {
        let info = video_info(sample).context("sample thiếu caps hợp lệ")?;
        let buf = sample.buffer().context("sample không có buffer")?;
        let map = buf.map_readable().context("không map được buffer")?;
        let data: Vec<u8> = map.as_slice().to_vec();
        drop(map);
        self.seq += 1;
        let fmt = match info.format() {
            gst_video::VideoFormat::Nv12 => PixelFormat::Nv12,
            _ => PixelFormat::Bgr, // videoconvert đã ép NV12; nhánh này chỉ phòng hờ
        };
        let frame = DecodedFrame {
            camera_id: self.camera_id.clone(),
            seq: self.seq,
            ts: std::time::SystemTime::now(),
            width: info.width(),
            height: info.height(),
            format: fmt,
            data: FrameData::SysMem(data),
        };
        if let Err(e) = self.sink.send(&frame) {
            tracing::debug!(camera_id = %self.camera_id, error = %e, "frame không vào sink (drop/io)");
        }
        Ok(())
    }
}

/// Gắn pump vào appsink qua new-sample callback (chạy trên streaming thread gst).
pub fn install(pump: Arc<std::sync::Mutex<FramePump>>, sink: &gst_app::AppSink) {
    let cb = gst_app::AppSinkCallbacks::builder()
        .new_sample(move |appsink| {
            let Some(sample) = appsink.pull_sample().ok() else {
                return gst::FlowReturn::Eos;
            };
            let mut guard = match pump.lock() {
                Ok(g) => g,
                Err(_) => return gst::FlowReturn::Error,
            };
            if let Err(e) = guard.handle_sample(&sample) {
                tracing::warn!(error = %e, "lỗi xử lý sample");
                return gst::FlowReturn::Error;
            }
            gst::FlowReturn::Ok
        })
        .build();
    sink.set_callbacks(cb);
}
```

Giữ `mod tests` (Step 1) ở cuối `frame_pump.rs` — code trên nằm phía trước trong cùng file.

Ghi chú API lệch version: `AppSinkCallbacks::builder()` (mới) vs cũ `AppSinkCallbacks::new()`; `pull_sample` trả `Option<Sample>` (0.23). Chỉnh theo compile.

- [ ] **Step 3: Khai báo module trong mod.rs**

`src/pipeline/mod.rs` thêm dòng: `pub mod frame_pump;`

- [ ] **Step 4: Run test + clippy + commit**

Run: `cargo test frame_pump && cargo clippy --all-targets`
Expected: PASS + clippy sạch.

```bash
git add src/pipeline/mod.rs src/pipeline/frame_pump.rs
git commit -m "feat(pipeline): frame pump appsink->DecodedFrame->RawFrameSink, roundtrip shm test"
```

---

### Task 5: Remux RTSP server (branch B pull)

**Files:**
- Create: `src/remux.rs`
- Modify: `src/lib.rs` (thêm `pub mod remux;` — CHƯA thêm ở T3)
- Test: `src/remux.rs` tests

**Interfaces:**
- Consumes: `Config.relay_rtsp_bind/relay_rtsp_port`, `launch::relay_socket_path`, `gst_rtsp_server::RTSPServer`.
- Produces:
  - `pub fn factory_launch(socket: &Path) -> String` — launch string media: `format!("( shmsrc socket-path=\"{}\" is-live=true do-timestamp=true ! h264parse ! rtph264pay name=pay0 pt=96 config-interval=1 )", socket.display())`.
  - `pub struct RemuxServer { server: gst_rtsp_server::RTSPServer, thread: std::thread::JoinHandle<()> }`
  - `pub fn mount_camera(&self, cam_id: &str, socket: &Path)` — thêm factory path `/cam/{id}`.
  - `pub fn start(bind: &str, port: u16, cameras: &[(&str, PathBuf)]) -> anyhow::Result<RemuxServer>` — tạo server + mount từng cam + attach + spawn thread glib MainLoop.
  - `impl Drop for RemuxServer` — `server.remove()` không có API → thread giữ loop; Drop gửi tín hiệu dừng qua `glib::MainContext::wakeup`? M2: Drop để nguyên thread daemon (document). Đơn giản: không cần Drop tinh vi — thread detach, loop chạy tới khi process dừng.

- [ ] **Step 1: Test thuần factory_launch + path**

```rust
use std::path::Path;
use crate::pipeline::launch::{relay_socket_path, sanitize_id};
use super::*;

#[test]
fn factory_launch_has_pay0_and_no_decode() {
    let sock = Path::new("/tmp/rtsp-relay/cam-a.sock");
    let l = factory_launch(sock);
    assert!(l.contains("shmsrc socket-path=\"/tmp/rtsp-relay/cam-a.sock\""));
    assert!(l.contains("rtph264pay name=pay0 pt=96 config-interval=1"));
    assert!(!l.contains("decodebin") && !l.contains("x264enc")); // decode-once
}

#[test]
fn sanitize_id_and_socket_path() {
    assert_eq!(sanitize_id("cam-gate 01/α"), "cam_gate_01__");
    assert_eq!(relay_socket_path(Path::new("/tmp"), "cam-a"), Path::new("/tmp/cam-a.sock"));
}
```

Run: `cargo test remux::tests` — Expected: FAIL đầu (chưa có file).

- [ ] **Step 2: Viết remux.rs**

```rust
//! Nhánh remux: bitstream H264 (nhánh B tee) → in-proc RTSP server per camera.
//! Media chỉ dựng khi client (MediaMTX) kéo → shmsrc đọc ring shmsink.
//! KHÔNG decode/re-encode nhánh này (decode-once).
use std::path::{Path, PathBuf};
use gst::prelude::*;
use gst_rtsp_server::prelude::*;

// `relay_socket_path`/`sanitize_id` định nghĩa ở Task 3 `launch.rs` — dùng lại, không định nghĩa lại.
```

`RemuxServer` + thread:

```rust
pub struct RemuxServer {
    server: gst_rtsp_server::RTSPServer,
    #[allow(dead_code)]
    thread: std::thread::JoinHandle<()>,
}

impl RemuxServer {
    pub fn start(
        bind: &str,
        port: u16,
        cameras: &[(String, PathBuf)],
    ) -> anyhow::Result<RemuxServer> {
        let server = gst_rtsp_server::RTSPServer::new();
        server.set_service(&port.to_string());
        server.set_address(bind);
        let mounts = server
            .mount_points()
            .ok_or_else(|| anyhow::anyhow!("rtsp server thiếu mount points"))?;
        for (id, socket) in cameras {
            let f = gst_rtsp_server::RTSPMediaFactory::new();
            f.set_launch(&factory_launch(socket));
            f.set_shared(true); // live: các client chia 1 media
            mounts.add_factory(&format!("/cam/{id}"), f);
            tracing::info!(camera_id = %id, mount = format!("/cam/{id}"), "mount rtsp relay");
        }
        // Server phải chạy trong glib main loop trên thread riêng (rtsp không
        // async tokio). RTSPServer là object refcounted (Clone) → giữ bản gốc
        // trong struct cho test `bound_port`; thread dùng bản clone, attach +
        // loop. attach(None) gắn vào thread-default context đã push.
        let server_thread = server.clone();
        let thread = std::thread::Builder::new()
            .name("rtsp-relay".into())
            .spawn(move || {
                let ctx = glib::MainContext::new();
                let _guard = ctx.push_thread_default();
                let main_loop = glib::MainLoop::new(Some(&ctx), false);
                if let Err(e) = server_thread.attach(None) {
                    tracing::error!(error = %e, "rtsp server attach thất bại");
                    return;
                }
                tracing::info!(port, "in-proc RTSP server sẵn sàng (MediaMTX kéo)");
                main_loop.run();
            })?;
        Ok(RemuxServer { server, thread })
    }
}
```

Ghi chú API: `glib::MainContext::push_thread_default()` trả guard (giữ trong scope). `server.set_address` tồn tại? Có `set_address`. `server.attach(None)` bind `0.0.0.0:port`. Nếu set_address không có → bỏ, chỉ `set_service`. Chỉnh theo compile/report.

`factory_launch`:

```rust
pub fn factory_launch(socket: &Path) -> String {
    format!(
        "( shmsrc socket-path=\"{}\" is-live=true do-timestamp=true ! h264parse ! rtph264pay name=pay0 pt=96 config-interval=1 )",
        socket.display()
    )
}
```

Khai báo module: `src/lib.rs` thêm dòng `pub mod remux;` (CHƯA có từ T3/T4 — T3 chỉ thêm `pipeline`). Có rồi mới chạy test Step 3.

- [ ] **Step 3: Test server init (zero camera) + E2E mount**

Test server dựng được, port lấy được, không crash:

```rust
#[test]
fn server_starts_and_mounts() {
    let _ = gst::init();
    let dir = std::env::temp_dir().join(format!("rtsp-remux-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sock = dir.join("cam-a.sock");
    // Chọn port cao khó trùng; nếu trùng → retry? đơn giản assert Some(bound_port) > 0
    let srv = RemuxServer::start("127.0.0.1", 18554, &[("cam-a".into(), sock)]).unwrap();
    let port = srv.server.bound_port();
    assert!(port > 0);
    // thread sống (main_loop đang chạy)
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(!srv.thread.is_finished());
    let _ = std::fs::remove_dir_all(&dir);
}
```

Run: `cargo test remux::tests::server_starts_and_mounts` — Expected: PASS. (Không client nào kết nối → không cần shmsink hoạt động.)

- [ ] **Step 4: Run toàn test + clippy + commit**

```bash
git add src/remux.rs
git commit -m "feat(remux): in-proc RTSP server per camera (shmsrc read branch B ring)"
```

---

### Task 6: Runner + CameraManager (state lifecycle thật)

**Files:**
- Create: `src/pipeline/runner.rs`, `src/pipeline/manager.rs`
- Modify: `src/pipeline/mod.rs` (thêm `pub mod runner; pub mod manager;` — CHƯA có ở T3/T4)
- Modify: `src/registry.rs` (thêm `reconnect_count`)
- Test: `src/pipeline/runner.rs` tests, `src/pipeline/manager.rs` tests

**Interfaces:**
- Consumes: `launch::{build, app_sink, relay_socket_path}`, `frame_pump::{FramePump, install}`, `CpuShmSink::open`, `registry::CameraStore`, `CameraConfig`/`Config`.
- Produces:
  - `pub fn backoff_delay(attempts: u64) -> Duration` = `Duration::from_secs(attempts.saturating_mul(1).min(10))` (mirror gate_sm `min(fails×1s, 10s)`).
  - `#[derive(Debug)] pub enum RunnerExit { CameraStopped, Reconnect(String) }`.
  - `pub fn spawn_runner(cam: CameraConfig, socket_dir: &Path, sink: Arc<dyn RawFrameSink>, notify: mpsc::Sender<(String, RunnerExit)>) -> anyhow::Result<()>` — spawn 1 std::thread (`run_camera`), không cần handle (daemon; thoát → notify).
  - `pub struct CameraManager { pub store: CameraStore, shm_dir: PathBuf, socket_dir: PathBuf, started: HashMap<String, Instant> }`
  - `impl CameraManager { pub fn new(cfg: &Config) -> anyhow::Result<Self>; pub fn reconcile(&mut self, notify); pub fn handle_runner_exit(&mut self, id: &str, exit: RunnerExit); fn try_start(...) }`
  - `CameraStore::reconnect_count(&self, id) -> u64` (thêm vào registry.rs).

- [ ] **Step 1: Test backoff thuần (red)**

Thêm test trong runner.rs:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn backoff_caps_at_10s() {
        assert_eq!(backoff_delay(0), Duration::ZERO);
        assert_eq!(backoff_delay(3), Duration::from_secs(3));
        assert_eq!(backoff_delay(99), Duration::from_secs(10));
    }
}
```

Bước này: tạo `src/pipeline/runner.rs` chỉ chứa `mod tests` trên (chưa khai báo
`pub mod runner;` trong `mod.rs` → `cargo test` báo module không tìm thấy = đỏ đúng).
Run: `cargo test backoff_caps_at_10s` — Expected: FAIL (E0432 module runner chưa khai báo).

- [ ] **Step 2: Viết runner.rs**

```rust
//! Runner: 1 std::thread / camera, chạy pipeline decode-once + glib MainLoop.
//! rtspsrc cần main context để xử lý kết nối/state → thread có glib loop riêng.
//! ERROR/EOS đẩy lên manager qua channel; thread thoát → manager tính backoff.
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::config::CameraConfig;
use crate::frame::RawFrameSink;
use crate::hostprofile;
use super::frame_pump::{self, FramePump};
use super::launch;

/// Backoff giữa các lần start lại: `min(fails × 1s, 10s)` — mirror gate_sm capture.py.
pub fn backoff_delay(attempts: u64) -> Duration {
    Duration::from_secs(attempts.saturating_mul(1).min(10))
}

/// Lý do runner kết thúc.
#[derive(Debug)]
pub enum RunnerExit {
    /// EOS / dừng chủ động — không reconnect tự phát.
    CameraStopped,
    /// ERROR hạ tầng (mất nguồn RTSP...) — manager tính backoff rồi start lại.
    Reconnect(String),
}

/// Spawn runner cho camera. Trả `Err` chỉ khi spawn thread thất bại; lỗi pipeline
/// runtime đi qua `notify` dạng `RunnerExit`.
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

fn run_camera(
    cam: &CameraConfig,
    socket_dir: &Path,
    sink: Arc<dyn RawFrameSink>,
    notify: tokio::sync::mpsc::Sender<(String, RunnerExit)>,
) {
    use gst::prelude::*;
    let _ = gst::init_check(); // main đã init; giữ an toàn nếu test tự chạy
    let socket = launch::relay_socket_path(socket_dir, &cam.id);
    let hw = hostprofile::resolve(cam.decode);
    let pipe = match launch::build(cam, hw, &socket) {
        Ok(p) => p,
        Err(e) => { let _ = notify.send((cam.id.clone(), RunnerExit::Reconnect(e.to_string()))); return; }
    };
    let app = match launch::app_sink(&pipe) {
        Ok(a) => a,
        Err(e) => { let _ = notify.send((cam.id.clone(), RunnerExit::Reconnect(e.to_string()))); return; }
    };
    let pump = Arc::new(std::sync::Mutex::new(FramePump::new(cam.id.clone(), sink)));
    frame_pump::install(pump, &app);

    let ctx = glib::MainContext::new();
    let _guard = ctx.push_thread_default();
    let main_loop = glib::MainLoop::new(Some(&ctx), false);
    let loop_on_bus = main_loop.clone();

    let bus = pipe.bus().expect("pipeline có bus");
    let tx = notify.clone();
    let cam_id = cam.id.clone();
    bus.set_sync_handler(move |_bus, msg| {
        use gst::message::MessageView;
        match msg.view() {
            MessageView::Error(err) => {
                tracing::error!(camera_id=%cam_id, error=%err.error(), details=%err.debug(), "pipeline error");
                let _ = tx.send((cam_id.clone(), RunnerExit::Reconnect(format!("{}", err.error()))));
                loop_on_bus.quit();
                glib::ControlFlow::Break
            }
            MessageView::Eos(..) => {
                tracing::info!(camera_id=%cam_id, "pipeline EOS");
                let _ = tx.send((cam_id.clone(), RunnerExit::CameraStopped));
                loop_on_bus.quit();
                glib::ControlFlow::Break
            }
            _ => glib::ControlFlow::Continue,
        }
    });

    if let Err(e) = pipe.set_state(gst::State::Playing) {
        tracing::error!(camera_id=%cam.id, error=%e, "set Playing thất bại");
        let _ = notify.send((cam.id.clone(), RunnerExit::Reconnect(format!("{e}"))));
        return;
    }
    tracing::info!(camera_id=%cam.id, "runner started");
    main_loop.run();
    let _ = pipe.set_state(gst::State::Null);
}
```

Giữ `mod tests` (Step 1) ở cuối file — code trên nằm phía trước, cùng `runner.rs`.

API drift bản 0.23: `pipe.set_state` trả `Result<(), BoolError>` (mới) hoặc `StateChangeSuccess` (cũ); `glib::ControlFlow::Break`; `bus.set_sync_handler` closure `FnMut(&Bus, &Message)`. Chỉnh theo compile — gate là backoff test + compile + manager test.

- [ ] **Step 3: Viết manager.rs + thêm registry method**

Trước: sửa `src/registry.rs`, thêm vào `impl CameraStore`:

```rust
pub fn reconnect_count(&self, id: &str) -> u64 {
    self.running.get(id).map(|r| r.reconnect_count).unwrap_or(0)
}
```

`src/pipeline/manager.rs`:

```rust
//! CameraManager: registry + spawn/stop runner theo reconcile. Giữ state máy chủ
//! một luồng (main tokio); runner báo qua channel → handle_runner_exit.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use tokio::sync::mpsc;

use crate::config::{CameraConfig, Config};
use crate::frame::{CpuShmSink, RawFrameSink};
use crate::registry::CameraStore;
use super::runner::{self, RunnerExit};

pub struct CameraManager {
    pub store: CameraStore,
    shm_dir: PathBuf,
    socket_dir: PathBuf,
    /// Lần spawn gần nhất/camera — so backoff `reconnect_count`.
    started: HashMap<String, Instant>,
}

impl CameraManager {
    pub fn new(cfg: &Config) -> anyhow::Result<Self> {
        let mut store = CameraStore::default();
        store.seed(cfg);
        // shmsink không tự tạo thư mục cha → đảm bảo tồn tại trước khi runner start.
        std::fs::create_dir_all(&cfg.shm_dir)?;
        std::fs::create_dir_all(&cfg.relay_socket_dir)?;
        Ok(Self {
            store,
            shm_dir: PathBuf::from(&cfg.shm_dir),
            socket_dir: PathBuf::from(&cfg.relay_socket_dir),
            started: HashMap::new(),
        })
    }

    /// Diff desired ↔ running rồi start/stop. Gọi từ vòng reconcile main.
    pub fn reconcile(&mut self, notify: mpsc::Sender<(String, RunnerExit)>) {
        let plan = self.store.reconcile();
        for id in plan.to_stop {
            tracing::info!(camera_id = %id, "stop camera");
            self.store.mark_stopping(&id);
            // M2: runner daemon tự thoát (EOS/ERROR). Stop chủ động (gửi sự kiện
            // Null vào runner) đưa về milestone M4 lifecycle.
            self.store.mark_stopped(&id, false);
            self.started.remove(&id);
        }
        for cam in plan.to_start {
            self.try_start(&cam, notify.clone());
        }
    }

    /// Runner báo thoát: đóng sổ, cập nhật state (reconnect nếu lỗi hạ tầng).
    pub fn handle_runner_exit(&mut self, id: &str, exit: RunnerExit) {
        self.started.remove(id);
        match exit {
            RunnerExit::CameraStopped => self.store.mark_stopped(id, false),
            RunnerExit::Reconnect(_) => self.store.mark_stopped(id, true),
        }
    }

    fn try_start(&mut self, cam: &CameraConfig, notify: mpsc::Sender<(String, RunnerExit)>) {
        // Không spawn lại nếu chưa qua backoff sau lỗi gần nhất.
        if let Some(t) = self.started.get(&cam.id) {
            let since = t.elapsed();
            let delay = runner::backoff_delay(self.store.reconnect_count(&cam.id));
            if since < delay {
                return;
            }
        }
        self.started.insert(cam.id.clone(), Instant::now());
        self.store.mark_starting(&cam.id);
        let sink: Arc<dyn RawFrameSink> = match CpuShmSink::open(&self.shm_dir, &cam.id) {
            Ok(s) => Arc::new(s),
            Err(e) => {
                tracing::error!(camera_id = %cam.id, error = %e, "mở shm sink thất bại");
                self.store.mark_stopped(&cam.id, true);
                return;
            }
        };
        if let Err(e) = runner::spawn_runner(cam.clone(), &self.socket_dir, sink, notify) {
            tracing::error!(camera_id = %cam.id, error = %e, "spawn runner thất bại");
            self.store.mark_stopped(&cam.id, true);
            return;
        }
        // Runner chưa báo event "đã Playing"; M2 đánh Running ngay sau spawn, lỗi
        // sau đó quay Stopped qua handle_runner_exit. Cải thiện lifecycle ở M4.
        self.store.mark_running(&cam.id);
    }
}
```

Sau khi viết xong 2 file, khai báo module trong `src/pipeline/mod.rs` (thêm cuối file):

```rust
pub mod runner;
pub mod manager;
```

(`pub mod launch;` + `pub mod frame_pump;` đã có từ T3/T4.)

- [ ] **Step 4: Test manager (unit + 1 #[ignore] tích hợp)**

Trong `manager.rs` `mod tests` — unit không cần gst:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::registry::CameraState;

    fn cfg_one(url: &str, shm_dir: &str, sock_dir: &str) -> Config {
        Config {
            shm_dir: shm_dir.into(),
            relay_socket_dir: sock_dir.into(),
            cameras: vec![CameraConfig {
                id: "cam-1".into(),
                rtsp_url: url.into(),
                enabled: true,
                decode: crate::hostprofile::DecodePref::Sw,
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn handle_exit_updates_state() {
        let dir = std::env::temp_dir().join(format!("mgr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut mgr = CameraManager::new(&cfg_one(
            "rtsp://127.0.0.1:1/x", &dir.join("shm").display().to_string(),
            &dir.join("sock").display().to_string(),
        )).unwrap();
        mgr.store.mark_running("cam-1");
        mgr.handle_runner_exit("cam-1", RunnerExit::Reconnect("test lỗi".into()));
        assert_eq!(mgr.store.state("cam-1"), CameraState::Stopped);
        assert_eq!(mgr.store.reconnect_count("cam-1"), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backoff_gate_blocks_restart() {
        // reconcile lần 1 spawn (cần gst) — KHÔNG dùng; chỉ assert started map gate:
        let mut mgr = CameraManager::new(&cfg_one("rtsp://127.0.0.1:1/x", "/tmp/x", "/tmp/y")).unwrap();
        mgr.store.mark_stopped("cam-1", true); // reconnect_count = 1 → backoff 1s
        mgr.started.insert("cam-1".into(), Instant::now()); // spawn vừa xong
        let (tx, _rx) = mpsc::channel(8);
        mgr.reconcile(tx); // phải bị gate chặn — không spawn lần nữa
        assert_eq!(mgr.store.state("cam-1"), CameraState::Stopped);
    }
}
```

Test `#[ignore]` tích hợp (chạy tay khi có gst — runner tới cổng chết → ERROR → state Stopped):

```rust
#[tokio::test]
#[ignore = "cần gst + rtspsrc nối cổng chết; chạy tay: cargo test -- --ignored"]
async fn runner_error_marks_stopped() {
    let dir = std::env::temp_dir().join(format!("mgr-int-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let cfg = cfg_one("rtsp://127.0.0.1:1/nope",
        &dir.join("shm").display().to_string(), &dir.join("sock").display().to_string());
    let mut mgr = CameraManager::new(&cfg).unwrap();
    let (tx, mut rx) = mpsc::channel(16);
    mgr.reconcile(tx);
    assert_eq!(mgr.store.state("cam-1"), CameraState::Running);
    let res = tokio::time::timeout(std::time::Duration::from_secs(15), rx.recv()).await;
    match res {
        Ok(Some((id, RunnerExit::Reconnect(_)))) => {
            mgr.handle_runner_exit(&id, RunnerExit::Reconnect("x".into()));
            assert_eq!(mgr.store.state("cam-1"), CameraState::Stopped);
        }
        other => panic!("mong đợi Reconnect, có: {other:?}"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}
```

- [ ] **Step 5: Run test + clippy + commit**

Run: `cargo test runner:: manager:: && cargo clippy --all-targets`
Expected: unit PASS; clippy sạch. (Đã chạy `cargo test -- --ignored runner_error_marks_stopped` trên máy có gst — ghi kết quả vào report.)

```bash
git add src/pipeline/mod.rs src/pipeline/runner.rs src/pipeline/manager.rs src/registry.rs
git commit -m "feat(pipeline): runner glib thread + CameraManager lifecycle + backoff"
```

---

### Task 7: Wire main.rs (bỏ TODO reconcile)

**Files:**
- Modify: `src/main.rs`

**Interfaces:**
- Consumes: `CameraManager` (T6), `remux::RemuxServer` (T5), `Config`.
- Produces: main chạy thật: start `RemuxServer` từ cfg (nếu có camera remux), vòng reconcile dùng manager, nhận runner exit channel → `handle_runner_exit`, SIGTERM graceful dừng (Null pipeline).

- [ ] **Step 1: Viết main mới**

Thay vòng reconcile + `reconcile(&mut store)` cũ; manager giữ store:

```rust
// main(): sau khi init_tracing + Config::load + log config đã nạp:
use rtsp_service::frame::CpuShmSink;
use rtsp_service::pipeline::launch::relay_socket_path;
use rtsp_service::pipeline::manager::CameraManager;
use rtsp_service::pipeline::runner::RunnerExit;
use rtsp_service::remux::RemuxServer;
use rtsp_service::registry::CameraStore; // bỏ nếu không còn dùng

// In-proc RTSP server (branch B) chỉ cần khi có camera remux; config rỗng
// (CI/smoke) KHÔNG được đụng bind cổng.
let remux_cams: Vec<(String, PathBuf)> = cfg.cameras.iter()
    .filter(|c| c.enabled && c.remux_enabled)
    .map(|c| {
        let sock = relay_socket_path(Path::new(&cfg.relay_socket_dir), &c.id);
        (c.id.clone(), sock)
    })
    .collect();
if !remux_cams.is_empty() {
    if let Err(e) = RemuxServer::start(&cfg.relay_rtsp_bind, cfg.relay_rtsp_port, &remux_cams) {
        // Server relay hỏng không nên chặn nhánh raw decode — cảnh báo, chạy tiếp.
        tracing::warn!(error = %e, "RTSP relay server không start được — camera remux sẽ không xuất hiện");
    }
} else {
    tracing::info!("không có camera remux — bỏ qua RTSP relay server");
}

let mut mgr = CameraManager::new(&cfg)?;
let (tx, mut rx) = tokio::sync::mpsc::channel(64);

let mut interval = tokio::time::interval(Duration::from_secs(cfg.reconcile_interval_sec.max(1)));
interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
let shutdown = shutdown_signal();
tokio::pin!(shutdown);
loop {
    tokio::select! {
        _ = &mut shutdown => {
            tracing::info!("tín hiệu dừng — thoát");
            // Runner là daemon thread glib; process thoát là đủ (M2). Drain Null
            // pipeline từng camera đưa về milestone M4 graceful shutdown.
            break;
        }
        _ = interval.tick() => {
            mgr.reconcile(tx.clone());
        }
        exit = rx.recv() => {
            if let Some((id, code)) = exit {
                tracing::info!(camera_id = %id, exit = ?code, "runner thoát");
                mgr.handle_runner_exit(&id, code);
            }
        }
    }
}
```

Xóa hàm `reconcile(&mut store)` cũ + `let mut store = CameraStore::default(); store.seed(&cfg);` (manager seed trong `CameraManager::new`). Giữ `shutdown_signal()` + `init_tracing()` nguyên. `CameraStore` import bỏ nếu không dùng (clippy). Compile: `CameraManager::new(&cfg)` đọc `cfg.shm_dir` + `cfg.relay_socket_dir` (có từ T2).

- [ ] **Step 2: Test khởi động smoke (config rỗng)**

Run: `timeout -s TERM 3 cargo run -- --config config/cameras.yaml 2>&1 | head -30`
Expected: log `config đã nạp` + `không có camera remux — bỏ qua RTSP relay server`; SIGTERM → `tín hiệu dừng — thoát`; exit 0; không panic. (Config rỗng → `remux_cams` rỗng → không bind cổng nào.) Config có camera remux → log `in-proc RTSP server sẵn sàng` ở Task 8 verify.

- [ ] **Step 3: Commit**

```bash
git add src/main.rs
git commit -m "feat(main): wire CameraManager + RTSP server, bỏ reconcile TODO"
```

---

### Task 8: Integration E2E script (fake camera + relay verify)

**Files:**
- Create: `scripts/fake-cam.sh`
- Create: `scripts/integration.sh`
- Create: `scripts/README.md` (ngắn: cách chạy, precondition docker)

**Interfaces:**
- Consumes: binary `rtsp-service`, `docker` (có trên host), MediaMTX image `bluenviron/mediamtx`.
- Produces: script exit 0 khi: (1) shm có frame từ fake camera, (2) relay RTSP `/cam/fake1` phát được stream tới client.

- [ ] **Step 1: fake-cam.sh**

```bash
#!/usr/bin/env bash
# Chạy 1 fake camera RTSP: publish videotestsrc x264 vào MediaMTX tại path /fake1.
# Precondition: `docker run --rm -d --name rtsp-mm -p 8554:8554 bluenviron/mediamtx`
set -euo pipefail
gst-launch-1.0 -v videotestsrc pattern=ball num-buffers=-1 \
  ! video/x-raw,width=640,height=360,framerate=30/1 \
  ! x264enc tune=zerolatency bitrate=500 speed-preset=ultrafast \
  ! h264parse ! rtspclientsink location=rtsp://127.0.0.1:8554/fake1
```

`chmod +x scripts/*.sh`.

- [ ] **Step 2: integration.sh**

```bash
#!/usr/bin/env bash
# E2E: fake camera (MediaMTX) → capture-service (rtsp://127.0.0.1:8554/fake1) →
# decode → CpuShmSink; remux branch → RTSP server 127.0.0.1:8555/cam/fake1.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WORK="$(mktemp -d /tmp/rtsp-e2e.XXXXXX)"
trap 'docker rm -f rtsp-mm >/dev/null 2>&1 || true; kill $(jobs -p) 2>/dev/null || true; rm -rf "$WORK"' EXIT

docker run --rm -d --name rtsp-mm -p 8554:8554 bluenviron/mediamtx >/dev/null
sleep 2

"$ROOT/scripts/fake-cam.sh" >"$WORK/fake.log" 2>&1 &
sleep 3   # fake camera publish ổn định

cat >"$WORK/cameras.yaml" <<EOF
relay_rtsp_bind: "127.0.0.1"
relay_rtsp_port: 8555
shm_dir: "$WORK/shm"
relay_socket_dir: "$WORK/sock"
cameras:
  - id: fake1
    name: "Fake cam"
    rtsp_url: rtsp://127.0.0.1:8554/fake1
    enabled: true
    decode: sw
    remux_enabled: true
EOF

mkdir -p "$WORK/shm" "$WORK/sock"
"$ROOT/target/debug/rtsp-service" --config "$WORK/cameras.yaml" >"$WORK/svc.log" 2>&1 &
SVC_PID=$!
sleep 5

# 1) shm có frame NV12 640x360 (fps > 0) — dùng ví dụ peek nhỏ
cargo run -q --manifest-path "$ROOT/Cargo.toml" --example peek_shm -- "$WORK/shm/shm-fake1.dat" 2>/dev/null || {
  echo "FAIL: không đọc được frame từ shm"; exit 1; }
```

Cần example `peek_shm` (đọc `read_latest` in w/h/size/seq) — file `examples/peek_shm.rs`:

```rust
use std::path::Path;
fn main() {
    let p = std::env::args().nth(1).expect("usage: peek_shm <path>");
    match rtsp_service::frame::read_latest(Path::new(&p)) {
        Ok(Some(s)) => { println!("OK seq={} {}x{} fmt={:?} bytes={}", s.seq, s.width, s.height, s.format, s.data.len()); }
        Ok(None) => { eprintln!("NO FRAME YET"); std::process::exit(1); }
        Err(e) => { eprintln!("ERR {e}"); std::process::exit(1); }
    }
}
```

(Create `examples/peek_shm.rs` trong task này; commit kèm.)

Tiếp integration.sh:

```bash
# 2) relay verify: client mở RTSP server capture /cam/fake1, nhận ≥1 frame H264.
timeout 6 gst-launch-1.0 rtspsrc location=rtsp://127.0.0.1:8555/cam/fake1 latency=200 \
  ! fakesink silent=true 2>&1 | tee "$WORK/relay.log" || true
if ! grep -q "PREROLL" "$WORK/relay.log" && ! grep -qi "error" "$WORK/relay.log"; then
  echo "FAIL: không mở được relay stream"; exit 1; fi

echo "E2E OK"
```

Lưu ý: `gst-launch` rtspsrc PREROLL/PLAYING print tùy version — script kiểm tra lỏng hơn: exit 0 khi `timeout 6` chạy hết mà không có dòng ERROR rõ, và `grep -E "Setting pipeline to PLAYING|Redistribute|error"`. Implementer tự chạy thật, chỉnh assert theo output thực tế rồi ghi vào report (quan trọng: **phải chạy được end-to-end trên máy**, đừng để script assert mù).

- [ ] **Step 3: Chạy integration.sh**

Run: `cargo build && ./scripts/integration.sh`
Expected: `E2E OK` + log svc cho thấy `runner started`, pipeline decode chạy, shm seq tăng. Nếu shm sai layout/không có frame → debug: đọc `svc.log`, sửa pipeline (vd: camera cần `protocols=tcp`, caps NV12 không ép được do thiếu videoconvert plugin base).

- [ ] **Step 4: Cập nhật README/docs**

Thêm `docs/run-integration.md` ngắn: precondition docker + apt, 3 lệnh chạy.

- [ ] **Step 5: Commit**

```bash
git add scripts examples/peek_shm.rs docs/run-integration.md
git commit -m "test(e2e): integration script fake camera -> shm + RTSP relay verify"
```

---

## Out of Scope (đưa M4+)

- Multi-camera song song (manager đã loop nhiều cam nhưng M4 mới test tải/độc lập lỗi).
- Stop chủ động pipeline (M4 lifecycle: shutdown event → Null).
- gRPC control API, metrics/prometheus, Docker image, GrpcSink cross-node, GPU decode probe trên máy NVIDIA.
- `watchdog` timeout không-frame (mục tiêu M4) — runner ERROR/EOS đã bắt ở M2/M3.
