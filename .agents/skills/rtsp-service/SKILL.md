---
name: rtsp-service
description: Use when developing, configuring, testing, or troubleshooting this Rust GStreamer RTSP capture service, its H.264 relay, or shared-memory frame output.
---

# RTSP service

Treat the source as authoritative; verify capabilities and side effects before documenting or running a command. This service uses one H.264 pipeline per camera: a decoded NV12 latest-frame mmap and a passthrough H.264 RTSP relay. The relay branch must not decode or re-encode. `src/frame/cpu_shm.rs` defines the shared-memory contract.

## Quick reference

| Task | Command / source |
|---|---|
| Build | `cargo build --locked && cargo build --locked --examples` |
| Test | `cargo test --locked` and `cargo test --locked -- --ignored` |
| Lint | `cargo clippy --locked --all-targets -- -D warnings` |
| E2E | Read `scripts/integration.sh` and `docs/run-integration.md` first; after the safety checks below, run `./scripts/integration.sh` |
| Configuration and precedence | Check `src/config.rs`, `src/pipeline/manager.rs`, and `src/pipeline/runner.rs` together. Verify actual per-camera selection before relying on `RTSP_DECODE` or `decodebin`. |
| Current capabilities | `src/pipeline/launch.rs` and `src/pipeline/manager.rs`: pipeline H.264, raw output CPU shared memory; schema options alone do not prove H.265 or gRPC are implemented. |

## E2E safety

`scripts/integration.sh` forcibly removes the Docker container named `rtsp-mm` both before running and during cleanup. **Do not run it if that container already exists, and never run concurrent E2E runs.** It binds host port 8554 and starts a local relay on 8555. Inspect `docker ps -a --filter 'name=^/rtsp-mm$'` and `ss -ltn` for both ports first; also verify Docker, FFmpeg with `libx264`, ffprobe, GStreamer plugins and access to the MediaMTX image (cached or pullable). Do not run against production or assume cleanup after forced termination. The script needs built debug binary and example.

## Security and gotchas

- Never commit actual camera credentials: `config/cameras.yaml` is tracked. Store private config outside the repository with restrictive permissions.
- The default relay bind is `0.0.0.0` without configured authentication/TLS; shared-memory files are set to `0666` when possible. Restrict network and directory access.
- `remux_enabled: false` currently prevents the RTSP mount but does not remove the pipeline's shmsink branch. Config is loaded only at startup; graceful runner draining is not implemented.
- `decodebin` chooses its decoder according to installed GStreamer plugins and rank: selecting `sw` does not guarantee a particular software element on every host. Re-check precedence in code before asserting what a global environment override does.
- Never infer completion from unchecked historical plan boxes alone: compare the plan to commits, code, tests, and the explicit M4 out-of-scope list.
