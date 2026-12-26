//! Pure-Rust cryptographic and wire-encoding helpers for WeChat Read's web API.
//!
//! Kept dependency-free so the `wasm32-wasip2` binary stays compact:
//! - RFC 1321 MD5 (`md5_hex`)
//! - Base64 decoder (`base64_decode`, standard and URL-safe)
//! - WeChat Read web reader ID hash (`calc_hash`)
//! - WeChat Read web request payload signer (`sign_payload`)
//! - Chapter shard integrity check (`verify_shard`) and decoder (`decode_shard`)

use std::fmt::Write as _;

const MD5_S: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9,
    14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10, 15,
    21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

const MD5_K: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];

/// Computes the lowercase 32-character hexadecimal MD5 digest of `input`.
pub fn md5_hex(input: &[u8]) -> String {
    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(input.len() + 72);
    msg.extend_from_slice(input);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let mut a0: u32 = 0x6745_2301;
    let mut b0: u32 = 0xefcd_ab89;
    let mut c0: u32 = 0x98ba_dcfe;
    let mut d0: u32 = 0x1032_5476;

    for chunk in msg.as_chunks::<64>().0 {
        let mut m = [0u32; 16];
        for (i, word) in m.iter_mut().enumerate() {
            let offset = i * 4;
            *word = u32::from_le_bytes([
                chunk[offset],
                chunk[offset + 1],
                chunk[offset + 2],
                chunk[offset + 3],
            ]);
        }

        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let temp = d;
            d = c;
            c = b;
            let sum = a.wrapping_add(f).wrapping_add(MD5_K[i]).wrapping_add(m[g]);
            b = b.wrapping_add(sum.rotate_left(MD5_S[i]));
            a = temp;
        }

        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut out = String::with_capacity(32);
    for word in [a0, b0, c0, d0] {
        for byte in word.to_le_bytes() {
            let _ = write!(&mut out, "{byte:02x}");
        }
    }
    out
}

/// Decodes standard or URL-safe Base64 (ignoring ASCII whitespace and optional padding).
pub fn base64_decode(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for byte in input.bytes() {
        let val = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' | b'\n' | b'\r' | b' ' | b'\t' => continue,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

/// Encodes raw bytes to standard Base64 (used for `data:<mime>;base64,...` image URLs).
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// Encodes a WeChat Read book ID or chapter UID into the web reader slug/hash.
///
/// Used both for opening `https://weread.qq.com/web/reader/<hash>` in the browser
/// and as the `b` / `c` fields in chapter content requests.
pub fn calc_hash(input: &str) -> String {
    let data_md5 = md5_hex(input.as_bytes());
    let mut head = String::with_capacity(48);
    head.push_str(&data_md5[..3]);

    let (kind, parts): (char, Vec<String>) = if input.bytes().all(|b| b.is_ascii_digit()) {
        let mut chunks = Vec::new();
        let bytes = input.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let end = (i + 9).min(bytes.len());
            let slice = &input[i..end];
            let num: u64 = slice.parse().unwrap_or(0);
            chunks.push(format!("{num:x}"));
            i = end;
        }
        ('3', chunks)
    } else {
        let mut hex = String::with_capacity(input.len() * 2);
        for ch in input.chars() {
            let _ = write!(&mut hex, "{:x}", ch as u32);
        }
        ('4', vec![hex])
    };

    head.push(kind);
    head.push('2');
    head.push_str(&data_md5[data_md5.len() - 2..]);

    for (idx, part) in parts.iter().enumerate() {
        let _ = write!(&mut head, "{:02x}{part}", part.len());
        if idx + 1 < parts.len() {
            head.push('g');
        }
    }

    if head.len() < 20 {
        head.push_str(&data_md5[..20 - head.len()]);
    }

    let suffix = md5_hex(head.as_bytes());
    head.push_str(&suffix[..3]);
    head
}

/// Percent-encodes a string identically to JavaScript's `encodeURIComponent`.
pub fn encode_uri_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            out.push(byte as char);
        } else {
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

/// Computes WeChat Read's web request signature `s` over sorted key-value pairs.
pub fn sign_payload(fields: &[(&str, String)]) -> String {
    let mut sorted: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
    sorted.sort_by_key(|(k, _)| *k);

    let mut serialized = String::new();
    for (idx, (k, v)) in sorted.iter().enumerate() {
        if idx > 0 {
            serialized.push('&');
        }
        serialized.push_str(k);
        serialized.push('=');
        serialized.push_str(&encode_uri_component(v));
    }

    sign_str(&serialized)
}

fn sign_str(data: &str) -> String {
    let units: Vec<u16> = data.encode_utf16().collect();
    let strlen = units.len();
    let mut n1: u32 = 0x1505_1505;
    let mut n2: u32 = 0x1505_1505;

    let mut i = strlen as isize - 1;
    while i > 0 {
        let ui = i as usize;
        let shift1 = ((strlen - ui) % 30) as u32;
        let shift2 = (ui % 30) as u32;
        let v1 = u32::from(units[ui]).wrapping_shl(shift1);
        let v2 = u32::from(units[ui - 1]).wrapping_shl(shift2);
        n1 = 0x7fff_ffff & (n1 ^ v1);
        n2 = 0x7fff_ffff & (n2 ^ v2);
        i -= 2;
    }

    format!("{:x}", u64::from(n1) + u64::from(n2))
}

/// Verifies a WeChat Read chapter shard whose first 32 characters are the
/// uppercase MD5 digest of the remainder.
pub fn verify_shard(raw: &str) -> Option<&str> {
    if raw.len() <= 32 || !raw.is_char_boundary(32) {
        return None;
    }
    let (header, body) = raw.split_at(32);
    if !header.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let digest = md5_hex(body.as_bytes());
    if header.eq_ignore_ascii_case(&digest) {
        Some(body)
    } else {
        None
    }
}

/// Decodes concatenated verified chapter shards (`e_0 + e_1 + e_3` or `t_0 + t_1`)
/// back into UTF-8 XHTML or plain text.
pub fn decode_shard(data: &str) -> String {
    let mut chars: Vec<char> = data.chars().collect();
    if chars.len() <= 1 {
        return String::new();
    }
    chars.remove(0);

    let len = chars.len();
    let positions = compute_swap_positions(&chars, len);

    if positions.len() >= 2 {
        let mut i = positions.len() - 1;
        loop {
            let p_right = positions[i];
            let p_left = positions[i - 1];
            for j in (0..=1).rev() {
                if p_right + j < len && p_left + j < len {
                    chars.swap(p_right + j, p_left + j);
                }
            }
            if i < 2 {
                break;
            }
            i -= 2;
        }
    }

    let restored: String = chars.into_iter().collect();
    let Some(bytes) = base64_decode(&restored) else {
        return String::new();
    };
    String::from_utf8_lossy(&bytes).into_owned()
}

fn compute_swap_positions(chars: &[char], len: usize) -> Vec<usize> {
    if len < 4 {
        return Vec::new();
    }
    if len < 11 {
        return vec![0, 2];
    }

    let take = 4usize.min(len.div_ceil(10));
    let mut bits = String::new();
    for idx in 0..take {
        let ch = chars[len - 1 - idx] as u32;
        let bin = format!("{ch:b}");
        if let Ok(base4) = u64::from_str_radix(&bin, 4) {
            let _ = write!(&mut bits, "{base4}");
        }
    }

    let modulo = len - take - 2;
    if modulo == 0 {
        return Vec::new();
    }
    let width = modulo.to_string().len();
    let mut out = Vec::with_capacity(10);
    let mut i = 0;
    while out.len() < 10 && i + width < bits.len() {
        if let Ok(v1) = bits[i..i + width].parse::<usize>() {
            out.push(v1 % modulo);
        }
        if i + 1 + width <= bits.len()
            && let Ok(v2) = bits[i + 1..i + 1 + width].parse::<usize>()
        {
            out.push(v2 % modulo);
        }
        i += width;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_matches_rfc1321_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(b"message digest"),
            "f96b697d7cb7938d525a2f31aaf161d0"
        );
        assert_eq!(
            md5_hex(b"abcdefghijklmnopqrstuvwxyz"),
            "c3fcd3d76192e4007dfb496cca67e13b"
        );
    }

    #[test]
    fn calc_hash_matches_known_weread_book_id() {
        assert_eq!(calc_hash("43208843"), "c9c321c07293508bc9c79df");
        // Non-numeric ID (e.g. MP_WXS_...) takes type '4'.
        let mp = calc_hash("MP_WXS_123");
        assert_eq!(&mp[3..5], "42");
        assert!(mp.len() >= 23);
    }

    #[test]
    fn base64_decodes_standard_and_urlsafe_utf8() {
        let bytes = base64_decode("5L2g5aW977yM5LiW55WM").unwrap();
        assert_eq!(String::from_utf8(bytes).unwrap(), "你好，世界");
        assert_eq!(base64_encode("你好，世界".as_bytes()), "5L2g5aW977yM5LiW55WM");
        let bytes = base64_decode("SGVsbG8=").unwrap();
        assert_eq!(String::from_utf8(bytes).unwrap(), "Hello");
        assert_eq!(base64_encode(b"Hello"), "SGVsbG8=");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
    }

    #[test]
    fn verify_and_decode_shard_round_trip() {
        // Encode a known plaintext as Base64, apply the forward swaps + leading char,
        // wrap with uppercase MD5 prefix, then verify + decode back to the original.
        let b64 = "PHA+5L2g5aW977yM5b6u5L+h6K+75LmmPC9wPg=="; // "<p>你好，微信读书</p>"
        let mut chars: Vec<char> = b64.chars().collect();
        let len = chars.len();
        let positions = compute_swap_positions(&chars, len);
        // Forward swaps (reverse of decode's reverse loop).
        let mut i = 0;
        while i + 1 < positions.len() {
            let p_left = positions[i];
            let p_right = positions[i + 1];
            for j in 0..=1 {
                chars.swap(p_left + j, p_right + j);
            }
            i += 2;
        }
        let mut payload = String::from("X");
        payload.extend(chars);

        let digest = md5_hex(payload.as_bytes()).to_ascii_uppercase();
        let raw = format!("{digest}{payload}");

        let verified = verify_shard(&raw).expect("MD5 prefix should validate");
        assert_eq!(verified, payload);
        assert_eq!(decode_shard(verified), "<p>你好，微信读书</p>");
        assert!(verify_shard("00000000000000000000000000000000bad").is_none());
    }

    #[test]
    fn sign_payload_sorts_keys_and_is_deterministic() {
        let s1 = sign_payload(&[("b", "abc".into()), ("a", "1 2".into())]);
        let s2 = sign_payload(&[("a", "1 2".into()), ("b", "abc".into())]);
        assert_eq!(s1, s2);
        assert!(!s1.is_empty());
        assert!(s1.chars().all(|c| c.is_ascii_hexdigit()));
    }
}
