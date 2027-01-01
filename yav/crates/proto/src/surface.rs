//! Surface metadata for guest capture streams.
//!
//! A guest captures frames as BGRA pixel buffers backed by IOSurface and
//! reports their metadata here. This contract intentionally defines no guest
//! H.264/HEVC encoder or codec negotiation: the guest never encodes video
//! for this protocol.

use serde::{Deserialize, Serialize};

use crate::ProtocolError;

/// Bytes per pixel for [`PixelFormat::Bgra8`].
pub const BYTES_PER_PIXEL: u32 = 4;

/// Largest accepted width or height of a captured surface, in pixels.
pub const MAX_SURFACE_DIMENSION: u32 = 16_384;

/// Pixel layout of captured surface buffers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PixelFormat {
    /// 8 bits per channel in blue-green-red-alpha order.
    Bgra8,
}

/// Backing store for captured surface pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceStorage {
    /// Shared IOSurface-backed buffer.
    Iosurface,
}

/// Metadata for one captured BGRA/IOSurface frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceDescriptor {
    /// Identifier of the surface buffer.
    pub surface_id: u64,
    /// Frame width in pixels, `1..=MAX_SURFACE_DIMENSION`.
    pub width: u32,
    /// Frame height in pixels, `1..=MAX_SURFACE_DIMENSION`.
    pub height: u32,
    /// Row stride in bytes, at least `width * BYTES_PER_PIXEL`.
    pub stride_bytes: u32,
    /// Pixel layout; [`PixelFormat::Bgra8`] today.
    pub pixel_format: PixelFormat,
    /// Backing store; [`SurfaceStorage::Iosurface`] today.
    pub storage: SurfaceStorage,
    /// Frame counter on the surface.
    pub frame_id: u64,
}

/// Rejects a surface or clipboard dimension outside `1..max`.
pub(crate) fn validate_dimension(
    field: &'static str,
    value: u32,
    max: u32,
) -> Result<(), ProtocolError> {
    if value == 0 || value > max {
        Err(ProtocolError::FieldOutOfRange {
            field,
            value: u64::from(value),
            min: 1,
            max: u64::from(max),
        })
    } else {
        Ok(())
    }
}

impl SurfaceDescriptor {
    /// Creates a tightly packed BGRA/IOSurface descriptor.
    ///
    /// The stride is derived as `width * BYTES_PER_PIXEL` and the dimensions
    /// are validated against [`MAX_SURFACE_DIMENSION`].
    pub fn new(
        surface_id: u64,
        width: u32,
        height: u32,
        frame_id: u64,
    ) -> Result<Self, ProtocolError> {
        validate_dimension("width", width, MAX_SURFACE_DIMENSION)?;
        validate_dimension("height", height, MAX_SURFACE_DIMENSION)?;
        let stride_bytes = width * BYTES_PER_PIXEL;
        Ok(Self {
            surface_id,
            width,
            height,
            stride_bytes,
            pixel_format: PixelFormat::Bgra8,
            storage: SurfaceStorage::Iosurface,
            frame_id,
        })
    }

    /// Validates dimensions and that the row stride covers one full row.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_dimension("width", self.width, MAX_SURFACE_DIMENSION)?;
        validate_dimension("height", self.height, MAX_SURFACE_DIMENSION)?;
        let minimum = self.width * BYTES_PER_PIXEL;
        if self.stride_bytes < minimum {
            Err(ProtocolError::FieldOutOfRange {
                field: "stride_bytes",
                value: u64::from(self.stride_bytes),
                min: u64::from(minimum),
                max: u64::from(u32::MAX),
            })
        } else {
            Ok(())
        }
    }
}

/// Request to resize an existing surface's capture stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceResize {
    /// Identifier of the surface to resize.
    pub surface_id: u64,
    /// Requested width in pixels.
    pub width: u32,
    /// Requested height in pixels.
    pub height: u32,
}

impl SurfaceResize {
    /// Creates a resize request after validating the dimensions.
    pub fn new(surface_id: u64, width: u32, height: u32) -> Result<Self, ProtocolError> {
        let resize = Self {
            surface_id,
            width,
            height,
        };
        resize.validate()?;
        Ok(resize)
    }

    /// Validates the requested dimensions against [`MAX_SURFACE_DIMENSION`].
    pub fn validate(&self) -> Result<(), ProtocolError> {
        validate_dimension("width", self.width, MAX_SURFACE_DIMENSION)?;
        validate_dimension("height", self.height, MAX_SURFACE_DIMENSION)?;
        Ok(())
    }
}

/// Notification that the host released a surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceRelease {
    /// Identifier of the released surface.
    pub surface_id: u64,
}

/// Surface contract messages, tagged by `op`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SurfaceMessage {
    /// Metadata for a captured BGRA/IOSurface frame.
    Frame(SurfaceDescriptor),
    /// Requests a new capture size for a surface.
    Resize(SurfaceResize),
    /// Releases a surface once the host no longer consumes it.
    Release(SurfaceRelease),
}

impl SurfaceMessage {
    /// Validates the nested message payload.
    pub fn validate(&self) -> Result<(), ProtocolError> {
        match self {
            Self::Frame(message) => message.validate(),
            Self::Resize(message) => message.validate(),
            Self::Release(_) => Ok(()),
        }
    }
}
