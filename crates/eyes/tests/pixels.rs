use wingsuit_eyes::pixels::change_fraction;

fn png_gray(w: u32, h: u32, f: impl Fn(u32, u32) -> u8) -> Vec<u8> {
    let mut data = Vec::new();
    for y in 0..h {
        for x in 0..w {
            data.push(f(x, y));
        }
    }
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(png::ColorType::Grayscale);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&data).unwrap();
    out
}

fn png_rgba(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
    let data: Vec<u8> = (0..w * h).flat_map(|_| px).collect();
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&data).unwrap();
    out
}

#[test]
fn same_image_zero() {
    let a = png_gray(128, 128, |x, y| ((x + y) % 251) as u8);
    assert_eq!(change_fraction(&a, &a).unwrap(), 0.0);
}

#[test]
fn half_changed_about_half() {
    let a = png_gray(128, 128, |_, _| 10);
    let b = png_gray(128, 128, |x, _| if x < 64 { 10 } else { 200 });
    let f = change_fraction(&a, &b).unwrap();
    assert!((0.4..=0.6).contains(&f), "{f}");
}

#[test]
fn small_delta_ignored() {
    let a = png_gray(64, 64, |_, _| 100);
    let b = png_gray(64, 64, |_, _| 116);
    assert_eq!(change_fraction(&a, &b).unwrap(), 0.0);
    let c = png_gray(64, 64, |_, _| 117);
    assert_eq!(change_fraction(&a, &c).unwrap(), 1.0);
}

#[test]
fn size_mismatch_is_one() {
    let a = png_gray(64, 64, |_, _| 0);
    let b = png_gray(64, 32, |_, _| 0);
    assert_eq!(change_fraction(&a, &b).unwrap(), 1.0);
}

#[test]
fn small_images_and_rgba_work() {
    let a = png_rgba(3, 5, [255, 255, 255, 255]);
    let b = png_rgba(3, 5, [0, 0, 0, 255]);
    assert_eq!(change_fraction(&a, &b).unwrap(), 1.0);
    assert_eq!(change_fraction(&a, &a).unwrap(), 0.0);
}

#[test]
fn bad_png_is_error() {
    let a = png_gray(8, 8, |_, _| 0);
    assert!(change_fraction(&a, b"not a png").is_err());
}
