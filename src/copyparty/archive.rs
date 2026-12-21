//! Streaming ZIP (STORE/DEFLATE + ZIP64) and TAR/TAR.GZ archive builders.

use super::vfs::{meta_mtime_unix, unix_to_ymdhms, vjoin};
use flate2::write::{DeflateEncoder, GzEncoder};
use flate2::{Compression, Crc};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct ArchiveEntry {
    pub fs_path: PathBuf,
    pub arc_path: String,
    pub size: u64,
    pub mtime: u64,
}

/// Collect regular files under `base_dir`, honoring `selected` subset and dotfile policy.
pub fn collect_entries(
    base_dir: &Path,
    arc_prefix: &str,
    selected: &[String],
    include_dots: bool,
    share_files: Option<&[String]>,
) -> Vec<ArchiveEntry> {
    let mut out = Vec::new();
    let roots: Vec<(PathBuf, String)> = if !selected.is_empty() {
        let mut list = Vec::new();
        for rel in selected {
            let clean = rel.trim_matches('/').replace('\\', "/");
            if clean.is_empty() || clean.split('/').any(|s| s == "..") {
                continue;
            }
            if let Some(allowed) = share_files {
                let first = clean.split('/').next().unwrap_or("");
                if !allowed.iter().any(|a| a == first) {
                    continue;
                }
            }
            let p = base_dir.join(clean.replace('/', std::path::MAIN_SEPARATOR_STR));
            if p.exists() {
                list.push((p, vjoin(arc_prefix, &clean)));
            }
        }
        list
    } else if let Some(allowed) = share_files {
        allowed
            .iter()
            .filter_map(|name| {
                let p = base_dir.join(name);
                p.exists().then(|| (p, vjoin(arc_prefix, name)))
            })
            .collect()
    } else {
        vec![(base_dir.to_path_buf(), arc_prefix.trim_matches('/').to_string())]
    };

    for (start_path, start_arc) in roots {
        walk_collect(&start_path, &start_arc, include_dots, &mut out);
    }
    out
}

fn walk_collect(path: &Path, arc: &str, include_dots: bool, out: &mut Vec<ArchiveEntry>) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() {
        return;
    }
    if meta.is_file() {
        let arc_name = if arc.is_empty() {
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "file".to_string())
        } else {
            arc.to_string()
        };
        out.push(ArchiveEntry {
            fs_path: path.to_path_buf(),
            arc_path: arc_name,
            size: meta.len(),
            mtime: meta_mtime_unix(&meta),
        });
        return;
    }
    if meta.is_dir() {
        let Ok(rd) = fs::read_dir(path) else {
            return;
        };
        let mut items: Vec<_> = rd.flatten().collect();
        items.sort_by_key(|e| e.file_name());
        for item in items {
            let name = item.file_name().to_string_lossy().into_owned();
            if !include_dots && name.starts_with('.') {
                continue;
            }
            if name.ends_with(".PARTIAL") || name.contains(".PARTIAL-") {
                continue;
            }
            let child_arc = vjoin(arc, &name);
            walk_collect(&item.path(), &child_arc, include_dots, out);
        }
    }
}

/// Write a valid streaming ZIP archive (Data Descriptor + UTF-8 flag + ZIP64 when needed).
pub fn write_zip_stream<W: Write>(
    writer: &mut W,
    entries: &[ArchiveEntry],
    deflate: bool,
) -> io::Result<()> {
    struct CdRecord {
        name: Vec<u8>,
        crc: u32,
        comp_size: u64,
        uncomp_size: u64,
        offset: u64,
        dos_time: u16,
        dos_date: u16,
        method: u16,
    }

    let mut offset = 0u64;
    let mut cd = Vec::with_capacity(entries.len());
    let mut buf = vec![0u8; 64 * 1024];

    for entry in entries {
        let Ok(mut file) = File::open(&entry.fs_path) else {
            continue;
        };
        let name = entry.arc_path.as_bytes().to_vec();
        let (dos_time, dos_date) = unix_to_dos_datetime(entry.mtime);
        let method: u16 = if deflate { 8 } else { 0 };
        let flags: u16 = 0x0808; // bit 3 = data descriptor, bit 11 = UTF-8
        let local_offset = offset;

        // Local file header (30 bytes + name)
        let mut lfh = Vec::with_capacity(30 + name.len());
        lfh.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        lfh.extend_from_slice(&45u16.to_le_bytes()); // version needed (4.5 for ZIP64 compat)
        lfh.extend_from_slice(&flags.to_le_bytes());
        lfh.extend_from_slice(&method.to_le_bytes());
        lfh.extend_from_slice(&dos_time.to_le_bytes());
        lfh.extend_from_slice(&dos_date.to_le_bytes());
        lfh.extend_from_slice(&0u32.to_le_bytes()); // crc in descriptor
        lfh.extend_from_slice(&0u32.to_le_bytes()); // comp size in descriptor
        lfh.extend_from_slice(&0u32.to_le_bytes()); // uncomp size in descriptor
        lfh.extend_from_slice(&(name.len() as u16).to_le_bytes());
        lfh.extend_from_slice(&0u16.to_le_bytes()); // extra len
        lfh.extend_from_slice(&name);
        writer.write_all(&lfh)?;
        offset += lfh.len() as u64;

        let mut crc = Crc::new();
        let mut uncomp_size = 0u64;
        let comp_size: u64 = if deflate {
            let mut count_writer = CountingWriter { inner: &mut *writer, written: 0 };
            let mut enc = DeflateEncoder::new(&mut count_writer, Compression::fast());
            loop {
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                crc.update(&buf[..n]);
                enc.write_all(&buf[..n])?;
                uncomp_size += n as u64;
            }
            enc.finish()?;
            count_writer.written
        } else {
            loop {
                let n = file.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                crc.update(&buf[..n]);
                writer.write_all(&buf[..n])?;
                uncomp_size += n as u64;
            }
            uncomp_size
        };
        offset += comp_size;

        let crc_val = crc.sum();
        let use_zip64 = uncomp_size >= 0xFFFF_FFFF || comp_size >= 0xFFFF_FFFF;
        let mut dd = Vec::with_capacity(24);
        dd.extend_from_slice(&0x0807_4b50u32.to_le_bytes());
        dd.extend_from_slice(&crc_val.to_le_bytes());
        if use_zip64 {
            dd.extend_from_slice(&comp_size.to_le_bytes());
            dd.extend_from_slice(&uncomp_size.to_le_bytes());
        } else {
            dd.extend_from_slice(&(comp_size as u32).to_le_bytes());
            dd.extend_from_slice(&(uncomp_size as u32).to_le_bytes());
        }
        writer.write_all(&dd)?;
        offset += dd.len() as u64;

        cd.push(CdRecord {
            name,
            crc: crc_val,
            comp_size,
            uncomp_size,
            offset: local_offset,
            dos_time,
            dos_date,
            method,
        });
    }

    let cd_start = offset;
    for rec in &cd {
        let mut extra = Vec::new();
        let need_uncomp = rec.uncomp_size >= 0xFFFF_FFFF;
        let need_comp = rec.comp_size >= 0xFFFF_FFFF;
        let need_ofs = rec.offset >= 0xFFFF_FFFF;
        if need_uncomp || need_comp || need_ofs {
            let mut z64 = Vec::new();
            if need_uncomp { z64.extend_from_slice(&rec.uncomp_size.to_le_bytes()); }
            if need_comp { z64.extend_from_slice(&rec.comp_size.to_le_bytes()); }
            if need_ofs { z64.extend_from_slice(&rec.offset.to_le_bytes()); }
            extra.extend_from_slice(&0x0001u16.to_le_bytes());
            extra.extend_from_slice(&(z64.len() as u16).to_le_bytes());
            extra.extend_from_slice(&z64);
        }
        let mut ch = Vec::with_capacity(46 + rec.name.len() + extra.len());
        ch.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        ch.extend_from_slice(&45u16.to_le_bytes()); // version made by
        ch.extend_from_slice(&45u16.to_le_bytes()); // version needed
        ch.extend_from_slice(&0x0808u16.to_le_bytes()); // flags
        ch.extend_from_slice(&rec.method.to_le_bytes());
        ch.extend_from_slice(&rec.dos_time.to_le_bytes());
        ch.extend_from_slice(&rec.dos_date.to_le_bytes());
        ch.extend_from_slice(&rec.crc.to_le_bytes());
        ch.extend_from_slice(&(if need_comp { 0xFFFF_FFFF } else { rec.comp_size as u32 }).to_le_bytes());
        ch.extend_from_slice(&(if need_uncomp { 0xFFFF_FFFF } else { rec.uncomp_size as u32 }).to_le_bytes());
        ch.extend_from_slice(&(rec.name.len() as u16).to_le_bytes());
        ch.extend_from_slice(&(extra.len() as u16).to_le_bytes());
        ch.extend_from_slice(&0u16.to_le_bytes()); // comment len
        ch.extend_from_slice(&0u16.to_le_bytes()); // disk start
        ch.extend_from_slice(&0u16.to_le_bytes()); // internal attr
        ch.extend_from_slice(&0u32.to_le_bytes()); // external attr
        ch.extend_from_slice(&(if need_ofs { 0xFFFF_FFFF } else { rec.offset as u32 }).to_le_bytes());
        ch.extend_from_slice(&rec.name);
        ch.extend_from_slice(&extra);
        writer.write_all(&ch)?;
        offset += ch.len() as u64;
    }

    let cd_size = offset - cd_start;
    let total_entries = cd.len() as u64;
    let need_z64_eocd = total_entries >= 0xFFFF || cd_size >= 0xFFFF_FFFF || cd_start >= 0xFFFF_FFFF;
    if need_z64_eocd {
        let z64_eocd_offset = offset;
        let mut e64 = Vec::with_capacity(56);
        e64.extend_from_slice(&0x0606_4b50u32.to_le_bytes());
        e64.extend_from_slice(&44u64.to_le_bytes());
        e64.extend_from_slice(&45u16.to_le_bytes());
        e64.extend_from_slice(&45u16.to_le_bytes());
        e64.extend_from_slice(&0u32.to_le_bytes());
        e64.extend_from_slice(&0u32.to_le_bytes());
        e64.extend_from_slice(&total_entries.to_le_bytes());
        e64.extend_from_slice(&total_entries.to_le_bytes());
        e64.extend_from_slice(&cd_size.to_le_bytes());
        e64.extend_from_slice(&cd_start.to_le_bytes());
        writer.write_all(&e64)?;

        let mut loc = Vec::with_capacity(20);
        loc.extend_from_slice(&0x0706_4b50u32.to_le_bytes());
        loc.extend_from_slice(&0u32.to_le_bytes());
        loc.extend_from_slice(&z64_eocd_offset.to_le_bytes());
        loc.extend_from_slice(&1u32.to_le_bytes());
        writer.write_all(&loc)?;
    }

    let mut eocd = Vec::with_capacity(22);
    eocd.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());
    eocd.extend_from_slice(&(total_entries.min(0xFFFF) as u16).to_le_bytes());
    eocd.extend_from_slice(&(total_entries.min(0xFFFF) as u16).to_le_bytes());
    eocd.extend_from_slice(&(cd_size.min(0xFFFF_FFFF) as u32).to_le_bytes());
    eocd.extend_from_slice(&(cd_start.min(0xFFFF_FFFF) as u32).to_le_bytes());
    eocd.extend_from_slice(&0u16.to_le_bytes());
    writer.write_all(&eocd)?;
    writer.flush()
}

/// Write a streaming TAR (optionally gzip-compressed) archive with GNU LongLink support.
pub fn write_tar_stream<W: Write>(
    writer: &mut W,
    entries: &[ArchiveEntry],
    gzip: bool,
) -> io::Result<()> {
    if gzip {
        let mut gz = GzEncoder::new(writer, Compression::fast());
        write_tar_raw(&mut gz, entries)?;
        gz.finish()?.flush()
    } else {
        write_tar_raw(writer, entries)?;
        writer.flush()
    }
}

fn write_tar_raw<W: Write>(writer: &mut W, entries: &[ArchiveEntry]) -> io::Result<()> {
    let mut buf = vec![0u8; 64 * 1024];
    for entry in entries {
        let Ok(mut file) = File::open(&entry.fs_path) else {
            continue;
        };
        let name_bytes = entry.arc_path.as_bytes();
        if name_bytes.len() > 100 {
            let mut long_hdr = make_tar_header(b"././@LongLink", name_bytes.len() as u64 + 1, entry.mtime, b'L');
            finalize_tar_checksum(&mut long_hdr);
            writer.write_all(&long_hdr)?;
            writer.write_all(name_bytes)?;
            writer.write_all(&[0])?;
            let rem = (512 - ((name_bytes.len() + 1) % 512)) % 512;
            if rem > 0 {
                writer.write_all(&vec![0u8; rem])?;
            }
        }
        let short_name = &name_bytes[..name_bytes.len().min(100)];
        let mut hdr = make_tar_header(short_name, entry.size, entry.mtime, b'0');
        finalize_tar_checksum(&mut hdr);
        writer.write_all(&hdr)?;

        let mut written = 0u64;
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            if written + n as u64 > entry.size {
                let keep = (entry.size - written) as usize;
                writer.write_all(&buf[..keep])?;
                written += keep as u64;
                break;
            }
            writer.write_all(&buf[..n])?;
            written += n as u64;
        }
        if written < entry.size {
            let mut pad_left = entry.size - written;
            let zeros = [0u8; 4096];
            while pad_left > 0 {
                let chunk = (pad_left as usize).min(zeros.len());
                writer.write_all(&zeros[..chunk])?;
                pad_left -= chunk as u64;
            }
        }
        let pad = (512 - (entry.size % 512)) % 512;
        if pad > 0 {
            writer.write_all(&vec![0u8; pad as usize])?;
        }
    }
    writer.write_all(&[0u8; 1024])
}

fn make_tar_header(name: &[u8], size: u64, mtime: u64, typeflag: u8) -> [u8; 512] {
    let mut hdr = [0u8; 512];
    let n = name.len().min(100);
    hdr[..n].copy_from_slice(&name[..n]);
    hdr[100..107].copy_from_slice(b"0000644");
    hdr[108..115].copy_from_slice(b"0000000");
    hdr[116..123].copy_from_slice(b"0000000");
    let sz_oct = format!("{size:011o}");
    hdr[124..135].copy_from_slice(&sz_oct.as_bytes()[..11]);
    let mt_oct = format!("{mtime:011o}");
    hdr[136..147].copy_from_slice(&mt_oct.as_bytes()[..11]);
    hdr[148..156].copy_from_slice(b"        ");
    hdr[156] = typeflag;
    hdr[257..263].copy_from_slice(b"ustar\0");
    hdr[263..265].copy_from_slice(b"00");
    hdr
}

fn finalize_tar_checksum(hdr: &mut [u8; 512]) {
    let sum: u32 = hdr.iter().map(|&b| b as u32).sum();
    let chk = format!("{sum:06o}\0 ");
    hdr[148..156].copy_from_slice(chk.as_bytes());
}

fn unix_to_dos_datetime(secs: u64) -> (u16, u16) {
    let (y, m, d, hh, mm, ss, _) = unix_to_ymdhms(secs);
    let year = (y.clamp(1980, 2107) - 1980) as u16;
    let date = (year << 9) | ((m as u16) << 5) | (d as u16);
    let time = ((hh as u16) << 11) | ((mm as u16) << 5) | ((ss as u16) / 2);
    (time, date)
}

struct CountingWriter<W> {
    inner: W,
    written: u64,
}

impl<W: Write> Write for CountingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_zip_and_tar_gz_streams_are_valid() {
        let dir = std::env::temp_dir().join(format!("cp-arc-{:016x}", rand::random::<u64>()));
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("hello.txt"), b"hello zip").unwrap();
        fs::write(dir.join("sub/data.bin"), b"0123456789abcdef").unwrap();

        let entries = collect_entries(&dir, "demo", &[], false, None);
        assert_eq!(entries.len(), 2);

        let mut zip_buf = Vec::new();
        write_zip_stream(&mut zip_buf, &entries, false).unwrap();
        assert!(zip_buf.starts_with(b"PK\x03\x04"));
        assert!(zip_buf.windows(4).any(|w| w == b"PK\x05\x06"));

        let mut zip_defl = Vec::new();
        write_zip_stream(&mut zip_defl, &entries, true).unwrap();
        assert!(zip_defl.starts_with(b"PK\x03\x04"));

        let mut tar_gz = Vec::new();
        write_tar_stream(&mut tar_gz, &entries, true).unwrap();
        assert!(tar_gz.starts_with(&[0x1f, 0x8b]));
        let mut tar_raw = Vec::new();
        flate2::read::GzDecoder::new(&tar_gz[..]).read_to_end(&mut tar_raw).unwrap();
        assert_eq!(&tar_raw[257..262], b"ustar");
        assert!(tar_raw.len() % 512 == 0);

        let _ = fs::remove_dir_all(&dir);
    }
}
