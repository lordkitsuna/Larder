//! A zip written front to back, for folder downloads built in the browser
//! (D-043): entries are stored (not compressed), each file's CRC and sizes
//! follow its data in a descriptor, and zip64 records are added where sizes
//! or offsets need them. The writer only returns bytes; the caller sends
//! them on, with each file's data in between.

/// Builds the records of a zip as its entries are written.
#[derive(Debug, Default)]
pub struct ZipStream {
    /// Bytes handed out so far.
    offset: u64,
    entries: u64,
    central: Vec<u8>,
    current: Option<Current>,
}

/// The file being written.
#[derive(Debug)]
struct Current {
    name: String,
    header_offset: u64,
    time: (u16, u16),
    crc: crc32fast::Hasher,
    size: u64,
}

/// Values at or above this are kept in zip64 fields.
const MAX_32: u64 = 0xFFFF_FFFF;
const MAX_16: u64 = 0xFFFF;
/// Bit 3 (sizes in a descriptor) and bit 11 (UTF-8 names).
const FILE_FLAGS: u16 = 0x0808;
const FOLDER_FLAGS: u16 = 0x0800;

impl ZipStream {
    pub fn new() -> Self {
        Self::default()
    }

    /// The record for the folder `path` (`/`-separated, no leading `/`).
    pub fn folder(&mut self, path: &str, modified: i64) -> Vec<u8> {
        let name = format!("{}/", path.trim_end_matches('/'));
        let time = dos_time(modified);
        let header_offset = self.offset;
        let mut out = Vec::new();
        local_header(&mut out, &name, time, FOLDER_FLAGS, 20, &[]);
        self.add_central(&name, time, FOLDER_FLAGS, 0, 0, header_offset, true);
        self.offset += out.len() as u64;
        out
    }

    /// The header of the file `path`; its data goes through `data`, then
    /// `end_file` closes it.
    pub fn start_file(&mut self, path: &str, modified: i64) -> Vec<u8> {
        assert!(self.current.is_none(), "the last file was not ended");
        let time = dos_time(modified);
        let mut out = Vec::new();
        // Zip64 sizes in the header (zero here, as in the descriptor that
        // follows): files may pass 4 GiB.
        let mut extra = Vec::new();
        extra.extend_from_slice(&1_u16.to_le_bytes());
        extra.extend_from_slice(&16_u16.to_le_bytes());
        extra.extend_from_slice(&[0; 16]);
        local_header(&mut out, path, time, FILE_FLAGS, 45, &extra);
        self.current = Some(Current {
            name: path.to_owned(),
            header_offset: self.offset,
            time,
            crc: crc32fast::Hasher::new(),
            size: 0,
        });
        self.offset += out.len() as u64;
        out
    }

    /// Counts `bytes` of the current file, which the caller sends as they
    /// are.
    pub fn data(&mut self, bytes: &[u8]) {
        let current = self.current.as_mut().expect("a file was started");
        current.crc.update(bytes);
        current.size += bytes.len() as u64;
        self.offset += bytes.len() as u64;
    }

    /// The descriptor that ends the current file.
    pub fn end_file(&mut self) -> Vec<u8> {
        let current = self.current.take().expect("a file was started");
        let crc = current.crc.finalize();
        let mut out = Vec::new();
        out.extend_from_slice(&0x0807_4b50_u32.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&current.size.to_le_bytes());
        out.extend_from_slice(&current.size.to_le_bytes());
        self.add_central(
            &current.name,
            current.time,
            FILE_FLAGS,
            crc,
            current.size,
            current.header_offset,
            false,
        );
        self.offset += out.len() as u64;
        out
    }

    /// The central directory and the end records: the last bytes.
    pub fn finish(mut self) -> Vec<u8> {
        assert!(self.current.is_none(), "the last file was not ended");
        let start = self.offset;
        let size = self.central.len() as u64;
        let mut out = std::mem::take(&mut self.central);
        if self.entries >= MAX_16 || start >= MAX_32 || size >= MAX_32 {
            let record = start + size;
            out.extend_from_slice(&0x0606_4b50_u32.to_le_bytes());
            out.extend_from_slice(&44_u64.to_le_bytes());
            out.extend_from_slice(&made_by().to_le_bytes());
            out.extend_from_slice(&45_u16.to_le_bytes());
            out.extend_from_slice(&[0; 8]);
            out.extend_from_slice(&self.entries.to_le_bytes());
            out.extend_from_slice(&self.entries.to_le_bytes());
            out.extend_from_slice(&size.to_le_bytes());
            out.extend_from_slice(&start.to_le_bytes());
            out.extend_from_slice(&0x0706_4b50_u32.to_le_bytes());
            out.extend_from_slice(&0_u32.to_le_bytes());
            out.extend_from_slice(&record.to_le_bytes());
            out.extend_from_slice(&1_u32.to_le_bytes());
        }
        out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        let entries = u16_or_max(self.entries);
        out.extend_from_slice(&entries.to_le_bytes());
        out.extend_from_slice(&entries.to_le_bytes());
        out.extend_from_slice(&u32_or_max(size).to_le_bytes());
        out.extend_from_slice(&u32_or_max(start).to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out
    }

    #[expect(clippy::too_many_arguments, reason = "the fields of one record")]
    fn add_central(
        &mut self,
        name: &str,
        (time, date): (u16, u16),
        flags: u16,
        crc: u32,
        size: u64,
        header_offset: u64,
        folder: bool,
    ) {
        let mut extra = Vec::new();
        for value in [size, size, header_offset] {
            if value >= MAX_32 {
                extra.extend_from_slice(&value.to_le_bytes());
            }
        }
        let extra = if extra.is_empty() {
            extra
        } else {
            let mut field = Vec::new();
            field.extend_from_slice(&1_u16.to_le_bytes());
            field.extend_from_slice(
                &u16::try_from(extra.len())
                    .expect("24 at most")
                    .to_le_bytes(),
            );
            field.extend_from_slice(&extra);
            field
        };
        let out = &mut self.central;
        out.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
        out.extend_from_slice(&made_by().to_le_bytes());
        out.extend_from_slice(&(if folder { 20_u16 } else { 45 }).to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&time.to_le_bytes());
        out.extend_from_slice(&date.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&u32_or_max(size).to_le_bytes());
        out.extend_from_slice(&u32_or_max(size).to_le_bytes());
        out.extend_from_slice(&name_length(name).to_le_bytes());
        out.extend_from_slice(
            &u16::try_from(extra.len())
                .expect("28 at most")
                .to_le_bytes(),
        );
        out.extend_from_slice(&[0; 6]);
        // Unix modes, and the DOS folder bit for folders.
        let attributes: u32 = if folder {
            (0o040_755 << 16) | 0x10
        } else {
            0o100_644 << 16
        };
        out.extend_from_slice(&attributes.to_le_bytes());
        out.extend_from_slice(&u32_or_max(header_offset).to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&extra);
        self.entries += 1;
    }
}

fn local_header(
    out: &mut Vec<u8>,
    name: &str,
    (time, date): (u16, u16),
    flags: u16,
    version: u16,
    extra: &[u8],
) {
    let sizes: u32 = if extra.is_empty() { 0 } else { u32::MAX };
    out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
    out.extend_from_slice(&version.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&time.to_le_bytes());
    out.extend_from_slice(&date.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes());
    out.extend_from_slice(&sizes.to_le_bytes());
    out.extend_from_slice(&sizes.to_le_bytes());
    out.extend_from_slice(&name_length(name).to_le_bytes());
    out.extend_from_slice(&u16::try_from(extra.len()).expect("20 bytes").to_le_bytes());
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(extra);
}

/// Unix, zip 4.5.
const fn made_by() -> u16 {
    (3 << 8) | 45
}

fn name_length(name: &str) -> u16 {
    u16::try_from(name.len()).expect("entry names are shorter than 64 KiB")
}

fn u32_or_max(value: u64) -> u32 {
    u32::try_from(value).unwrap_or(u32::MAX)
}

fn u16_or_max(value: u64) -> u16 {
    u16::try_from(value).unwrap_or(u16::MAX)
}

/// MS-DOS time and date (UTC) of `seconds` since 1970; 1980 at the
/// earliest, as DOS dates start there.
fn dos_time(seconds: i64) -> (u16, u16) {
    let days = seconds.div_euclid(86_400);
    let in_day = seconds.rem_euclid(86_400);
    // Civil date from days since 1970 (proleptic Gregorian).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    if year < 1980 {
        return (0, (1 << 5) | 1);
    }
    let year = year.min(2107);
    let time = ((in_day / 3600) << 11) | ((in_day % 3600 / 60) << 5) | ((in_day % 60) / 2);
    let date = ((year - 1980) << 9) | (month << 5) | day;
    (
        u16::try_from(time).expect("fits in 16 bits"),
        u16::try_from(date).expect("fits in 16 bits"),
    )
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::ZipStream;
    use super::dos_time;

    #[test]
    fn zips_read_back() {
        let mut zip = ZipStream::new();
        let mut out = zip.folder("Docs", 1_700_000_000);
        out.extend(zip.start_file("Docs/plans.txt", 1_700_000_000));
        for piece in [&b"top secret "[..], b"plans"] {
            zip.data(piece);
            out.extend_from_slice(piece);
        }
        out.extend(zip.end_file());
        out.extend(zip.start_file("Docs/empty", 0));
        out.extend(zip.end_file());
        out.extend(zip.start_file("naïve.txt", 1_700_000_000));
        zip.data(b"x");
        out.push(b'x');
        out.extend(zip.end_file());
        out.extend(zip.finish());

        let mut archive =
            zip::ZipArchive::new(std::io::Cursor::new(out)).expect("the zip reads back");
        assert_eq!(archive.len(), 4);
        let mut read = |name: &str| {
            let mut file = archive.by_name(name).expect("the entry is there");
            let mut text = String::new();
            // Reading to the end checks the CRC.
            file.read_to_string(&mut text).expect("the data reads back");
            (file.is_dir(), text)
        };
        assert_eq!(read("Docs/"), (true, String::new()));
        assert_eq!(
            read("Docs/plans.txt"),
            (false, "top secret plans".to_owned())
        );
        assert_eq!(read("Docs/empty"), (false, String::new()));
        assert_eq!(read("naïve.txt"), (false, "x".to_owned()));
    }

    #[test]
    fn many_entries_take_zip64_records() {
        let mut zip = ZipStream::new();
        let mut out = Vec::new();
        for folder in 0..70_000 {
            out.extend(zip.folder(&folder.to_string(), 0));
        }
        out.extend(zip.start_file("last", 0));
        zip.data(b"end");
        out.extend_from_slice(b"end");
        out.extend(zip.end_file());
        out.extend(zip.finish());
        let mut archive =
            zip::ZipArchive::new(std::io::Cursor::new(out)).expect("the zip reads back");
        assert_eq!(archive.len(), 70_001);
        let mut text = String::new();
        archive
            .by_name("last")
            .expect("the file is there")
            .read_to_string(&mut text)
            .expect("the data reads back");
        assert_eq!(text, "end");
    }

    #[test]
    fn dos_times() {
        // 2023-11-14 22:13:20 UTC.
        assert_eq!(
            dos_time(1_700_000_000),
            ((22 << 11) | (13 << 5) | 10, (43 << 9) | (11 << 5) | 14)
        );
        // 2000-02-29 00:00:00 UTC.
        assert_eq!(dos_time(951_782_400), (0, (20 << 9) | (2 << 5) | 29));
        assert_eq!(dos_time(0), (0, (1 << 5) | 1));
    }
}
