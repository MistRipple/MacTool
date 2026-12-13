use crate::core::i18n::Lang;

/// Built-in Quick Actions for transforming text clipboard entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextQuickAction {
    TrimWhitespace,
    RemoveBlankLines,
    JoinLinesSingleSpace,
    Uppercase,
    Lowercase,
    TitleCase,
    JsonPretty,
    JsonMinify,
    Base64Encode,
    Base64Decode,
    UrlEncode,
    UrlDecode,
}

impl TextQuickAction {
    pub const ALL: &'static [TextQuickAction] = &[
        TextQuickAction::TrimWhitespace,
        TextQuickAction::RemoveBlankLines,
        TextQuickAction::JoinLinesSingleSpace,
        TextQuickAction::Uppercase,
        TextQuickAction::Lowercase,
        TextQuickAction::TitleCase,
        TextQuickAction::JsonPretty,
        TextQuickAction::JsonMinify,
        TextQuickAction::Base64Encode,
        TextQuickAction::Base64Decode,
        TextQuickAction::UrlEncode,
        TextQuickAction::UrlDecode,
    ];

    pub fn label(self) -> &'static str {
        self.label_i18n(Lang::Zh)
    }

    pub fn label_i18n(self, lang: Lang) -> &'static str {
        match (lang, self) {
            (Lang::Zh, TextQuickAction::TrimWhitespace) => "去除首尾空白",
            (Lang::Zh, TextQuickAction::RemoveBlankLines) => "去除空行",
            (Lang::Zh, TextQuickAction::JoinLinesSingleSpace) => "合并为单行",
            (Lang::Zh, TextQuickAction::Uppercase) => "转为全大写 (UPPERCASE)",
            (Lang::Zh, TextQuickAction::Lowercase) => "转为全小写 (lowercase)",
            (Lang::Zh, TextQuickAction::TitleCase) => "词首字母大写 (Title Case)",
            (Lang::Zh, TextQuickAction::JsonPretty) => "JSON 格式化",
            (Lang::Zh, TextQuickAction::JsonMinify) => "JSON 压缩为单行",
            (Lang::Zh, TextQuickAction::Base64Encode) => "Base64 编码",
            (Lang::Zh, TextQuickAction::Base64Decode) => "Base64 解码",
            (Lang::Zh, TextQuickAction::UrlEncode) => "URL 编码",
            (Lang::Zh, TextQuickAction::UrlDecode) => "URL 解码",
            (Lang::En, TextQuickAction::TrimWhitespace) => "Trim Whitespace",
            (Lang::En, TextQuickAction::RemoveBlankLines) => "Remove Blank Lines",
            (Lang::En, TextQuickAction::JoinLinesSingleSpace) => "Join Lines",
            (Lang::En, TextQuickAction::Uppercase) => "UPPERCASE",
            (Lang::En, TextQuickAction::Lowercase) => "lowercase",
            (Lang::En, TextQuickAction::TitleCase) => "Title Case",
            (Lang::En, TextQuickAction::JsonPretty) => "Format JSON",
            (Lang::En, TextQuickAction::JsonMinify) => "Minify JSON",
            (Lang::En, TextQuickAction::Base64Encode) => "Base64 Encode",
            (Lang::En, TextQuickAction::Base64Decode) => "Base64 Decode",
            (Lang::En, TextQuickAction::UrlEncode) => "URL Encode",
            (Lang::En, TextQuickAction::UrlDecode) => "URL Decode",
        }
    }
}

pub fn apply_text_action(input: &str, action: TextQuickAction) -> Result<String, String> {
    match action {
        TextQuickAction::TrimWhitespace => Ok(input
            .lines()
            .map(str::trim)
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_string()),
        TextQuickAction::RemoveBlankLines => Ok(input
            .lines()
            .filter(|l| !l.trim().is_empty())
            .collect::<Vec<_>>()
            .join("\n")),
        TextQuickAction::JoinLinesSingleSpace => {
            Ok(input.split_whitespace().collect::<Vec<_>>().join(" "))
        }
        TextQuickAction::Uppercase => Ok(input.to_uppercase()),
        TextQuickAction::Lowercase => Ok(input.to_lowercase()),
        TextQuickAction::TitleCase => Ok(to_title_case(input)),
        TextQuickAction::JsonPretty | TextQuickAction::JsonMinify => {
            let val: serde_json::Value =
                serde_json::from_str(input.trim()).map_err(|e| format!("不是合法 JSON：{e}"))?;
            if action == TextQuickAction::JsonPretty {
                serde_json::to_string_pretty(&val)
            } else {
                serde_json::to_string(&val)
            }
            .map_err(|e| format!("JSON 格式化失败：{e}"))
        }
        TextQuickAction::Base64Encode => Ok(base64_encode(input.as_bytes())),
        TextQuickAction::Base64Decode => {
            let bytes = base64_decode(input.trim())?;
            String::from_utf8(bytes).map_err(|_| "Base64 解码结果不是有效的 UTF-8 文本".to_string())
        }
        TextQuickAction::UrlEncode => Ok(url_encode(input)),
        TextQuickAction::UrlDecode => url_decode(input),
    }
}

fn to_title_case(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut new_word = true;
    for ch in input.chars() {
        if ch.is_whitespace() || matches!(ch, '-' | '_' | '/') {
            new_word = true;
            out.push(ch);
        } else if new_word {
            for up in ch.to_uppercase() {
                out.push(up);
            }
            new_word = false;
        } else {
            for lo in ch.to_lowercase() {
                out.push(lo);
            }
        }
    }
    out
}

const B64_TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    let mut i = 0;
    while i < data.len() {
        let b0 = data[i];
        let b1 = if i + 1 < data.len() { data[i + 1] } else { 0 };
        let b2 = if i + 2 < data.len() { data[i + 2] } else { 0 };

        out.push(B64_TABLE[(b0 >> 2) as usize] as char);
        out.push(B64_TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if i + 1 < data.len() {
            out.push(B64_TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        } else {
            out.push('=');
        }
        if i + 2 < data.len() {
            out.push(B64_TABLE[(b2 & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        i += 3;
    }
    out
}

pub fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    if input
        .bytes()
        .any(|b| b.is_ascii_whitespace() || matches!(b, b'-' | b'_'))
    {
        let clean: Vec<u8> = input
            .bytes()
            .filter(|b| !b.is_ascii_whitespace())
            .map(|b| match b {
                b'-' => b'+',
                b'_' => b'/',
                _ => b,
            })
            .collect();
        decode_canonical_base64(&clean)
    } else {
        decode_canonical_base64(input.as_bytes())
    }
}

/// The format emitted by the backup writer, with the standard alphabet and padding.
pub(crate) fn decode_canonical_base64(clean: &[u8]) -> Result<Vec<u8>, String> {
    if !clean.len().is_multiple_of(4) {
        return Err("Base64 长度无效".to_string());
    }
    let val = |b: u8| -> Result<u8, String> {
        match b {
            b'A'..=b'Z' => Ok(b - b'A'),
            b'a'..=b'z' => Ok(b - b'a' + 26),
            b'0'..=b'9' => Ok(b - b'0' + 52),
            b'+' => Ok(62),
            b'/' => Ok(63),
            _ => Err(format!("无效 Base64 字符: {}", b as char)),
        }
    };
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for (i, chunk) in clean.chunks_exact(4).enumerate() {
        let last = (i + 1) * 4 == clean.len();
        let v0 = val(chunk[0])?;
        let v1 = val(chunk[1])?;
        out.push((v0 << 2) | (v1 >> 4));
        if chunk[2] == b'=' {
            if !last || chunk[3] != b'=' || v1 & 15 != 0 {
                return Err("Base64 填充无效".into());
            }
            continue;
        }
        let v2 = val(chunk[2])?;
        out.push((v1 << 4) | (v2 >> 2));
        if chunk[3] == b'=' {
            if !last || v2 & 3 != 0 {
                return Err("Base64 填充无效".into());
            }
        } else {
            out.push((v2 << 6) | val(chunk[3])?);
        }
    }
    Ok(out)
}

fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

fn url_decode(input: &str) -> Result<String, String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let digits = bytes.get(i + 1..i + 3).ok_or("不完整的百分号编码")?;
                if !digits.iter().all(u8::is_ascii_hexdigit) {
                    return Err("无效的百分号编码".into());
                }
                let hex = std::str::from_utf8(digits).expect("ASCII hex digits");
                let decoded =
                    u8::from_str_radix(hex, 16).map_err(|_| format!("无效百分号编码: %{hex}"))?;
                out.push(decoded);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| "URL 解码结果不是有效的 UTF-8 文本".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transformations_and_invalid_encodings() {
        use TextQuickAction::*;
        for (action, input, expected) in [
            (TrimWhitespace, "  one \n two  ", "one\ntwo"),
            (RemoveBlankLines, "one\n \ntwo", "one\ntwo"),
            (JoinLinesSingleSpace, "one\t 二\nthree", "one 二 three"),
            (Uppercase, "Straße", "STRASSE"),
            (Lowercase, "ABC", "abc"),
            (TitleCase, "mixed-CASE", "Mixed-Case"),
            (JsonPretty, "[1]", "[\n  1\n]"),
            (JsonMinify, "[ 1 ]", "[1]"),
            (Base64Encode, "M", "TQ=="),
            (Base64Decode, " TQ==\n", "M"),
            (UrlEncode, "+ /", "%2B%20%2F"),
            (UrlDecode, "%2B+%2F", "+ /"),
        ] {
            assert_eq!(apply_text_action(input, action).unwrap(), expected);
        }
        assert_eq!(base64_decode(" -_8=\n").unwrap(), [0xfb, 0xff]);
        assert_eq!(decode_canonical_base64(b"+/8=").unwrap(), [0xfb, 0xff]);
        assert!(decode_canonical_base64(b"-_8=").is_err());
        assert!(decode_canonical_base64(b"+/8=\n").is_err());
        let large = "1234567890123456789012345678901234567890";
        for action in [JsonPretty, JsonMinify] {
            assert_eq!(apply_text_action(large, action).unwrap(), large);
        }
        for invalid in ["TQ=A", "TQ==TQ==", "TWF=", "TR=="] {
            assert!(apply_text_action(invalid, Base64Decode).is_err());
        }
        for invalid in ["%", "%1", "%+F", "%FG", "%FF"] {
            assert!(apply_text_action(invalid, UrlDecode).is_err());
        }
    }

    #[test]
    fn quick_actions_work() {
        assert_eq!(
            apply_text_action("  a \n\n  b  ", TextQuickAction::RemoveBlankLines).unwrap(),
            "  a \n  b  "
        );
        assert_eq!(
            apply_text_action("hello_world foo", TextQuickAction::TitleCase).unwrap(),
            "Hello_World Foo"
        );
        assert_eq!(
            apply_text_action(r#"{"b":1,"a":2}"#, TextQuickAction::JsonMinify).unwrap(),
            r#"{"a":2,"b":1}"#
        );
        let enc = apply_text_action("你好 Reko!", TextQuickAction::Base64Encode).unwrap();
        assert_eq!(
            apply_text_action(&enc, TextQuickAction::Base64Decode).unwrap(),
            "你好 Reko!"
        );
        let uenc = apply_text_action("hello 世界", TextQuickAction::UrlEncode).unwrap();
        assert_eq!(
            apply_text_action(&uenc, TextQuickAction::UrlDecode).unwrap(),
            "hello 世界"
        );
    }
}
