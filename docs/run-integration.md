# Chạy E2E local

Cần Docker daemon, image `bluenviron/mediamtx`, GStreamer RTSP/plugins và `ffmpeg` có `libx264`.

```bash
cargo build
cargo build --examples
./scripts/integration.sh
```

Script chạy MediaMTX, publish fake H264 camera bằng FFmpeg, rồi kiểm tra frame NV12 trong shared memory và H264 RTSP relay tại `/cam/fake1`. Log tạm nằm trong `/tmp` và được dọn khi script thoát.
