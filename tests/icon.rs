//! Program icon: the sizes in the .ico (shared by the exe, the window and the installer) and in the
//! .icns (the app on macOS).

use std::path::Path;

/// Reads the edge length of each image in the .ico directory (a width field of 0 in ICONDIR means
/// 256).
fn ico_sizes(bytes: &[u8]) -> Vec<u32> {
    assert!(bytes.len() >= 6, ".ico too short");
    assert_eq!(&bytes[0..4], &[0, 0, 1, 0], "not an .ico header");
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    (0..count)
        .map(|i| {
            let entry = &bytes[6 + i * 16..6 + (i + 1) * 16];
            let (w, h) = (entry[0], entry[1]);
            assert_eq!(w, h, "the icon should be square");
            if w == 0 { 256 } else { u32::from(w) }
        })
        .collect()
}

#[test]
fn ico_has_all_required_sizes() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icon.ico");
    let bytes = std::fs::read(&path).expect("assets/icon.ico should exist");
    let mut sizes = ico_sizes(&bytes);
    sizes.sort_unstable();
    assert_eq!(sizes, vec![16, 32, 48, 256]);
}

/// An .icns is a header and entries of a type, a length that counts its own eight bytes, and here
/// a PNG, whose width is at byte 16.
#[test]
fn icns_has_every_size_as_a_png() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icon.icns");
    let bytes = std::fs::read(&path).expect("assets/icon.icns should exist");
    let number = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
    assert_eq!(&bytes[0..4], b"icns");
    assert_eq!(number(4) as usize, bytes.len());
    let (mut at, mut sizes) = (8, Vec::new());
    while at < bytes.len() {
        if &bytes[at..at + 4] != b"TOC " {
            assert_eq!(&bytes[at + 8..at + 16], b"\x89PNG\r\n\x1a\n");
            sizes.push(number(at + 24));
        }
        at += number(at + 4) as usize;
    }
    sizes.sort_unstable();
    sizes.dedup();
    assert_eq!(sizes, [32, 64, 128, 256, 512, 1024]);
}
