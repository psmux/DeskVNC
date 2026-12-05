use super::Scan;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MvsRect {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

#[derive(Debug, PartialEq, Eq)]
pub enum MvsPatch {
    Rgba { area: MvsRect, pixels: Vec<u8> },
    Copy { area: MvsRect, x: u16, y: u16 },
}

pub(super) struct Patches {
    width: usize,
    height: usize,
    output: Vec<MvsPatch>,
    area: Option<MvsRect>,
    rows: [Vec<u8>; 8],
}

impl Patches {
    pub(super) fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            output: Vec::new(),
            area: None,
            rows: Default::default(),
        }
    }

    pub(super) fn write(&mut self, scan: &Scan, tile: &[u32; 64]) {
        let (width, height) = scan.clipped();
        let (x, y) = (scan.x() as u16, scan.y() as u16);
        // Emit contiguous dirty tiles in row bands. Flush before a copy so
        // a copy can read pixels from every earlier tile in wire order.
        if self.area.is_some_and(|area| {
            area.y == y && area.height == height as u16 && area.x + area.width == x
        }) {
            self.area.as_mut().expect("adjacent area").width += width as u16;
        } else {
            self.flush();
            self.area = Some(MvsRect {
                x,
                y,
                width: width as u16,
                height: height as u16,
            });
        }
        for (row, pixels) in self
            .rows
            .iter_mut()
            .zip(tile.as_chunks::<8>().0)
            .take(height)
        {
            for pixel in &pixels[..width] {
                row.extend_from_slice(&pixel.to_le_bytes());
            }
        }
    }

    pub(super) fn copy(&mut self, scan: &Scan, source: isize) {
        if source == scan.at(self.width) as isize {
            return;
        }
        let (width, height) = scan.clipped();
        let (x, y) = (scan.x(), scan.y());
        self.flush();
        if source >= 0 {
            let (src_x, src_y) = (source as usize % self.width, source as usize / self.width);
            if src_x + width <= self.width && src_y + height <= self.height {
                self.copy_area(x, y, width, height, src_x, src_y);
                return;
            }
        }
        // Apple copies from a linear raster. At its edge a source row can
        // wrap into the next row or fall partly outside the raster. Read the
        // wrapped source first and work from the bottom when writes overlap.
        let len = self.width * self.height;
        for row in (0..height).rev() {
            let start = source + (row * self.width) as isize;
            if start < 0 || start as usize >= len {
                continue;
            }
            let (src_x, src_y) = (start as usize % self.width, start as usize / self.width);
            let first = width.min(self.width - src_x);
            let available = (len - start as usize).min(width);
            if available > first {
                self.copy_area(x + first, y + row, available - first, 1, 0, src_y + 1);
            }
            self.copy_area(x, y + row, first, 1, src_x, src_y);
        }
    }

    fn copy_area(&mut self, x: usize, y: usize, w: usize, h: usize, src_x: usize, src_y: usize) {
        self.output.push(MvsPatch::Copy {
            area: MvsRect {
                x: x as u16,
                y: y as u16,
                width: w as u16,
                height: h as u16,
            },
            x: src_x as u16,
            y: src_y as u16,
        });
    }

    fn flush(&mut self) {
        if let Some(area) = self.area.take() {
            let mut pixels = Vec::with_capacity(area.width as usize * area.height as usize * 4);
            for row in &mut self.rows[..area.height as usize] {
                pixels.extend_from_slice(row);
                row.clear();
            }
            self.output.push(MvsPatch::Rgba { area, pixels });
        }
    }

    pub(super) fn finish(mut self) -> Vec<MvsPatch> {
        self.flush();
        self.output
    }
}
