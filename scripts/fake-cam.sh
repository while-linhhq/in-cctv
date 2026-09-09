#!/usr/bin/env bash
# Publish test H264 stream to MediaMTX path /fake1.
# Precondition: docker run --rm -d --name rtsp-mm -p 8554:8554 bluenviron/mediamtx
set -euo pipefail
exec ffmpeg -hide_banner -loglevel warning -re -f lavfi -i testsrc2=size=640x360:rate=30 \
  -c:v libx264 -tune zerolatency -preset ultrafast -g 30 -keyint_min 30 -sc_threshold 0 -b:v 500k -pix_fmt yuv420p \
  -f rtsp -rtsp_transport tcp rtsp://127.0.0.1:8554/fake1
