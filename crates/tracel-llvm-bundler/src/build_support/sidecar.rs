use anyhow::{Context, Result, bail};

const UTF8_BOM: char = '\u{FEFF}';
const ARCHIVE_SHA256_KEY: &str = "archive_sha256";
const CONTENT_SHA256_KEY: &str = "content_sha256";
const TRUE_LITERAL: &str = "true";
const FALSE_LITERAL: &str = "false";
const NULL_LITERAL: &str = "null";
const UNICODE_ESCAPE_PREFIX: &str = "\\u";
const MAX_NESTING_DEPTH_COUNT: usize = 128;
const HEX_ESCAPE_LEN_BYTES: usize = 4;
const HEX_RADIX: u32 = 16;
const HIGH_SURROGATE_START: u16 = 0xD800;
const HIGH_SURROGATE_END: u16 = 0xDBFF;
const LOW_SURROGATE_START: u16 = 0xDC00;
const LOW_SURROGATE_END: u16 = 0xDFFF;
const SUPPLEMENTARY_PLANE_OFFSET: u32 = 0x10000;
const SURROGATE_BIT_SHIFT_COUNT: u32 = 10;

/// Parsed checksums from a release sidecar JSON file.
#[derive(Debug, PartialEq, Eq)]
pub struct Sidecar {
    pub archive_sha256: String,
    pub content_sha256: String,
}

impl Sidecar {
    /// Parses `archive_sha256` and `content_sha256` from a top-level JSON object.
    ///
    /// Strips a leading UTF-8 BOM, ignores unknown fields up to a bounded nesting
    /// depth, and rejects duplicate required keys or trailing non-whitespace data.
    pub fn try_from_json(text: &str) -> Result<Self> {
        let text = text.strip_prefix(UTF8_BOM).unwrap_or(text);
        JsonParser::new(text).parse_sidecar()
    }
}

struct JsonParser<'a> {
    input: &'a str,
    pos: usize,
    depth: usize,
}

impl<'a> JsonParser<'a> {
    pub fn new(input: &'a str) -> Self {
        Self {
            input,
            pos: 0,
            depth: 0,
        }
    }

    pub fn parse_sidecar(&mut self) -> Result<Sidecar> {
        self.skip_whitespace();
        self.expect_byte(b'{')?;

        let mut archive_sha256 = None;
        let mut content_sha256 = None;
        self.parse_sidecar_entries(&mut archive_sha256, &mut content_sha256)?;

        self.skip_whitespace();
        if !self.is_eof() {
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
}

impl<'a> JsonParser<'a> {
    fn is_eof(&self) -> bool {
        self.pos >= self.input.len()
    }

    fn peek(&self) -> Option<u8> {
        self.input.as_bytes().get(self.pos).copied()
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.pos += 1;
        }
    }

    fn eat_byte(&mut self, expected: u8) -> bool {
        if self.peek() != Some(expected) {
            return false;
        }
        self.pos += 1;
        true
    }

    fn expect_byte(&mut self, expected: u8) -> Result<()> {
        if self.eat_byte(expected) {
            return Ok(());
        }
        match self.peek() {
            Some(found) => bail!(
                "expected '{}', found '{}' at byte {}",
                expected as char,
                found as char,
                self.pos
            ),
            None => bail!("unexpected end of JSON, expected '{}'", expected as char),
        }
    }

    fn parse_sidecar_entries(
        &mut self,
        archive_sha256: &mut Option<String>,
        content_sha256: &mut Option<String>,
    ) -> Result<()> {
        self.skip_whitespace();
        if self.eat_byte(b'}') {
            return Ok(());
        }
        loop {
            self.skip_whitespace();
            let key = self.parse_string().context("expected object key string")?;
            self.skip_whitespace();
            self.expect_byte(b':')?;
            self.skip_whitespace();
            self.parse_sidecar_field(&key, archive_sha256, content_sha256)?;
            self.skip_whitespace();
            if !self.eat_byte(b',') {
                return self.expect_byte(b'}');
            }
        }
    }

    fn parse_sidecar_field(
        &mut self,
        key: &str,
        archive_sha256: &mut Option<String>,
        content_sha256: &mut Option<String>,
    ) -> Result<()> {
        match key {
            ARCHIVE_SHA256_KEY => {
                self.parse_unique_string_field(archive_sha256, ARCHIVE_SHA256_KEY)
            }
            CONTENT_SHA256_KEY => {
                self.parse_unique_string_field(content_sha256, CONTENT_SHA256_KEY)
            }
            _ => self.skip_value(),
        }
    }

    fn parse_unique_string_field(&mut self, slot: &mut Option<String>, field: &str) -> Result<()> {
        if slot.is_some() {
            bail!("duplicate `{field}` field");
        }
        let value = self
            .parse_string()
            .with_context(|| format!("`{field}` must be a JSON string"))?;
        *slot = Some(value);
        Ok(())
    }

    fn parse_string(&mut self) -> Result<String> {
        self.expect_byte(b'"')?;
        let mut out = String::new();
        while !self.is_eof() {
            if self.eat_byte(b'"') {
                return Ok(out);
            }
            out.push(self.parse_string_char()?);
        }
        bail!("unterminated JSON string")
    }

    fn parse_string_char(&mut self) -> Result<char> {
        match self.peek() {
            Some(b'\\') => self.parse_escape(),
            Some(0x00..=0x1F) => bail!("unescaped control character in JSON string"),
            Some(_) => self.next_char(),
            None => bail!("unterminated JSON string"),
        }
    }

    fn parse_escape(&mut self) -> Result<char> {
        self.pos += 1;
        let esc = self
            .peek()
            .ok_or_else(|| anyhow::anyhow!("unterminated escape sequence"))?;
        self.pos += 1;
        match esc {
            b'"' => Ok('"'),
            b'\\' => Ok('\\'),
            b'/' => Ok('/'),
            b'b' => Ok('\u{0008}'),
            b'f' => Ok('\u{000C}'),
            b'n' => Ok('\n'),
            b'r' => Ok('\r'),
            b't' => Ok('\t'),
            b'u' => self.parse_unicode_escape(),
            other => bail!("invalid escape sequence '\\{}'", other as char),
        }
    }

    fn next_char(&mut self) -> Result<char> {
        let ch = self.input[self.pos..]
            .chars()
            .next()
            .ok_or_else(|| anyhow::anyhow!("unexpected end of JSON string"))?;
        self.pos += ch.len_utf8();
        Ok(ch)
    }

    fn parse_unicode_escape(&mut self) -> Result<char> {
        let code = self.parse_hex_u16()?;
        if (HIGH_SURROGATE_START..=HIGH_SURROGATE_END).contains(&code) {
            return self.parse_surrogate_pair(code);
        }
        char::from_u32(u32::from(code))
            .ok_or_else(|| anyhow::anyhow!("invalid unicode escape \\u{code:04x}"))
    }

    fn parse_surrogate_pair(&mut self, high_surrogate: u16) -> Result<char> {
        if !self.input[self.pos..].starts_with(UNICODE_ESCAPE_PREFIX) {
            bail!("unpaired high surrogate \\u{high_surrogate:04x}");
        }
        self.pos += UNICODE_ESCAPE_PREFIX.len();
        let low = self.parse_hex_u16()?;
        if !(LOW_SURROGATE_START..=LOW_SURROGATE_END).contains(&low) {
            bail!("invalid low surrogate \\u{low:04x}");
        }
        let combined = SUPPLEMENTARY_PLANE_OFFSET
            + ((u32::from(high_surrogate - HIGH_SURROGATE_START) << SURROGATE_BIT_SHIFT_COUNT)
                | u32::from(low - LOW_SURROGATE_START));
        char::from_u32(combined).ok_or_else(|| anyhow::anyhow!("invalid unicode scalar"))
    }

    fn parse_hex_u16(&mut self) -> Result<u16> {
        let end = self.pos + HEX_ESCAPE_LEN_BYTES;
        let Some(bytes) = self.input.as_bytes().get(self.pos..end) else {
            bail!("truncated \\uXXXX escape");
        };
        if !bytes.iter().all(u8::is_ascii_hexdigit) {
            bail!("invalid hex digits in \\u escape at byte {}", self.pos);
        }
        let hex = std::str::from_utf8(bytes)?;
        let val = u16::from_str_radix(hex, HEX_RADIX)?;
        self.pos = end;
        Ok(val)
    }

    fn with_nested_depth(&mut self, parse: impl FnOnce(&mut Self) -> Result<()>) -> Result<()> {
        if self.depth >= MAX_NESTING_DEPTH_COUNT {
            bail!("JSON nesting depth exceeds limit of {MAX_NESTING_DEPTH_COUNT}");
        }
        self.depth += 1;
        let result = parse(self);
        self.depth -= 1;
        result
    }

    fn skip_string(&mut self) -> Result<()> {
        self.parse_string().map(|_| ())
    }

    fn skip_value(&mut self) -> Result<()> {
        self.skip_whitespace();
        match self.peek() {
            Some(b'"') => self.skip_string(),
            Some(b'{') => self.skip_object(),
            Some(b'[') => self.skip_array(),
            Some(b't') => self.expect_literal(TRUE_LITERAL),
            Some(b'f') => self.expect_literal(FALSE_LITERAL),
            Some(b'n') => self.expect_literal(NULL_LITERAL),
            Some(b'-' | b'0'..=b'9') => self.skip_number(),
            Some(b) => bail!("unexpected token '{}' at byte {}", b as char, self.pos),
            None => bail!("unexpected end of JSON value"),
        }
    }

    fn skip_object(&mut self) -> Result<()> {
        self.with_nested_depth(|parser| {
            parser.expect_byte(b'{')?;
            parser.skip_whitespace();
            if parser.eat_byte(b'}') {
                return Ok(());
            }
            loop {
                parser.skip_whitespace();
                parser.skip_string()?;
                parser.skip_whitespace();
                parser.expect_byte(b':')?;
                parser.skip_value()?;
                parser.skip_whitespace();
                if !parser.eat_byte(b',') {
                    return parser.expect_byte(b'}');
                }
            }
        })
    }

    fn skip_array(&mut self) -> Result<()> {
        self.with_nested_depth(|parser| {
            parser.expect_byte(b'[')?;
            parser.skip_whitespace();
            if parser.eat_byte(b']') {
                return Ok(());
            }
            loop {
                parser.skip_value()?;
                parser.skip_whitespace();
                if !parser.eat_byte(b',') {
                    return parser.expect_byte(b']');
                }
            }
        })
    }

    fn expect_literal(&mut self, literal: &str) -> Result<()> {
        if !self.input[self.pos..].starts_with(literal) {
            bail!("expected `{literal}` at byte {}", self.pos);
        }
        self.pos += literal.len();
        Ok(())
    }

    fn skip_number(&mut self) -> Result<()> {
        let _ = self.eat_byte(b'-');
        self.skip_integer()?;
        self.skip_fraction()?;
        self.skip_exponent()
    }

    fn skip_integer(&mut self) -> Result<()> {
        if self.eat_byte(b'0') {
            return Ok(());
        }
        if !matches!(self.peek(), Some(b'1'..=b'9')) {
            bail!("invalid JSON number at byte {}", self.pos);
        }
        self.skip_digits();
        Ok(())
    }

    fn skip_digits(&mut self) {
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            self.pos += 1;
        }
    }

    fn skip_fraction(&mut self) -> Result<()> {
        if !self.eat_byte(b'.') {
            return Ok(());
        }
        let frac_start = self.pos;
        self.skip_digits();
        if self.pos == frac_start {
            bail!("invalid JSON fraction at byte {}", self.pos);
        }
        Ok(())
    }

    fn skip_exponent(&mut self) -> Result<()> {
        if !self.eat_byte(b'e') && !self.eat_byte(b'E') {
            return Ok(());
        }
        let _ = self.eat_byte(b'+') || self.eat_byte(b'-');
        let exp_start = self.pos;
        self.skip_digits();
        if self.pos == exp_start {
            bail!("invalid JSON exponent at byte {}", self.pos);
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
        let sidecar = Sidecar::try_from_json(json).unwrap();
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
    fn strips_utf8_bom() {
        let json = "\u{FEFF}{\"archive_sha256\":\"aaa\",\"content_sha256\":\"bbb\"}";
        let sidecar = Sidecar::try_from_json(json).unwrap();
        assert_eq!(sidecar.archive_sha256, "aaa");
        assert_eq!(sidecar.content_sha256, "bbb");
    }

    #[test]
    fn handles_reordered_fields() {
        let json = r#"{"content_sha256":"bbb","archive_sha256":"aaa"}"#;
        let sidecar = Sidecar::try_from_json(json).unwrap();
        assert_eq!(sidecar.archive_sha256, "aaa");
        assert_eq!(sidecar.content_sha256, "bbb");
    }

    #[test]
    fn skips_nested_and_extra_fields() {
        let json = r#"{
            "note": "contains \"archive_sha256\": \"fake\"",
            "nested": { "archive_sha256": "wrong", "arr": [1, 2, {"k": "v"}] },
            "archive_sha256": "real_archive",
            "content_sha256": "real_content"
        }"#;
        let sidecar = Sidecar::try_from_json(json).unwrap();
        assert_eq!(sidecar.archive_sha256, "real_archive");
        assert_eq!(sidecar.content_sha256, "real_content");
    }

    #[test]
    fn decodes_standard_string_escapes() {
        let json = r#"{"archive_sha256":"\"\\\/\b\f\n\r\t","content_sha256":"ok"}"#;
        let sidecar = Sidecar::try_from_json(json).unwrap();
        assert_eq!(sidecar.archive_sha256, "\"\\/\u{0008}\u{000C}\n\r\t");
    }

    #[test]
    fn decodes_unicode_ascii_escape() {
        let json = r#"{"archive_sha256":"a","content_sha256":"real_\u0063ontent"}"#;
        let sidecar = Sidecar::try_from_json(json).unwrap();
        assert_eq!(sidecar.content_sha256, "real_content");
    }

    #[test]
    fn decodes_utf16_surrogate_pair() {
        let json = r#"{"archive_sha256":"\uD83D\uDE00","content_sha256":"ok"}"#;
        let sidecar = Sidecar::try_from_json(json).unwrap();
        assert_eq!(sidecar.archive_sha256, "😀");
    }

    #[test]
    fn preserves_non_ascii_utf8_characters() {
        let json = r#"{"archive_sha256":"café-🦀","content_sha256":"ok"}"#;
        let sidecar = Sidecar::try_from_json(json).unwrap();
        assert_eq!(sidecar.archive_sha256, "café-🦀");
    }

    #[test]
    fn skips_empty_array_and_empty_object_values() {
        let json = r#"{"a":[],"o":{},"archive_sha256":"aaa","content_sha256":"bbb"}"#;
        let sidecar = Sidecar::try_from_json(json).unwrap();
        assert_eq!(sidecar.archive_sha256, "aaa");
        assert_eq!(sidecar.content_sha256, "bbb");
    }

    #[test]
    fn skips_negative_fractional_and_exponent_numbers() {
        let json =
            r#"{"nums":[0,-0,1.25,1e-2,1E+3,-42.5e10],"archive_sha256":"a","content_sha256":"b"}"#;
        let sidecar = Sidecar::try_from_json(json).unwrap();
        assert_eq!(sidecar.archive_sha256, "a");
    }

    #[test]
    fn skips_boolean_and_null_literals() {
        let json = r#"{"t":true,"f":false,"n":null,"archive_sha256":"a","content_sha256":"b"}"#;
        let sidecar = Sidecar::try_from_json(json).unwrap();
        assert_eq!(sidecar.archive_sha256, "a");
    }

    #[test]
    fn rejects_empty_object() {
        assert!(Sidecar::try_from_json("{}").is_err());
    }

    #[test]
    fn rejects_missing_archive_sha256() {
        assert!(Sidecar::try_from_json(r#"{"content_sha256": "bbb"}"#).is_err());
    }

    #[test]
    fn rejects_missing_content_sha256() {
        assert!(Sidecar::try_from_json(r#"{"archive_sha256": "aaa"}"#).is_err());
    }

    #[test]
    fn rejects_non_string_archive_sha256() {
        assert!(
            Sidecar::try_from_json(r#"{"archive_sha256": 123, "content_sha256": "bbb"}"#).is_err()
        );
    }

    #[test]
    fn rejects_non_string_content_sha256() {
        assert!(
            Sidecar::try_from_json(r#"{"archive_sha256": "aaa", "content_sha256": 123}"#).is_err()
        );
    }

    #[test]
    fn rejects_duplicate_archive_sha256() {
        assert!(
            Sidecar::try_from_json(
                r#"{"archive_sha256": "a", "archive_sha256": "b", "content_sha256": "c"}"#
            )
            .is_err()
        );
    }

    #[test]
    fn rejects_duplicate_content_sha256() {
        assert!(
            Sidecar::try_from_json(
                r#"{"archive_sha256": "a", "content_sha256": "b", "content_sha256": "c"}"#
            )
            .is_err()
        );
    }

    #[test]
    fn rejects_excessive_nesting_depth() {
        let open = "[".repeat(MAX_NESTING_DEPTH_COUNT + 1);
        let close = "]".repeat(MAX_NESTING_DEPTH_COUNT + 1);
        let json = format!(r#"{{"deep":{open}{close},"archive_sha256":"a","content_sha256":"b"}}"#);
        assert!(Sidecar::try_from_json(&json).is_err());
    }

    #[test]
    fn rejects_multibyte_utf8_in_unicode_escape() {
        let json = "{\"archive_sha256\":\"\\u123é\",\"content_sha256\":\"b\"}";
        assert!(Sidecar::try_from_json(json).is_err());
    }

    #[test]
    fn rejects_leading_plus_in_unicode_escape() {
        let json = r#"{"archive_sha256":"\u+041","content_sha256":"b"}"#;
        assert!(Sidecar::try_from_json(json).is_err());
    }

    #[test]
    fn rejects_truncated_unicode_escape() {
        let json = r#"{"archive_sha256":"\u12"#;
        assert!(Sidecar::try_from_json(json).is_err());
    }

    #[test]
    fn rejects_invalid_hex_in_unicode_escape() {
        let json = r#"{"archive_sha256":"\uZZZZ","content_sha256":"b"}"#;
        assert!(Sidecar::try_from_json(json).is_err());
    }

    #[test]
    fn rejects_unpaired_high_surrogate() {
        let json = r#"{"archive_sha256":"\uD83D","content_sha256":"b"}"#;
        assert!(Sidecar::try_from_json(json).is_err());
    }

    #[test]
    fn rejects_invalid_low_surrogate() {
        let json = r#"{"archive_sha256":"\uD83D\u0041","content_sha256":"b"}"#;
        assert!(Sidecar::try_from_json(json).is_err());
    }

    #[test]
    fn rejects_lone_low_surrogate() {
        let json = r#"{"archive_sha256":"\uDC00","content_sha256":"b"}"#;
        assert!(Sidecar::try_from_json(json).is_err());
    }

    #[test]
    fn rejects_invalid_escape_sequence() {
        let json = r#"{"archive_sha256":"\x","content_sha256":"b"}"#;
        assert!(Sidecar::try_from_json(json).is_err());
    }

    #[test]
    fn rejects_unterminated_escape_sequence() {
        let json = "{\"archive_sha256\":\"\\";
        assert!(Sidecar::try_from_json(json).is_err());
    }

    #[test]
    fn rejects_unterminated_string() {
        let json = r#"{"archive_sha256":"abc"#;
        assert!(Sidecar::try_from_json(json).is_err());
    }

    #[test]
    fn rejects_unescaped_control_character() {
        let json = "{\"archive_sha256\":\"a\nb\",\"content_sha256\":\"c\"}";
        assert!(Sidecar::try_from_json(json).is_err());
    }

    #[test]
    fn rejects_invalid_number_bare_minus() {
        let json = r#"{"x":-,"archive_sha256":"a","content_sha256":"b"}"#;
        assert!(Sidecar::try_from_json(json).is_err());
    }

    #[test]
    fn rejects_invalid_number_trailing_dot() {
        let json = r#"{"x":1.,"archive_sha256":"a","content_sha256":"b"}"#;
        assert!(Sidecar::try_from_json(json).is_err());
    }

    #[test]
    fn rejects_invalid_number_missing_exponent_digits() {
        let json = r#"{"x":1e,"archive_sha256":"a","content_sha256":"b"}"#;
        assert!(Sidecar::try_from_json(json).is_err());
    }

    #[test]
    fn rejects_invalid_literal() {
        let json = r#"{"x":tru,"archive_sha256":"a","content_sha256":"b"}"#;
        assert!(Sidecar::try_from_json(json).is_err());
    }

    #[test]
    fn rejects_missing_colon() {
        let json = r#"{"archive_sha256" "a","content_sha256":"b"}"#;
        assert!(Sidecar::try_from_json(json).is_err());
    }

    #[test]
    fn rejects_unexpected_token() {
        let json = r#"{"x":@,"archive_sha256":"a","content_sha256":"b"}"#;
        assert!(Sidecar::try_from_json(json).is_err());
    }

    #[test]
    fn rejects_unexpected_eof() {
        assert!(Sidecar::try_from_json("{").is_err());
    }

    #[test]
    fn rejects_non_object_json() {
        assert!(Sidecar::try_from_json(r#"["a", "b"]"#).is_err());
    }

    #[test]
    fn rejects_trailing_comma() {
        assert!(Sidecar::try_from_json(r#"{"archive_sha256": "a",}"#).is_err());
    }

    #[test]
    fn rejects_trailing_garbage() {
        assert!(
            Sidecar::try_from_json(r#"{"archive_sha256": "a", "content_sha256": "b"} trailing"#)
                .is_err()
        );
    }
}
