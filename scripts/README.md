# Scripts

- [`fake-cam.sh`](fake-cam.sh) — camera giả H.264 640x360@30 bằng FFmpeg, publish
  lên MediaMTX tại `/fake1`; được gọi bởi script E2E.
- [`integration.sh`](integration.sh) — smoke test E2E với Docker/MediaMTX,
  `rtsp-service`, CPU shared memory và RTSP relay.

**Trước khi chạy:** `integration.sh` tự xoá cưỡng bức container `rtsp-mm`. KHÔNG
chạy nếu container này đã tồn tại. Chỉ chạy trên máy test tách biệt; đọc đầy đủ
cảnh báo, yêu cầu, kết quả và cleanup tại
[`docs/run-integration.md`](../docs/run-integration.md).
