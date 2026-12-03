//! The bytes each record of a result takes in a streaming log's retention, counted as the daemon
//! counts them (`Ring` in combined's core/streams.rs), so the webview's Log view trims exactly as a
//! re-pull would. The webview can't count them itself: numbers cross to it as JavaScript numbers,
//! which don't keep serde_json's spelling (`1e+20`, `1.0`, a `u64` past 2^53).
//!
//! A small scanner splits the raw JSON text into its top-level elements without decoding it whole.
//! Each element is then decoded on its own and measured as serde_json writes it, as the ring does
//! when it takes a base result; for the daemon's own text that is the element's raw span. Text the
//! scanner can't split gives no lengths, and the webview counts what it parsed instead.

use std::io;

use serde_json::Value;

/// The ring's result text: this head, the records joined by commas, `]` or `],"as_of":<as_of>`,
/// then `,"errors":<errors>` when it has errors, then `}`.
const RESULT_HEAD: &str = "{\"type\":\"combine/log@1\",\"records\":[";
const AS_OF_KEY: &str = "],\"as_of\":";
const ERRORS_KEY: &str = ",\"errors\":";

/// Deeper nesting than this gives no lengths; serde_json refuses past 128 anyway.
const MAX_DEPTH: usize = 128;

/// A result's record lengths, in its raw order, and the bytes of the ring's result text outside them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultBytes {
    pub records: Vec<u32>,
    pub envelope: u32,
}

/// The lengths of a JSON array's elements, as the ring counts each record. None when `text` isn't
/// one array the scanner can split.
pub fn array_bytes(text: &str) -> Option<Vec<u32>> {
    let bytes = text.as_bytes();
    let (spans, end) = array_spans(bytes, skip_ws(bytes, 0))?;
    if skip_ws(bytes, end) != bytes.len() {
        return None;
    }
    spans
        .iter()
        .map(|&(from, to)| canonical_len(&text[from..to]))
        .collect()
}

/// A result's record lengths and envelope, as a stream's ring would count them were it to take
/// this result as its base: a bare array, or an object whose last `records` key holds them, with
/// its last `as_of` and `errors` kept. None when the scanner can't split `text`.
pub fn result_bytes(text: &str) -> Option<ResultBytes> {
    let bytes = text.as_bytes();
    let start = skip_ws(bytes, 0);
    let mut envelope = RESULT_HEAD.len() + 2;
    let (records, end) = match bytes.get(start) {
        Some(b'[') => {
            let (spans, end) = array_spans(bytes, start)?;
            (spans, end)
        }
        Some(b'{') => {
            let (members, end) = object_spans(bytes, start)?;
            let mut records = None;
            let mut as_of = None;
            let mut errors = None;
            for (key, value) in members {
                match serde_json::from_str::<String>(&text[key.0..key.1])
                    .ok()?
                    .as_str()
                {
                    "records" => records = Some(value),
                    "as_of" => as_of = Some(value),
                    "errors" => errors = Some(value),
                    _ => {}
                }
            }
            if let Some((from, to)) = as_of {
                envelope += AS_OF_KEY.len() - 1 + to_usize(canonical_len(&text[from..to])?);
            }
            if let Some((from, to)) = errors {
                envelope += ERRORS_KEY.len() + to_usize(canonical_len(&text[from..to])?);
            }
            // The ring keeps no records when `records` isn't an array.
            let spans = match records {
                Some((from, _)) if bytes[from] == b'[' => array_spans(bytes, from)?.0,
                _ => Vec::new(),
            };
            (spans, end)
        }
        _ => return None,
    };
    if skip_ws(bytes, end) != bytes.len() {
        return None;
    }
    let records = records
        .iter()
        .map(|&(from, to)| canonical_len(&text[from..to]))
        .collect::<Option<Vec<u32>>>()?;
    Some(ResultBytes {
        records,
        envelope: u32::try_from(envelope).ok()?,
    })
}

fn to_usize(n: u32) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

/// Counts what serde_json writes, without keeping it.
struct Counter(usize);

impl io::Write for Counter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The bytes of `text`'s value as serde_json writes it compactly.
fn canonical_len(text: &str) -> Option<u32> {
    let value: Value = serde_json::from_str(text).ok()?;
    let mut counter = Counter(0);
    serde_json::to_writer(&mut counter, &value).ok()?;
    u32::try_from(counter.0).ok()
}

fn skip_ws(bytes: &[u8], mut at: usize) -> usize {
    while matches!(bytes.get(at), Some(b' ' | b'\t' | b'\n' | b'\r')) {
        at += 1;
    }
    at
}

/// The end of the string whose opening quote is at `at`.
fn string_end(bytes: &[u8], at: usize) -> Option<usize> {
    let mut i = at + 1;
    loop {
        match bytes.get(i)? {
            b'\\' => i += 2,
            b'"' => return Some(i + 1),
            _ => i += 1,
        }
    }
}

/// The end of the value starting at `at`, which is not whitespace.
fn value_end(bytes: &[u8], at: usize) -> Option<usize> {
    match bytes.get(at)? {
        b'"' => string_end(bytes, at),
        b'{' | b'[' => {
            let mut closers: Vec<u8> = Vec::new();
            let mut i = at;
            loop {
                match bytes.get(i)? {
                    b'"' => {
                        i = string_end(bytes, i)?;
                        continue;
                    }
                    b'{' | b'[' if closers.len() >= MAX_DEPTH => return None,
                    b'{' => closers.push(b'}'),
                    b'[' => closers.push(b']'),
                    close @ (b'}' | b']') => {
                        if closers.pop() != Some(*close) {
                            return None;
                        }
                        if closers.is_empty() {
                            return Some(i + 1);
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
        }
        b',' | b':' | b'}' | b']' => None,
        _ => {
            let mut i = at;
            while let Some(b) = bytes.get(i) {
                if matches!(b, b',' | b'}' | b']' | b' ' | b'\t' | b'\n' | b'\r') {
                    break;
                }
                i += 1;
            }
            Some(i)
        }
    }
}

/// The element spans of the array whose `[` is at `at`, and where it ends.
fn array_spans(bytes: &[u8], at: usize) -> Option<(Vec<(usize, usize)>, usize)> {
    if bytes.get(at) != Some(&b'[') {
        return None;
    }
    let mut spans = Vec::new();
    let mut i = skip_ws(bytes, at + 1);
    if bytes.get(i) == Some(&b']') {
        return Some((spans, i + 1));
    }
    loop {
        let end = value_end(bytes, i)?;
        spans.push((i, end));
        i = skip_ws(bytes, end);
        match bytes.get(i)? {
            b',' => i = skip_ws(bytes, i + 1),
            b']' => return Some((spans, i + 1)),
            _ => return None,
        }
    }
}

type Span = (usize, usize);

/// The key and value spans of the object whose `{` is at `at`, and where it ends.
fn object_spans(bytes: &[u8], at: usize) -> Option<(Vec<(Span, Span)>, usize)> {
    if bytes.get(at) != Some(&b'{') {
        return None;
    }
    let mut members = Vec::new();
    let mut i = skip_ws(bytes, at + 1);
    if bytes.get(i) == Some(&b'}') {
        return Some((members, i + 1));
    }
    loop {
        if bytes.get(i) != Some(&b'"') {
            return None;
        }
        let key_end = string_end(bytes, i)?;
        let colon = skip_ws(bytes, key_end);
        if bytes.get(colon) != Some(&b':') {
            return None;
        }
        let value = skip_ws(bytes, colon + 1);
        let value_end = value_end(bytes, value)?;
        members.push(((i, key_end), (value, value_end)));
        i = skip_ws(bytes, value_end);
        match bytes.get(i)? {
            b',' => i = skip_ws(bytes, i + 1),
            b'}' => return Some((members, i + 1)),
            _ => return None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lens(spans: &[&str]) -> Vec<u32> {
        spans
            .iter()
            .map(|s| u32::try_from(s.len()).unwrap())
            .collect()
    }

    #[test]
    fn splits_nested_objects_and_strings_with_brackets_and_escaped_quotes() {
        let a = r#"{"text":"a ] } [ { \" , : \\","n":{"m":[1,{"k":[]}]}}"#;
        let b = r#"[1,[2,[3]]]"#;
        let c = r#""tail \"]\"""#;
        let text = format!("[{a},{b},{c}]");
        assert_eq!(array_bytes(&text), Some(lens(&[a, b, c])));
    }

    #[test]
    fn counts_numbers_as_serde_json_writes_them() {
        // `1e+20` stays; JavaScript would write `100000000000000000000`. `1.0` stays a float.
        let a = r#"{"ext":{"logs":[1e+20,1.0,-0.0,9999999999999999]}}"#;
        assert_eq!(array_bytes(&format!("[{a}]")), Some(lens(&[a])));
        // A spelling the ring wouldn't keep counts as the ring writes it.
        assert_eq!(array_bytes("[100000000000000000000]"), Some(vec![5]));
        assert_eq!(array_bytes("[1E20]"), Some(vec![5]));
    }

    #[test]
    fn ignores_whitespace_between_and_inside() {
        assert_eq!(array_bytes(" [ {\"a\" : 1 } ,\n\t2 ] \n"), Some(vec![7, 1]));
    }

    #[test]
    fn an_empty_array_has_no_records() {
        assert_eq!(array_bytes("[]"), Some(Vec::new()));
        assert_eq!(array_bytes(" [ ] "), Some(Vec::new()));
        assert_eq!(
            result_bytes("[]"),
            Some(ResultBytes {
                records: Vec::new(),
                envelope: u32::try_from(RESULT_HEAD.len() + 2).unwrap(),
            })
        );
    }

    #[test]
    fn malformed_text_gives_no_lengths() {
        for text in [
            "",
            "[",
            "[1,",
            "[1 2]",
            "[1,]",
            "[,1]",
            "[\"open]",
            "[{]",
            "[[}]",
            "[1]]",
            "[1] x",
            "{\"records\":[1],}",
            "{\"records\" [1]}",
            "{records:[1]}",
            "\"text\"",
            "7",
        ] {
            assert_eq!(array_bytes(text), None, "{text}");
            assert_eq!(result_bytes(text), None, "{text}");
        }
        let deep = format!(
            "[{}{}]",
            "[".repeat(MAX_DEPTH + 1),
            "]".repeat(MAX_DEPTH + 1)
        );
        assert_eq!(array_bytes(&deep), None);
    }

    #[test]
    fn splits_as_deep_as_serde_json_reads() {
        // The deepest text a `ResultJson` or `RecordsJson` can hold splits, so neither loses its lengths.
        let depth = (1..=MAX_DEPTH + 2)
            .take_while(|&d| {
                serde_json::from_str::<Value>(&format!("{}{}", "[".repeat(d), "]".repeat(d)))
                    .is_ok()
            })
            .last()
            .expect("serde_json reads some depth");
        assert!(depth < MAX_DEPTH + 1);
        let deepest = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        let inner = u32::try_from(2 * (depth - 1)).unwrap();
        assert_eq!(array_bytes(&deepest), Some(vec![inner]));
    }

    #[test]
    fn a_result_counts_the_ring_envelope() {
        let records = [r#"{"at":"t","text":"one"}"#, r#"{"text":"two","n":1e+20}"#];
        let ring = format!(
            "{RESULT_HEAD}{}],\"as_of\":\"2026-12-01T09:00:00Z\",\"errors\":[{{\"code\":\"x\"}}]}}",
            records.join(",")
        );
        let counted = result_bytes(&ring).expect("splits");
        assert_eq!(counted.records, lens(&records));
        let joined: usize = records.iter().map(|r| r.len()).sum::<usize>() + records.len() - 1;
        assert_eq!(
            usize::try_from(counted.envelope).unwrap(),
            ring.len() - joined
        );
        // A loader's own envelope counts as the ring would write it: its head, the last of each key.
        let loader =
            r#" { "schema" : "x", "as_of":"a", "records" : [ {"text":"one"} ], "as_of":"2026" } "#;
        let counted = result_bytes(loader).expect("splits");
        assert_eq!(counted.records, vec![14]);
        assert_eq!(
            usize::try_from(counted.envelope).unwrap(),
            RESULT_HEAD.len() + AS_OF_KEY.len() + "\"2026\"".len() + 1
        );
        // No `records` array: no records, as the ring keeps none.
        assert_eq!(
            result_bytes(r#"{"records":7}"#).map(|r| r.records),
            Some(Vec::new())
        );
    }
}
