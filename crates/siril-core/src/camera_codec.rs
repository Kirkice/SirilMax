// SPDX-License-Identifier: GPL-3.0-or-later
//! Optional, independently built Windows camera decoders. FITS layout and
//! metadata follow Siril's src/io/image_formats_libraries.c (team free-astro).
use crate::fits::FitsImage;
use std::{io, path::Path};

pub(crate) const RAW: &[&str] = &[
    "dng", "mos", "cr2", "crw", "cr3", "bay", "erf", "raf", "3fr", "kdc", "dcr", "mef", "mrw",
    "nef", "nrw", "orf", "raw", "rw2", "pef", "ptx", "x3f", "srw", "arw",
];
pub(crate) const HEIF: &[&str] = &["heic", "heif"];

pub(crate) fn available() -> bool {
    #[cfg(windows)]
    return windows::get().is_ok();
    #[cfg(not(windows))]
    false
}

pub(crate) fn open(path: &Path, raw: bool) -> io::Result<FitsImage> {
    #[cfg(windows)]
    return windows::open(path, raw);
    #[cfg(not(windows))]
    {
        let _ = (path, raw);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "camera codecs are not installed",
        ))
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use crate::fits::MAX_SAMPLES;
    use libloading::os::windows::{
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_SYSTEM32, Library,
    };
    use std::{
        ffi::c_void,
        fs::File,
        io::Read,
        ptr::NonNull,
        sync::{Mutex, OnceLock},
    };

    const MAX_FILE: u64 = 256 * 1024 * 1024;
    const NAME: &str = "siril-camera-codecs-v1.dll";

    #[repr(C)]
    struct View {
        width: u32,
        height: u32,
        stride: u32,
        components: u32,
        data: *const u8,
        len: u64,
        timestamp: i64,
        shutter: f32,
        focal: f32,
        aperture: f32,
        iso: f32,
        sensor_width: f32,
        visible_width: u32,
        instrument: [u8; 68],
        bayer: [u8; 68],
    }

    type Open = unsafe extern "C" fn(u32, *mut u8, usize, *mut View, *mut *mut c_void) -> i32;
    type Close = unsafe extern "C" fn(*mut c_void);
    pub(super) struct Codec {
        _library: Library,
        open: Open,
        close: Close,
    }

    pub(super) fn get() -> io::Result<&'static Codec> {
        static CODEC: OnceLock<Result<Codec, String>> = OnceLock::new();
        CODEC
            .get_or_init(|| load().map_err(|e| e.to_string()))
            .as_ref()
            .map_err(|message| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    format!("camera codec unavailable: {message}"),
                )
            })
    }

    fn load() -> io::Result<Codec> {
        let path = std::env::current_exe()?.with_file_name(NAME);
        // Only the app's companion DLL, with dependencies restricted to its
        // directory and System32. Inputs cannot specify a DLL or search path.
        let library = unsafe {
            Library::load_with_flags(
                path,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        }
        .map_err(io::Error::other)?;
        unsafe {
            let abi = library
                .get::<unsafe extern "C" fn() -> u32>(b"siril_codec_abi\0")
                .map_err(io::Error::other)?;
            if abi() != 0x534d_0001 {
                return Err(io::Error::other("camera codec ABI mismatch"));
            }
            let open = *library
                .get::<Open>(b"siril_codec_open\0")
                .map_err(io::Error::other)?;
            let close = *library
                .get::<Close>(b"siril_codec_close\0")
                .map_err(io::Error::other)?;
            Ok(Codec {
                _library: library,
                open,
                close,
            })
        }
    }

    struct Decoded(NonNull<c_void>, Close);
    impl Drop for Decoded {
        fn drop(&mut self) {
            unsafe {
                (self.1)(self.0.as_ptr());
            }
        }
    }

    pub(super) fn open(path: &Path, raw: bool) -> io::Result<FitsImage> {
        let codec = get()?;
        // The pinned LibRaw build is non-threaded. Serialize calls and
        // retain the guard until the native decode handle has been dropped.
        static RAW_DECODE: Mutex<()> = Mutex::new(());
        let _raw = if raw {
            Some(
                RAW_DECODE
                    .lock()
                    .map_err(|_| io::Error::other("RAW decoder lock failed"))?,
            )
        } else {
            None
        };
        let mut source = Vec::new();
        File::open(path)?
            .take(MAX_FILE + 1)
            .read_to_end(&mut source)?;
        if source.is_empty() || source.len() as u64 > MAX_FILE {
            return Err(invalid("camera file is empty or exceeds the decode limit"));
        }
        let mut view = std::mem::MaybeUninit::uninit();
        let mut handle = std::ptr::null_mut();
        let status = unsafe {
            (codec.open)(
                if raw { 1 } else { 2 },
                source.as_mut_ptr(),
                source.len(),
                view.as_mut_ptr(),
                &mut handle,
            )
        };
        if status != 0 {
            return Err(invalid("cannot decode this RAW/HEIF image"));
        }
        let _decoded = Decoded(
            NonNull::new(handle).ok_or_else(|| invalid("missing codec handle"))?,
            codec.close,
        );
        let view = unsafe { view.assume_init() };
        let (w, h, stride) = (
            view.width as usize,
            view.height as usize,
            view.stride as usize,
        );
        let (step, channels) = if raw && view.components == 1 {
            (2, 1)
        } else if !raw && matches!(view.components, 3 | 4) {
            (view.components as usize, 3)
        } else {
            return Err(invalid("unexpected camera sample layout"));
        };
        let count = w
            .checked_mul(h)
            .and_then(|n| n.checked_mul(channels))
            .filter(|n| (1..=MAX_SAMPLES).contains(n))
            .ok_or_else(|| invalid("invalid decoded image dimensions"))?;
        let row = w
            .checked_mul(step)
            .ok_or_else(|| invalid("invalid decoded row"))?;
        let needed = (h - 1)
            .checked_mul(stride)
            .and_then(|v| v.checked_add(row))
            .filter(|&v| {
                stride >= row
                    && v as u64 <= view.len
                    && v <= MAX_FILE as usize
                    && !view.data.is_null()
            })
            .ok_or_else(|| invalid("invalid decoded stride"))?;
        // The native view is valid until its handle is closed; do not read row padding.
        let bytes = unsafe { std::slice::from_raw_parts(view.data, needed) };
        let mut pixels = Vec::new();
        pixels.try_reserve_exact(count).map_err(io::Error::other)?;
        for c in 0..channels {
            for y in (0..h).rev() {
                for sample in bytes[y * stride..y * stride + row].chunks_exact(step) {
                    pixels.push(if raw {
                        f64::from(u16::from_le_bytes([sample[0], sample[1]]))
                    } else {
                        f64::from(sample[c])
                    });
                }
            }
        }
        let mut image =
            FitsImage::from_unsigned(view.width, view.height, channels, !raw, pixels, &[]);
        for key in ["XBINNING", "YBINNING"] {
            image.set_card(key, "1", "1");
        }
        if raw {
            let string = |value: &[u8]| {
                String::from_utf8_lossy(value.split(|&b| b == 0).next().unwrap_or_default())
                    .chars()
                    .map(|c| {
                        if c.is_ascii_graphic() || c == ' ' {
                            c
                        } else {
                            '?'
                        }
                    })
                    .take(64)
                    .collect::<String>()
            };
            for (key, text) in [
                ("BAYERPAT", string(&view.bayer)),
                ("INSTRUME", string(&view.instrument)),
                ("ROWORDER", "BOTTOM-UP".into()),
            ] {
                if !text.is_empty() {
                    image.set_card(key, &text, &format!("'{}'", text.replace('\'', "''")));
                }
            }
            if let Some(date) = chrono::DateTime::from_timestamp(view.timestamp, 0) {
                let date = date.format("%Y-%m-%dT%H:%M:%S%.3f").to_string();
                image.set_card("DATE-OBS", &date, &format!("'{date}'"));
            }
            let pitch = if view.visible_width > 0 {
                (view.sensor_width / view.visible_width as f32 * 1000.0 * 100.0).round() / 100.0
            } else {
                0.0
            };
            for (key, val) in [
                ("EXPTIME", view.shutter),
                ("FOCALLEN", view.focal),
                ("APERTURE", view.aperture),
                ("ISOSPEED", view.iso),
                ("XPIXSZ", pitch),
                ("YPIXSZ", pitch),
            ] {
                if val.is_finite() && val > 0.0 {
                    let text = f64::from(val).to_string();
                    image.set_card(key, &text, &text);
                }
            }
        }
        Ok(image)
    }

    fn invalid(message: &str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, message)
    }
}
