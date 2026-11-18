//! Writer and reader for ZIP archives with "stored" (uncompressed) entries.

use crate::crypto::hex;

const LOCAL_HEADER_SIG: u32 = 0x0403_4b50;
const CENTRAL_HEADER_SIG: u32 = 0x0201_4b50;
const END_SIG: u32 = 0x0605_4b50;
/// Fixed timestamp (1980-01-01 00:00) so archives do not leak creation time.
const DOS_TIME: u16 = 0;
const DOS_DATE: u16 = 0x0021;

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn valid_entry_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name.is_ascii()
        && !name.starts_with('/')
        && !name.contains("..")
        && !name.contains('\\')
        && !name.chars().any(|c| c.is_control())
}

fn put16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

/// Builds a ZIP file from `(name, contents)` entries.
pub fn build_zip(entries: &[(&str, &[u8])]) -> Result<Vec<u8>, String> {
    if entries.is_empty() || entries.len() > usize::from(u16::MAX) {
        return Err("invalid number of zip entries".to_string());
    }
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        if !valid_entry_name(name) {
            return Err(format!(
                "invalid zip entry name '{}'",
                hex::encode(name.as_bytes())
            ));
        }
        let size = u32::try_from(data.len()).map_err(|_| "zip entry too large".to_string())?;
        let offset = u32::try_from(out.len()).map_err(|_| "zip archive too large".to_string())?;
        let crc = crc32(data);

        put32(&mut out, LOCAL_HEADER_SIG);
        put16(&mut out, 20);
        put16(&mut out, 0);
        put16(&mut out, 0);
        put16(&mut out, DOS_TIME);
        put16(&mut out, DOS_DATE);
        put32(&mut out, crc);
        put32(&mut out, size);
        put32(&mut out, size);
        put16(&mut out, name.len() as u16);
        put16(&mut out, 0);
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(data);

        put32(&mut central, CENTRAL_HEADER_SIG);
        put16(&mut central, 20);
        put16(&mut central, 20);
        put16(&mut central, 0);
        put16(&mut central, 0);
        put16(&mut central, DOS_TIME);
        put16(&mut central, DOS_DATE);
        put32(&mut central, crc);
        put32(&mut central, size);
        put32(&mut central, size);
        put16(&mut central, name.len() as u16);
        put16(&mut central, 0);
        put16(&mut central, 0);
        put16(&mut central, 0);
        put16(&mut central, 0);
        put32(&mut central, 0);
        put32(&mut central, offset);
        central.extend_from_slice(name.as_bytes());
    }
    let central_offset =
        u32::try_from(out.len()).map_err(|_| "zip archive too large".to_string())?;
    let central_size =
        u32::try_from(central.len()).map_err(|_| "zip archive too large".to_string())?;
    out.extend(central);
    put32(&mut out, END_SIG);
    put16(&mut out, 0);
    put16(&mut out, 0);
    put16(&mut out, entries.len() as u16);
    put16(&mut out, entries.len() as u16);
    put32(&mut out, central_size);
    put32(&mut out, central_offset);
    put16(&mut out, 0);
    Ok(out)
}

fn u16_at(data: &[u8], at: usize) -> Result<u16, String> {
    data.get(at..at + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or_else(|| "zip archive is truncated".to_string())
}

fn u32_at(data: &[u8], at: usize) -> Result<u32, String> {
    data.get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .ok_or_else(|| "zip archive is truncated".to_string())
}

/// Reads the contents of the entry `name` from a ZIP file. Only stored (uncompressed),
/// unencrypted entries are supported, which is what `build_zip` writes; the CRC is checked.
pub fn read_entry(archive: &[u8], name: &str) -> Result<Vec<u8>, String> {
    if archive.len() < 22 {
        return Err("not a zip archive".to_string());
    }
    // The end record sits at the end, possibly followed by a comment of up to 65535 bytes.
    let lowest = archive.len().saturating_sub(22 + usize::from(u16::MAX));
    let end = (lowest..=archive.len() - 22)
        .rev()
        .find(|&i| u32_at(archive, i) == Ok(END_SIG))
        .ok_or("not a zip archive")?;
    let count = usize::from(u16_at(archive, end + 10)?);
    let mut at = usize::try_from(u32_at(archive, end + 16)?).map_err(|e| e.to_string())?;
    for _ in 0..count {
        if u32_at(archive, at)? != CENTRAL_HEADER_SIG {
            return Err("zip central directory is corrupted".to_string());
        }
        let flags = u16_at(archive, at + 8)?;
        let method = u16_at(archive, at + 10)?;
        let crc = u32_at(archive, at + 16)?;
        let packed = u32_at(archive, at + 20)? as usize;
        let size = u32_at(archive, at + 24)? as usize;
        let name_len = usize::from(u16_at(archive, at + 28)?);
        let extra_len = usize::from(u16_at(archive, at + 30)?);
        let comment_len = usize::from(u16_at(archive, at + 32)?);
        let offset = u32_at(archive, at + 42)? as usize;
        let entry_name = archive
            .get(at + 46..at + 46 + name_len)
            .ok_or("zip archive is truncated")?;
        at += 46 + name_len + extra_len + comment_len;
        if entry_name != name.as_bytes() {
            continue;
        }
        if flags & 1 != 0 {
            return Err("zip entry is password-protected, which is not supported".to_string());
        }
        if method != 0 || packed != size {
            return Err(
                "zip entry is compressed, which is not supported; use the file as it was exported"
                    .to_string(),
            );
        }
        if u32_at(archive, offset)? != LOCAL_HEADER_SIG {
            return Err("zip entry header is corrupted".to_string());
        }
        let start = offset
            + 30
            + usize::from(u16_at(archive, offset + 26)?)
            + usize::from(u16_at(archive, offset + 28)?);
        let data = archive
            .get(start..start + size)
            .ok_or("zip archive is truncated")?;
        if crc32(data) != crc {
            return Err("zip entry is corrupted (checksum mismatch)".to_string());
        }
        return Ok(data.to_vec());
    }
    Err(format!("zip archive has no entry named '{name}'"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_back_what_it_writes() {
        let zip = build_zip(&[("a.txt", b"hello"), ("b.json", b"{\"x\":1}")]).unwrap();
        assert_eq!(read_entry(&zip, "b.json").unwrap(), b"{\"x\":1}");
        assert_eq!(read_entry(&zip, "a.txt").unwrap(), b"hello");
        assert!(read_entry(&zip, "c.txt").unwrap_err().contains("no entry"));
        // A trailing archive comment is allowed.
        let mut commented = zip.clone();
        let end = commented.len() - 22;
        commented[end + 20..end + 22].copy_from_slice(&3u16.to_le_bytes());
        commented.extend_from_slice(b"hi!");
        assert_eq!(read_entry(&commented, "a.txt").unwrap(), b"hello");
    }

    #[test]
    fn rejects_damaged_or_unsupported_archives() {
        assert!(read_entry(b"", "a").is_err());
        assert!(read_entry(&[0u8; 100], "a").is_err());
        let zip = build_zip(&[("a.txt", b"hello")]).unwrap();
        let mut flipped = zip.clone();
        let data = flipped.windows(5).position(|w| w == b"hello").unwrap();
        flipped[data] ^= 1;
        assert!(
            read_entry(&flipped, "a.txt")
                .unwrap_err()
                .contains("checksum")
        );
        let mut deflated = zip.clone();
        let central = zip.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        deflated[central + 10] = 8;
        assert!(
            read_entry(&deflated, "a.txt")
                .unwrap_err()
                .contains("compressed")
        );
        assert!(read_entry(&zip[..zip.len() - 30], "a.txt").is_err());
    }

    #[test]
    fn crc32_known_values() {
        assert_eq!(crc32(b""), 0);
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        assert_eq!(
            crc32(b"The quick brown fox jumps over the lazy dog"),
            0x414f_a339
        );
    }

    #[test]
    fn archive_structure() {
        let zip = build_zip(&[("a.txt", b"hello"), ("b.txt", b"world!")]).unwrap();
        assert_eq!(&zip[..4], b"PK\x03\x04");
        let end = zip.len() - 22;
        assert_eq!(&zip[end..end + 4], b"PK\x05\x06");
        assert_eq!(u16::from_le_bytes([zip[end + 10], zip[end + 11]]), 2);
        let central_offset =
            u32::from_le_bytes(zip[end + 16..end + 20].try_into().unwrap()) as usize;
        assert_eq!(&zip[central_offset..central_offset + 4], b"PK\x01\x02");
        assert!(zip.windows(5).any(|w| w == b"hello"));
    }

    #[test]
    fn rejects_unsafe_names_and_empty_archives() {
        assert!(build_zip(&[]).is_err());
        for bad in [
            "",
            "../x",
            "/abs",
            "a\\b",
            "bad\nname",
            "ünï.txt",
            &"a".repeat(256),
        ] {
            assert!(build_zip(&[(bad, b"x")]).is_err(), "{bad}");
        }
    }

    #[test]
    fn output_is_deterministic() {
        let a = build_zip(&[("x.json", b"{}")]).unwrap();
        let b = build_zip(&[("x.json", b"{}")]).unwrap();
        assert_eq!(a, b);
    }
}
