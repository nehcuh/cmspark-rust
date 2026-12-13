//! Some local filesystems report the same change time for multiple writes.
//! Hash the bytes accepted at upload, not bytes reread from disk. Verify the
//! exact blocks served to the panel, with no second read after verification.
use super::*;
use ring::digest::{self, Digest, SHA256};

const BLOCK: usize = 64 * 1024;

#[derive(Clone)]
pub(super) struct Blocks {
    digests: Vec<Digest>,
    tail: digest::Context,
    len: usize,
}
impl Default for Blocks {
    fn default() -> Self {
        Self {
            digests: vec![],
            tail: digest::Context::new(&SHA256),
            len: 0,
        }
    }
}

impl Blocks {
    pub(super) fn append(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let n = (BLOCK - self.len).min(bytes.len());
            self.tail.update(&bytes[..n]);
            self.len += n;
            if self.len == BLOCK {
                self.digests.push(
                    std::mem::replace(&mut self.tail, digest::Context::new(&SHA256)).finish(),
                );
                self.len = 0;
            }
            bytes = &bytes[n..];
        }
    }

    pub(super) fn read(
        &self,
        file: &File,
        base: usize,
        range: std::ops::Range<usize>,
    ) -> Result<Vec<u8>> {
        let size = self.digests.len() * BLOCK + self.len;
        if range.end > size + base {
            return Err(INVALID.into());
        }
        let mut bytes = Vec::with_capacity(range.len());
        if base == 44 && range.start < base {
            let head = crate::transcription::pcm_header_at(size as u32, 16_000);
            bytes.extend_from_slice(&head[range.start..range.end.min(base)]);
        }
        let mut index = range.start.saturating_sub(base) / BLOCK;
        while index * BLOCK + base < range.end {
            let offset = index * BLOCK + base;
            let mut block = vec![0; (size - index * BLOCK).min(BLOCK)];
            file.read_exact_at(&mut block, offset as u64)
                .map_err(|_| INVALID)?;
            let expected = self
                .digests
                .get(index)
                .copied()
                .unwrap_or_else(|| self.tail.clone().finish());
            if digest::digest(&SHA256, &block).as_ref() != expected.as_ref() {
                return Err(INVALID.into());
            }
            bytes.extend_from_slice(
                &block[range.start.saturating_sub(offset)..(range.end - offset).min(block.len())],
            );
            index += 1;
        }
        Ok(bytes)
    }
}
