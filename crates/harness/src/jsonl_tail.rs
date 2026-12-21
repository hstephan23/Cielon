use std::path::PathBuf;

use serde_json::Value;

const MAX_READ_BYTES: u64 = 16 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 64 * 1024 * 1024;

pub(crate) struct TailReader {
    path: PathBuf,
    offset: u64,
    carry: Vec<u8>,
    skipping: bool,
    max_read_bytes: u64,
    max_line_bytes: usize,
}

impl TailReader {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self {
            path,
            offset: 0,
            carry: Vec::new(),
            skipping: false,
            max_read_bytes: MAX_READ_BYTES,
            max_line_bytes: MAX_LINE_BYTES,
        }
    }

    #[cfg(test)]
    fn with_limits(path: PathBuf, max_read_bytes: u64, max_line_bytes: usize) -> Self {
        Self {
            path,
            offset: 0,
            carry: Vec::new(),
            skipping: false,
            max_read_bytes,
            max_line_bytes,
        }
    }

    pub(crate) fn read_new(&mut self) -> Vec<Value> {
        use std::io::{Read as _, Seek as _};
        let Ok(mut file) = std::fs::File::open(&self.path) else {
            return Vec::new();
        };
        if let Ok(meta) = file.metadata()
            && meta.len() < self.offset
        {
            self.offset = 0;
            self.carry = Vec::new();
            self.skipping = false;
        }
        if file.seek(std::io::SeekFrom::Start(self.offset)).is_err() {
            return Vec::new();
        }
        let mut bytes = Vec::new();
        let Ok(read) = file
            .by_ref()
            .take(self.max_read_bytes)
            .read_to_end(&mut bytes)
        else {
            return Vec::new();
        };
        if read == 0 {
            return Vec::new();
        }
        self.offset = self.offset.saturating_add(read as u64);

        let mut entries = Vec::new();
        let mut slice = bytes.as_slice();

        if self.skipping {
            let Some(nl) = slice.iter().position(|b| *b == b'\n') else {
                return entries;
            };
            self.skipping = false;
            slice = &slice[nl + 1..];
        }

        if !self.carry.is_empty() {
            match slice.iter().position(|b| *b == b'\n') {
                Some(nl) => {
                    let part = &slice[..=nl];
                    if self.carry.len().saturating_add(part.len()) <= self.max_line_bytes {
                        self.carry.extend_from_slice(part);
                        if let Ok(v) = serde_json::from_slice::<Value>(&self.carry) {
                            entries.push(v);
                        }
                    } else {
                        tracing::warn!(
                            path = %self.path.display(),
                            limit_bytes = self.max_line_bytes,
                            "JSONL tail line exceeded size limit; dropping oversized line"
                        );
                    }
                    self.carry = Vec::new();
                    slice = &slice[nl + 1..];
                }
                None => {
                    if self.carry.len().saturating_add(slice.len()) <= self.max_line_bytes {
                        self.carry.extend_from_slice(slice);
                    } else {
                        tracing::warn!(
                            path = %self.path.display(),
                            limit_bytes = self.max_line_bytes,
                            "JSONL tail line exceeded size limit; dropping oversized line"
                        );
                        self.carry = Vec::new();
                        self.skipping = true;
                    }
                    return entries;
                }
            }
        }

        let mut pos = 0;
        while let Some(rel_nl) = slice[pos..].iter().position(|b| *b == b'\n') {
            let end = pos + rel_nl + 1;
            let line = &slice[pos..end];
            if line.len() <= self.max_line_bytes {
                if let Ok(v) = serde_json::from_slice::<Value>(line) {
                    entries.push(v);
                }
            } else {
                tracing::warn!(
                    path = %self.path.display(),
                    limit_bytes = self.max_line_bytes,
                    "JSONL tail line exceeded size limit; dropping oversized line"
                );
            }
            pos = end;
        }

        let rem = &slice[pos..];
        if !rem.is_empty() {
            if rem.len() <= self.max_line_bytes {
                self.carry.extend_from_slice(rem);
            } else {
                tracing::warn!(
                    path = %self.path.display(),
                    limit_bytes = self.max_line_bytes,
                    "JSONL tail line exceeded size limit; dropping oversized line"
                );
                self.skipping = true;
            }
        }

        entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write as _;

    #[test]
    fn a_tail_reads_each_record_once_when_its_line_is_whole() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent-t1.jsonl");
        let mut tail = TailReader::new(path.clone());
        assert!(tail.read_new().is_empty());
        let mut file = std::fs::File::create(&path).unwrap();
        write!(file, "{{\"n\":1}}\nnot json\n{{\"n\":").unwrap();
        assert_eq!(tail.read_new(), [json!({"n": 1})]);
        assert!(tail.read_new().is_empty());
        write!(file, "2}}\n{{\"n\":3}}\n").unwrap();
        assert_eq!(tail.read_new(), [json!({"n": 2}), json!({"n": 3})]);
        assert!(tail.read_new().is_empty());
    }

    #[test]
    fn truncation_resets_offset_and_carry_and_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent-trunc.jsonl");
        let mut tail = TailReader::new(path.clone());
        std::fs::write(&path, "{\"n\":1}\n{\"n\":2}\n{\"incomplete\":").unwrap();
        assert_eq!(tail.read_new(), [json!({"n": 1}), json!({"n": 2})]);
        assert!(!tail.carry.is_empty());

        // Truncate and rewrite with shorter content; tail must not wedge past EOF.
        std::fs::write(&path, "{\"n\":99}\n").unwrap();
        assert_eq!(tail.read_new(), [json!({"n": 99})]);
        assert!(tail.carry.is_empty());
        assert!(tail.read_new().is_empty());
    }

    #[test]
    fn bounded_reads_and_oversized_lines_do_not_wedge_tail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("agent-bounded.jsonl");
        let huge = format!("{{\"blob\":\"{}\"}}\n", "x".repeat(80));
        let content = format!("{{\"n\":1}}\n{huge}{{\"n\":2}}\n{{\"n\":3}}\n");
        std::fs::write(&path, content).unwrap();

        let mut tail = TailReader::with_limits(path, 16, 32);
        let mut collected = Vec::new();
        for _ in 0..32 {
            let before = tail.offset;
            collected.extend(tail.read_new());
            if tail.offset == before {
                break;
            }
        }
        assert_eq!(
            collected,
            vec![json!({"n": 1}), json!({"n": 2}), json!({"n": 3})]
        );
    }
}
