//! Host boot proof: load a real Tinydroid system image, boot the
//! embedded `Machine`, open home (or a guest APK path), step it, and
//! report frames/log/exit. No image is committed to this repo; get one
//! from an upstream release package (`image/` inside the .tar.xz/.zip,
//! PolyForm Noncommercial, personal use) or build it with upstream
//! `tools/dev/setup.sh` (accepts the Android SDK licence) + `java.sh`.
//!
//! Usage: cargo +1.92.0 run --target x86_64-unknown-linux-gnu \
//!   --example boot_proof -- <image-dir> [guest-apk-path] [seconds]

use std::time::{Duration, Instant};

use kimios_tinydroid::{AndroidConfig, AndroidLayer, BootImage, BASE_CAP_BYTES};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = args.get(1).map(String::as_str).unwrap_or("image");
    let apk = args.get(2).map(String::as_str).unwrap_or("");
    let seconds: u64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(20);

    let image = BootImage::load(std::path::Path::new(dir)).unwrap_or_else(|e| {
        eprintln!("boot image: {e}");
        std::process::exit(2);
    });
    println!(
        "image: {} files, {} bytes ({:.1} MiB), boot dex {} bytes ({:.1} MiB), base cap {} MiB, fits={}",
        image.file_count,
        image.image_bytes,
        image.image_bytes as f64 / 1048576.0,
        image.dex_bytes,
        image.dex_bytes as f64 / 1048576.0,
        BASE_CAP_BYTES / 1048576,
        image.fits_base_cap(),
    );
    let config = AndroidConfig { cache: "/data/cache".into(), ..AndroidConfig::default() };
    let t0 = Instant::now();
    let mut layer = AndroidLayer::boot_image(config, image).unwrap_or_else(|e| {
        eprintln!("Machine boot failed: {e}");
        std::process::exit(3);
    });
    println!("Machine::new ok in {:?}", t0.elapsed());
    layer.open(apk).unwrap_or_else(|e| {
        eprintln!("open({apk:?}) failed: {e}");
        std::process::exit(4);
    });
    println!("open({apk:?}) ok, stepping up to {seconds}s");
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut steps = 0u64;
    while Instant::now() < deadline {
        let due = layer.step(50_000_000);
        steps += 1;
        let frames = layer.framebuffer().lock().map(|fb| fb.frames).unwrap_or(0);
        if frames > 0 && steps > 20 {
            break;
        }
        if due == u64::MAX {
            std::thread::sleep(Duration::from_millis(50));
        }
        if layer.exit_code().is_some() {
            break;
        }
    }
    let (w, h, frames, nonzero) = layer
        .framebuffer()
        .lock()
        .map(|fb| (fb.width, fb.height, fb.frames, fb.rgba.iter().filter(|b| **b != 0).count()))
        .unwrap_or_default();
    let log = layer.log_lines();
    println!(
        "steps={steps} framebuffer={w}x{h} frames={frames} nonzero_bytes={nonzero} exit={:?} log_lines={}",
        layer.exit_code(),
        log.len()
    );
    for line in log.iter().rev().take(15).collect::<Vec<_>>().iter().rev() {
        println!("log: {line}");
    }
    if frames == 0 {
        eprintln!("PROOF INCOMPLETE: Machine booted but drew no frame");
        std::process::exit(5);
    }
    println!("PROOF OK: embedded Machine booted and drew {frames} frame(s)");
}
