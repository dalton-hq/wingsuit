//! JPEG encoding with the ImageIO that macOS ships, through raw `extern "C"`.

#![allow(unsafe_code)]

use std::ffi::c_void;
use std::ptr::null;

type CFTypeRef = *const c_void;
type CFIndex = isize;

const UTF8: u32 = 0x0800_0100;
const NUMBER_DOUBLE: CFIndex = 13;
/// How every complete PNG ends: the type and checksum of its empty last chunk.
const PNG_END: &[u8] = b"IEND\xae\x42\x60\x82";
const JPEG_TYPE: &[u8] = b"public.jpeg";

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
        // `owned` builds and drops a `Cf` for a null too, and CFRelease crashes on one.
        if !self.0.is_null() {
            // SAFETY: `Cf` only ever holds a +1 reference it owns.
            unsafe { CFRelease(self.0) }
        }
    }
}

impl Cf {
    /// Takes ownership of a +1 reference (a Create result). `None` when null.
    fn owned(r: CFTypeRef) -> Option<Self> {
        (!r.is_null()).then_some(Self(r))
    }
}

/// `png` as a JPEG of the same pixel size, or `None` when macOS can't read or write it.
/// ImageIO draws transparent pixels over white.
pub(crate) fn encode(png: &[u8]) -> Option<Vec<u8>> {
    // ImageIO also reads a PNG that was cut off, and would leave its missing part blank.
    if !png.ends_with(PNG_END) {
        return None;
    }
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
        if !CGImageDestinationFinalize(dest.0) {
            return None;
        }
        let bytes = CFDataGetBytePtr(out.0);
        if bytes.is_null() {
            return None;
        }
        let len = CFDataGetLength(out.0) as usize;
        Some(std::slice::from_raw_parts(bytes, len).to_vec())
    }
}
