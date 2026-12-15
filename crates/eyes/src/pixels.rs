//! How much of a window's pixels changed between two screenshots.

use crate::EyesError;

const GRID: usize = 64;
const THRESHOLD: i16 = 16;

struct Luma {
    w: usize,
    h: usize,
    px: Vec<u8>,
}

fn decode(bytes: &[u8]) -> Result<Luma, EyesError> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info()?;
    let mut buf = vec![
        0;
        reader
            .output_buffer_size()
            .ok_or_else(|| EyesError::Unsupported("image too large".into()))?
    ];
    let info = reader.next_frame(&mut buf)?;
    let (w, h) = (info.width as usize, info.height as usize);
    let data = &buf[..info.buffer_size()];
    let px = match (info.color_type, info.bit_depth) {
        (png::ColorType::Grayscale, png::BitDepth::Eight) => data.to_vec(),
        (png::ColorType::GrayscaleAlpha, png::BitDepth::Eight) => {
            data.as_chunks::<2>().0.iter().map(|c| c[0]).collect()
        }
        (png::ColorType::Rgb, png::BitDepth::Eight) => data
            .as_chunks::<3>()
            .0
            .iter()
            .map(|c| rgb_luma(*c))
            .collect(),
        (png::ColorType::Rgba, png::BitDepth::Eight) => data
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| rgb_luma([c[0], c[1], c[2]]))
            .collect(),
        (c, d) => return Err(EyesError::Unsupported(format!("{c:?} at {d:?}"))),
    };
    if w == 0 || h == 0 || px.len() != w * h {
        return Err(EyesError::Unsupported("empty or malformed image".into()));
    }
    Ok(Luma { w, h, px })
}

fn rgb_luma(c: [u8; 3]) -> u8 {
    ((299 * u32::from(c[0]) + 587 * u32::from(c[1]) + 114 * u32::from(c[2])) / 1000) as u8
}

/// Fraction of a 64×64 nearest-neighbour luma grid whose value moved by more
/// than 16. Images of different sizes count as fully changed (1.0).
pub fn change_fraction(a_png: &[u8], b_png: &[u8]) -> Result<f32, EyesError> {
    let (a, b) = (decode(a_png)?, decode(b_png)?);
    if (a.w, a.h) != (b.w, b.h) {
        return Ok(1.0);
    }
    let mut changed = 0usize;
    for gy in 0..GRID {
        let y = ((2 * gy + 1) * a.h / (2 * GRID)).min(a.h - 1);
        for gx in 0..GRID {
            let x = ((2 * gx + 1) * a.w / (2 * GRID)).min(a.w - 1);
            let i = y * a.w + x;
            if (i16::from(a.px[i]) - i16::from(b.px[i])).abs() > THRESHOLD {
                changed += 1;
            }
        }
    }
    Ok(changed as f32 / (GRID * GRID) as f32)
}
