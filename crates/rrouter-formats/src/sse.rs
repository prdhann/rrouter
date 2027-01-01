pub const MAX_SSE_LINE_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_SSE_FRAME_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseFrame {
    pub event: Option<String>,
    pub data: String,
    pub is_comment: bool,
}

#[derive(Debug, Default)]
pub struct SseParser {
    buf: Vec<u8>,
    current_event: Option<String>,
    current_data: Vec<String>,
    current_data_bytes: usize,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: &[u8]) -> Vec<SseFrame> {
        self.push_checked(chunk).unwrap_or_default()
    }

    pub fn push_checked(&mut self, chunk: &[u8]) -> Result<Vec<SseFrame>, &'static str> {
        if self.buf.len().saturating_add(chunk.len()) > MAX_SSE_LINE_BYTES {
            // Check whether there is a newline within the allowed line cap before rejecting
            let has_early_nl = chunk
                .iter()
                .position(|b| *b == b'\n')
                .is_some_and(|p| self.buf.len().saturating_add(p) <= MAX_SSE_LINE_BYTES);
            if !has_early_nl {
                self.buf.clear();
                self.current_event = None;
                self.current_data.clear();
                self.current_data_bytes = 0;
                return Err("SSE line exceeded maximum buffer size");
            }
        }
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();

        while let Some(pos) = self.buf.iter().position(|b| *b == b'\n') {
            if pos > MAX_SSE_LINE_BYTES {
                self.buf.clear();
                self.current_event = None;
                self.current_data.clear();
                self.current_data_bytes = 0;
                return Err("SSE line exceeded maximum buffer size");
            }
            let mut line = String::from_utf8_lossy(&self.buf[..pos]).into_owned();
            self.buf.drain(..=pos);
            if line.ends_with('\r') {
                line.pop();
            }

            if line.is_empty() {
                if !self.current_data.is_empty() {
                    let data = self.current_data.join("\n");
                    self.current_data.clear();
                    self.current_data_bytes = 0;
                    out.push(SseFrame {
                        event: self.current_event.take(),
                        data,
                        is_comment: false,
                    });
                } else {
                    self.current_event = None;
                }
                continue;
            }

            if let Some(comment) = line.strip_prefix(':') {
                out.push(SseFrame {
                    event: None,
                    data: comment.trim().to_string(),
                    is_comment: true,
                });
                continue;
            }

            if let Some((field, raw_val)) = line.split_once(':') {
                let val = raw_val.strip_prefix(' ').unwrap_or(raw_val);
                match field {
                    "event" => self.current_event = Some(val.to_string()),
                    "data" => {
                        self.current_data_bytes = self
                            .current_data_bytes
                            .saturating_add(val.len())
                            .saturating_add(1);
                        if self.current_data_bytes > MAX_SSE_FRAME_BYTES {
                            self.buf.clear();
                            self.current_event = None;
                            self.current_data.clear();
                            self.current_data_bytes = 0;
                            return Err("SSE frame exceeded maximum buffer size");
                        }
                        self.current_data.push(val.to_string());
                    }
                    _ => {}
                }
            }
        }

        if self.buf.len() > MAX_SSE_LINE_BYTES {
            self.buf.clear();
            self.current_event = None;
            self.current_data.clear();
            self.current_data_bytes = 0;
            return Err("SSE line exceeded maximum buffer size");
        }

        Ok(out)
    }

    pub fn finish(&mut self) -> Vec<SseFrame> {
        let mut out = Vec::new();
        if !self.buf.is_empty() {
            let rem = std::mem::take(&mut self.buf);
            let mut tail = rem;
            tail.extend_from_slice(b"\n\n");
            out.extend(self.push(&tail));
        } else if !self.current_data.is_empty() {
            let data = self.current_data.join("\n");
            self.current_data.clear();
            self.current_data_bytes = 0;
            out.push(SseFrame {
                event: self.current_event.take(),
                data,
                is_comment: false,
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_split_chunks_and_comments() {
        let mut p = SseParser::new();
        let a = p.push(b": keepalive\n\nevent: message_delta\nda");
        assert_eq!(a.len(), 1);
        assert!(a[0].is_comment);
        let b = p.push(b"ta: {\"ok\":true}\n\n");
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].event.as_deref(), Some("message_delta"));
        assert_eq!(b[0].data, "{\"ok\":true}");
    }

    #[test]
    fn carbon_f07_sse_parser_rejects_oversized_line_and_frame() {
        let mut p = SseParser::new();
        let huge = vec![b'a'; MAX_SSE_LINE_BYTES + 16];
        assert!(p.push_checked(&huge).is_err());
        assert!(p.buf.is_empty());

        let mut p2 = SseParser::new();
        let line = format!("data: {}\n", "x".repeat(1024 * 1024));
        let mut failed = false;
        for _ in 0..10 {
            if p2.push_checked(line.as_bytes()).is_err() {
                failed = true;
                break;
            }
        }
        assert!(
            failed,
            "accumulating >8 MiB of data lines without frame separator must fail"
        );
    }
}
