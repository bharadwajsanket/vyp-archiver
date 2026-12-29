//! Legacy VYP2 (C format) read-only parser for compatibility and migration.

use crate::{FormatError, Result, validate_archive_path};
use std::io::{Read, Seek, SeekFrom};

pub const VYP2_MAGIC: [u8; 4] = *b"VYP2";
pub const VYP2_HEADER_SIZE: usize = 16;
pub const VYP2_ENTRY_SIZE: usize = 32;
pub const VYP2_MAX_FILES: u64 = 1024;
pub const VYP2_MAX_PATH_LEN: usize = 511;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vyp2Header {
    pub version: u32,
    pub index_offset: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vyp2Entry {
    pub path: String,
    pub offset: u64,
    pub compressed_size: u64,
    pub original_size: u64,
}

pub fn read_vyp2_index<R: Read + Seek>(r: &mut R) -> Result<(Vyp2Header, Vec<Vyp2Entry>)> {
    let file_len = r.seek(SeekFrom::End(0))?;
    r.seek(SeekFrom::Start(0))?;

    let mut hbuf = [0u8; VYP2_HEADER_SIZE];
    r.read_exact(&mut hbuf)?;
    if hbuf[0..4] != VYP2_MAGIC {
        return Err(FormatError::InvalidMagic);
    }
    let version = u32::from_le_bytes(hbuf[4..8].try_into().unwrap());
    if version != 2 {
        return Err(FormatError::UnsupportedVersion(version as u16, 2));
    }
    let index_offset = u64::from_le_bytes(hbuf[8..16].try_into().unwrap());
    if index_offset < VYP2_HEADER_SIZE as u64 || index_offset >= file_len {
        return Err(FormatError::Corrupted("VYP2 index_offset out of bounds"));
    }

    r.seek(SeekFrom::Start(index_offset))?;
    let mut cbuf = [0u8; 8];
    r.read_exact(&mut cbuf)?;
    let count = u64::from_le_bytes(cbuf);
    if count > VYP2_MAX_FILES {
        return Err(FormatError::LimitExceeded("VYP2 entry count exceeds 1024"));
    }

    let mut entries = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let mut ebuf = [0u8; VYP2_ENTRY_SIZE];
        r.read_exact(&mut ebuf)?;
        let path_len = u16::from_le_bytes([ebuf[0], ebuf[1]]) as usize;
        // ebuf[2..8] is C struct alignment padding on 64-bit LP64
        let offset = u64::from_le_bytes(ebuf[8..16].try_into().unwrap());
        let compressed_size = u64::from_le_bytes(ebuf[16..24].try_into().unwrap());
        let original_size = u64::from_le_bytes(ebuf[24..32].try_into().unwrap());

        if path_len == 0 || path_len > VYP2_MAX_PATH_LEN {
            return Err(FormatError::LimitExceeded("VYP2 invalid path_len"));
        }
        if offset < VYP2_HEADER_SIZE as u64 {
            return Err(FormatError::Corrupted("VYP2 entry offset before header"));
        }
        let end = offset
            .checked_add(compressed_size)
            .ok_or(FormatError::Overflow)?;
        if end > index_offset {
            return Err(FormatError::Corrupted(
                "VYP2 entry extends past index_offset",
            ));
        }

        let mut pbuf = vec![0u8; path_len];
        r.read_exact(&mut pbuf)?;
        let path = std::str::from_utf8(&pbuf)
            .map_err(|_| FormatError::InvalidUtf8)?
            .to_string();
        validate_archive_path(&path)?;

        entries.push(Vyp2Entry {
            path,
            offset,
            compressed_size,
            original_size,
        });
    }

    Ok((
        Vyp2Header {
            version,
            index_offset,
        },
        entries,
    ))
}
