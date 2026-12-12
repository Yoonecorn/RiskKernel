use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};

use riskkernel_core::{Error, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};

/// A source whose provenance comes from the bytes read by its parser.
pub struct Input<'a> {
    pub(crate) path: &'a Path,
    bytes: u64,
    hasher: Option<Sha256>,
}

#[derive(Serialize)]
pub struct Provenance<'a> {
    path: &'a Path,
    bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
}

impl<'a> Input<'a> {
    pub fn new(path: &'a Path, hash: bool) -> Self {
        Self {
            path,
            bytes: 0,
            hasher: hash.then(Sha256::new),
        }
    }

    /// Call after a successful parse to describe the consumed source.
    pub fn provenance(self) -> Provenance<'a> {
        Provenance {
            path: self.path,
            bytes: self.bytes,
            sha256: self.hasher.map(|hasher| format!("{:x}", hasher.finalize())),
        }
    }

    pub(crate) fn reader(&mut self) -> Result<impl Read + '_> {
        self.bytes = 0;
        if let Some(hasher) = &mut self.hasher {
            hasher.reset();
        }
        let file = open(self.path)?;
        Ok(InputReader { file, input: self })
    }
}

pub(crate) fn open(path: &Path) -> Result<File> {
    File::open(path).map_err(|err| Error::io(format!("{}: {err}", path.display())))
}

struct InputReader<'a, 'p> {
    file: File,
    input: &'a mut Input<'p>,
}

impl Read for InputReader<'_, '_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let n = self.file.read(buffer)?;
        self.input.bytes += n as u64;
        if let Some(hasher) = &mut self.input.hasher {
            hasher.update(&buffer[..n]);
        }
        Ok(n)
    }
}
