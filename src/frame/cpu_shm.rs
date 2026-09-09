//! `CpuShmSink`: phát raw decoded frame cùng node qua shared memory.
//!
//! Mỗi camera = một file trong `shm_dir` (thường `/dev/shm`, tmpfs) mmap:
//! header + vùng data frame **mới nhất** (single-latest — AI xử lý frame gần
//! nhất là chuẩn, không ring). Producer không bao giờ block; AI-server mmap
//! cùng file, đọc theo giao thức seqlock phát hiện torn write.
//!
//! ## Bố cục bộ nhớ (wire contract — AI consumer đọc theo đây)
//!
//! ```text
//! offset  kích thước  field
//! 0       8           magic  = 0x525450_53484D31 ("RTPSHM1")
//! 8       8           header_version = 1
//! 16      8           capacity      (byte vùng data, informational)
//! 24      8           seq           (atomic; lẻ = đang ghi, chẵn = frame hợp lệ)
//! 32      8           write_ts_ns   (UNIX epoch ns)
//! 40      4           width
//! 44      4           height
//! 48      4           pixel_format  (0 = Nv12, 1 = Bgr)
//! 52      4           _reserved
//! 56      8           frame_size    (số byte data frame hiện tại)
//! 64      …           data          (giới hạn bởi độ dài FILE)
//! ```
//!
//! Đọc frame: vùng data = `[64, file_len)`. Reader snapshot `seq` (Acquire) →
//! lẻ thử lại → copy data → đọc lại `seq` → khác là torn, thử lại. `seq` chẵn
//! tăng liên tục theo frame; producer khởi tạo lại `seq = 0` mỗi khi mở shm.
use std::fs::{File, OpenOptions};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use memmap2::{Mmap, MmapMut};

use super::sink::{DecodedFrame, FrameData, PixelFormat, RawFrameSink, SinkError};

const MAGIC: u64 = 0x525450_53484D31; // "RTPSHM1"
const HEADER_VERSION: u64 = 1;
const DATA_OFFSET: u64 = 64;
const DEFAULT_CAP_BYTES: u64 = 4 * 1024 * 1024; // ~NV12 1080p ×1.3; remap mở rộng nếu cần
const SHM_PREFIX: &str = "shm-";

/// Header view ở đầu vùng mmap. Chỉ dùng như view cast từ bộ nhớ đã mmap —
/// không bao giờ khởi tạo trên stack Rust (repr(C) giữ offset ổn định).
#[repr(C)]
struct SharedHeader {
    magic: u64,
    header_version: u64,
    capacity: u64,
    seq: AtomicU64,
    write_ts_ns: AtomicU64,
    width: AtomicU32,
    height: AtomicU32,
    pixel_format: AtomicU32,
    _reserved: AtomicU32,
    frame_size: AtomicU64,
}

// SAFETY của 2 helper: mmap base page-aligned (align 8 ≥ AtomicU64). Producer
// duy nhất giữ &mut qua Mutex; reader chỉ đọc. Header được khởi tạo trước khi
// phục vụ frame nào.
unsafe fn view<'a>(p: *const u8) -> &'a SharedHeader {
    unsafe { &*p.cast::<SharedHeader>() }
}
unsafe fn view_mut<'a>(p: *mut u8) -> &'a mut SharedHeader {
    unsafe { &mut *p.cast::<SharedHeader>() }
}

fn header_ref(map: &Mmap) -> &SharedHeader {
    // SAFETY: như trên.
    unsafe { view(map.as_ptr()) }
}
fn header_from_mut(map: &MmapMut) -> &SharedHeader {
    // SAFETY: như trên.
    unsafe { view(map.as_ptr()) }
}
fn header_mut_of(map: &mut MmapMut) -> &mut SharedHeader {
    // SAFETY: như trên; &mut độc quyền qua Mutex.
    unsafe { view_mut(map.as_mut_ptr()) }
}

fn filename(camera_id: &str) -> String {
    let safe: String = camera_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{SHM_PREFIX}{safe}.dat")
}

struct Inner {
    map: MmapMut,
    /// Bộ đếm seqlock. Per frame: +1 → seq lẻ (đang ghi), +1 → seq chẵn (xuất bản).
    tick: u64,
}

pub struct CpuShmSink {
    path: PathBuf,
    inner: Mutex<Inner>,
}

impl CpuShmSink {
    /// Mở (tạo nếu thiếu) vùng shm cho camera. `dir` = `Config.shm_dir`.
    pub fn open(dir: &Path, camera_id: &str) -> std::io::Result<CpuShmSink> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(filename(camera_id));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        let existing = file.metadata()?.len();
        let size = existing.max(DATA_OFFSET + DEFAULT_CAP_BYTES);
        if existing == 0 {
            file.set_len(size)?;
        }
        let _ = file.set_permissions(std::fs::Permissions::from_mode(0o666));
        // SAFETY: đúng một producer (1 capture-service/camera); map ngay sau init.
        let mut map = unsafe { MmapMut::map_mut(&file) }?;
        let h = header_mut_of(&mut map);
        h.magic = MAGIC;
        h.header_version = HEADER_VERSION;
        h.capacity = size - DATA_OFFSET;
        // Reset trạng thái cũ (seq lẻ do producer trước chết giữa chừng → reader
        // kẹt "đang ghi"). Khởi động sạch mỗi lần mở.
        h.seq.store(0, Ordering::Relaxed);
        h.write_ts_ns.store(0, Ordering::Relaxed);
        h.width.store(0, Ordering::Relaxed);
        h.height.store(0, Ordering::Relaxed);
        h.pixel_format.store(0, Ordering::Relaxed);
        h.frame_size.store(0, Ordering::Relaxed);
        Ok(CpuShmSink {
            path,
            inner: Mutex::new(Inner { map, tick: 0 }),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl RawFrameSink for CpuShmSink {
    fn send(&self, frame: &DecodedFrame) -> Result<(), SinkError> {
        let bytes = match &frame.data {
            FrameData::SysMem(b) => b,
            FrameData::H264(_) => {
                let err: SinkError = std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "CpuShmSink chỉ nhận SysMem payload",
                )
                .into();
                return Err(err);
            }
        };
        let needed = bytes.len() as u64;
        let mut inner = self.inner.lock().map_err(|_| -> SinkError {
            std::io::Error::other("shm sink mutex poisoned").into()
        })?;

        if needed > header_from_mut(&inner.map).capacity {
            // Mở rộng file khi đang map là hợp lệ (Linux); map cũ không tự giãn
            // nên remap lại to hơn. MmapMut không giữ file handle → mở tạm xong thả.
            let file = OpenOptions::new().read(true).write(true).open(&self.path)?;
            file.set_len(DATA_OFFSET + needed)?;
            // SAFETY: đúng một producer; remap sau set_len.
            inner.map = unsafe { MmapMut::map_mut(&file) }?;
            header_mut_of(&mut inner.map).capacity = needed;
        }

        // Bắt đầu ghi: seq lẻ. Scope borrow header ngắn — không giữ chung với
        // `inner.map` slice bên dưới (tránh &mut chồng lên &mut).
        inner.tick += 1;
        let odd = inner.tick;
        header_mut_of(&mut inner.map)
            .seq
            .store(odd, Ordering::Release);

        let start = DATA_OFFSET as usize;
        inner.map[start..start + bytes.len()].copy_from_slice(bytes);

        // Kết thúc ghi: ghi meta rồi seq chẵn → frame hợp lệ.
        inner.tick += 1;
        let even = inner.tick;
        let h = header_mut_of(&mut inner.map);
        h.width.store(frame.width, Ordering::Relaxed);
        h.height.store(frame.height, Ordering::Relaxed);
        h.pixel_format
            .store(pixel_format_code(frame.format), Ordering::Relaxed);
        h.write_ts_ns.store(ts_nanos(frame.ts), Ordering::Relaxed);
        h.frame_size.store(bytes.len() as u64, Ordering::Relaxed);
        h.seq.store(even, Ordering::Release);
        Ok(())
    }
}

fn pixel_format_code(fmt: PixelFormat) -> u32 {
    match fmt {
        PixelFormat::Nv12 => 0,
        PixelFormat::Bgr => 1,
    }
}

fn ts_nanos(ts: SystemTime) -> u64 {
    ts.duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

// ------------------------------------------------------------------------- //
// Reader (cùng contract phía AI-server) — dùng test + tái dùng phía consumer.
// ------------------------------------------------------------------------- //

/// Ảnh frame mới nhất đọc từ shm — bản hợp lệ không torn.
#[derive(Debug, PartialEq)]
pub struct ShmSnapshot {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub data: Vec<u8>,
}

/// Đọc frame mới nhất (non-blocking). `None` nếu chưa có frame hợp lệ.
pub fn read_latest(path: &Path) -> std::io::Result<Option<ShmSnapshot>> {
    let file = File::open(path)?;
    // SAFETY: reader chỉ đọc; seqlock bảo vệ torn.
    let map = unsafe { Mmap::map(&file) }?;
    if map.len() < DATA_OFFSET as usize {
        return Ok(None);
    }
    let h = header_ref(&map);
    let data_start = DATA_OFFSET as usize;
    for _ in 0..8 {
        let s1 = h.seq.load(Ordering::Acquire);
        if s1 == 0 || s1 % 2 == 1 {
            return Ok(None); // chưa có hoặc đang ghi
        }
        // frame_size viết TRƯỚC seq chẵn (Release) → đọc thấy seq chẵn ổn định
        // là payload đã đủ. Chỉ copy đúng số byte frame, không copy cả region.
        let len = h.frame_size.load(Ordering::Acquire) as usize;
        let cap = map.len().saturating_sub(data_start);
        let len = len.min(cap);
        let snapshot = ShmSnapshot {
            seq: s1,
            width: h.width.load(Ordering::Relaxed),
            height: h.height.load(Ordering::Relaxed),
            format: match h.pixel_format.load(Ordering::Relaxed) {
                0 => PixelFormat::Nv12,
                _ => PixelFormat::Bgr,
            },
            data: map[data_start..data_start + len].to_vec(),
        };
        // Torn write? seq đổi → copy lẫn lộn, đọc lại.
        if s1 == h.seq.load(Ordering::Acquire) {
            return Ok(Some(snapshot));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Test chạy song song trong 1 process → dir phải unique per call, không
    // được để test khác `remove_dir_all` dọn nhầm file của mình.
    fn temp_dir() -> PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let d = std::env::temp_dir().join(format!(
            "rtsp-shm-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn frame(camera: &str, payload: u8) -> DecodedFrame {
        DecodedFrame {
            camera_id: camera.to_string(),
            seq: payload as u64,
            ts: SystemTime::now(),
            width: 4,
            height: 2,
            format: PixelFormat::Nv12,
            data: FrameData::SysMem(vec![payload; 16]),
        }
    }

    #[test]
    fn created_file_has_magic() {
        let dir = temp_dir();
        let sink = CpuShmSink::open(&dir, "cam-a").unwrap();
        assert!(sink.path().exists());
        let f = File::open(sink.path()).unwrap();
        let map = unsafe { Mmap::map(&f) }.unwrap();
        assert_eq!(header_ref(&map).magic, MAGIC);
        assert_eq!(header_ref(&map).seq.load(Ordering::Relaxed), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_then_read_roundtrip() {
        let dir = temp_dir();
        let sink = CpuShmSink::open(&dir, "cam-b").unwrap();
        sink.send(&frame("cam-b", 0xAB)).unwrap();
        let snap = read_latest(sink.path()).unwrap().unwrap();
        assert_eq!(snap.data, vec![0xAB; 16]);
        assert_eq!(snap.width, 4);
        assert_eq!(snap.height, 2);
        assert_eq!(snap.format, PixelFormat::Nv12);
        assert_eq!(snap.seq, 2); // tick 1 (ghi) + 2 (xuất bản)
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn second_frame_overwrites_and_seq_increases() {
        let dir = temp_dir();
        let sink = CpuShmSink::open(&dir, "cam-c").unwrap();
        sink.send(&frame("cam-c", 1)).unwrap();
        sink.send(&frame("cam-c", 2)).unwrap();
        let snap = read_latest(sink.path()).unwrap().unwrap();
        assert_eq!(snap.data, vec![2; 16]);
        assert_eq!(snap.seq, 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn grow_beyond_default_capacity() {
        let dir = temp_dir();
        let sink = CpuShmSink::open(&dir, "cam-d").unwrap();
        let big = DecodedFrame {
            camera_id: "cam-d".into(),
            seq: 1,
            ts: SystemTime::now(),
            width: 4096,
            height: 4096,
            format: PixelFormat::Nv12,
            data: FrameData::SysMem(vec![7; (DEFAULT_CAP_BYTES as usize) + 1024]),
        };
        sink.send(&big).unwrap();
        let snap = read_latest(sink.path()).unwrap().unwrap();
        assert_eq!(snap.data.len(), (DEFAULT_CAP_BYTES as usize) + 1024);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn h264_payload_rejected() {
        let dir = temp_dir();
        let sink = CpuShmSink::open(&dir, "cam-e").unwrap();
        let bad = DecodedFrame {
            camera_id: "cam-e".into(),
            seq: 1,
            ts: SystemTime::now(),
            width: 4,
            height: 4,
            format: PixelFormat::Nv12,
            data: FrameData::H264(vec![0; 10]),
        };
        assert!(sink.send(&bad).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_empty_returns_none() {
        let dir = temp_dir();
        let sink = CpuShmSink::open(&dir, "cam-f").unwrap();
        assert!(read_latest(sink.path()).unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reopen_resets_seq() {
        let dir = temp_dir();
        let sink = CpuShmSink::open(&dir, "cam-g").unwrap();
        sink.send(&frame("cam-g", 9)).unwrap();
        drop(sink);
        // "restart": producer chết giữa tick lẻ — mở lại phải reset về 0.
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .open(dir.join("shm-cam-g.dat"))
            .unwrap();
        let map = unsafe { MmapMut::map_mut(&f) }.unwrap();
        let h = header_from_mut(&map);
        h.seq.store(3, Ordering::Relaxed); // seq lẻ mô phỏng chết giữa chừng
        drop(map);
        let sink2 = CpuShmSink::open(&dir, "cam-g").unwrap();
        sink2.send(&frame("cam-g", 3)).unwrap();
        let snap = read_latest(sink2.path()).unwrap().unwrap();
        assert_eq!(snap.seq, 2); // bắt đầu đếm lại từ 0
        let _ = std::fs::remove_dir_all(&dir);
    }
}
