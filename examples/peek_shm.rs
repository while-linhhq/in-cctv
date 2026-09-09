use std::path::Path;

fn main() {
    let path = std::env::args().nth(1).expect("usage: peek_shm <path>");
    match rtsp_service::frame::read_latest(Path::new(&path)) {
        Ok(Some(frame)) => println!(
            "OK seq={} {}x{} fmt={:?} bytes={}",
            frame.seq,
            frame.width,
            frame.height,
            frame.format,
            frame.data.len()
        ),
        Ok(None) => {
            eprintln!("NO FRAME YET");
            std::process::exit(1);
        }
        Err(error) => {
            eprintln!("ERR {error}");
            std::process::exit(1);
        }
    }
}
