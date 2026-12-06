//! RGB/RGBA capture write path: pixel conversion, PNG encode, sidecar write
//! and the outcome recording that wakes waiters. Split from the writer root;
//! [`super::worker_loop`] hands one [`super::EvidenceRequest`] here and records
//! the returned [`super::EvidenceOutcome`].

use super::{sync_file, EvidenceJob, EvidenceOutcome, EvidenceRequest, PngColor, WriterInner};
use client::render::backend::ReadbackPermit;
use std::sync::Arc;
use std::time::Instant;

/// Record a capture's outcome under the writer lock and wake waiters.
pub(super) fn record_capture_outcome(
    inner: &Arc<WriterInner>,
    job: &EvidenceJob,
    outcome: &EvidenceOutcome,
    readback_permit: Option<ReadbackPermit>,
) {
    let mut state = inner.state.lock();
    state.active -= 1;
    if outcome.error.is_some() {
        state.stats.failed += 1;
    } else {
        state.stats.written += 1;
    }
    let mut job_outcome = job.slot.outcome.lock();
    *job_outcome = Some(outcome.clone());
    drop(readback_permit);
    drop(job_outcome);
    job.slot.ready.notify_all();
    // Wake flush waiters (and any submitter rechecking state):
    // completion changes `active`/stats observed under `changed`.
    inner.changed.notify_all();
}

/// Print the per-capture success or failure line.
pub(super) fn log_capture_result(
    job_id: u64,
    png_path: &std::path::Path,
    outcome: &EvidenceOutcome,
) {
    if outcome.error.is_some() {
        println!(
            "evidence-failed id={} png={} error={}",
            job_id,
            png_path.display(),
            outcome.error.as_deref().unwrap_or("unknown"),
        );
    } else {
        println!(
            "evidence-written id={} png={} {}x{} bytes={} convert_ms={:.1} encode_ms={:.1} write_ms={:.1} sync_ms={:.1}",
            job_id,
            png_path.display(),
            outcome.width,
            outcome.height,
            outcome.png_bytes,
            outcome.convert_ms,
            outcome.encode_ms,
            outcome.write_ms,
            outcome.sync_ms,
        );
    }
}

#[derive(Default)]
struct CaptureTimings {
    convert_ms: f64,
    encode_ms: f64,
    write_ms: f64,
    sync_ms: f64,
}

pub(super) fn write_capture(id: u64, request: &EvidenceRequest) -> EvidenceOutcome {
    let mut timings = CaptureTimings::default();
    let pixel_count = (request.width as usize)
        .checked_mul(request.height as usize)
        .filter(|count| *count > 0)
        .unwrap_or(0);
    if pixel_count == 0 || request.pixels.len() < pixel_count {
        let error = format!(
            "id={id}: rendered frame has invalid dimensions/data: {}x{}, {} pixels",
            request.width,
            request.height,
            request.pixels.len()
        );
        return finish_with_sidecar(request, error, 0, timings);
    }
    let convert_start = Instant::now();
    let raw = convert_pixels(request, pixel_count);
    timings.convert_ms = elapsed_ms(convert_start);
    let encode_start = Instant::now();
    let (encoded, encode_error) = encode_capture_png(request, &raw);
    timings.encode_ms = elapsed_ms(encode_start);
    if let Some(error) = encode_error {
        let error = format!("id={id}: encode {}: {error}", request.png_path.display());
        return finish_with_sidecar(request, error, 0, timings);
    }
    let (write_ms, write_error) = write_png_file(&request.png_path, &encoded);
    timings.write_ms = write_ms;
    if let Some(error) = write_error {
        let _ = std::fs::remove_file(&request.png_path);
        let error = format!("id={id}: write {}: {error}", request.png_path.display());
        return finish_with_sidecar(request, error, 0, timings);
    }
    let (sync_ms, sync_error) = sync_png_file(&request.png_path);
    timings.sync_ms = sync_ms;
    if let Some(error) = sync_error {
        let error = format!("id={id}: fsync {}: {error}", request.png_path.display());
        return finish_with_sidecar(request, error, encoded.len() as u64, timings);
    }
    finish_with_sidecar(request, String::new(), encoded.len() as u64, timings)
}

/// Write `encoded` to `png_path`, returning the write milliseconds and error.
fn write_png_file(png_path: &std::path::Path, encoded: &[u8]) -> (f64, Option<String>) {
    let start = Instant::now();
    let error = std::fs::write(png_path, encoded)
        .err()
        .map(|error| error.to_string());
    (elapsed_ms(start), error)
}

/// fsync `png_path`, returning the sync milliseconds and error.
fn sync_png_file(png_path: &std::path::Path) -> (f64, Option<String>) {
    let start = Instant::now();
    let error = sync_file(png_path).err().map(|error| error.to_string());
    (elapsed_ms(start), error)
}

/// Convert a request's packed pixel words into the raw RGB/RGBA byte buffer
/// the PNG encoder consumes.
fn convert_pixels(request: &EvidenceRequest, pixel_count: usize) -> Vec<u8> {
    let bytes_per_pixel = match request.color {
        PngColor::Rgba => 4,
        PngColor::Rgb => 3,
    };
    let mut raw = Vec::with_capacity(pixel_count * bytes_per_pixel);
    for pixel in request.pixels.iter().take(pixel_count) {
        let red = ((pixel >> 16) & 0xff) as u8;
        let green = ((pixel >> 8) & 0xff) as u8;
        let blue = (pixel & 0xff) as u8;
        match request.color {
            PngColor::Rgba => raw.extend_from_slice(&[red, green, blue, u8::MAX]),
            PngColor::Rgb => raw.extend_from_slice(&[red, green, blue]),
        }
    }
    raw
}

/// PNG-encode `raw` into a fresh buffer, returning the bytes and the encode
/// error (if any).
fn encode_capture_png(request: &EvidenceRequest, raw: &[u8]) -> (Vec<u8>, Option<String>) {
    let mut encoded = Vec::new();
    let encode_error = {
        let mut encoder = png::Encoder::new(&mut encoded, request.width, request.height);
        encoder.set_color(match request.color {
            PngColor::Rgba => png::ColorType::Rgba,
            PngColor::Rgb => png::ColorType::Rgb,
        });
        encoder.set_depth(png::BitDepth::Eight);
        match encoder.write_header() {
            Ok(mut writer) => writer
                .write_image_data(raw)
                .err()
                .map(|error| error.to_string()),
            Err(error) => Some(error.to_string()),
        }
    };
    (encoded, encode_error)
}

/// Milliseconds elapsed since `start`.
fn elapsed_ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

/// Complete one capture: patch the receipt's error key on failure, write
/// and fsync the sidecar when present, then report. An empty `error` means
/// the PNG (and sidecar) are durable.
fn finish_with_sidecar(
    request: &EvidenceRequest,
    error: String,
    png_bytes: u64,
    timings: CaptureTimings,
) -> EvidenceOutcome {
    let CaptureTimings {
        convert_ms,
        encode_ms,
        write_ms,
        sync_ms,
    } = timings;
    let failed = !error.is_empty();
    if let Some(sidecar) = request.sidecar.as_ref() {
        // Sites whose historic receipts record the PNG error (bank core,
        // mage teller) still land their sidecar on failure, patched. Sites
        // that wrote nothing on an encode failure pass no patch and keep
        // that shape: no sidecar, just the error.
        if failed && sidecar.patch_error.is_none() {
            return EvidenceOutcome {
                width: request.width,
                height: request.height,
                png_bytes,
                convert_ms,
                encode_ms,
                write_ms,
                sync_ms,
                error: Some(error),
            };
        }
        let bytes = if let Some(patch) = sidecar.patch_error.as_ref().filter(|_| failed) {
            let mut receipt = sidecar.receipt.clone();
            patch(&mut receipt, &error);
            serde_json::to_vec_pretty(&receipt)
        } else {
            serde_json::to_vec_pretty(&sidecar.receipt)
        };
        let sidecar_error = match bytes {
            Ok(bytes) => write_and_sync_sidecar(&sidecar.path, bytes).err(),
            Err(error) => Some(std::io::Error::other(error)),
        };
        if let Some(sidecar_error) = sidecar_error {
            let detail = if failed {
                format!(
                    "{error} (sidecar {}: {sidecar_error})",
                    sidecar.path.display()
                )
            } else {
                format!("write {}: {sidecar_error}", sidecar.path.display())
            };
            return EvidenceOutcome {
                width: request.width,
                height: request.height,
                png_bytes,
                convert_ms,
                encode_ms,
                write_ms,
                sync_ms,
                error: Some(detail),
            };
        }
    }
    EvidenceOutcome {
        width: request.width,
        height: request.height,
        png_bytes,
        convert_ms,
        encode_ms,
        write_ms,
        sync_ms,
        error: if failed { Some(error) } else { None },
    }
}

/// Write `bytes` to the sidecar path and fsync it so the receipt is durable.
fn write_and_sync_sidecar(path: &std::path::Path, bytes: Vec<u8>) -> std::io::Result<()> {
    std::fs::write(path, bytes).and_then(|()| sync_file(path))
}
