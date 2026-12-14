//! Rasterizes a brand SVG into a PNG and wraps a square image into a Windows
//! ICO.
//!
//! The ICO stores every frame below 256 pixels as an uncompressed 32-bit DIB
//! and only the 256×256 frame as PNG. Windows shell surfaces — the taskbar,
//! the small title-bar icon, Explorer's list view — read the DIB frames
//! reliably and composite PNG frames onto white, which is what makes a pinned
//! shortcut look shrunken.
//!
//! The input may be an SVG (rendered with resvg) or a PNG (used as-is).
//! Development tool for regenerating the launcher's assets:
//!
//! ```text
//! cargo run -p reims-studio --example render_logo -- \
//!   crates/app/assets/reims-studio.svg \
//!   crates/app/assets/reims-studio.png \
//!   crates/app/assets/reims-studio.ico
//! ```

#![expect(clippy::expect_used, reason = "standalone asset generator")]

use std::io::Cursor;
use std::path::{Path, PathBuf};

/// Frame sizes stored in the ICO: DIB below 256, PNG at 256.
const ICO_SIZES: [u32; 5] = [16, 32, 48, 64, 256];

/// Size of the standalone PNG the launcher embeds for its window icon.
/// 256 pixels is the ceiling worth embedding: Windows scales it down for the
/// title bar and the taskbar, and a bigger source only costs memory.
const PNG_SIZE: u32 = 256;

fn main() {
    let mut args = std::env::args_os().skip(1);
    let input = PathBuf::from(args.next().expect("input svg or png"));
    let png_path = PathBuf::from(args.next().expect("output png"));
    let ico_path = args.next().map(PathBuf::from);

    let data = std::fs::read(&input).expect("read input");
    let is_svg = input
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"));

    if is_svg {
        let tree = usvg::Tree::from_data(
            &data,
            &usvg::Options::default(),
            &usvg::Resolvers::default(),
        )
        .expect("parse svg");
        let rgba = render_tree(&tree, PNG_SIZE, PNG_SIZE);
        save_png(&png_path, &rgba, PNG_SIZE, PNG_SIZE);

        if let Some(ico) = ico_path.as_deref() {
            // Every frame comes straight from the vector art, so the small
            // sizes stay crisp instead of being downscaled from one bitmap.
            let frames: Vec<(u32, Vec<u8>)> = ICO_SIZES
                .iter()
                .map(|&frame| (frame, render_tree(&tree, frame, frame)))
                .collect();
            write_ico(ico, &frames);
        }
    } else {
        let decoded = image::load_from_memory_with_format(&data, image::ImageFormat::Png)
            .expect("decode png");
        let rgba = decoded.to_rgba8();
        let (width, height) = rgba.dimensions();

        save_png(&png_path, rgba.as_raw(), width, height);

        if let Some(ico) = ico_path.as_deref() {
            let frames: Vec<(u32, Vec<u8>)> = ICO_SIZES
                .iter()
                .map(|&frame| (frame, scale_box(&rgba, frame)))
                .collect();
            write_ico(ico, &frames);
        }
    }
}

/// Renders the tree at an explicit pixel size with an anti-aliased transform.
fn render_tree(tree: &usvg::Tree, width: u32, height: u32) -> Vec<u8> {
    let size = tree.size();
    #[expect(
        clippy::cast_precision_loss,
        reason = "every caller passes PNG_SIZE or an ICO_SIZES frame (<= 256), exact in f32"
    )]
    let scale_x = width as f32 / size.width();
    #[expect(
        clippy::cast_precision_loss,
        reason = "every caller passes PNG_SIZE or an ICO_SIZES frame (<= 256), exact in f32"
    )]
    let scale_y = height as f32 / size.height();
    let transform = resvg::tiny_skia::Transform::from_scale(scale_x, scale_y);

    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height).expect("pixmap");
    let mut target = pixmap.as_mut();
    resvg::render(tree, transform, &mut target);

    pixmap
        .pixels()
        .iter()
        .flat_map(|color| {
            let color = color.demultiply();
            [color.red(), color.green(), color.blue(), color.alpha()]
        })
        .collect()
}

/// Area-average downscale; nearest-neighbour drops detail at 16 pixels.
fn scale_box(source: &image::RgbaImage, size: u32) -> Vec<u8> {
    let (source_width, source_height) = source.dimensions();
    let mut out = vec![0u8; (size * size * 4) as usize];
    for y in 0..size {
        let y0 = y * source_height / size;
        let y1 = ((y + 1) * source_height / size)
            .max(y0 + 1)
            .min(source_height);
        for x in 0..size {
            let x0 = x * source_width / size;
            let x1 = ((x + 1) * source_width / size)
                .max(x0 + 1)
                .min(source_width);
            let mut sum = [0u32; 4];
            let mut count = 0u32;
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let pixel = source.get_pixel(sx, sy).0;
                    for channel in 0..4 {
                        sum[channel] += u32::from(pixel[channel]);
                    }
                    count += 1;
                }
            }
            let offset = ((y * size + x) * 4) as usize;
            for channel in 0..4 {
                out[offset + channel] =
                    u8::try_from(sum[channel] / count.max(1)).unwrap_or(u8::MAX);
            }
        }
    }
    out
}

/// Writes a PNG from raw RGBA.
fn save_png(path: &Path, rgba: &[u8], width: u32, height: u32) {
    let image = image::RgbaImage::from_raw(width, height, rgba.to_vec()).expect("rgba image");
    image.save(path).expect("save png");
}

/// Encodes a 32-bit BGRA DIB with an AND mask — the frame layout every
/// Windows shell surface expects below 256 pixels.
fn dib_entry(rgba: &[u8], size: u32) -> Vec<u8> {
    let mut xor = Vec::with_capacity((size * size * 4) as usize);
    for y in (0..size).rev() {
        // DIB rows are stored bottom-up.
        for x in 0..size {
            let index = ((y * size + x) * 4) as usize;
            xor.extend_from_slice(&[
                rgba[index + 2],
                rgba[index + 1],
                rgba[index],
                rgba[index + 3],
            ]);
        }
    }
    let mask_stride = (size as usize).div_ceil(32) * 4;

    let mut out = Vec::with_capacity(40 + xor.len() + mask_stride * size as usize);
    out.extend_from_slice(&40u32.to_le_bytes()); // biSize
    out.extend_from_slice(&i32::try_from(size).unwrap_or(i32::MAX).to_le_bytes()); // biWidth
    // biHeight: XOR + AND
    out.extend_from_slice(&i32::try_from(size * 2).unwrap_or(i32::MAX).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    out.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    out.extend_from_slice(&0u32.to_le_bytes()); // biCompression: BI_RGB
    // biSizeImage
    out.extend_from_slice(&u32::try_from(xor.len()).unwrap_or(u32::MAX).to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes()); // x pixels per meter
    out.extend_from_slice(&0i32.to_le_bytes()); // y pixels per meter
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant
    out.extend_from_slice(&xor);
    // The AND mask stays empty: the alpha channel carries the transparency.
    out.extend_from_slice(&vec![0u8; mask_stride * size as usize]);
    out
}

/// Writes the ICO: DIB frames below 256, PNG at 256.
fn write_ico(path: &Path, frames: &[(u32, Vec<u8>)]) {
    let mut blobs = Vec::with_capacity(frames.len());
    for (size, rgba) in frames {
        let blob = if *size >= 256 {
            let image = image::RgbaImage::from_raw(*size, *size, rgba.clone()).expect("rgba image");
            let mut bytes = Cursor::new(Vec::new());
            image
                .write_to(&mut bytes, image::ImageFormat::Png)
                .expect("encode png");
            bytes.into_inner()
        } else {
            dib_entry(rgba, *size)
        };
        blobs.push((*size, blob));
    }

    let payload: usize = blobs.iter().map(|(_, blob)| blob.len()).sum();
    let mut out = Vec::with_capacity(6 + 16 * blobs.len() + payload);
    // ICONDIR: reserved(0), type=1 (icon), count.
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&u16::try_from(blobs.len()).unwrap_or(u16::MAX).to_le_bytes());

    let mut offset = u32::try_from(6 + 16 * blobs.len()).unwrap_or(u32::MAX);
    for (size, blob) in &blobs {
        // A width or height of zero means 256 pixels.
        let dimension = if *size >= 256 {
            0
        } else {
            u8::try_from(*size).unwrap_or(0)
        };
        out.push(dimension);
        out.push(dimension);
        out.push(0); // color count
        out.push(0); // reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bit count
        // bytes in resource
        out.extend_from_slice(&u32::try_from(blob.len()).unwrap_or(u32::MAX).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes()); // image offset
        offset += u32::try_from(blob.len()).unwrap_or(u32::MAX);
    }
    for (_, blob) in &blobs {
        out.extend_from_slice(blob);
    }
    std::fs::write(path, out).expect("write ico");
}
