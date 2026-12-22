//! Conversions between the clipboard's bitmap format, PNG files and preview pixels.
//!
//! Previews are scaled down row by row while decoding, so showing a 4K screenshot
//! never needs the whole picture in memory.

use std::io::{BufRead, Cursor, Seek};

/// Copies above this many pixels are ignored rather than stored.
pub const MAX_PIXELS: u64 = 64 * 1024 * 1024;
const FILE_HEADER_FREE_MIN: usize = 40;

/// Straight-alpha RGBA pixels, rows top first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

/// Pixel size of a PNG, read from its header.
///
/// # Errors
/// Returns an error when the bytes are not a PNG of a supported size.
pub fn png_size(png: &[u8]) -> Result<(u32, u32), String> {
    let reader = png::Decoder::new(Cursor::new(png)).read_info().map_err(|e| e.to_string())?;
    let (width, height) = reader.info().size();
    check_size(width, height)?;
    Ok((width, height))
}

/// Convert a clipboard `CF_DIB` block (24 or 32 bits per pixel) to PNG.
///
/// # Errors
/// Returns an error for other bitmap layouts and truncated data.
pub fn dib_to_png(dib: &[u8]) -> Result<(Vec<u8>, (u32, u32)), String> {
    let header = usize::try_from(read_u32(dib, 0)?).map_err(|e| e.to_string())?;
    if header < FILE_HEADER_FREE_MIN {
        return Err("Unsupported bitmap header".to_owned());
    }
    let width = read_u32(dib, 4)?;
    let signed_height = read_u32(dib, 8)?.cast_signed();
    let height = signed_height.unsigned_abs();
    let bits = read_u32(dib, 12)? >> 16;
    let compression = read_u32(dib, 16)?;
    let palette = usize::try_from(read_u32(dib, 32)?).map_err(|e| e.to_string())?;
    check_size(width, height)?;

    // BI_RGB, or BI_BITFIELDS with the usual BGRA masks.
    let mut offset = header + palette * 4;
    if compression == 3 {
        let masks = [read_u32(dib, 40)?, read_u32(dib, 44)?, read_u32(dib, 48)?];
        if bits != 32 || masks != [0x00ff_0000, 0x0000_ff00, 0x0000_00ff] {
            return Err("Unsupported bitmap channel order".to_owned());
        }
        if header == FILE_HEADER_FREE_MIN {
            offset += 12;
        }
    } else if compression != 0 {
        return Err("Unsupported bitmap compression".to_owned());
    }
    let bytes_per_pixel = match bits {
        24 => 3,
        32 => 4,
        _ => return Err(format!("Unsupported bitmap depth: {bits}")),
    };

    let (columns, rows) = (as_usize(width), as_usize(height));
    let stride = (columns * bytes_per_pixel).next_multiple_of(4);
    let data = dib
        .get(offset..offset + stride * rows)
        .ok_or_else(|| "Clipboard bitmap is truncated".to_owned())?;

    // Most applications leave the fourth byte at zero; only trust it when some pixel uses it.
    let has_alpha = bits == 32 && data.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 0);
    let mut output = Vec::new();
    let mut encoder = png::Encoder::new(&mut output, width, height);
    encoder.set_color(if has_alpha { png::ColorType::Rgba } else { png::ColorType::Rgb });
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    let mut stream = writer.stream_writer().map_err(|e| e.to_string())?;
    let mut line = Vec::with_capacity(columns * 4);
    for row in 0..rows {
        let source = if signed_height < 0 { row } else { rows - 1 - row };
        line.clear();
        let bytes =
            data.get(source * stride..).and_then(|rest| rest.get(..columns * bytes_per_pixel));
        for pixel in bytes.unwrap_or_default().chunks_exact(bytes_per_pixel) {
            let [blue, green, red, alpha @ ..] = pixel else { continue };
            line.extend_from_slice(&[*red, *green, *blue]);
            if has_alpha {
                line.extend_from_slice(alpha);
            }
        }
        std::io::Write::write_all(&mut stream, &line).map_err(|e| e.to_string())?;
    }
    stream.finish().map_err(|e| e.to_string())?;
    writer.finish().map_err(|e| e.to_string())?;
    Ok((output, (width, height)))
}

/// Convert a PNG to a bottom-up 32-bit `CF_DIB` block for applications without PNG paste.
///
/// # Errors
/// Returns an error when the PNG cannot be decoded.
pub fn png_to_dib(png: &[u8]) -> Result<Vec<u8>, String> {
    let image = decode_scaled(Cursor::new(png), (u32::MAX, u32::MAX))?;
    let image_bytes = u32::try_from(image.pixels.len()).map_err(|e| e.to_string())?;
    let mut dib = Vec::with_capacity(FILE_HEADER_FREE_MIN + image.pixels.len());
    for field in [40, image.width, image.height, (32 << 16) | 1, 0, image_bytes, 0, 0, 0, 0] {
        dib.extend_from_slice(&u32::to_le_bytes(field));
    }
    for row in image.pixels.chunks_exact(as_usize(image.width) * 4).rev() {
        for pixel in row.as_chunks::<4>().0 {
            // Plain bitmaps have no alpha, so transparent areas are flattened onto white.
            let flat = |channel: u8| blend_on_white(channel, pixel[3]);
            dib.extend_from_slice(&[flat(pixel[2]), flat(pixel[1]), flat(pixel[0]), 255]);
        }
    }
    Ok(dib)
}

/// Decode a PNG, averaging blocks of pixels so the result fits in `bounds`.
///
/// # Errors
/// Returns an error when the PNG cannot be decoded or is too large.
pub fn decode_scaled(source: impl BufRead + Seek, bounds: (u32, u32)) -> Result<RgbaImage, String> {
    let mut decoder = png::Decoder::new(source);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
    let (width, height) = reader.info().size();
    check_size(width, height)?;
    let channels = reader.output_color_type().0.samples();
    let factor = width.div_ceil(bounds.0.max(1)).max(height.div_ceil(bounds.1.max(1))).max(1);

    let mut scaler = Scaler::new(width, height, factor, channels);
    if reader.info().interlaced {
        let size = reader.output_buffer_size().ok_or("Image is too large")?;
        let mut frame = vec![0; size];
        reader.next_frame(&mut frame).map_err(|e| e.to_string())?;
        for row in frame.chunks_exact(as_usize(width) * channels) {
            scaler.push(row);
        }
    } else {
        while let Some(row) = reader.next_row().map_err(|e| e.to_string())? {
            scaler.push(row.data());
        }
    }
    Ok(scaler.finish())
}

/// Averages `factor` by `factor` blocks, one source row at a time.
struct Scaler {
    image: RgbaImage,
    factor: usize,
    channels: usize,
    sums: Vec<[u64; 4]>,
    rows: u32,
    columns: usize,
}

impl Scaler {
    fn new(width: u32, height: u32, factor: u32, channels: usize) -> Self {
        let (out_width, out_height) = (width.div_ceil(factor), height.div_ceil(factor));
        Self {
            image: RgbaImage {
                width: out_width,
                height: out_height,
                pixels: Vec::with_capacity(as_usize(out_width) * as_usize(out_height) * 4),
            },
            factor: as_usize(factor),
            channels,
            sums: vec![[0; 4]; as_usize(out_width)],
            rows: 0,
            columns: as_usize(width),
        }
    }

    fn push(&mut self, row: &[u8]) {
        let blocks = row.chunks(self.channels * self.factor);
        for (sum, block) in self.sums.iter_mut().zip(blocks) {
            for pixel in block.chunks_exact(self.channels) {
                let [r, g, b, a] = match *pixel {
                    [gray] => [gray, gray, gray, 255],
                    [gray, alpha] => [gray, gray, gray, alpha],
                    [r, g, b] => [r, g, b, 255],
                    [r, g, b, a] => [r, g, b, a],
                    _ => [0; 4],
                };
                // Weight by alpha so transparent pixels do not darken edges.
                sum[0] += u64::from(r) * u64::from(a);
                sum[1] += u64::from(g) * u64::from(a);
                sum[2] += u64::from(b) * u64::from(a);
                sum[3] += u64::from(a);
            }
        }
        self.rows += 1;
        if as_usize(self.rows) == self.factor {
            self.flush();
        }
    }

    fn flush(&mut self) {
        for (index, sum) in self.sums.iter_mut().enumerate() {
            let columns = self.factor.min(self.columns - index * self.factor);
            let count = u64::try_from(columns).unwrap_or(1) * u64::from(self.rows);
            let alpha = sum[3];
            let channel = |total: u64| (total + alpha / 2).checked_div(alpha).map_or(0, low_byte);
            self.image.pixels.extend_from_slice(&[
                channel(sum[0]),
                channel(sum[1]),
                channel(sum[2]),
                low_byte((alpha + count / 2) / count),
            ]);
            *sum = [0; 4];
        }
        self.rows = 0;
    }

    fn finish(mut self) -> RgbaImage {
        if self.rows > 0 {
            self.flush();
        }
        let size = as_usize(self.image.width) * as_usize(self.image.height) * 4;
        self.image.pixels.resize(size, 0);
        self.image
    }
}

fn blend_on_white(channel: u8, alpha: u8) -> u8 {
    let (channel, alpha) = (u64::from(channel), u64::from(alpha));
    low_byte((channel * alpha + 255 * (255 - alpha) + 127) / 255)
}

fn low_byte(value: u64) -> u8 {
    u8::try_from(value).unwrap_or(u8::MAX)
}

fn check_size(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(format!("Unsupported image size: {width}x{height}"));
    }
    Ok(())
}

fn as_usize(value: u32) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32, String> {
    bytes
        .get(offset..offset + 4)
        .and_then(|slice| <[u8; 4]>::try_from(slice).ok())
        .map(u32::from_le_bytes)
        .ok_or_else(|| "Clipboard bitmap header is truncated".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dib(width: u32, height: i32, bits: u32, data: &[u8]) -> Vec<u8> {
        let mut dib = Vec::new();
        for field in [40, width, height.cast_unsigned(), (bits << 16) | 1, 0, 0, 0, 0, 0, 0] {
            dib.extend_from_slice(&u32::to_le_bytes(field));
        }
        dib.extend_from_slice(data);
        dib
    }

    fn decode(png: &[u8]) -> Result<RgbaImage, String> {
        decode_scaled(Cursor::new(png), (u32::MAX, u32::MAX))
    }

    #[test]
    fn bottom_up_24_bit_bitmaps_keep_rows_and_channels() -> Result<(), String> {
        // Two rows of one pixel, each padded to four bytes: blue below, red above.
        let (png, size) = dib_to_png(&dib(1, 2, 24, &[255, 0, 0, 0, 0, 0, 255, 0]))?;
        assert_eq!(size, (1, 2));
        assert_eq!(png_size(&png)?, (1, 2));
        assert_eq!(decode(&png)?.pixels, vec![255, 0, 0, 255, 0, 0, 255, 255]);
        Ok(())
    }

    #[test]
    fn unused_alpha_bytes_mean_opaque() -> Result<(), String> {
        let (opaque, _) = dib_to_png(&dib(1, -1, 32, &[1, 2, 3, 0]))?;
        assert_eq!(decode(&opaque)?.pixels, vec![3, 2, 1, 255]);
        let (clear, _) = dib_to_png(&dib(1, -1, 32, &[1, 2, 3, 128]))?;
        assert_eq!(decode(&clear)?.pixels, vec![3, 2, 1, 128]);
        Ok(())
    }

    #[test]
    fn png_and_bitmap_round_trip() -> Result<(), String> {
        let pixels: Vec<u8> = (0..3 * 5 * 4_u8).map(|i| if i % 4 == 3 { 255 } else { i }).collect();
        let (png, size) = dib_to_png(&dib(3, 5, 32, &pixels))?;
        assert_eq!(dib_to_png(&png_to_dib(&png)?)?.1, size);
        assert_eq!(&png_to_dib(&png)?[40..], &pixels[..]);
        Ok(())
    }

    #[test]
    fn previews_are_averaged_down_to_the_bounds() -> Result<(), String> {
        // Five columns by three rows; halves become 3x2 with partial blocks at the edges.
        let row: Vec<u8> =
            [0_u8, 200, 100, 100, 50].iter().flat_map(|v| [*v, *v, *v, 255]).collect();
        let (png, _) = dib_to_png(&dib(5, -3, 32, &row.repeat(3)))?;
        let image = decode_scaled(Cursor::new(&png), (3, 100))?;
        assert_eq!((image.width, image.height), (3, 2));
        let reds: Vec<u8> = image.pixels.as_chunks::<4>().0.iter().map(|pixel| pixel[0]).collect();
        assert_eq!(reds, vec![100, 100, 50, 100, 100, 50]);
        Ok(())
    }

    #[test]
    fn broken_bitmaps_are_refused() {
        assert!(dib_to_png(&[]).is_err());
        assert!(dib_to_png(&dib(100, 100, 32, &[0; 16])).is_err());
        assert!(dib_to_png(&dib(1, 1, 8, &[0; 16])).is_err());
        assert!(dib_to_png(&dib(u32::MAX, 2, 32, &[0; 16])).is_err());
        assert!(decode(b"not a png").is_err());
    }
}
