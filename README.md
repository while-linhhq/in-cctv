# RTSP Service

Dịch vụ Rust nhận video H.264 từ camera RTSP, giải mã một lần để cung cấp frame thô qua shared memory, đồng thời relay bitstream H.264 qua RTSP mà không giải mã/mã hóa lại. Phiên bản hiện tại là nền tảng thử nghiệm; hãy xem [giới hạn và an toàn](#giới-hạn-và-an-toàn) trước khi triển khai.

## Kiến trúc

```text
Camera RTSP H.264 → depay → h264parse → tee
  ├─ decode → NV12 → appsink → CpuShmSink → shared memory (frame mới nhất)
  └─ h264parse → shmsink → shmsrc → RTSP server → /cam/<camera-id>
```

Mỗi camera có pipeline và thread riêng. `CameraManager` chạy reconcile theo chu kỳ và thử kết nối lại khi pipeline gặp lỗi/EOS. RTSP server chỉ được khởi động nếu có camera đang bật và bật relay; lỗi bind relay không chặn nhánh raw.

## Yêu cầu

- Linux, Rust/Cargo hỗ trợ edition 2024, trình biên dịch C và `pkg-config`.
- GStreamer 1.x, thư viện phát triển GStreamer, GStreamer App/Video/RTSP Server và plugin RTSP, H.264, shared memory, decoder.
- Docker, FFmpeg có `libx264`, `ffprobe` chỉ cần cho bài kiểm thử E2E.

Ví dụ trên Ubuntu/Debian (tên gói có thể khác tùy phiên bản):

```bash
sudo apt-get update
sudo apt-get install -y build-essential pkg-config \
  libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  libgstrtspserver-1.0-dev gstreamer1.0-tools \
  gstreamer1.0-plugins-base gstreamer1.0-plugins-good \
  gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly gstreamer1.0-libav
```

Kiểm tra các thành phần chính:

```bash
pkg-config --modversion gstreamer-1.0 gstreamer-app-1.0 \
  gstreamer-video-1.0 gstreamer-rtsp-server-1.0
for element in rtspsrc rtph264depay h264parse decodebin videoconvert appsink shmsink shmsrc rtph264pay avdec_h264; do
  gst-inspect-1.0 "$element" >/dev/null || echo "Thiếu: $element"
done
```

Các profile phần cứng còn cần plugin và driver tương ứng: `nvmm` dùng `nvv4l2decoder` và `nvvideoconvert`; `v4l2` dùng `v4l2h264dec`. `vaapi` hiện dùng `decodebin`, không đảm bảo sẽ chọn VAAPI. Với `sw`, `decodebin` cũng chọn decoder theo plugin/rank của máy, không ép cứng một decoder phần mềm cụ thể.

## Build và chạy

```bash
git clone git@github.com:while-linhhq/in-cctv.git
cd in-cctv
cargo build --locked
cargo build --locked --examples
```

File mặc định [`config/cameras.yaml`](config/cameras.yaml) chứa danh sách camera rỗng và **được Git theo dõi**. Khi dùng camera thật, tạo cấu hình riêng bên ngoài repository, ví dụ `~/.config/rtsp-service/cameras.yaml`, và giới hạn quyền truy cập (`chmod 600`). Không commit địa chỉ có mật khẩu. Có thể tham khảo [`config/cameras.yaml.example`](config/cameras.yaml.example).

Ví dụ cấu hình một camera H.264 (thay URL bằng giá trị của bạn):

```yaml
relay_rtsp_bind: 127.0.0.1
relay_rtsp_port: 8554
relay_socket_dir: /tmp/rtsp-relay
shm_dir: /dev/shm/rtsp
reconcile_interval_sec: 15
cameras:
  - id: cam-01
    name: Camera cong
    rtsp_url: "rtsp://USER:PASSWORD@CAMERA:554/stream"
    enabled: true
    decode: sw
    raw_sink:
      type: cpu_shm
    remux_enabled: true
```

```bash
cargo run --locked -- --config "$HOME/.config/rtsp-service/cameras.yaml"
# Xem trợ giúp CLI
cargo run --locked -- --help
```

Dừng bằng `Ctrl+C` hoặc SIGTERM. Hiện chưa bảo đảm yêu cầu dừng và chờ toàn bộ runner chuyển pipeline về `Null` trước khi process thoát.

Đọc frame và kiểm tra relay (sau khi camera hoạt động):

```bash
cargo run --locked --example peek_shm -- /dev/shm/rtsp/shm-cam-01.dat
ffprobe -v error -rtsp_transport tcp -select_streams v:0 \
  -show_entries stream=codec_name,width,height -of default=noprint_wrappers=1 \
  rtsp://127.0.0.1:8554/cam/cam-01
```

## Cấu hình

| Trường gốc | Mặc định | Ý nghĩa |
| --- | --- | --- |
| `relay_rtsp_bind` | `0.0.0.0` | Địa chỉ bind RTSP relay; nên giới hạn về `127.0.0.1` nếu chỉ dùng cùng máy. |
| `relay_rtsp_port` | `8554` | Cổng RTSP relay. |
| `relay_socket_dir` | `/tmp/rtsp-relay` | Thư mục socket H.264 giữa pipeline và relay. |
| `shm_dir` | `/dev/shm/rtsp` | Thư mục file mmap raw frame. |
| `decode` | `auto` | Decoder mặc định cho camera khi camera đặt `auto`. |
| `reconcile_interval_sec` | `15` | Chu kỳ reconcile, tối thiểu một giây. |
| `cameras` | `[]` | Danh sách camera. |

Mỗi camera yêu cầu `id` không rỗng và `rtsp_url` bắt đầu bằng `rtsp://`, kể cả camera tắt. `enabled` mặc định `false`; `decode` mặc định `auto`; `remux_enabled` mặc định `true`; `raw_sink` mặc định `cpu_shm`. ID phải khác nhau cả sau khi chuyển các ký tự ngoài `[A-Za-z0-9_-]` thành `_`; nên dùng trực tiếp tập ký tự này để tên file/socket và URL dễ dự đoán.

Các giá trị `decode` trong YAML là `auto`, `sw`, `nvmm`, `v4l2`, `vaapi`. `auto` dò `nvv4l2decoder`, rồi `v4l2h264dec`, nếu không có thì dùng `decodebin`; nó không dò VAAPI trực tiếp. Lựa chọn camera khác `auto` ưu tiên hơn `decode` cấp gốc; biến `RTSP_DECODE` hợp lệ ưu tiên cao nhất cho mọi camera. Hãy kiểm tra lựa chọn decoder thực tế theo plugin trên host.

| Biến môi trường | Tác dụng |
| --- | --- |
| `RTSP_DECODE` | Ghi đè preference decode cho mọi camera; nhận `auto`, `sw`, `software`, `cpu`, `nvmm`, `v4l2`, `vaapi`. |
| `RTSP_RELAY_BIND` / `RTSP_RELAY_PORT` | Ghi đè địa chỉ/cổng RTSP relay. |
| `RTSP_SOCKET_DIR` / `RTSP_SHM_DIR` | Ghi đè thư mục socket relay / shared memory. |
| `RUST_LOG` | Lọc log theo `tracing`, mặc định mức INFO. |

Cấu hình được đọc một lần khi khởi động, chưa có reload runtime. `codec_hint` được parse nhưng pipeline hiện chỉ xử lý H.264. `raw_sink: grpc` cũng chỉ được parse, manager hiện luôn dùng `CpuShmSink`. `remux_enabled: false` ngăn mount RTSP cho camera, nhưng pipeline vẫn tạo nhánh `shmsink`.

## Shared memory

Mỗi camera ghi file `<shm_dir>/shm-<id-đã-chuẩn-hóa>.dat`, chỉ giữ **frame mới nhất**, không phải hàng đợi. Header dài 64 byte, theo sau là dữ liệu frame; header chứa `magic`, phiên bản, capacity, sequence, timestamp, kích thước, pixel format và độ dài frame. `seq` lẻ trong lúc ghi và chẵn khi frame đã xuất bản; consumer cần đọc theo seqlock và kiểm tra kích thước file. Chi tiết wire contract và reader mẫu ở [`src/frame/cpu_shm.rs`](src/frame/cpu_shm.rs) và [`examples/peek_shm.rs`](examples/peek_shm.rs).

## Kiểm thử

```bash
cargo test --locked
cargo test --locked -- --ignored
cargo clippy --locked --all-targets -- -D warnings
```

E2E kiểm tra camera giả → raw NV12 → relay H.264. **Không chạy trên máy production:** script xóa cưỡng bức container Docker tên `rtsp-mm` trước và sau khi chạy, dùng cổng host 8554 và 8555. Đọc [hướng dẫn và các kiểm tra an toàn](docs/run-integration.md) trước khi chạy; không chạy nếu container đó đã tồn tại.

## Giới hạn và an toàn

- Chỉ pipeline video **H.264** và raw sink CPU shared memory đã được hiện thực; H.265 và gRPC chưa triển khai, dù schema có các lựa chọn tương ứng. E2E hiện kiểm tra một camera, chưa kiểm thử tải nhiều camera.
- Relay chưa cấu hình xác thực/TLS và mặc định bind `0.0.0.0`: đặt bind phù hợp, dùng firewall/mạng tin cậy, không mở Internet công khai.
- File shared memory được cố gắng đặt quyền `0666`, có thể bị người dùng cục bộ đọc/ghi nếu có quyền truy cập thư mục; hạn chế quyền thư mục và dùng host tin cậy. File không tự xóa khi dịch vụ dừng.
- URL camera có thể chứa credential dạng plaintext; bảo vệ file cấu hình và không đưa vào Git hoặc log chia sẻ.
- Chưa có control API/gRPC, metrics, watchdog không-frame, reload cấu hình, hoặc graceful shutdown/drain runner hoàn chỉnh. Nếu relay bind thất bại, dịch vụ cảnh báo và tiếp tục raw; server không tự thử bind lại trong process hiện tại.
- Kế hoạch M2/M3 và phạm vi M4 được lưu tại [`docs/superpowers/plans/2026-09-09-decode-once-pipeline.md`](docs/superpowers/plans/2026-09-09-decode-once-pipeline.md); các checkbox lịch sử chưa được cập nhật không phải bằng chứng task vẫn còn dở.

## Tổ chức mã và skill

- [`src/config.rs`](src/config.rs): YAML, validation, biến môi trường.
- [`src/pipeline/`](src/pipeline/): dựng pipeline, frame pump và vòng đời camera.
- [`src/frame/`](src/frame/): frame, sink, giao thức shared memory.
- [`src/remux.rs`](src/remux.rs): RTSP relay.
- [`scripts/`](scripts/): fake camera và kiểm thử E2E.
- [Skill RTSP của dự án](.agents/skills/rtsp-service/SKILL.md): hướng dẫn cho agent khi làm việc với dự án.
- [Bản tham chiếu skill bên thứ ba](third_party/skills/README.md): nguồn, giấy phép và các phụ thuộc ngoài; không tự kích hoạt thay thế skill đã cài.

Repo hiện chưa có file giấy phép riêng cho mã dự án; các giấy phép trong thư mục skill bên thứ ba chỉ áp dụng cho các thành phần tương ứng.
