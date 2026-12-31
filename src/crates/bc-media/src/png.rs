//! Writes a decoded frame out as a PNG.
//!
//! Exists so a composited frame can be looked at rather than only asserted about. The
//! preview compositor produces the same buffer the export path has to agree with, so being
//! able to dump one to disk from a headless test is the cheapest possible way to answer "is
//! the crop where I think it is" — no window, no display.
//!
//! Hand-rolled rather than taken from an imaging stack, because the whole point of this
//! library is that it renders without one, and the format is a signature, three chunks and
//! a zlib stream.
//!
//! Alpha is dropped: colour type 2, not 6. Frames arrive straight from `sws_scale` as BGRA
//! and nothing above the decoder maintains the alpha channel, so a viewer that honours it
//! would show a fully transparent image and invite the conclusion that the compositor had
//! produced nothing. Discarding the channel makes what is on screen unambiguous.

use std::fs;
use std::io;
use std::path::Path;

use crate::decode::DecodedFrame;

/// Writes a decoded frame to `path`.
pub fn save_frame(frame: &DecodedFrame, path: &Path) -> io::Result<()> {
    save(
        path,
        frame.width(),
        frame.height(),
        frame.stride(),
        frame.pixels(),
    )
}

/// Writes a BGRA buffer to `path`.
///
/// Panics when the buffer cannot be the picture it is described as: a size that is not
/// positive, a stride narrower than a row, or fewer bytes than `stride * height`.
pub fn save(path: &Path, width: i32, height: i32, stride: usize, bgra: &[u8]) -> io::Result<()> {
    assert!(
        width > 0 && height > 0,
        "a picture needs a size, was {width}x{height}"
    );
    let (columns, rows) = (width as usize, height as usize);
    assert!(
        stride >= columns * 4,
        "a stride of {stride} is narrower than {width} pixels"
    );
    assert!(
        bgra.len() >= stride * rows,
        "{} bytes is too few for {width}x{height} at a stride of {stride}",
        bgra.len()
    );

    let mut file = Vec::with_capacity(64 + columns * rows);
    file.extend([0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);

    let mut header = [0u8; 13];
    header[..4].copy_from_slice(&width.to_be_bytes());
    header[4..8].copy_from_slice(&height.to_be_bytes());
    header[8] = 8; // bit depth
    header[9] = 2; // colour type: truecolour, no alpha
    // 10, 11, 12: deflate, adaptive filtering, no interlace — all zero.
    write_chunk(&mut file, b"IHDR", &header);

    write_chunk(&mut file, b"IDAT", &deflate(columns, rows, stride, bgra));
    write_chunk(&mut file, b"IEND", &[]);

    if let Some(directory) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(directory)?;
    }

    fs::write(path, file)
}

/// Packs the scanlines as BGR→RGB and zlib-compresses them.
///
/// Every row is prefixed with filter type 0. Filtering would compress better, but the
/// frames this writes are a debugging artefact with a lifetime of minutes, and an
/// unfiltered row is one memcpy-shaped loop that cannot be subtly wrong.
fn deflate(columns: usize, rows: usize, stride: usize, bgra: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity((1 + columns * 3) * rows);

    for row in bgra.chunks(stride).take(rows) {
        raw.push(0);

        for pixel in row[..columns * 4].as_chunks::<4>().0 {
            raw.extend([pixel[2], pixel[1], pixel[0]]);
        }
    }

    // The fastest level: these are written to be looked at once.
    miniz_oxide::deflate::compress_to_vec_zlib(&raw, 1)
}

fn write_chunk(out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]) {
    out.extend((data.len() as u32).to_be_bytes());
    out.extend(tag);
    out.extend(data);
    out.extend(crc32(tag, data).to_be_bytes());
}

const CRC_TABLE: [u32; 256] = build_crc_table();

const fn build_crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut n = 0;

    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[n] = c;
        n += 1;
    }

    table
}

/// The CRC a chunk carries: over its tag and its data, as one run.
pub fn crc32(first: &[u8], second: &[u8]) -> u32 {
    let crc = first.iter().chain(second).fold(0xFFFF_FFFFu32, |c, &b| {
        CRC_TABLE[((c ^ u32::from(b)) & 0xFF) as usize] ^ (c >> 8)
    });

    crc ^ 0xFFFF_FFFF
}
