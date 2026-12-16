//! RGBA frame capture: parent-directory setup, request validation against the
//! readback permit, PNG encode+write and the fsync that makes the file durable.
//! Split from the writer root so the RGB/RGBA encode paths stay focused; the
//! background [`super::worker_loop`] hands one [`super::RgbaEvidenceRequest`]
//! here and records the returned [`super::EvidenceOutcome`].

use super::{sync_file, EvidenceOutcome, RgbaEvidenceRequest};
use client_adapter::render::backend::ReadbackPermit;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::time::Instant;

struct RgbaPngResult {
    png_bytes: u64,
    encode_ms: f64,
    write_ms: f64,
    sync_ms: f64,
    error: Option<String>,
    remove_partial: bool,
}

impl Default for RgbaPngResult {
    fn default() -> Self {
        Self {
            png_bytes: 0,
            encode_ms: 0.0,
            write_ms: 0.0,
            sync_ms: 0.0,
            error: None,
            remove_partial: false,
        }
    }
}

/// A failed PNG stage recorded with the timings accumulated so far; the caller
/// decides whether the partial file must be removed.
fn rgba_png_error(
    timings: (f64, f64, f64),
    stage: &str,
    path: &std::path::Path,
    error: std::io::Error,
    remove_partial: bool,
) -> RgbaPngResult {
    let (encode_ms, write_ms, sync_ms) = timings;
    RgbaPngResult {
        encode_ms,
        write_ms,
        sync_ms,
        error: Some(format!("{stage} {}: {error}", path.display())),
        remove_partial,
        ..RgbaPngResult::default()
    }
}

/// PNG-encode `rgba` into `buffered`, returning the encode error (if any) and
/// the elapsed encode milliseconds.
fn encode_rgba_frame(
    buffered: &mut BufWriter<std::fs::File>,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> (Option<String>, f64) {
    let encode_start = Instant::now();
    let mut encoder = png::Encoder::new(&mut *buffered, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let error = match encoder.write_header() {
        Ok(mut writer) => writer
            .write_image_data(rgba)
            .err()
            .map(|error| error.to_string()),
        Err(error) => Some(error.to_string()),
    };
    let encode_ms = encode_start.elapsed().as_secs_f64() * 1000.0;
    (error, encode_ms)
}

/// The exact byte count a `{width}x{height}` RGBA frame must carry, or `None`
/// when the dimensions cannot describe a non-empty frame.
fn expected_frame_bytes(width: u32, height: u32) -> Option<usize> {
    let width = usize::try_from(width).ok()?;
    let height = usize::try_from(height).ok()?;
    let pixels = width.checked_mul(height)?;
    let bytes = pixels.checked_mul(4)?;
    (bytes > 0).then_some(bytes)
}

fn create_rgba_parent_dirs(
    id: u64,
    png_path: &std::path::Path,
    sidecar_path: &std::path::Path,
) -> Option<String> {
    let png_parent = png_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    let sidecar_parent = sidecar_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    let mut error = None;
    if let Some(parent) = png_parent {
        if let Err(dir_error) = std::fs::create_dir_all(parent) {
            error = Some(format!(
                "id={id}: create directory {}: {dir_error}",
                parent.display()
            ));
        }
    }
    if sidecar_parent != png_parent {
        if let Some(parent) = sidecar_parent {
            if let Err(dir_error) = std::fs::create_dir_all(parent) {
                let detail = format!(
                    "id={id}: create directory {}: {dir_error}",
                    parent.display()
                );
                error = Some(match error {
                    Some(png_error) => format!("{png_error} ({detail})"),
                    None => detail,
                });
            }
        }
    }
    error
}

pub(super) fn write_rgba_capture(
    id: u64,
    request: RgbaEvidenceRequest,
) -> (EvidenceOutcome, PathBuf, ReadbackPermit) {
    let png_path = request.png_path;
    let sidecar_path = request.sidecar_path;
    let width = request.width;
    let height = request.height;
    let rgba = request.rgba;
    let snapshot_json = request.snapshot_json;
    #[cfg(feature = "render-diagnostics")]
    let diagnostic_label = request.diagnostic_label;
    #[cfg(feature = "render-diagnostics")]
    let pixel_roi = request.pixel_roi;
    let readback_permit = request.readback_permit;
    let mut error = create_rgba_parent_dirs(id, &png_path, &sidecar_path);
    if error.is_none() {
        error = validate_rgba_request(id, width, height, &rgba, &readback_permit);
    }
    let mut png_write = RgbaPngResult::default();
    if error.is_none() {
        png_write = write_rgba_png(&png_path, width, height, &rgba);
        if let Some(png_error) = png_write.error.take() {
            if png_write.remove_partial {
                let _ = std::fs::remove_file(&png_path);
            }
            error = Some(format!("id={id}: {png_error}"));
        }
    }
    if let Err(sidecar_error) = std::fs::write(&sidecar_path, snapshot_json.as_bytes())
        .and_then(|()| sync_file(&sidecar_path))
    {
        let detail = format!("id={id}: write {}: {sidecar_error}", sidecar_path.display());
        error = Some(match error {
            Some(png_error) => format!("{png_error} ({detail})"),
            None => detail,
        });
    }
    #[cfg(feature = "render-diagnostics")]
    if error.is_none() {
        client_adapter::render::diagnostics::dump_png_slot(
            &rgba,
            width as i32,
            height as i32,
            &diagnostic_label,
            true,
            pixel_roi.as_ref(),
        );
    }
    #[cfg(feature = "render-diagnostics")]
    drop(pixel_roi);
    #[cfg(feature = "render-diagnostics")]
    drop(diagnostic_label);
    drop(rgba);
    drop(snapshot_json);
    (
        EvidenceOutcome {
            width,
            height,
            png_bytes: png_write.png_bytes,
            convert_ms: 0.0,
            encode_ms: png_write.encode_ms,
            write_ms: png_write.write_ms,
            sync_ms: png_write.sync_ms,
            error,
        },
        png_path,
        readback_permit,
    )
}

fn validate_rgba_request(
    id: u64,
    width: u32,
    height: u32,
    rgba: &[u8],
    permit: &ReadbackPermit,
) -> Option<String> {
    let Some(expected_bytes) = expected_frame_bytes(width, height) else {
        return Some(format!(
            "id={id}: RGBA frame has invalid dimensions/data: {width}x{height}, {} bytes",
            rgba.len()
        ));
    };
    let geometry = permit.geometry();
    if geometry.width() != width || geometry.height() != height {
        return Some(format!(
            "id={id}: RGBA frame dimensions {width}x{height} do not match readback permit {}x{}",
            geometry.width(),
            geometry.height()
        ));
    }
    if permit.raw_bytes() != expected_bytes {
        return Some(format!(
            "id={id}: RGBA frame byte count {expected_bytes} does not match readback permit {}",
            permit.raw_bytes()
        ));
    }
    if rgba.len() != expected_bytes {
        return Some(format!(
            "id={id}: RGBA frame has invalid byte count: {}x{height} requires {expected_bytes} bytes, got {}",
            width,
            rgba.len()
        ));
    }
    None
}

fn write_rgba_png(path: &std::path::Path, width: u32, height: u32, rgba: &[u8]) -> RgbaPngResult {
    let file = match std::fs::File::create(path) {
        Ok(file) => file,
        Err(error) => {
            return rgba_png_error((0.0, 0.0, 0.0), "write", path, error, false);
        }
    };
    let mut buffered = BufWriter::new(file);
    let (encode_error, encode_ms) = encode_rgba_frame(&mut buffered, width, height, rgba);
    if let Some(error) = encode_error {
        return RgbaPngResult {
            encode_ms,
            error: Some(format!("encode {}: {error}", path.display())),
            remove_partial: true,
            ..RgbaPngResult::default()
        };
    }
    let write_start = Instant::now();
    if let Err(error) = buffered.flush() {
        let write_ms = write_start.elapsed().as_secs_f64() * 1000.0;
        return rgba_png_error((encode_ms, write_ms, 0.0), "write", path, error, true);
    }
    let write_ms = write_start.elapsed().as_secs_f64() * 1000.0;
    let png_bytes = match buffered.get_ref().metadata() {
        Ok(metadata) => metadata.len(),
        Err(error) => {
            return rgba_png_error((encode_ms, write_ms, 0.0), "write", path, error, true);
        }
    };
    drop(buffered);
    let sync_start = Instant::now();
    if let Err(error) = sync_file(path) {
        let sync_ms = sync_start.elapsed().as_secs_f64() * 1000.0;
        return rgba_png_error((encode_ms, write_ms, sync_ms), "fsync", path, error, false);
    }
    RgbaPngResult {
        png_bytes,
        encode_ms,
        write_ms,
        sync_ms: sync_start.elapsed().as_secs_f64() * 1000.0,
        ..RgbaPngResult::default()
    }
}
