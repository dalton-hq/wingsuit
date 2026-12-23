//! JPEG encoding with the ImageIO that macOS ships, through raw `extern "C"`.
//! It works in memory, because `sips` would write every screenshot to disk.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::ptr::null;

/// Any CoreFoundation object.
type CFTypeRef = *const c_void;
/// CoreFoundation's signed size.
type CFIndex = isize;

/// `kCFStringEncodingUTF8`.
const UTF8: u32 = 0x0800_0100;
/// `kCFNumberDoubleType`.
const NUMBER_DOUBLE: CFIndex = 13;
/// How every complete PNG ends: the type and checksum of its empty last chunk.
const PNG_END: &[u8] = b"IEND\xae\x42\x60\x82";
/// The name ImageIO knows the JPEG format by.
const JPEG_TYPE: &[u8] = b"public.jpeg";

/// An Apple structure used only by its address.
#[repr(C)]
struct Opaque {
    _p: [u8; 0],
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: Opaque;
    static kCFTypeDictionaryValueCallBacks: Opaque;
    fn CFRelease(cf: CFTypeRef);
    fn CFDataCreate(alloc: CFTypeRef, bytes: *const u8, len: CFIndex) -> CFTypeRef;
    fn CFDataCreateMutable(alloc: CFTypeRef, capacity: CFIndex) -> CFTypeRef;
    fn CFDataGetBytePtr(data: CFTypeRef) -> *const u8;
    fn CFDataGetLength(data: CFTypeRef) -> CFIndex;
    fn CFStringCreateWithBytes(
        alloc: CFTypeRef,
        bytes: *const u8,
        len: CFIndex,
        encoding: u32,
        external: bool,
    ) -> CFTypeRef;
    fn CFNumberCreate(alloc: CFTypeRef, kind: CFIndex, value: *const c_void) -> CFTypeRef;
    fn CFDictionaryCreate(
        alloc: CFTypeRef,
        keys: *const CFTypeRef,
        values: *const CFTypeRef,
        count: CFIndex,
        key_callbacks: *const Opaque,
        value_callbacks: *const Opaque,
    ) -> CFTypeRef;
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    static kCGImageDestinationLossyCompressionQuality: CFTypeRef;
    fn CGImageSourceCreateWithData(data: CFTypeRef, options: CFTypeRef) -> CFTypeRef;
    fn CGImageSourceCreateImageAtIndex(
        source: CFTypeRef,
        index: usize,
        options: CFTypeRef,
    ) -> CFTypeRef;
    fn CGImageDestinationCreateWithData(
        data: CFTypeRef,
        kind: CFTypeRef,
        count: usize,
        options: CFTypeRef,
    ) -> CFTypeRef;
    fn CGImageDestinationAddImage(dest: CFTypeRef, image: CFTypeRef, properties: CFTypeRef);
    fn CGImageDestinationFinalize(dest: CFTypeRef) -> bool;
}

/// A +1 CoreFoundation reference, released once on drop.
struct Cf(CFTypeRef);

impl Drop for Cf {
    fn drop(&mut self) {
        // SAFETY: `owned` only builds a `Cf` from a +1 reference that is not null.
        unsafe { CFRelease(self.0) }
    }
}

impl Cf {
    /// Takes ownership of a +1 reference (a Create result). `None` when null.
    fn owned(r: CFTypeRef) -> Option<Self> {
        (!r.is_null()).then(|| Self(r))
    }
}

/// `png` as a JPEG of the same pixel size, or `None` when macOS can't read or write it.
/// ImageIO draws transparent pixels over white.
pub(crate) fn encode(png: &[u8]) -> Option<Vec<u8>> {
    // ImageIO also reads a PNG that was cut off, and would leave its missing part blank.
    if !png.ends_with(PNG_END) {
        return None;
    }
    // High enough to keep small text sharp.
    let quality = 0.9_f64;
    // SAFETY: each Create result (+1) is owned by a `Cf` that outlives the calls borrowing it.
    // `CFDataCreate` copies `png`, and the JPEG is copied out before `out` is released.
    unsafe {
        let data = Cf::owned(CFDataCreate(null(), png.as_ptr(), png.len() as CFIndex))?;
        let source = Cf::owned(CGImageSourceCreateWithData(data.0, null()))?;
        let image = Cf::owned(CGImageSourceCreateImageAtIndex(source.0, 0, null()))?;
        let quality = Cf::owned(CFNumberCreate(
            null(),
            NUMBER_DOUBLE,
            (&raw const quality).cast(),
        ))?;
        let properties = Cf::owned(CFDictionaryCreate(
            null(),
            &kCGImageDestinationLossyCompressionQuality,
            &quality.0,
            1,
            &kCFTypeDictionaryKeyCallBacks,
            &kCFTypeDictionaryValueCallBacks,
        ))?;
        let kind = Cf::owned(CFStringCreateWithBytes(
            null(),
            JPEG_TYPE.as_ptr(),
            JPEG_TYPE.len() as CFIndex,
            UTF8,
            false,
        ))?;
        let out = Cf::owned(CFDataCreateMutable(null(), 0))?;
        let dest = Cf::owned(CGImageDestinationCreateWithData(out.0, kind.0, 1, null()))?;
        CGImageDestinationAddImage(dest.0, image.0, properties.0);
        // ImageIO wrote no complete file.
        if !CGImageDestinationFinalize(dest.0) {
            return None;
        }
        let bytes = CFDataGetBytePtr(out.0);
        // An empty result has nothing to copy.
        if bytes.is_null() {
            return None;
        }
        let len = CFDataGetLength(out.0) as usize;
        Some(std::slice::from_raw_parts(bytes, len).to_vec())
    }
}
