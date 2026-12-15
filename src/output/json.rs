use std::fmt::Write as _;
use std::io::{self, Write};

use anstream::{AutoStream, ColorChoice};
use serde_json::Value;

use super::style::is_unsafe;

pub fn print_json(value: &Value) {
    let mut text = to_terminal_json(value);
    text.push('\n');
    let mut stdout = io::stdout().lock();
    // stdout may be a closed pipe (`lt ... | head`); the write error is expected.
    let _ = stdout.write_all(text.as_bytes());
    let _ = stdout.flush();
}

/// Pretty JSON whose strings carry no character a terminal would act on or
/// hide; serde_json itself escapes only U+0000-U+001F.
fn to_terminal_json(value: &Value) -> String {
    let pretty = serde_json::to_string_pretty(value).expect("serializing a Value cannot fail");
    let mut out = String::with_capacity(pretty.len());
    for c in pretty.chars() {
        // A raw newline is only ever the pretty-printer's layout: serde_json
        // already escapes the ones inside strings. Every other unsafe character
        // can only sit inside a string, where `\uXXXX` keeps the value intact.
        if c != '\n' && is_unsafe(c) {
            for unit in c.encode_utf16(&mut [0; 2]) {
                let _ = write!(out, "\\u{unit:04x}");
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn print_stdout(text: &str, color: ColorChoice) {
    let mut stream = AutoStream::new(io::stdout().lock(), color);
    let _ = writeln!(stream, "{text}");
    let _ = stream.flush();
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn escapes_del_c1_and_bidi_controls_in_string_values() {
        let value = json!({ "title": "a\u{7f}b\u{9b}2Jc\u{202E}d\u{2066}e" });
        assert_eq!(
            to_terminal_json(&value),
            "{\n  \"title\": \"a\\u007fb\\u009b2Jc\\u202ed\\u2066e\"\n}"
        );
    }

    #[test]
    fn escapes_unsafe_characters_in_object_keys() {
        let value = json!({ "k\u{200B}ey": 1 });
        assert_eq!(to_terminal_json(&value), "{\n  \"k\\u200bey\": 1\n}");
    }

    #[test]
    fn escapes_characters_beyond_the_bmp_as_surrogate_pairs() {
        let value = json!(["x\u{E0041}y"]);
        assert_eq!(to_terminal_json(&value), "[\n  \"x\\udb40\\udc41y\"\n]");
    }

    #[test]
    fn the_escaped_output_parses_back_to_the_same_value() {
        let value = json!({
            "title": "\u{1b}[2J\u{85}\u{202E}\u{FEFF}\u{E007F}\n\ttext",
            "nested": [{ "\u{2028}": null }],
        });
        let parsed: Value = serde_json::from_str(&to_terminal_json(&value)).unwrap();
        assert_eq!(parsed, value);
    }

    #[test]
    fn leaves_safe_text_and_the_pretty_layout_untouched() {
        let value = json!({
            "title": "タイトル 👨\u{200D}👩\u{200D}👧",
            "items": [1, true, null],
        });
        assert_eq!(
            to_terminal_json(&value),
            serde_json::to_string_pretty(&value).unwrap()
        );
    }
}
