use std::fs;
use std::path::Path;

fn decode_b64(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf: u32 = 0;
    let mut bits = 0;
    for b in s.bytes() {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => continue,
        } as u32;
        buf = (buf << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    out
}

fn main() {
    let _ = fs::create_dir_all("assets");
    for name in ["icon256.png", "icon.ico", "wx.jpg", "zfb.jpg"] {
        let dst = format!("assets/{name}");
        if Path::new(&dst).exists() {
            continue;
        }
        let b64 = format!("assets/{name}.b64");
        if let Ok(txt) = fs::read_to_string(&b64) {
            let _ = fs::write(&dst, decode_b64(&txt));
        }
    }
    println!("cargo:rerun-if-changed=assets");
    if Path::new("assets/icon.ico").exists() {
        let _ = winresource::WindowsResource::new()
            .set_icon("assets/icon.ico")
            .compile();
    }
}
