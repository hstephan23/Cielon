use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

pub(crate) const MAX_LINE_BYTES: usize = 64 * 1024 * 1024;

pub(crate) struct LossyLines<R> {
    reader: BufReader<R>,
    pending: Vec<u8>,
    max_line_bytes: usize,
    skipping: bool,
}

impl<R: AsyncRead + Unpin> LossyLines<R> {
    pub(crate) fn new(reader: R) -> Self {
        Self::with_limit(reader, MAX_LINE_BYTES)
    }

    pub(crate) fn with_limit(reader: R, max_line_bytes: usize) -> Self {
        Self {
            reader: BufReader::new(reader),
            pending: Vec::new(),
            max_line_bytes,
            skipping: false,
        }
    }

    pub(crate) async fn next_line(&mut self) -> std::io::Result<Option<String>> {
        loop {
            let chunk = self.reader.fill_buf().await?;
            if chunk.is_empty() {
                if self.skipping {
                    self.skipping = false;
                    return Ok(None);
                }
                if self.pending.is_empty() {
                    return Ok(None);
                }
                let line = std::mem::take(&mut self.pending);
                return Ok(Some(decode_line(line)));
            }
            let (count, complete) = match chunk.iter().position(|b| *b == b'\n') {
                Some(i) => (i + 1, true),
                None => (chunk.len(), false),
            };
            if self.skipping {
                self.reader.consume(count);
                self.skipping = !complete;
                continue;
            }
            if self.pending.len().saturating_add(count) > self.max_line_bytes {
                tracing::warn!(
                    limit_bytes = self.max_line_bytes,
                    "stream line exceeded size limit; dropping oversized line"
                );
                self.pending = Vec::new();
                self.reader.consume(count);
                self.skipping = !complete;
                continue;
            }
            self.pending.extend_from_slice(&chunk[..count]);
            self.reader.consume(count);
            if complete {
                let line = std::mem::take(&mut self.pending);
                return Ok(Some(decode_line(line)));
            }
        }
    }
}

fn decode_line(mut line: Vec<u8>) -> String {
    if line.last() == Some(&b'\n') {
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
    }
    match String::from_utf8(line) {
        Ok(line) => line,
        Err(error) => String::from_utf8_lossy(error.as_bytes()).into_owned(),
    }
}

pub(crate) fn lossy_lines<R: AsyncRead + Unpin>(reader: R) -> LossyLines<R> {
    LossyLines::new(reader)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn invalid_utf8_crlf_and_unterminated_lines_keep_reading() {
        let bytes: &[u8] = b"one\r\nC:\\Users\\J\xf6rg\\x\nthree\xe2\x82\nlast";
        let mut lines = lossy_lines(bytes);
        assert_eq!(lines.next_line().await.unwrap().as_deref(), Some("one"));
        assert_eq!(
            lines.next_line().await.unwrap().as_deref(),
            Some("C:\\Users\\J\u{fffd}rg\\x")
        );
        assert_eq!(
            lines.next_line().await.unwrap().as_deref(),
            Some("three\u{fffd}")
        );
        assert_eq!(lines.next_line().await.unwrap().as_deref(), Some("last"));
        assert_eq!(lines.next_line().await.unwrap(), None);
        assert_eq!(lines.next_line().await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_cancelled_read_resumes_the_same_line() {
        let (mut tx, rx) = tokio::io::duplex(64);
        let mut lines = lossy_lines(rx);
        use tokio::io::AsyncWriteExt;
        tx.write_all(b"{\"half\":").await.unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), lines.next_line())
                .await
                .is_err()
        );
        tx.write_all(b"1}\n").await.unwrap();
        assert_eq!(
            lines.next_line().await.unwrap().as_deref(),
            Some("{\"half\":1}")
        );
    }

    #[tokio::test]
    async fn oversized_lines_are_dropped_and_subsequent_lines_continue() {
        let (mut tx, rx) = tokio::io::duplex(16);
        let mut lines = LossyLines::with_limit(rx, 16);
        use tokio::io::AsyncWriteExt;
        let writer = tokio::spawn(async move {
            tx.write_all(b"ok1\n").await.unwrap();
            tx.write_all(&vec![b'x'; 100]).await.unwrap();
            tx.write_all(b"\nok2\n").await.unwrap();
            tx.write_all(&vec![b'y'; 40]).await.unwrap();
        });
        assert_eq!(lines.next_line().await.unwrap().as_deref(), Some("ok1"));
        assert_eq!(lines.next_line().await.unwrap().as_deref(), Some("ok2"));
        assert_eq!(lines.next_line().await.unwrap(), None);
        writer.await.unwrap();
    }
}
