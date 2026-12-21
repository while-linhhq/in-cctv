# Chạy E2E local

Tài liệu này hướng dẫn chạy smoke test end-to-end bằng
[`scripts/integration.sh`](../scripts/integration.sh). Script dùng camera giả từ
[`scripts/fake-cam.sh`](../scripts/fake-cam.sh), rồi kiểm tra frame đã giải mã trong
CPU shared memory và H.264 qua RTSP relay nội bộ.

## Cảnh báo an toàn — đọc trước khi chạy

**Chỉ chạy trên máy, VM hoặc CI runner tách biệt dành riêng cho test. Không chạy
trên máy development dùng chung, máy production hoặc host có container/dịch vụ cần
giữ.**

**Script tự động chạy `docker rm -f rtsp-mm` ở đầu và trong cleanup. KHÔNG CHẠY
nếu đã có container tên `rtsp-mm` — đang chạy hay đã dừng — vì container đó sẽ bị
xoá cưỡng bức.** Lệnh xoá nằm trong trap `EXIT` được đăng ký trước bước kiểm tra
công cụ, nên nó vẫn có thể chạy khi script dừng sớm, ví dụ khi thiếu `ffmpeg` hoặc
`ffprobe`.

Kiểm tra trước bằng các lệnh chỉ đọc:

```bash
# Phải không có kết quả. Có kết quả nghĩa là KHÔNG ĐƯỢC chạy.
docker ps -a --filter 'name=^/rtsp-mm$'

# Không được có dòng LISTEN trên hai cổng này.
ss -ltn '( sport = :8554 or sport = :8555 )'
```

Không chạy hai phiên E2E đồng thời: chúng dùng cùng tên container và cổng, nên
cleanup của phiên này có thể xoá container hoặc cắt kết nối của phiên kia.

Hai cổng test:

- **8554/TCP**: cổng host do Docker publish cho MediaMTX bằng `-p 8554:8554`.
  Docker bind mặc định trên mọi địa chỉ của host, **không chỉ `127.0.0.1`**.
- **8555/TCP**: RTSP relay trong `rtsp-service`; cấu hình do script sinh bind
  `127.0.0.1:8555`.

Cổng 8554 có thể truy cập từ ngoài máy tùy cấu hình Docker và firewall. Chỉ chạy
trong mạng test tin cậy, không phơi cổng ra mạng không tin cậy; kiểm tra quy tắc
firewall/security group trước.

## Yêu cầu

- **Môi trường test tách biệt**, đã kiểm tra container và cổng ở mục trên.
- **Docker**: daemon truy cập được, có quyền chạy container và publish cổng.
  Script dùng image `bluenviron/mediamtx` không ghim tag; `docker run` sẽ tự kéo
  image nếu chưa có, nên cần mạng/truy cập registry.
- **FFmpeg/ffprobe**: `ffmpeg` có encoder `libx264`, muxer RTSP và hỗ trợ publish
  qua RTSP/TCP; `ffprobe` đọc được RTSP.
- **GStreamer**: runtime, development packages (gồm thư viện `gst-rtsp-server`) để
  build, và các plugin có element `rtspsrc`, `rtph264depay`, `h264parse`, `tee`,
  `decodebin`, `videoconvert`, `appsink`, `shmsink`, `shmsrc`, `rtph264pay`, cùng
  một decoder H.264 phần mềm như `avdec_h264`. Cấu hình test dùng `decode: sw`.
- **Rust/Cargo** và các thư viện phát triển hệ thống cần để build GStreamer.
  `gst-launch-1.0` cũng phải có trong `PATH`: script kiểm tra lệnh này dù sau đó
  không gọi nó.
- Hai script đã có quyền thực thi.

Script chỉ tự kiểm tra bốn lệnh `docker`, `ffmpeg`, `ffprobe`,
`gst-launch-1.0`; nó không kiểm tra image, plugin, quyền Docker, biến môi trường
hay binary đã build.

Chạy trong shell sạch. Các biến `RTSP_RELAY_PORT`, `RTSP_RELAY_BIND`,
`RTSP_SHM_DIR`, `RTSP_SOCKET_DIR` được ưu tiên hơn YAML do script sinh; nếu đang
đặt, service có thể dùng cổng/thư mục khác khiến kiểm tra thất bại. `RTSP_DECODE`
hợp lệ cũng ghi đè `decode: sw` của camera test, nên trên máy thiếu decoder tương
ứng thì pipeline có thể không chạy. Hãy bỏ các biến này trước khi chạy E2E (xem
[`src/config.rs`](../src/config.rs)).

### Build binary và example

Script không build gì. Nó gọi trực tiếp `target/debug/rtsp-service` và
`target/debug/examples/peek_shm`, nên phải build cả binary lẫn example ở profile
debug trước khi chạy:

```bash
cargo build --locked
cargo build --locked --examples
```

## Chạy

Từ thư mục gốc repo, sau khi đã đọc cảnh báo và kiểm tra điều kiện:

```bash
./scripts/integration.sh
```

## Script kiểm tra những gì

1. Tạo thư mục tạm `/tmp/rtsp-e2e.XXXXXX`, đăng ký trap `EXIT`, rồi kiểm tra các
   lệnh cần thiết.
2. Xoá cưỡng bức container tên `rtsp-mm`, chạy
   `docker run --rm -d --name rtsp-mm -p 8554:8554 bluenviron/mediamtx` và chờ
   khoảng 2 giây.
3. Chạy [`scripts/fake-cam.sh`](../scripts/fake-cam.sh) ở nền để publish camera giả
   vào `rtsp://127.0.0.1:8554/fake1`, rồi chờ khoảng 3 giây.
4. Ghi cấu hình tạm: một camera `fake1` bật, `decode: sw`, `remux_enabled: true`,
   relay bind `127.0.0.1:8555`, `shm_dir` và `relay_socket_dir` đều nằm trong thư
   mục tạm, chu kỳ reconcile 1 giây.
5. Chạy `target/debug/rtsp-service` với cấu hình đó và chờ tối đa 15 giây cho đến
   khi `target/debug/examples/peek_shm` đọc được frame từ
   `$WORK/shm/shm-fake1.dat`.
6. Chạy `ffprobe` (timeout 6 giây) tới `rtsp://127.0.0.1:8555/cam/fake1`, rồi kiểm
   tra kết quả có đúng `codec_name=h264` hay không.
7. In `E2E OK` nếu cả hai kiểm tra đều đạt.

`fake-cam.sh` chỉ chạy FFmpeg, không tự khởi động MediaMTX hay dọn container. Nó
tạo `testsrc2` 640x360, 30 fps, encode H.264 bằng `libx264`, publish realtime qua
RTSP/TCP và chạy cho đến khi bị dừng. MediaMTX do `integration.sh` quản lý.

## Kết quả

Thành công có exit code 0 và in ra dạng:

```text
OK seq=<seq> 640x360 fmt=Nv12 bytes=<bytes>
E2E OK
```

Điều này xác nhận `peek_shm` đọc được một frame từ CPU shared memory và `ffprobe`
mở được relay, thấy codec H.264. Đây là smoke test một camera giả: script không
assert riêng width/height/format của frame, không kiểm tra nội dung ảnh, H.265,
nhiều camera, gRPC, reconnect, chạy dài hay xác thực/TLS. Lỗi Docker hoặc binary
chưa build có thể làm script dừng/thất bại với thông báo gốc. Một số lỗi kiểm tra có
thông báo tương ứng:

- `FAIL: thiếu <lệnh>` — thiếu một trong bốn lệnh script kiểm tra.
- `FAIL: không đọc được frame từ shm` — không đọc được frame từ shared memory
  trong khoảng chờ.
- `FAIL: không mở được relay stream` — không mở được relay trong 6 giây.
- `FAIL: relay không phải H264` — `ffprobe` mở được nhưng codec không phải H.264.

## Log tạm và cleanup

Mỗi lần chạy tạo thư mục `/tmp/rtsp-e2e.XXXXXX` chứa:

- `cameras.yaml` — cấu hình tạm.
- `fake.log`, `service.log`, `relay.log` — log của camera giả, service và `ffprobe`.
- `shm/shm-fake1.dat` — shared memory của camera giả.
- `sock/` — thư mục socket relay.

Không có log nào được giữ lại sau khi script thoát: trap `EXIT` gửi `kill` tới các
tiến trình nền đã ghi nhận, chạy `docker rm -f rtsp-mm`, rồi xoá toàn bộ thư mục
tạm. Khi có lỗi, một số log được in ra terminal, nhưng không phải tất cả và không
có file log nào được lưu lại.

Cleanup chỉ chạy khi trap `EXIT` được thực thi. Nếu script bị `SIGKILL`, hoặc
process/máy bị dừng đột ngột tới mức trap không kịp chạy, container `rtsp-mm`,
tiến trình FFmpeg/`rtsp-service`, cổng 8554/8555 và thư mục `/tmp/rtsp-e2e.*` có
thể còn lại. Khi đó phải tự kiểm tra và dọn đúng tài nguyên; tài liệu này cố ý
không đưa lệnh xoá tự động.
