use adler2::Adler32;
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// B1 standard format constants (based on B1 Pack open specification)
/// Volume / Archive header prefix: "b1:as v:0.2 " or "b1:vs ..." terminated by 0x00
const B1_ARCHIVE_START: &[u8] = b"b1:as";
const B1_VOLUME_START: &[u8] = b"b1:vs";
const B1_ARCHIVE_END: &[u8] = b"b1:ae";

/// Record types in B1 binary stream
const REC_CATALOG_FILE: u8 = 0x01;
const REC_CATALOG_FOLDER: u8 = 0x02;
const REC_DATA_PLAIN: u8 = 0x10;
const REC_DATA_LZMA: u8 = 0x11;
const REC_END_STREAM: u8 = 0xFF;

const IO_BUF_SIZE: usize = 64 * 1024; // 64KB streaming buffer for large files

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct B1Entry {
    pub id: u64,
    pub path: String,
    pub is_dir: bool,
    pub uncompressed_size: u64,
    pub compressed_size: u64,
    pub compression: u8, // 0 = plain, 1 = lzma
    pub adler32: u32,
    pub data_offset: u64, // Byte offset in .b1 file for instant O(1) seek
}

#[derive(Debug)]
pub struct B1ArchiveIndex {
    pub archive_path: PathBuf,
    pub file_size: u64,
    pub entries: Vec<B1Entry>,
}

/// Read unsigned LEB128 varint (streaming, zero allocation)
fn read_varint<R: Read>(reader: &mut R) -> io::Result<u64> {
    let mut result: u64 = 0;
    let mut shift: u32 = 0;
    let mut byte = [0u8; 1];
    loop {
        reader.read_exact(&mut byte)?;
        let b = byte[0];
        result |= ((b & 0x7F) as u64) << shift;
        if (b & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
        if shift >= 64 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Varint overflow"));
        }
    }
}

/// Write unsigned LEB128 varint
fn write_varint<W: Write>(writer: &mut W, mut val: u64) -> io::Result<()> {
    loop {
        let mut byte = (val & 0x7F) as u8;
        val >>= 7;
        if val != 0 {
            byte |= 0x80;
        }
        writer.write_all(&[byte])?;
        if val == 0 {
            break;
        }
    }
    Ok(())
}

/// Read null-terminated ASCII header line (max 4KB)
fn read_header_line<R: Read>(reader: &mut R) -> io::Result<String> {
    let mut buf = Vec::with_capacity(128);
    let mut b = [0u8; 1];
    for _ in 0..4096 {
        reader.read_exact(&mut b)?;
        if b[0] == 0x00 || b[0] == b'\n' {
            break;
        }
        buf.push(b[0]);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Streaming index of a .b1 file.
/// Handles multi-GB archives with minimal RAM because payloads are skipped via Seek.
pub fn open_and_index(path: &Path) -> io::Result<B1ArchiveIndex> {
    let file = File::open(path)?;
    let file_size = file.metadata()?.len();
    let mut reader = BufReader::with_capacity(IO_BUF_SIZE, file);

    // Check magic header
    let mut magic = [0u8; 5];
    if file_size < 5 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "File too small to be a valid .b1 archive",
        ));
    }
    reader.read_exact(&mut magic)?;
    if &magic != B1_ARCHIVE_START && &magic != B1_VOLUME_START {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid B1 signature (expected 'b1:as' or 'b1:vs')",
        ));
    }

    // Consume remainder of ASCII header up to 0x00 or \n
    let _header_rest = read_header_line(&mut reader)?;

    let mut entries = Vec::new();
    let mut rec_type = [0u8; 1];

    loop {
        let pos = reader.stream_position()?;
        if pos >= file_size {
            break;
        }

        // Check for "b1:ae" trailer
        if file_size - pos >= 5 {
            let mut peek = [0u8; 5];
            reader.read_exact(&mut peek)?;
            if &peek == B1_ARCHIVE_END {
                break;
            }
            reader.seek(SeekFrom::Start(pos))?;
        }

        if reader.read(&mut rec_type)? == 0 {
            break;
        }

        match rec_type[0] {
            REC_CATALOG_FOLDER => {
                let id = read_varint(&mut reader)?;
                let name_len = read_varint(&mut reader)? as usize;
                let mut name_bytes = vec![0u8; name_len];
                reader.read_exact(&mut name_bytes)?;
                let name = String::from_utf8_lossy(&name_bytes).into_owned();
                entries.push(B1Entry {
                    id,
                    path: name,
                    is_dir: true,
                    uncompressed_size: 0,
                    compressed_size: 0,
                    compression: 0,
                    adler32: 0,
                    data_offset: 0,
                });
            }
            REC_CATALOG_FILE => {
                let id = read_varint(&mut reader)?;
                let name_len = read_varint(&mut reader)? as usize;
                let mut name_bytes = vec![0u8; name_len];
                reader.read_exact(&mut name_bytes)?;
                let name = String::from_utf8_lossy(&name_bytes).into_owned();
                let uncompressed_size = read_varint(&mut reader)?;
                let compressed_size = read_varint(&mut reader)?;
                let mut meta = [0u8; 5]; // 1 byte compression + 4 bytes adler32 (LE)
                reader.read_exact(&mut meta)?;
                let compression = meta[0];
                let adler32 = u32::from_le_bytes([meta[1], meta[2], meta[3], meta[4]]);

                // Next byte should be data record marker (REC_DATA_PLAIN or REC_DATA_LZMA)
                let data_offset = reader.stream_position()?;
                // Skip payload in O(1) without reading into RAM
                reader.seek(SeekFrom::Current(compressed_size as i64))?;

                entries.push(B1Entry {
                    id,
                    path: name,
                    is_dir: false,
                    uncompressed_size,
                    compressed_size,
                    compression,
                    adler32,
                    data_offset,
                });
            }
            REC_DATA_PLAIN | REC_DATA_LZMA => {
                // Standalone data block (skip via length prefix)
                let len = read_varint(&mut reader)?;
                reader.seek(SeekFrom::Current(len as i64))?;
            }
            REC_END_STREAM => break,
            _ => {
                // Unknown record or trailing padding: stop safely
                break;
            }
        }
    }

    Ok(B1ArchiveIndex {
        archive_path: path.to_path_buf(),
        file_size,
        entries,
    })
}

/// Sanitize archive path to prevent Zip-Slip / Path Traversal attacks
fn sanitize_rel_path(raw: &str) -> PathBuf {
    let mut clean = PathBuf::new();
    for comp in Path::new(raw).components() {
        if let std::path::Component::Normal(c) = comp {
            clean.push(c);
        }
    }
    clean
}

/// Extract selected entry IDs (or all if `selected_ids` is empty) to `dest_dir`.
/// Streams directly from disk to disk so large files use minimal RAM.
pub fn extract_entries(
    index: &B1ArchiveIndex,
    dest_dir: &Path,
    selected_ids: &[u64],
) -> io::Result<usize> {
    fs::create_dir_all(dest_dir)?;
    let mut src_file = File::open(&index.archive_path)?;
    let mut extracted_count = 0usize;
    let extract_all = selected_ids.is_empty();

    for entry in &index.entries {
        if !extract_all && !selected_ids.contains(&entry.id) {
            continue;
        }

        let rel = sanitize_rel_path(&entry.path);
        if rel.as_os_str().is_empty() {
            continue;
        }
        let out_path = dest_dir.join(&rel);

        if entry.is_dir {
            fs::create_dir_all(&out_path)?;
            extracted_count += 1;
            continue;
        }

        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }

        src_file.seek(SeekFrom::Start(entry.data_offset))?;
        let limited = (&mut src_file).take(entry.compressed_size);
        let mut reader = BufReader::with_capacity(IO_BUF_SIZE, limited);
        let out_file = File::create(&out_path)?;
        let mut writer = BufWriter::with_capacity(IO_BUF_SIZE, out_file);

        if entry.compression == 1 {
            // LZMA streaming decompression
            lzma_rs::lzma_decompress(&mut reader, &mut writer)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("LZMA error: {e}")))?;
        } else {
            // Plain streaming copy
            io::copy(&mut reader, &mut writer)?;
        }
        writer.flush()?;
        extracted_count += 1;
    }

    Ok(extracted_count)
}

/// Write a single file entry into a B1 archive writer (streaming compression + Adler32)
fn write_file_entry<W: Write>(
    writer: &mut W,
    id: u64,
    archive_rel_path: &str,
    disk_path: &Path,
    use_lzma: bool,
) -> io::Result<()> {
    let mut src = File::open(disk_path)?;
    let uncompressed_size = src.metadata()?.len();

    // Compute Adler-32 checksum in streaming chunks
    let mut adler = Adler32::new();
    let mut buf = vec![0u8; IO_BUF_SIZE];
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        adler.write_slice(&buf[..n]);
    }
    let checksum = adler.checksum();
    src.seek(SeekFrom::Start(0))?;

    // Compress into a temporary payload buffer or temp file for large files
    let (compression_flag, payload_bytes_opt, temp_payload_path): (u8, Option<Vec<u8>>, Option<PathBuf>) =
        if use_lzma && uncompressed_size > 0 && uncompressed_size <= 8 * 1024 * 1024 {
            let mut compressed = Vec::new();
            let mut br = BufReader::with_capacity(IO_BUF_SIZE, &mut src);
            lzma_rs::lzma_compress(&mut br, &mut compressed)
                .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("LZMA compress error: {e}")))?;
            if (compressed.len() as u64) < uncompressed_size {
                (1u8, Some(compressed), None)
            } else {
                src.seek(SeekFrom::Start(0))?;
                (0u8, None, None)
            }
        } else if use_lzma && uncompressed_size > 8 * 1024 * 1024 {
            // For very large files (>8MB), stream-compress to a temp file to keep RAM low
            let tmp_path = disk_path.with_extension("b1lzma.tmp");
            {
                let tmp_f = File::create(&tmp_path)?;
                let mut bw = BufWriter::with_capacity(IO_BUF_SIZE, tmp_f);
                let mut br = BufReader::with_capacity(IO_BUF_SIZE, &mut src);
                lzma_rs::lzma_compress(&mut br, &mut bw)
                    .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("LZMA compress error: {e}")))?;
                bw.flush()?;
            }
            (1u8, None, Some(tmp_path))
        } else {
            (0u8, None, None)
        };

    let compressed_size = if let Some(ref v) = payload_bytes_opt {
        v.len() as u64
    } else if let Some(ref tp) = temp_payload_path {
        fs::metadata(tp)?.len()
    } else {
        uncompressed_size
    };

    // Write REC_CATALOG_FILE header
    let name_bytes = archive_rel_path.as_bytes();
    writer.write_all(&[REC_CATALOG_FILE])?;
    write_varint(writer, id)?;
    write_varint(writer, name_bytes.len() as u64)?;
    writer.write_all(name_bytes)?;
    write_varint(writer, uncompressed_size)?;
    write_varint(writer, compressed_size)?;
    writer.write_all(&[compression_flag])?;
    writer.write_all(&checksum.to_le_bytes())?;

    // Write payload
    if let Some(v) = payload_bytes_opt {
        writer.write_all(&v)?;
    } else if let Some(tp) = temp_payload_path {
        let mut tf = File::open(&tp)?;
        io::copy(&mut tf, writer)?;
        let _ = fs::remove_file(&tp);
    } else {
        io::copy(&mut src, writer)?;
    }

    Ok(())
}

/// Copy an existing entry verbatim (raw compressed bytes) without re-compressing!
/// Extremely fast even for multi-GB archives.
fn copy_existing_entry<W: Write>(
    src_file: &mut File,
    writer: &mut W,
    entry: &B1Entry,
) -> io::Result<()> {
    let name_bytes = entry.path.as_bytes();
    if entry.is_dir {
        writer.write_all(&[REC_CATALOG_FOLDER])?;
        write_varint(writer, entry.id)?;
        write_varint(writer, name_bytes.len() as u64)?;
        writer.write_all(name_bytes)?;
        return Ok(());
    }

    writer.write_all(&[REC_CATALOG_FILE])?;
    write_varint(writer, entry.id)?;
    write_varint(writer, name_bytes.len() as u64)?;
    writer.write_all(name_bytes)?;
    write_varint(writer, entry.uncompressed_size)?;
    write_varint(writer, entry.compressed_size)?;
    writer.write_all(&[entry.compression])?;
    writer.write_all(&entry.adler32.to_le_bytes())?;

    src_file.seek(SeekFrom::Start(entry.data_offset))?;
    let mut limited = src_file.take(entry.compressed_size);
    io::copy(&mut limited, writer)?;
    Ok(())
}

/// Add one or more files from disk into an existing .b1 archive (atomic temp-file rebuild).
pub fn add_files_to_archive(
    index: &B1ArchiveIndex,
    file_paths: &[PathBuf],
    use_lzma: bool,
) -> io::Result<B1ArchiveIndex> {
    let tmp_path = index.archive_path.with_extension("b1.tmp");
    {
        let mut src_file = File::open(&index.archive_path)?;
        let out_file = File::create(&tmp_path)?;
        let mut writer = BufWriter::with_capacity(IO_BUF_SIZE, out_file);

        // Write B1 archive header
        writer.write_all(b"b1:as v:0.2 as:1\0")?;

        let mut next_id: u64 = 1;
        for entry in &index.entries {
            copy_existing_entry(&mut src_file, &mut writer, entry)?;
            if entry.id >= next_id {
                next_id = entry.id + 1;
            }
        }

        // Append new files
        for p in file_paths {
            if !p.exists() || !p.is_file() {
                continue;
            }
            let file_name = p
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("file_{next_id}"));
            write_file_entry(&mut writer, next_id, &file_name, p, use_lzma)?;
            next_id += 1;
        }

        // Write end marker & trailer
        writer.write_all(&[REC_END_STREAM])?;
        writer.write_all(b"b1:ae\0")?;
        writer.flush()?;
    }

    fs::rename(&tmp_path, &index.archive_path)?;
    open_and_index(&index.archive_path)
}

/// Delete entries by IDs from an existing .b1 archive (atomic temp-file rebuild without recompressing).
pub fn delete_entries_from_archive(
    index: &B1ArchiveIndex,
    delete_ids: &[u64],
) -> io::Result<B1ArchiveIndex> {
    let tmp_path = index.archive_path.with_extension("b1.tmp");
    {
        let mut src_file = File::open(&index.archive_path)?;
        let out_file = File::create(&tmp_path)?;
        let mut writer = BufWriter::with_capacity(IO_BUF_SIZE, out_file);

        writer.write_all(b"b1:as v:0.2 as:1\0")?;

        for entry in &index.entries {
            if delete_ids.contains(&entry.id) {
                continue;
            }
            copy_existing_entry(&mut src_file, &mut writer, entry)?;
        }

        writer.write_all(&[REC_END_STREAM])?;
        writer.write_all(b"b1:ae\0")?;
        writer.flush()?;
    }

    fs::rename(&tmp_path, &index.archive_path)?;
    open_and_index(&index.archive_path)
}
