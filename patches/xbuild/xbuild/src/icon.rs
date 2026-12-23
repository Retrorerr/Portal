use anyhow::{Context, Result};
use image::imageops::FilterType;
use image::io::Reader as ImageReader;
use image::{DynamicImage, GenericImageView, ImageOutputFormat};
use std::io::{Seek, Write};
use std::path::Path;

pub struct Scaler {
    img: DynamicImage,
}

impl Scaler {
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        let path = path.as_ref();
        let img = ImageReader::open(path)
            .with_context(|| format!("Scaler failed to open image at `{}`", path.display()))?
            .decode()?;
        let (width, height) = img.dimensions();
        anyhow::ensure!(width == height, "expected width == height");
        anyhow::ensure!(width >= 512, "expected icon of at least 512x512 px");
        Ok(Self { img })
    }

    pub fn optimize(&mut self) {
        let mut is_grayscale = true;
        let mut is_opaque = true;
        let (width, height) = self.img.dimensions();
        for x in 0..width {
            for y in 0..height {
                let pixel = self.img.get_pixel(x, y);
                if pixel[0] != pixel[1] || pixel[1] != pixel[2] {
                    is_grayscale = false;
                }
                if pixel[3] != 255 {
                    is_opaque = false;
                }
                if !is_grayscale && !is_opaque {
                    break;
                }
            }
        }
        match (is_grayscale, is_opaque) {
            (true, true) => self.img = DynamicImage::ImageLuma8(self.img.to_luma8()),
            (true, false) => self.img = DynamicImage::ImageLumaA8(self.img.to_luma_alpha8()),
            (false, true) => self.img = DynamicImage::ImageRgb8(self.img.to_rgb8()),
            (false, false) => {}
        }
    }

    pub fn write<W: Write + Seek>(&self, w: &mut W, size: u32) -> Result<()> {
        let resized = self
            .img
            // Icons are commonly reduced from a large master to density-specific
            // assets. Lanczos preserves smooth vector-rendered edges instead of
            // turning diagonals into nearest-neighbour stair steps.
            .resize(size, size, FilterType::Lanczos3);
        resized.write_to(w, ImageOutputFormat::Png)?;
        Ok(())
    }
}
