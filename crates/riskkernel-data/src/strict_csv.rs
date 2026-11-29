use std::io::{self, Read};

#[derive(Clone, Copy, Default)]
enum Field {
    #[default]
    Start,
    Unquoted,
    Quoted,
    AfterQuote,
}

/// Enforce field quoting while streaming the same bytes to the CSV decoder.
#[derive(Default)]
pub(crate) struct StrictCsv<R> {
    pub(crate) reader: R,
    field: Field,
    offset: u64,
    invalid_at: Option<u64>,
}

impl<R> StrictCsv<R> {
    pub(crate) fn new(reader: R) -> Self {
        Self {
            reader,
            field: Field::Start,
            offset: 0,
            invalid_at: None,
        }
    }
}

fn invalid(offset: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("malformed CSV quoting at byte {offset}"),
    )
}

impl<R: Read> Read for StrictCsv<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        if let Some(offset) = self.invalid_at {
            return Err(invalid(offset));
        }
        let size = self.reader.read(buffer)?;
        if size == 0 && matches!(self.field, Field::Quoted) {
            return Err(invalid(self.offset));
        }
        for (i, &byte) in buffer[..size].iter().enumerate() {
            self.field = match (self.field, byte) {
                (Field::Start | Field::AfterQuote, b'"') => Field::Quoted,
                (Field::Quoted, b'"') => Field::AfterQuote,
                (Field::Quoted, _) => Field::Quoted,
                (_, b',' | b'\n' | b'\r') => Field::Start,
                (Field::AfterQuote, _) | (Field::Unquoted, b'"') => {
                    let offset = self.offset + i as u64;
                    self.invalid_at = Some(offset);
                    return if i == 0 { Err(invalid(offset)) } else { Ok(i) };
                }
                (_, _) => Field::Unquoted,
            };
        }
        self.offset += size as u64;
        Ok(size)
    }
}
