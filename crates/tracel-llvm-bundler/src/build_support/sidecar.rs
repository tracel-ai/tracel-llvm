use anyhow::{Context, Result, bail};

/// Parsed checksums from a release sidecar JSON file.
#[derive(Debug, PartialEq, Eq)]
pub struct Sidecar {
    pub archive_sha256: String,
    pub content_sha256: String,
}

/// Parses `archive_sha256` and `content_sha256` from a top-level JSON object.
pub fn parse_sidecar(text: &str) -> Result<Sidecar> {
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(text);
    let mut parser = JsonParser::new(text);
    parser.skip_whitespace();
    parser.expect_byte(b'{')?;

    let mut archive_sha256 = None;
    let mut content_sha256 = None;

    parser.skip_whitespace();
    if !parser.eat_byte(b'}') {
        loop {
            parser.skip_whitespace();
            let key = parser
                .parse_string()
                .context("expected object key string")?;
            parser.skip_whitespace();
            parser.expect_byte(b':')?;
            parser.skip_whitespace();

            match key.as_str() {
                "archive_sha256" => {
                    archive_sha256 = Some(
                        parser
                            .parse_string()
                            .context("`archive_sha256` must be a JSON string")?,
                    );
                }
                "content_sha256" => {
                    content_sha256 = Some(
                        parser
                            .parse_string()
                            .context("`content_sha256` must be a JSON string")?,
                    );
                }
                _ => parser.skip_value()?,
            }

            parser.skip_whitespace();
            if parser.eat_byte(b',') {
                continue;
            }
            parser.expect_byte(b'}')?;
            break;
        }
    }

    parser.skip_whitespace();
    if !parser.is_eof() {
        bail!("unexpected trailing data after JSON object");
    }

    let archive_sha256 =
        archive_sha256.ok_or_else(|| anyhow::anyhow!("missing `archive_sha256` field"))?;
    let content_sha256 =
        content_sha256.ok_or_else(|| anyhow::anyhow!("missing `content_sha256` field"))?;

    Ok(Sidecar {
        archive_sha256,
        content_sha256,
    })
}

struct JsonParser<'a> {
    input: &'a str,
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self { input, pos: 0 }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.input.len()
    }

    fn peek(&self) -> Option<u8> {
        self.input.as_bytes().get(self.pos).copied()
    }

    fn skip_whitespace(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn eat_byte(&mut self, expected: u8) -> bool {
        if self.peek() == Some(expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect_byte(&mut self, expected: u8) -> Result<()> {
        match self.peek() {
            Some(b) if b == expected => {
                self.pos += 1;
                Ok(())
            }
            Some(found) => bail!(
                "expected '{}', found '{}' at byte {}",
                expected as char,
                found as char,
                self.pos
            ),
            None => bail!("unexpected end of JSON, expected '{}'", expected as char),
        }
    }

    fn parse_string(&mut self) -> Result<String> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        let bytes = self.input.as_bytes();

        while self.pos < bytes.len() {
            let b = bytes[self.pos];
            match b {
                b'"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                b'\\' => {
                    self.pos += 1;
                    let esc = self
                        .peek()
                        .ok_or_else(|| anyhow::anyhow!("unterminated escape sequence"))?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => out.push(self.parse_unicode_escape()?),
                        other => bail!("invalid escape sequence '\\{}'", other as char),
                    }
                }
                0x00..=0x1F => bail!("unescaped control character in JSON string"),
                _ => {
                    let ch = self.input[self.pos..]
                        .chars()
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("unexpected end of JSON string"))?;
                    out.push(ch);
                    self.pos += ch.len_utf8();
                }
            }
        }

        bail!("unterminated JSON string")
    }

    fn parse_unicode_escape(&mut self) -> Result<char> {
        let code = self.parse_hex_u16()?;
        if (0xD800..=0xDBFF).contains(&code) {
            if !self.input[self.pos..].starts_with("\\u") {
                bail!("unpaired high surrogate \\u{code:04x}");
            }
            self.pos += 2;
            let low = self.parse_hex_u16()?;
            if !(0xDC00..=0xDFFF).contains(&low) {
                bail!("invalid low surrogate \\u{low:04x}");
            }
            let combined = 0x10000 + (((code as u32 - 0xD800) << 10) | (low as u32 - 0xDC00));
            char::from_u32(combined).ok_or_else(|| anyhow::anyhow!("invalid unicode scalar"))
        } else {
            char::from_u32(code as u32)
                .ok_or_else(|| anyhow::anyhow!("invalid unicode escape \\u{code:04x}"))
        }
    }

    fn parse_hex_u16(&mut self) -> Result<u16> {
        let end = self.pos + 4;
        if end > self.input.len() {
            bail!("truncated \\uXXXX escape");
        }
        let hex = &self.input[self.pos..end];
        let val = u16::from_str_radix(hex, 16)
            .with_context(|| format!("invalid hex digits in \\u{hex}"))?;
        self.pos = end;
        Ok(val)
    }

    fn skip_value(&mut self) -> Result<()> {
        self.skip_whitespace();
        match self.peek() {
            Some(b'"') => {
                let _ = self.parse_string()?;
                Ok(())
            }
            Some(b'{') => self.skip_object(),
            Some(b'[') => self.skip_array(),
            Some(b't') => self.expect_literal("true"),
            Some(b'f') => self.expect_literal("false"),
            Some(b'n') => self.expect_literal("null"),
            Some(b'-' | b'0'..=b'9') => self.skip_number(),
            Some(b) => bail!("unexpected token '{}' at byte {}", b as char, self.pos),
            None => bail!("unexpected end of JSON value"),
        }
    }

    fn skip_object(&mut self) -> Result<()> {
        self.expect_byte(b'{')?;
        self.skip_whitespace();
        if self.eat_byte(b'}') {
            return Ok(());
        }
        loop {
            self.skip_whitespace();
            let _ = self.parse_string()?;
            self.skip_whitespace();
            self.expect_byte(b':')?;
            self.skip_value()?;
            self.skip_whitespace();
            if self.eat_byte(b',') {
                continue;
            }
            self.expect_byte(b'}')?;
            return Ok(());
        }
    }

    fn skip_array(&mut self) -> Result<()> {
        self.expect_byte(b'[')?;
        self.skip_whitespace();
        if self.eat_byte(b']') {
            return Ok(());
        }
        loop {
            self.skip_value()?;
            self.skip_whitespace();
            if self.eat_byte(b',') {
                continue;
            }
            self.expect_byte(b']')?;
            return Ok(());
        }
    }

    fn expect_literal(&mut self, literal: &str) -> Result<()> {
        if self.input[self.pos..].starts_with(literal) {
            self.pos += literal.len();
            Ok(())
        } else {
            bail!("expected `{literal}` at byte {}", self.pos)
        }
    }

    fn skip_number(&mut self) -> Result<()> {
        let start = self.pos;
        let _ = self.eat_byte(b'-');
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => bail!("invalid JSON number at byte {start}"),
        }
        if self.eat_byte(b'.') {
            let frac_start = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == frac_start {
                bail!("invalid JSON fraction at byte {start}");
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let exp_start = self.pos;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == exp_start {
                bail!("invalid JSON exponent at byte {start}");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_release_sidecar() {
        let json = r#"{
  "archive_sha256": "c394bb1b10ac785f16d3d92d688a9343ba869f720e9cf9ca3f1abf2f401f165f",
  "content_sha256": "d1b44f818d17fd882d938a625017b31234fc8b726c190b2a5c324e2be3551bbf",
  "created_at_utc": "2026-10-19T16:10:06Z",
  "platform": "linux-x64",
  "release_number": "4",
  "version": "23.1.0"
}"#;
        let sidecar = parse_sidecar(json).unwrap();
        assert_eq!(
            sidecar,
            Sidecar {
                archive_sha256: "c394bb1b10ac785f16d3d92d688a9343ba869f720e9cf9ca3f1abf2f401f165f"
                    .into(),
                content_sha256: "d1b44f818d17fd882d938a625017b31234fc8b726c190b2a5c324e2be3551bbf"
                    .into(),
            }
        );
    }

    #[test]
    fn strips_utf8_bom_and_handles_reordered_fields() {
        let json = "\u{FEFF}{\"content_sha256\":\"bbb\",\"archive_sha256\":\"aaa\"}";
        let sidecar = parse_sidecar(json).unwrap();
        assert_eq!(sidecar.archive_sha256, "aaa");
        assert_eq!(sidecar.content_sha256, "bbb");
    }

    #[test]
    fn skips_nested_and_tricky_extra_fields() {
        let json = r#"{
            "note": "contains \"archive_sha256\": \"fake\"",
            "nested": { "archive_sha256": "wrong", "arr": [1, -2.5e+3, true, false, null, {}] },
            "archive_sha256": "real_archive",
            "content_sha256": "real_\u0063ontent"
        }"#;
        let sidecar = parse_sidecar(json).unwrap();
        assert_eq!(sidecar.archive_sha256, "real_archive");
        assert_eq!(sidecar.content_sha256, "real_content");
    }

    #[test]
    fn rejects_missing_archive_sha256() {
        assert!(parse_sidecar(r#"{"content_sha256": "bbb"}"#).is_err());
    }

    #[test]
    fn rejects_missing_content_sha256() {
        assert!(parse_sidecar(r#"{"archive_sha256": "aaa"}"#).is_err());
    }

    #[test]
    fn rejects_non_string_checksum_value() {
        assert!(parse_sidecar(r#"{"archive_sha256": 123, "content_sha256": "bbb"}"#).is_err());
    }

    #[test]
    fn rejects_trailing_garbage() {
        assert!(
            parse_sidecar(r#"{"archive_sha256": "a", "content_sha256": "b"} trailing"#).is_err()
        );
    }

    #[test]
    fn rejects_malformed_json() {
        assert!(parse_sidecar("not json").is_err());
        assert!(parse_sidecar(r#"{"archive_sha256": "a",}"#).is_err());
    }
}
