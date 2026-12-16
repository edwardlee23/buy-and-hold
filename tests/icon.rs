//! 程式圖示：.ico 的尺寸（exe、視窗、安裝檔共用）。

use std::path::Path;

/// 讀出 .ico 目錄裡每個圖的邊長（ICONDIR 的寬度欄位 0 代表 256）。
fn ico_sizes(bytes: &[u8]) -> Vec<u32> {
    assert!(bytes.len() >= 6, ".ico 太短");
    assert_eq!(&bytes[0..4], &[0, 0, 1, 0], "不是 .ico 檔頭");
    let count = u16::from_le_bytes([bytes[4], bytes[5]]) as usize;
    (0..count)
        .map(|i| {
            let entry = &bytes[6 + i * 16..6 + (i + 1) * 16];
            let (w, h) = (entry[0], entry[1]);
            assert_eq!(w, h, "圖示應為正方形");
            if w == 0 { 256 } else { u32::from(w) }
        })
        .collect()
}

#[test]
fn ico_has_all_required_sizes() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/icon.ico");
    let bytes = std::fs::read(&path).expect("assets/icon.ico 應存在");
    let mut sizes = ico_sizes(&bytes);
    sizes.sort_unstable();
    assert_eq!(sizes, vec![16, 32, 48, 256]);
}
