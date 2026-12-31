//! Bounded length-prefixed stdin/stdout IPC framing for tray daemon <-> UI/menu child processes.

use std::io::{self, Read, Write};

/// Maximum single IPC frame size (`2 MiB`).
pub const MAX_IPC_FRAME: usize = 2 * 1024 * 1024;

/// Writes a 4-byte little-endian length-prefixed frame and flushes `out`.
///
/// # Errors
/// Returns [`io::ErrorKind::InvalidData`] if `data.len() > MAX_IPC_FRAME`, or any underlying I/O error.
pub fn write_frame(out: &mut impl Write, data: &[u8]) -> io::Result<()> {
    if data.len() > MAX_IPC_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "IPC frame exceeds 2 MiB limit",
        ));
    }
    let len = u32::try_from(data.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "IPC frame length overflow"))?;
    out.write_all(&len.to_le_bytes())?;
    out.write_all(data)?;
    out.flush()
}

/// Reads one 4-byte little-endian length-prefixed frame from `input`.
///
/// # Errors
/// Returns [`io::ErrorKind::InvalidData`] if the declared length exceeds [`MAX_IPC_FRAME`], or any
/// underlying I/O error (such as [`io::ErrorKind::UnexpectedEof`] when the peer exits).
pub fn read_frame(input: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    input.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > MAX_IPC_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "IPC frame length exceeds limit",
        ));
    }
    let mut data = vec![0u8; len];
    input.read_exact(&mut data)?;
    Ok(data)
}

/// Writes a fixed array of little-endian `u32` words to `out`.
///
/// # Errors
/// Returns any underlying I/O error.
pub fn write_u32_words<const N: usize>(out: &mut impl Write, words: [u32; N]) -> io::Result<()> {
    for w in words {
        out.write_all(&w.to_le_bytes())?;
    }
    Ok(())
}

/// Reads a fixed array of little-endian `u32` words from `input`.
///
/// # Errors
/// Returns any underlying I/O error.
pub fn read_u32_words<const N: usize>(input: &mut impl Read) -> io::Result<[u32; N]> {
    let mut out = [0u32; N];
    let mut buf = [0u8; 4];
    for slot in &mut out {
        input.read_exact(&mut buf)?;
        *slot = u32::from_le_bytes(buf);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn frame_round_trip_and_oversize_guard() {
        let mut wire = Vec::new();
        assert!(write_frame(&mut wire, b"hello glass").is_ok());
        assert!(write_u32_words(&mut wire, [12, 34, 56]).is_ok());

        let mut reader = Cursor::new(wire);
        assert_eq!(
            read_frame(&mut reader).ok().as_deref(),
            Some(b"hello glass".as_slice())
        );
        assert_eq!(read_u32_words::<3>(&mut reader).ok(), Some([12, 34, 56]));

        let bad_len = (MAX_IPC_FRAME as u32 + 1).to_le_bytes();
        let mut bad = Cursor::new(bad_len.to_vec());
        let err = read_frame(&mut bad);
        assert!(err.is_err());
    }
}
