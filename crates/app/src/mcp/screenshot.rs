//! Screenshot capture processing: the captured-frame types, the
//! region mapping/clamping, the in-memory crop/downscale/re-encode,
//! and the `screenshot` tool itself.

use std::io::Cursor;

use serde_json::{Map, Value, json};

use super::args::{check_allowed, defaulted_vm, optional_reference, optional_u64, required_u64};
use super::executor::Executor;
use super::{
    SCREENSHOT_DEFAULT_WIDTH, SCREENSHOT_MAX_WIDTH, SCREENSHOT_MIN_WIDTH, tool_error_result,
};

/// One captured screenshot: encoded bytes plus final and source
/// dimensions (they differ when the capture was cropped and/or
/// downscaled to `max_width`).
#[derive(Debug, Clone)]
pub(crate) struct Screenshot {
    pub(crate) bytes: Vec<u8>,
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Full guest frame before any crop.
    pub(crate) source_width: u32,
    pub(crate) source_height: u32,
    /// The crop actually applied, in source coordinates, when a
    /// `region` was requested.
    pub(crate) region: Option<Region>,
    pub(crate) format: ScreenshotFormat,
}

/// A screenshot region in rectangle form. Coordinates are u64 so
/// client-supplied values never overflow before clamping; after
/// mapping/clamping against a real frame every field fits the frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Region {
    pub(crate) x: u64,
    pub(crate) y: u64,
    pub(crate) width: u64,
    pub(crate) height: u64,
}

impl Region {
    pub(crate) fn to_json(self) -> Value {
        json!({
            "x": self.x,
            "y": self.y,
            "width": self.width,
            "height": self.height,
        })
    }
}

/// Screenshot wire format requested by the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScreenshotFormat {
    Png,
    Jpeg,
}

impl ScreenshotFormat {
    fn name(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
        }
    }

    fn mime_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
        }
    }

    fn image_format(self) -> image::ImageFormat {
        match self {
            Self::Png => image::ImageFormat::Png,
            Self::Jpeg => image::ImageFormat::Jpeg,
        }
    }
}

/// Ceiling division for non-negative values (`reference > 0` at every
/// call site): returns `ceil(numerator / denominator)`.
fn ceil_div(numerator: u128, denominator: u128) -> u128 {
    if denominator == 0 {
        return numerator;
    }
    numerator.div_ceil(denominator)
}

/// Maps a region expressed in reference pixels into source (captured
/// frame) coordinates, outward: the near edge floors and the far edge
/// ceils, so the mapped rectangle always covers the requested area in
/// source space. An axis without a reference passes through unchanged.
pub(crate) fn map_region_to_source(
    region: Region,
    ref_width: Option<u64>,
    ref_height: Option<u64>,
    source_width: u32,
    source_height: u32,
) -> Region {
    let map_axis = |start: u64, size: u64, reference: Option<u64>, source: u32| -> (u64, u64) {
        let Some(reference) = reference.filter(|reference| *reference > 0) else {
            return (start, size);
        };
        let source = u128::from(source);
        let reference = u128::from(reference);
        let near = u128::from(start) * source / reference;
        let far = ceil_div(u128::from(start.saturating_add(size)) * source, reference);
        let near_u64 = u64::try_from(near).unwrap_or(u64::MAX);
        let far_u64 = u64::try_from(far).unwrap_or(u64::MAX);
        (near_u64, far_u64.saturating_sub(near_u64))
    };
    let (x, width) = map_axis(region.x, region.width, ref_width, source_width);
    let (y, height) = map_axis(region.y, region.height, ref_height, source_height);
    Region {
        x,
        y,
        width,
        height,
    }
}

/// Intersects `region` with the `frame_width`×`frame_height` frame.
/// Returns `None` when the intersection is empty (the region lies
/// wholly outside the frame, or starts at/past the far edge).
pub(crate) fn clamp_region(region: Region, frame_width: u32, frame_height: u32) -> Option<Region> {
    let x0 = region.x.min(u64::from(frame_width));
    let y0 = region.y.min(u64::from(frame_height));
    let x1 = region
        .x
        .saturating_add(region.width)
        .min(u64::from(frame_width));
    let y1 = region
        .y
        .saturating_add(region.height)
        .min(u64::from(frame_height));
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(Region {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    })
}

/// Decodes a captured PNG, applies the requested region (mapped from
/// reference pixels when given, then clamped to the frame), downscales
/// the result to at most `max_width` px wide (Triangle, mirroring
/// `screen::downscale_to_preview`), and re-encodes it in `format`.
///
/// # Errors
///
/// Returns a decode/encode failure, or an error when the (mapped)
/// region's intersection with the frame is empty.
pub(crate) fn process_screenshot(
    bytes: &[u8],
    max_width: u32,
    region: Option<Region>,
    format: ScreenshotFormat,
    ref_width: Option<u64>,
    ref_height: Option<u64>,
) -> Result<Screenshot, String> {
    let decoded = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| format!("cannot decode screenshot: {error}"))?
        .decode()
        .map_err(|error| format!("cannot decode screenshot: {error}"))?;
    let source_width = decoded.width();
    let source_height = decoded.height();
    let rgba = decoded.to_rgba8();

    let (cropped, applied) = match region {
        None => (rgba, None),
        Some(requested) => {
            let mapped = map_region_to_source(
                requested,
                ref_width,
                ref_height,
                source_width,
                source_height,
            );
            let applied = clamp_region(mapped, source_width, source_height).ok_or_else(|| {
                format!(
                    "region {mapped:?} does not intersect the {}x{} frame",
                    source_width, source_height
                )
            })?;
            // The clamped rectangle fits inside the frame, so every
            // field fits u32 here.
            let (x, y, width, height) = (
                u32::try_from(applied.x).unwrap_or(u32::MAX),
                u32::try_from(applied.y).unwrap_or(u32::MAX),
                u32::try_from(applied.width).unwrap_or(u32::MAX),
                u32::try_from(applied.height).unwrap_or(u32::MAX),
            );
            let cropped = image::imageops::crop_imm(&rgba, x, y, width, height).to_image();
            (cropped, Some(applied))
        }
    };

    let (image, width, height) = if cropped.width() > max_width {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "cropped width > max_width here, so the scaled height is <= cropped height <= u32::MAX and non-negative"
        )]
        let scaled_height = ((f64::from(cropped.height()) * f64::from(max_width)
            / f64::from(cropped.width()))
        .round() as u32)
            .max(1);
        let resized = image::imageops::resize(
            &cropped,
            max_width,
            scaled_height,
            image::imageops::FilterType::Triangle,
        );
        (resized, max_width, scaled_height)
    } else {
        let (width, height) = (cropped.width(), cropped.height());
        (cropped, width, height)
    };

    let mut cursor = Cursor::new(Vec::new());
    // JPEG has no alpha channel; encode from RGB so the encoder never
    // sees a channel it would have to guess at.
    let dynamic = match format {
        ScreenshotFormat::Png => image::DynamicImage::ImageRgba8(image),
        ScreenshotFormat::Jpeg => {
            image::DynamicImage::ImageRgb8(image::DynamicImage::ImageRgba8(image).to_rgb8())
        }
    };
    dynamic
        .write_to(&mut cursor, format.image_format())
        .map_err(|error| format!("cannot encode screenshot {}: {error}", format.name()))?;
    Ok(Screenshot {
        bytes: cursor.into_inner(),
        width,
        height,
        source_width,
        source_height,
        region: applied,
        format,
    })
}

pub(crate) fn screenshot_tool(
    arguments: &Map<String, Value>,
    exec: &dyn Executor,
) -> Result<Value, String> {
    check_allowed(
        arguments,
        &[
            "vm",
            "max_width",
            "format",
            "region",
            "ref_width",
            "ref_height",
        ],
    )?;
    let vm = defaulted_vm(arguments)?;
    let max_width = match optional_u64(arguments, "max_width")? {
        None => SCREENSHOT_DEFAULT_WIDTH,
        Some(width) if (SCREENSHOT_MIN_WIDTH..=SCREENSHOT_MAX_WIDTH).contains(&width) => {
            u32::try_from(width).map_err(|_| String::from("max_width out of range"))?
        }
        Some(_) => {
            return Err(format!(
                "max_width must be in {SCREENSHOT_MIN_WIDTH}..={SCREENSHOT_MAX_WIDTH}"
            ));
        }
    };
    let format = optional_screenshot_format(arguments)?;
    let region = optional_region(arguments)?;
    let ref_width = optional_reference(arguments, "ref_width")?;
    let ref_height = optional_reference(arguments, "ref_height")?;
    let captured = match exec.capture_png(&vm).and_then(|bytes| {
        process_screenshot(
            bytes.as_slice(),
            max_width,
            region,
            format,
            ref_width,
            ref_height,
        )
    }) {
        Ok(shot) => shot,
        Err(message) => {
            return Ok(tool_error_result(
                &message,
                json!({ "error": message, "vm": vm }),
            ));
        }
    };
    Ok(json!({
        "content": [
            {
                "type": "image",
                "data": reims_guest_bridge::base64_encode(&captured.bytes),
                "mimeType": captured.format.mime_type(),
            },
            {
                "type": "text",
                "text": format!(
                    "{}x{} (source {}x{})",
                    captured.width, captured.height, captured.source_width, captured.source_height
                ),
            },
        ],
        "structuredContent": {
            "width": captured.width,
            "height": captured.height,
            "source_width": captured.source_width,
            "source_height": captured.source_height,
            "vm": vm,
            "format": captured.format.name(),
            "region": captured.region.map_or(Value::Null, Region::to_json),
        },
        "isError": false,
    }))
}

/// The optional screenshot `format`: absent/null is PNG; only the
/// strings `png`/`jpeg` are accepted (the advertised enum).
fn optional_screenshot_format(arguments: &Map<String, Value>) -> Result<ScreenshotFormat, String> {
    match arguments.get("format") {
        None | Some(Value::Null) => Ok(ScreenshotFormat::Png),
        Some(value) => match value.as_str() {
            Some("png") => Ok(ScreenshotFormat::Png),
            Some("jpeg") => Ok(ScreenshotFormat::Jpeg),
            Some(other) => Err(format!("format must be png or jpeg, got {other:?}")),
            None => Err(String::from("format must be a string: png or jpeg")),
        },
    }
}

/// The optional screenshot `region`: absent/null is no crop; a present
/// region must be an object with exactly the integer fields
/// `x`/`y`/`width`/`height`, width/height positive. Floats, negatives
/// and unknown keys are -32602 (via the strict integer readers).
fn optional_region(arguments: &Map<String, Value>) -> Result<Option<Region>, String> {
    match arguments.get("region") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(region)) => {
            check_allowed(region, &["x", "y", "width", "height"])?;
            let width = required_u64(region, "width")?;
            let height = required_u64(region, "height")?;
            if width == 0 || height == 0 {
                return Err(String::from("region width and height must be positive"));
            }
            Ok(Some(Region {
                x: required_u64(region, "x")?,
                y: required_u64(region, "y")?,
                width,
                height,
            }))
        }
        Some(_) => Err(String::from(
            "region must be an object with x, y, width, height",
        )),
    }
}
