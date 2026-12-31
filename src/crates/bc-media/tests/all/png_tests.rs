//! Pins the PNG writer against the format, byte for byte.
//!
//! The encoder exists so a composited frame can be looked at, which means a bug in it would
//! be read as a bug in the compositor — a black image blamed on the wrong layer. So these
//! tests decode what it wrote rather than checking it merely produced bytes: the channel
//! order, the filter bytes, the declared dimensions and every chunk CRC.

use bc_media::decode::DecodedFrame;
use bc_media::png;

struct Chunk {
    kind: String,
    data: Vec<u8>,
}

fn be32(bytes: &[u8]) -> i32 {
    i32::from_be_bytes(bytes[..4].try_into().unwrap())
}

/// Splits a PNG into its chunks, panicking on any CRC that does not match.
fn chunks(bytes: &[u8]) -> Vec<Chunk> {
    let mut chunks = Vec::new();
    let mut at = 8;

    while at < bytes.len() {
        let length = be32(&bytes[at..]) as usize;
        let tag = &bytes[at + 4..at + 8];
        let data = &bytes[at + 8..at + 8 + length];
        let crc = u32::from_be_bytes(bytes[at + 8 + length..][..4].try_into().unwrap());

        assert_eq!(crc, png::crc32(tag, data));

        chunks.push(Chunk {
            kind: String::from_utf8(tag.to_vec()).unwrap(),
            data: data.to_vec(),
        });
        at += 12 + length;
    }

    chunks
}

fn inflate(compressed: &[u8]) -> Vec<u8> {
    miniz_oxide::inflate::decompress_to_vec_zlib(compressed).expect("a valid zlib stream")
}

fn scratch_dir() -> tempfile::TempDir {
    tempfile::tempdir().expect("a temp directory")
}

fn idat(bytes: &[u8]) -> Vec<u8> {
    let all = chunks(bytes);
    let mut found = all.iter().filter(|c| c.kind == "IDAT");
    let only = found.next().expect("an IDAT chunk");
    assert!(found.next().is_none(), "expected exactly one IDAT");
    only.data.clone()
}

#[test]
fn writes_a_well_formed_signature_and_header() {
    let dir = scratch_dir();
    let path = dir.path().join("header.png");
    png::save(&path, 3, 2, 12, &[0u8; 24]).unwrap();

    let bytes = std::fs::read(&path).unwrap();

    assert_eq!([0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A], bytes[..8]);

    let chunks = chunks(&bytes);

    assert_eq!(
        vec!["IHDR", "IDAT", "IEND"],
        chunks.iter().map(|c| c.kind.as_str()).collect::<Vec<_>>()
    );

    let header = &chunks[0].data;
    assert_eq!(3, be32(&header[0..4]));
    assert_eq!(2, be32(&header[4..8]));
    assert_eq!(8, header[8]);
    assert_eq!(2, header[9]); // truecolour, no alpha
    assert_eq!(0, header[10]);
    assert_eq!(0, header[11]);
    assert_eq!(0, header[12]);
}

#[test]
fn reorders_bgra_to_rgb_and_drops_alpha() {
    // One pixel per corner of a 2x2, each a channel that can only be confused with
    // another if the swap is wrong. Alpha is zero throughout: an encoder that kept it
    // would produce an entirely transparent image.
    let pixels: [u8; 16] = [
        0x00, 0x00, 0xFF, 0x00, 0x00, 0xFF, 0x00, 0x00, // red,  green
        0xFF, 0x00, 0x00, 0x00, 0x10, 0x20, 0x30, 0x00, // blue, mixed
    ];

    let dir = scratch_dir();
    let path = dir.path().join("colours.png");
    png::save(&path, 2, 2, 8, &pixels).unwrap();

    let raw = inflate(&idat(&std::fs::read(&path).unwrap()));

    assert_eq!(
        vec![
            0x00, 0xFF, 0x00, 0x00, 0x00, 0xFF, 0x00, // filter, red,  green
            0x00, 0x00, 0x00, 0xFF, 0x30, 0x20, 0x10, // filter, blue, mixed
        ],
        raw
    );
}

#[test]
fn honours_a_stride_wider_than_the_row() {
    // Decoders hand back padded buffers, and reading the padding as pixels shifts every
    // row by a few bytes — a skew that looks like a compositor fault.
    let pixels: [u8; 16] = [
        0x01, 0x02, 0x03, 0xFF, 0xAA, 0xBB, 0xCC, 0xDD, // row 0 + padding
        0x04, 0x05, 0x06, 0xFF, 0xAA, 0xBB, 0xCC, 0xDD, // row 1 + padding
    ];

    let dir = scratch_dir();
    let path = dir.path().join("stride.png");
    png::save(&path, 1, 2, 8, &pixels).unwrap();

    let raw = inflate(&idat(&std::fs::read(&path).unwrap()));

    assert_eq!(vec![0x00, 0x03, 0x02, 0x01, 0x00, 0x06, 0x05, 0x04], raw);
}

#[test]
fn every_chunk_carries_a_correct_crc() {
    let dir = scratch_dir();
    let path = dir.path().join("crc.png");
    png::save(&path, 7, 5, 28, &[0u8; 140]).unwrap();

    // chunks() validates each CRC as it reads, so reaching the end is the assertion.
    assert_eq!(3, chunks(&std::fs::read(&path).unwrap()).len());
}

#[test]
fn saves_a_decoded_frame_at_its_own_size() {
    let mut frame = DecodedFrame::new(64, 48);
    for (i, byte) in frame.pixels_mut().iter_mut().enumerate() {
        *byte = i as u8;
    }

    let dir = scratch_dir();
    let path = dir.path().join("frame.png");
    png::save_frame(&frame, &path).unwrap();

    let all = chunks(&std::fs::read(&path).unwrap());
    let header = &all[0].data;
    assert_eq!(64, be32(&header[0..4]));
    assert_eq!(48, be32(&header[4..8]));
}

#[test]
#[should_panic]
fn rejects_a_buffer_too_small_for_the_stated_size() {
    let dir = scratch_dir();
    let _ = png::save(&dir.path().join("short.png"), 4, 4, 16, &[0u8; 60]);
}
