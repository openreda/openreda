//! Pictures in memory, and how they are written: PNG, JPEG and thumbnails.

use image::ExtendedColorType;
use image::codecs::jpeg::JpegEncoder;

/// An RGBA image, 8 bits per channel, sRGB, straight alpha, rows top to bottom.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Image {
    /// The image as PNG bytes.
    pub fn to_png(&self) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = png::Encoder::new(&mut out, self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Balanced);
        let mut writer = encoder
            .write_header()
            .expect("writing a PNG header to memory cannot fail");
        writer
            .write_image_data(&self.rgba)
            .expect("the RGBA buffer matches the PNG size");
        writer
            .finish()
            .expect("finishing a PNG in memory cannot fail");
        out
    }

    /// Decodes a PNG, such as one [`to_png`](Self::to_png) wrote. Other kinds than 8-bit
    /// RGBA are turned into that.
    pub fn from_png(bytes: &[u8]) -> Result<Image, String> {
        match Image::from_png_up_to(bytes, u64::MAX) {
            Ok(Some(image)) => Ok(image),
            Ok(None) => Err("PNG too large".into()),
            Err(why) => Err(why),
        }
    }

    /// [`from_png`](Self::from_png), of a PNG with at most `most` pixels; `None` for a larger
    /// one. Its header tells, before anything is unpacked: a small file can hold gigabytes.
    pub fn from_png_up_to(bytes: &[u8], most: u64) -> Result<Option<Image>, String> {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        decoder.set_transformations(
            png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
        );
        let mut reader = decoder.read_info().map_err(|e| e.to_string())?;
        let header = reader.info();
        if u64::from(header.width) * u64::from(header.height) > most {
            return Ok(None);
        }
        let mut rgba = vec![0; reader.output_buffer_size().ok_or("PNG too large")?];
        let info = reader.next_frame(&mut rgba).map_err(|e| e.to_string())?;
        rgba.truncate(info.buffer_size());
        if info.color_type == png::ColorType::GrayscaleAlpha {
            let pixels = rgba.chunks_exact(2);
            rgba = pixels.flat_map(|p| [p[0], p[0], p[0], p[1]]).collect();
        }
        Ok(Some(Image {
            width: info.width,
            height: info.height,
            rgba,
        }))
    }
    /// Whether any of it is see-through.
    pub fn is_clear(&self) -> bool {
        self.rgba.iter().skip(3).step_by(4).any(|a| *a != 255)
    }

    /// The image as a baseline JPEG of `quality` 1 to 100. JPEG has no see-through pixels, so
    /// one that has any is refused rather than given a colour nobody chose.
    pub fn to_jpeg(&self, quality: u8) -> Result<Vec<u8>, String> {
        if self.is_clear() {
            return Err("a JPEG can't be see-through".into());
        }
        let rgb: Vec<u8> = (self.rgba.chunks_exact(4))
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect();
        let mut out = Vec::new();
        JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100))
            .encode(&rgb, self.width, self.height, ExtendedColorType::Rgb8)
            .map_err(|e| e.to_string())?;
        Ok(out)
    }

    /// The whole image no more than `edge` pixels either way, each pixel the mean of what it
    /// covers: in linear light, and weighed by how much of it there is. One that is small
    /// enough comes back as it is.
    pub fn thumbnail(&self, edge: u32) -> Image {
        let long = self.width.max(self.height);
        if long <= edge.max(1) {
            return self.clone();
        }
        let less = |side: u32| {
            let share = f64::from(side) * f64::from(edge.max(1)) / f64::from(long);
            (share.round() as u32).max(1)
        };
        let (width, height) = (less(self.width), less(self.height));
        // Of each pixel along one side, those it covers and by how much.
        let spans = |from: u32, to: u32| -> Vec<Vec<(usize, f32)>> {
            let step = f64::from(from) / f64::from(to);
            (0..to)
                .map(|i| {
                    let (low, high) = (f64::from(i) * step, f64::from(i + 1) * step);
                    let last = (high.ceil() as u32).min(from);
                    (low.floor() as u32..last)
                        .map(|k| {
                            let over = high.min(f64::from(k + 1)) - low.max(f64::from(k));
                            (k as usize, over.max(0.0) as f32)
                        })
                        .collect()
                })
                .collect()
        };
        let linear: Vec<f32> = (0..=255u8)
            .map(|v| {
                let c = f32::from(v) / 255.0;
                match c <= 0.04045 {
                    true => c / 12.92,
                    false => ((c + 0.055) / 1.055).powf(2.4),
                }
            })
            .collect();
        let stored = |c: f32| {
            let c = match c <= 0.003_130_8 {
                true => c * 12.92,
                false => 1.055 * c.powf(1.0 / 2.4) - 0.055,
            };
            (c * 255.0).round().clamp(0.0, 255.0) as u8
        };
        let (across, down) = (spans(self.width, width), spans(self.height, height));
        let mut rgba = Vec::with_capacity(width as usize * height as usize * 4);
        for rows in &down {
            for columns in &across {
                let (mut sum, mut cover, mut whole) = ([0.0f32; 3], 0.0f32, 0.0f32);
                for (y, high) in rows {
                    for (x, wide) in columns {
                        let at = (y * self.width as usize + x) * 4;
                        let [r, g, b, a] = [0, 1, 2, 3].map(|i| self.rgba[at + i]);
                        let weight = high * wide;
                        let share = weight * f32::from(a) / 255.0;
                        for (s, c) in sum.iter_mut().zip([r, g, b]) {
                            *s += share * linear[usize::from(c)];
                        }
                        cover += share;
                        whole += weight;
                    }
                }
                let colour = sum.map(|s| if cover > 0.0 { stored(s / cover) } else { 0 });
                rgba.extend(colour);
                rgba.push((cover / whole * 255.0).round() as u8);
            }
        }
        Image {
            width,
            height,
            rgba,
        }
    }
}
