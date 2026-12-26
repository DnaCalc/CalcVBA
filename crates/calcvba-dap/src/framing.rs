//! Debug Adapter Protocol framing: `Content-Length` headers and a JSON body.
//!
//! Reading tolerates a client that counts UTF-16 characters instead of UTF-8 bytes (DNA Kode's
//! client did on 2026-12-08): a body that is not yet complete JSON is read on until it is.
//! Writing escapes every non-ASCII character, so bytes and characters count the same.

use std::io::{self, BufRead, Write};

use serde_json::Value;

const MAX_BODY: usize = 64 << 20;
const MAX_HEADER: usize = 4096;
const MAX_HEADERS: usize = 64;

/// Read one message; `Ok(None)` at end of stream.
pub fn read_dap(input: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut length: Option<usize> = None;
    let mut line = String::new();
    let mut lines = 0;
    loop {
        line.clear();
        lines += 1;
        if lines > MAX_HEADERS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "more than 64 DAP header lines",
            ));
        }
        if io::Read::take(&mut *input, MAX_HEADER as u64 + 1).read_line(&mut line)? == 0 {
            return Ok(None);
        }
        if line.len() > MAX_HEADER {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "a DAP header line longer than 4 KiB",
            ));
        }
        let header = line.trim_end_matches(['\r', '\n']);
        if header.is_empty() {
            if length.is_some() {
                break;
            }
            continue;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.trim().eq_ignore_ascii_case("Content-Length")
        {
            length =
                Some(value.trim().parse().map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "bad Content-Length")
                })?);
        }
    }
    let length = length.unwrap_or(0);
    if length > MAX_BODY {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "a DAP body longer than 64 MiB",
        ));
    }
    let mut body = vec![0u8; length];
    input.read_exact(&mut body)?;
    loop {
        match serde_json::from_slice::<Value>(&body) {
            Ok(value) => return Ok(Some(value)),
            // A UTF-16 unit is at most three bytes of UTF-8. Only a `}` can complete the object.
            Err(error) if error.is_eof() && body.len() < length.saturating_mul(3) => loop {
                let mut byte = [0u8; 1];
                input.read_exact(&mut byte)?;
                body.push(byte[0]);
                if byte[0] == b'}' || body.len() >= length.saturating_mul(3) {
                    break;
                }
            },
            Err(error) => return Err(io::Error::new(io::ErrorKind::InvalidData, error)),
        }
    }
}

/// JSON text with every non-ASCII character written as a `\u` escape.
pub fn ascii_json(value: &Value) -> String {
    let text = value.to_string();
    if text.is_ascii() {
        return text;
    }
    let mut out = String::with_capacity(text.len() + 16);
    for c in text.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let mut units = [0u16; 2];
            for unit in c.encode_utf16(&mut units) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

pub fn write_dap(out: &mut impl Write, value: &Value) -> io::Result<()> {
    let body = ascii_json(value);
    write!(out, "Content-Length: {}\r\n\r\n{body}", body.len())?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_message_reads_back_and_non_ascii_text_is_escaped() {
        let message =
            json!({"seq": 1, "type": "event", "event": "output", "body": {"output": "é😀\n"}});
        let mut bytes = Vec::new();
        write_dap(&mut bytes, &message).unwrap();
        assert!(bytes.is_ascii());
        let text = String::from_utf8(bytes.clone()).unwrap();
        let escaped = ["u00e9", "ud83d", "ude00"]
            .map(|unit| format!("\\{unit}"))
            .concat();
        assert!(text.contains(&escaped), "{text}");
        assert_eq!(read_dap(&mut bytes.as_slice()).unwrap(), Some(message));
    }

    #[test]
    fn an_endless_header_line_is_refused_at_its_limit() {
        let endless = std::io::Read::take(std::io::repeat(b'C'), 64 << 20);
        let mut input = std::io::BufReader::new(endless);
        let error = read_dap(&mut input).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn headers_without_end_and_a_body_past_the_limit_are_refused() {
        for bytes in [
            "X: y\r\n".repeat(100),
            format!("Content-Length: {}\r\n\r\n{{}}", MAX_BODY + 1),
        ] {
            let error = read_dap(&mut bytes.as_bytes()).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn a_length_counted_in_utf16_units_still_reads_the_whole_body() {
        let body =
            r#"{"seq":2,"type":"request","command":"evaluate","arguments":{"expression":"é"}}"#;
        let short = body.chars().count();
        let next = r#"{"seq":3,"type":"request","command":"threads"}"#;
        let stream = format!(
            "Content-Length: {short}\r\n\r\n{body}Content-Length: {}\r\n\r\n{next}",
            next.len()
        );
        let mut input = stream.as_bytes();
        let first = read_dap(&mut input).unwrap().unwrap();
        assert_eq!(first["arguments"]["expression"], "é");
        let second = read_dap(&mut input).unwrap().unwrap();
        assert_eq!(second["command"], "threads");
        assert_eq!(read_dap(&mut input).unwrap(), None);
    }
}
