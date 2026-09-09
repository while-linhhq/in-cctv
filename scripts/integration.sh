#!/usr/bin/env bash
# E2E: fake RTSP camera -> capture-service -> CpuShm + capture RTSP relay.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WORK="$(mktemp -d /tmp/rtsp-e2e.XXXXXX)"
PIDS=()
cleanup() {
  for pid in "${PIDS[@]:-}"; do kill "$pid" 2>/dev/null || true; done
  docker rm -f rtsp-mm >/dev/null 2>&1 || true
  rm -rf "$WORK"
}
trap cleanup EXIT

require() { command -v "$1" >/dev/null || { echo "FAIL: thiếu $1"; exit 1; }; }
require docker
require ffmpeg
require ffprobe
require gst-launch-1.0

docker rm -f rtsp-mm >/dev/null 2>&1 || true
docker run --rm -d --name rtsp-mm -p 8554:8554 bluenviron/mediamtx >/dev/null
sleep 2
"$ROOT/scripts/fake-cam.sh" >"$WORK/fake.log" 2>&1 & PIDS+=("$!")
sleep 3

cat >"$WORK/cameras.yaml" <<YAML
relay_rtsp_bind: "127.0.0.1"
relay_rtsp_port: 8555
shm_dir: "$WORK/shm"
relay_socket_dir: "$WORK/sock"
reconcile_interval_sec: 1
cameras:
  - id: fake1
    name: "Fake cam"
    rtsp_url: rtsp://127.0.0.1:8554/fake1
    enabled: true
    decode: sw
    remux_enabled: true
YAML

mkdir -p "$WORK/shm" "$WORK/sock"
"$ROOT/target/debug/rtsp-service" --config "$WORK/cameras.yaml" >"$WORK/service.log" 2>&1 & PIDS+=("$!")

for _ in $(seq 1 15); do
  if "$ROOT/target/debug/examples/peek_shm" "$WORK/shm/shm-fake1.dat" >/dev/null 2>&1; then break; fi
  sleep 1
done
"$ROOT/target/debug/examples/peek_shm" "$WORK/shm/shm-fake1.dat" || {
  cat "$WORK/service.log"; echo "FAIL: không đọc được frame từ shm"; exit 1;
}

# ffprobe must decode packet metadata from in-process relay before 6s timeout.
timeout 6 ffprobe -v error -rtsp_transport tcp -select_streams v:0 \
  -show_entries stream=codec_name,width,height -of default=noprint_wrappers=1 \
  rtsp://127.0.0.1:8555/cam/fake1 >"$WORK/relay.log" || {
  cat "$WORK/service.log"; cat "$WORK/relay.log"; echo "FAIL: không mở được relay stream"; exit 1;
}
grep -qx 'codec_name=h264' "$WORK/relay.log" || { cat "$WORK/relay.log"; echo "FAIL: relay không phải H264"; exit 1; }
echo "E2E OK"
