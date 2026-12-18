//! Program icon: the sizes in the .ico (shared by the exe, the window and the installer).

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
