//! QR drawing for the login page. The web view cannot load a script from the
//! network, so the image is an SVG the plugin generates itself.

use qrcode::QrCode;

pub fn svg(text: &str) -> Result<String, String> {
    let code = QrCode::new(text.as_bytes()).map_err(|err| format!("二维码生成失败: {err}"))?;
    let n = code.width();
    let quiet = 2usize;
    let size = n + quiet * 2;
    let mut out = String::with_capacity(n * n);
    out.push_str(&format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {size} {size}" shape-rendering="crispEdges">"##
    ));
    out.push_str(&format!(
        r##"<rect width="{size}" height="{size}" fill="#ffffff"/>"##
    ));
    for y in 0..n {
        for x in 0..n {
            if code[(x, y)] == qrcode::Color::Dark {
                let px = x + quiet;
                let py = y + quiet;
                out.push_str(&format!(
                    r##"<rect x="{px}" y="{py}" width="1" height="1" fill="#111111"/>"##
                ));
            }
        }
    }
    out.push_str("</svg>");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_qr_is_a_script_free_svg() {
        let image =
            svg("https://weread.qq.com/web/confirm?uid=986ce9c3-d314-4d81-a9e5-bdd0547521fb")
                .unwrap();
        assert!(image.starts_with("<svg "));
        assert!(image.contains("</svg>"));
        assert!(!image.to_ascii_lowercase().contains("<script"));
        assert_ne!(
            image,
            svg("https://weread.qq.com/web/confirm?uid=aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee")
                .unwrap()
        );
    }
}
