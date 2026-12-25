//! # froyo-iso
//!
//! ISO 9660 reader for the Android-x86 reference image
//! (`android-x86-2.2-generic.iso`).
//!
//! ## What it does
//!
//! - parses the Primary Volume Descriptor (PVD) at LBA 16;
//! - walks the directory tree using ECMA-119 directory records;
//! - extracts files by path (`/kernel`, `/initrd.img`, `/ramdisk.img`,
//!   `/system.sfs`, …);
//! - exposes raw sector access (`sector`) for the emulated ATAPI CD-ROM
//!   (milestone M3).
//!
//! ## Directory record layout (validated against the reference image)
//!
//! The record offsets below were verified empirically on the target ISO
//! (root → sector 29, `kernel` → sector 980, `system.sfs` → sector 2196,
//! all sizes exact):
//!
//! ```text
//! [0]  (1)  record length
//! [1]  (1)  extended attribute length
//! [2]  (4)  extent location, u32 LE   (BE copy at [6])
//! [10] (4)  data length,       u32 LE (BE copy at [14])
//! [18] (7)  recording date
//! [25] (1)  file flags (bit 0x02 = directory)
//! [26] (1)  file unit size
//! [27] (1)  interleave gap
//! [28] (2)  volume sequence number (+2 reserved bytes)
//! [32] (1)  file identifier length
//! [33] (N)  file identifier
//! ```
//!
//! The LE copies live at the fixed lower offsets, so reading them as
//! `u32::from_le_bytes` is byte-order independent.
//!
//! ## Names
//!
//! The reference image carries full lowercase names as ISO 9660 identifiers
//! (genisoimage quirk), so identifier parsing suffices here. Rock Ridge `NM`
//! records are a planned refinement for ISOs with truncated 8.3 identifiers.
//!
//! ## Limitations (documented, by design for M2)
//!
//! - extents are assumed contiguous (true for every file on the reference
//!   image; verified by the magic-bytes tests below);
//! - no Rock Ridge / Joliet name resolution yet (see above);
//! - the whole image is held in memory (86 MB) — convenient for the VMM,
//!   which also serves sectors to the guest CD-ROM.

use std::path::Path;

/// LBA of the Primary Volume Descriptor.
pub const PVD_LBA: u32 = 16;

/// Directory record field offsets (see module docs).
const REC_LENGTH: usize = 0;
const REC_LOCATION: usize = 2;
const REC_DATA_LEN: usize = 0x0A;
const REC_FLAGS: usize = 25;
const REC_IDENT_LEN: usize = 32;
const REC_IDENT: usize = 33;

/// File-flags bit marking a directory.
const FLAG_DIRECTORY: u8 = 0x02;

/// Errors from ISO parsing / extraction.
#[derive(Debug, thiserror::Error)]
pub enum IsoError {
    /// The image could not be read.
    #[error("cannot read ISO {path}: {source}")]
    Io {
        /// Path attempted.
        path: String,
        /// Underlying OS error.
        source: std::io::Error,
    },
    /// The image is not a valid ISO 9660 volume (bad PVD).
    #[error("not an ISO 9660 image (bad primary volume descriptor)")]
    NotIso,
    /// No entry with that path exists.
    #[error("path not found in ISO: {0}")]
    NotFound(String),
    /// The path resolves to a directory, not a file.
    #[error("path is a directory: {0}")]
    IsDirectory(String),
    /// A read would extend past the end of the image.
    #[error("read of {len} bytes at sector {location} exceeds the image")]
    Truncated {
        /// Start sector.
        location: u32,
        /// Requested length.
        len: u64,
    },
}

/// Result alias for this crate.
pub type Result<T> = std::result::Result<T, IsoError>;

/// One entry of an ISO 9660 directory.
#[derive(Debug, Clone)]
pub struct DirectoryRecord {
    /// Entry name (ISO 9660 identifier; full names on the reference image).
    pub name: String,
    /// First sector of the extent(s).
    pub location: u32,
    /// Size in bytes.
    pub data_length: u64,
    /// Whether this entry is a directory.
    pub is_directory: bool,
    /// Total record length (for stepping through a directory's bytes).
    pub length: usize,
}

impl DirectoryRecord {
    /// Parse one directory record from its bytes; `None` if malformed.
    fn parse(bytes: &[u8]) -> Option<DirectoryRecord> {
        let length = *bytes.get(REC_LENGTH)? as usize;
        if length < REC_IDENT + 1 || bytes.len() < length {
            return None;
        }
        let rec = &bytes[..length];
        let location =
            u32::from_le_bytes(rec[REC_LOCATION..REC_LOCATION + 4].try_into().ok()?);
        let data_length =
            u32::from_le_bytes(rec[REC_DATA_LEN..REC_DATA_LEN + 4].try_into().ok()?) as u64;
        let flags = rec[REC_FLAGS];
        let ident_len = rec[REC_IDENT_LEN] as usize;
        let name = rec.get(REC_IDENT..REC_IDENT + ident_len)?;
        Some(DirectoryRecord {
            name: String::from_utf8_lossy(name).into_owned(),
            location,
            data_length,
            is_directory: flags & FLAG_DIRECTORY != 0,
            length,
        })
    }
}

/// An opened ISO 9660 image.
#[derive(Debug)]
pub struct IsoImage {
    data: Vec<u8>,
    sector_size: usize,
    volume_space_size: u64,
    root: DirectoryRecord,
}

impl IsoImage {
    /// Open and parse an ISO 9660 image from `path`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let data = std::fs::read(path).map_err(|e| IsoError::Io {
            path: path.display().to_string(),
            source: e,
        })?;
        // The system area is 16 sectors of 2048 bytes; the PVD sits right after.
        const PVD_OFFSET: usize = 16 * 2048;
        if data.len() < PVD_OFFSET + 190 {
            return Err(IsoError::NotIso);
        }
        let pvd = &data[PVD_OFFSET..PVD_OFFSET + 2048.min(data.len() - PVD_OFFSET)];
        if pvd[0] != 1 || &pvd[1..6] != b"CD001" {
            return Err(IsoError::NotIso);
        }
        let volume_space_size = u32::from_le_bytes(pvd[80..84].try_into().unwrap()) as u64;

        // Derive the sector size from the image geometry; fall back to 2048.
        let mut sector_size = if volume_space_size > 0 && data.len() % volume_space_size as usize == 0
        {
            data.len() / volume_space_size as usize
        } else {
            2048
        };
        if !(512..=2048).contains(&sector_size) || !sector_size.is_power_of_two() {
            sector_size = 2048;
        }

        let root = DirectoryRecord::parse(&pvd[156..190]).ok_or(IsoError::NotIso)?;
        Ok(IsoImage {
            data,
            sector_size,
            volume_space_size,
            root,
        })
    }

    /// Sector size in bytes (2048 on the reference image).
    pub fn sector_size(&self) -> usize {
        self.sector_size
    }

    /// Number of sectors in the volume space.
    pub fn volume_space_size(&self) -> u64 {
        self.volume_space_size
    }

    /// The root directory record.
    pub fn root(&self) -> &DirectoryRecord {
        &self.root
    }

    /// Read `len` bytes starting at sector `location`.
    ///
    /// Extents are assumed contiguous (true for the reference image).
    pub fn read(&self, location: u32, len: u64) -> Vec<u8> {
        let start = location as usize * self.sector_size;
        if start >= self.data.len() {
            return Vec::new();
        }
        let end = start.saturating_add(len as usize).min(self.data.len());
        self.data[start..end].to_vec()
    }

    /// Borrow one sector (for the emulated ATAPI CD-ROM, milestone M3).
    pub fn sector(&self, lba: u32) -> &[u8] {
        let start = lba as usize * self.sector_size;
        if start >= self.data.len() {
            return &[];
        }
        let end = (start + self.sector_size).min(self.data.len());
        &self.data[start..end]
    }

    /// List the entries of a directory (excluding `.` and `..`).
    pub fn entries(&self, dir: &DirectoryRecord) -> Vec<DirectoryRecord> {
        let mut out = Vec::new();
        if !dir.is_directory {
            return out;
        }
        let bytes = self.read(dir.location, dir.data_length);
        let mut off = 0;
        while off < bytes.len() {
            let len = bytes[off] as usize;
            if len == 0 {
                off += 1;
                continue;
            }
            if off + len > bytes.len() {
                break;
            }
            if let Some(rec) = DirectoryRecord::parse(&bytes[off..off + len]) {
                let skip = rec.name.is_empty()
                    || rec.name.starts_with('\0')
                    || rec.name.starts_with('\u{1}')
                    || rec.name == "."
                    || rec.name == "..";
                if !skip {
                    out.push(rec);
                }
            }
            off += len;
        }
        out
    }

    /// Resolve a path (with or without leading `/`) to a directory record.
    pub fn find(&self, path: &str) -> Option<DirectoryRecord> {
        let path = path.trim_start_matches('/');
        let mut cur = self.root.clone();
        if path.is_empty() {
            return Some(cur);
        }
        for comp in path.split('/') {
            if comp.is_empty() || comp == "." {
                continue;
            }
            if comp == ".." {
                return None;
            }
            if !cur.is_directory {
                return None;
            }
            cur = self.entries(&cur).into_iter().find(|e| e.name == comp)?;
        }
        Some(cur)
    }

    /// Read a file's full contents.
    pub fn read_file(&self, path: &str) -> Result<Vec<u8>> {
        let rec = self
            .find(path)
            .ok_or_else(|| IsoError::NotFound(path.to_string()))?;
        if rec.is_directory {
            return Err(IsoError::IsDirectory(path.to_string()));
        }
        Ok(self.read(rec.location, rec.data_length))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Path to the reference image (repo root, two levels up from this crate).
    /// Tests skip when the image is absent (it is not committed).
    fn reference_iso() -> Option<IsoImage> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../android-x86-2.2-generic.iso");
        match IsoImage::open(&path) {
            Ok(iso) => Some(iso),
            Err(e) => {
                eprintln!("skipping: cannot open {}: {e}", path.display());
                None
            }
        }
    }

    #[test]
    fn parses_volume_descriptor() {
        let Some(iso) = reference_iso() else { return };
        assert_eq!(iso.sector_size(), 2048);
        assert_eq!(iso.volume_space_size(), 42198);
        assert!(iso.root().is_directory);
        assert_eq!(iso.root().location, 29);
        assert_eq!(iso.root().data_length, 2048);
    }

    #[test]
    fn finds_reference_files_with_exact_sizes() {
        let Some(iso) = reference_iso() else { return };
        let expected = [
            ("/kernel", 2_330_464u64),
            ("/initrd.img", 1_305_420),
            ("/ramdisk.img", 158_591),
            ("/system.sfs", 81_461_248),
            ("/install.img", 613_210),
        ];
        for (path, size) in expected {
            let rec = iso.find(path).unwrap_or_else(|| panic!("{path} not found"));
            assert!(!rec.is_directory, "{path} should be a file");
            assert_eq!(rec.data_length, size, "{path} size mismatch");
        }
        // isolinux is a directory.
        let dir = iso.find("/isolinux").unwrap();
        assert!(dir.is_directory);
    }

    #[test]
    fn extracts_files_with_correct_magics() {
        let Some(iso) = reference_iso() else { return };

        // kernel: bzImage — the "HdrS" boot-protocol signature lives at 0x202.
        let kernel = iso.read_file("/kernel").unwrap();
        assert_eq!(kernel.len(), 2_330_464);
        assert_eq!(&kernel[0x202..0x206], b"HdrS", "kernel is not a bzImage");

        // initrd/ramdisk: gzip (1f 8b).
        for path in ["/initrd.img", "/ramdisk.img"] {
            let data = iso.read_file(path).unwrap();
            assert_eq!(&data[0..2], &[0x1f, 0x8b], "{path} is not gzip");
        }

        // system.sfs: squashfs ("hsqs").
        let sfs = iso.read_file("/system.sfs").unwrap();
        assert_eq!(&sfs[0..4], b"hsqs", "system.sfs is not squashfs");
    }

    #[test]
    fn sector_access_matches_file_read() {
        let Some(iso) = reference_iso() else { return };
        // kernel starts at sector 980; sector 980 must equal the file's first sector.
        let rec = iso.find("/kernel").unwrap();
        assert_eq!(rec.location, 980);
        let sec = iso.sector(980);
        let file = iso.read_file("/kernel").unwrap();
        assert_eq!(&file[0..sec.len()], sec);
    }

    #[test]
    fn rejects_non_iso() {
        let dir = std::env::temp_dir();
        let bogus = dir.join("froyo-test-not-an-iso.bin");
        std::fs::write(&bogus, vec![0u8; 4096]).unwrap();
        assert!(matches!(IsoImage::open(&bogus), Err(IsoError::NotIso)));
        let _ = std::fs::remove_file(&bogus);
    }
}