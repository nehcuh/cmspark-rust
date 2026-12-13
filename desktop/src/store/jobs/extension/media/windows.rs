//! Positional I/O on a privately created WAV. Recordings have a single
//! writer. After sealing, readers retain that same underlying handle.
use std::{
    fs::File,
    io::{self, ErrorKind},
    os::windows::fs::FileExt,
};

pub(super) trait Positional {
    fn write_all_at(&self, bytes: &[u8], offset: u64) -> io::Result<()>;
    fn read_exact_at(&self, bytes: &mut [u8], offset: u64) -> io::Result<()>;
}

impl Positional for File {
    fn write_all_at(&self, bytes: &[u8], offset: u64) -> io::Result<()> {
        let mut n = 0;
        while n < bytes.len() {
            let written = self.seek_write(&bytes[n..], offset + n as u64)?;
            if written == 0 {
                return Err(ErrorKind::WriteZero.into());
            }
            n += written;
        }
        Ok(())
    }
    fn read_exact_at(&self, bytes: &mut [u8], offset: u64) -> io::Result<()> {
        let mut n = 0;
        while n < bytes.len() {
            let read = self.seek_read(&mut bytes[n..], offset + n as u64)?;
            if read == 0 {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            n += read;
        }
        Ok(())
    }
}
