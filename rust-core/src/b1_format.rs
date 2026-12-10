use adler2::Adler32;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

const B1_ARCHIVE_START: &[u8] = b"b1:as";
const B1_VOLUME_START: &[u8] = b"b1:vs";
const B1_SEP: u8 = 0xFC;

const BLOCK_TYPE_PLAIN: u64 = 1;
const BLOCK_TYPE_LZMA: u64 = 2;

const MAX_PLAIN_BLOCK_SIZE: usize = 1_048_575; // 1 MiB - 1 (chuẩn B1 v0.2)
const IO_BUF_SIZE: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct B1Entry {
    pub id: u64,
    pub path: String,
    pub is_dir: bool,
    pub uncompressed_size: u64,
    pub compressed_size: u64,
    pub compression: u8, // 0 = plain, 1 = lzma
    pub adler32: u32,
    pub data_offset: u64, // Byte offset của block chứa entry trong file .b1
    #[serde(skip)]
    pub in_block_offset: u64, // Offset bên trong logical block
    #[serde(skip)]
    pub parent_id: u64,
    #[serde(skip)]
    pub mtime: u64,
}

#[derive(Debug)]
pub struct B1ArchiveIndex {
    pub archive_path: PathBuf,
    pub file_size: u64,
    pub entries: Vec<B1Entry>,
}

/// Đọc unsigned LEB128 thô từ slice
fn read_varint_raw_slice(buf: &[u8], pos: &mut usize) -> io::Result<u64> {
    let mut result: u64 = 0;
    let mut shift: u32 = 0;
    loop {
        if *pos >= buf.len() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Unexpected EOF in varint"));
        }
        let b = buf[*pos];
        *pos += 1;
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

/// Đọc số nguyên B1 không âm (zigzag >> 1) từ slice
fn read_b1_u64_slice(buf: &[u8], pos: &mut usize) -> io::Result<u64> {
    Ok(read_varint_raw_slice(buf, pos)? >> 1)
}

/// Đọc unsigned LEB128 thô từ Read stream
fn read_varint_raw<R: Read>(reader: &mut R) -> io::Result<u64> {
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

fn read_b1_u64<R: Read>(reader: &mut R) -> io::Result<u64> {
    Ok(read_varint_raw(reader)? >> 1)
}

fn write_varint_raw<W: Write>(writer: &mut W, mut val: u64) -> io::Result<()> {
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

fn write_b1_u64<W: Write>(writer: &mut W, val: u64) -> io::Result<()> {
    write_varint_raw(writer, val << 1)
}

/// Đọc 1 B1 block tại vị trí hiện tại của `reader`.
/// Trả về `Ok(None)` nếu gặp marker kết thúc (0xFC hoặc block rỗng cuối stream).
fn read_next_block<R: Read + Seek>(reader: &mut R, file_size: u64) -> io::Result<Option<(u8, Vec<u8>)>> {
    let pos = reader.stream_position()?;
    if pos >= file_size {
        return Ok(None);
    }

    let mut peek = [0u8; 1];
    reader.read_exact(&mut peek)?;
    if peek[0] == B1_SEP {
        reader.seek(SeekFrom::Start(pos))?;
        return Ok(None);
    }
    reader.seek(SeekFrom::Start(pos))?;

    let btype_raw = read_varint_raw(reader)?;
    let btype = btype_raw >> 1;

    if btype == 0 {
        return Ok(None);
    }

    match btype {
        BLOCK_TYPE_PLAIN => {
            let mut out = Vec::new();
            loop {
                let clen = read_b1_u64(reader)? as usize;
                if clen == 0 {
                    break;
                }
                let start = out.len();
                out.resize(start + clen, 0);
                reader.read_exact(&mut out[start..])?;
            }
            // Đọc 4 byte Adler-32 big-endian
            let mut chk = [0u8; 4];
            reader.read_exact(&mut chk)?;
            Ok(Some((0, out)))
        }
        BLOCK_TYPE_LZMA => {
            // Đọc toàn bộ các chunk nén LZMA
            let mut comp = Vec::new();
            loop {
                let clen = read_b1_u64(reader)? as usize;
                if clen == 0 {
                    break;
                }
                let start = comp.len();
                comp.resize(start + clen, 0);
                reader.read_exact(&mut comp[start..])?;
            }
            let mut chk = [0u8; 4];
            reader.read_exact(&mut chk)?;

            // Giải nén LZMA (chèn 8 byte 0xFF để lzma-rs giải nén tới EOS)
            let mut out = Vec::new();
            let mut lzma_stream = Vec::with_capacity(comp.len() + 8);
            if comp.len() >= 5 {
                lzma_stream.extend_from_slice(&comp[..5]);
                lzma_stream.extend_from_slice(&[0xFFu8; 8]);
                lzma_stream.extend_from_slice(&comp[5..]);
            }
            let mut br = BufReader::new(lzma_stream.as_slice());
            lzma_rs::lzma_decompress(&mut br, &mut out)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("LZMA block error: {e}")))?;
            Ok(Some((1, out)))
        }
        _ => Ok(None),
    }
}

/// Tìm trailer cuối file: `\xFC c:<vol>/<catalog_offset>/<in_block_offset> b1:ae`
fn parse_tail_catalog_pointer(file: &mut File, file_size: u64) -> io::Result<(u64, u64)> {
    let tail_len = file_size.min(512) as usize;
    file.seek(SeekFrom::Start(file_size - tail_len as u64))?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail)?;

    let sep_pos = tail
        .iter()
        .rposition(|&b| b == B1_SEP)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Missing B1 trailer separator (0xFC)"))?;

    let trailer = String::from_utf8_lossy(&tail[sep_pos + 1..]);
    for token in trailer.split_whitespace() {
        if let Some(rest) = token.strip_prefix("c:") {
            let parts: Vec<&str> = rest.split('/').collect();
            if parts.len() >= 3 {
                let cat_offset = parts[1].parse::<u64>().map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "Invalid catalog offset in B1 trailer")
                })?;
                let in_blk_offset = parts[2].parse::<u64>().map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "Invalid catalog block offset")
                })?;
                return Ok((cat_offset, in_blk_offset));
            }
        }
    }

    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "Catalog pointer (c:vol/off/in_blk) not found in B1 trailer",
    ))
}

/// Mở & đọc chỉ mục file `.b1` cực nhanh bằng cách seek thẳng tới Catalog ở cuối file.
pub fn open_and_index(path: &Path) -> io::Result<B1ArchiveIndex> {
    let mut file = File::open(path)?;
    let file_size = file.metadata()?.len();
    if file_size < 16 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "File too small to be a .b1 archive"));
    }

    let mut magic = [0u8; 5];
    file.read_exact(&mut magic)?;
    if &magic != B1_ARCHIVE_START && &magic != B1_VOLUME_START {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid B1 signature (expected 'b1:as' or 'b1:vs')",
        ));
    }

    let (cat_offset, cat_in_blk_offset) = parse_tail_catalog_pointer(&mut file, file_size)?;

    file.seek(SeekFrom::Start(cat_offset))?;
    let mut reader = BufReader::with_capacity(IO_BUF_SIZE, file);

    // Đọc toàn bộ các block của catalog cho tới khi gặp block kết thúc (len == 1, byte 0x01) hoặc 0xFC
    let mut cat_bytes = Vec::new();
    let mut cat_comp_flag: u8 = 0;
    while let Some((comp_flag, blk)) = read_next_block(&mut reader, file_size)? {
        if blk.len() == 1 && blk[0] == 0x01 {
            break;
        }
        cat_comp_flag = comp_flag;
        cat_bytes.extend_from_slice(&blk);
    }

    let mut pos = cat_in_blk_offset as usize;
    let mut raw_entries: Vec<B1Entry> = Vec::new();
    let mut id_to_name: HashMap<u64, (String, u64)> = HashMap::new();

    while pos < cat_bytes.len() {
        let rec_type = match read_b1_u64_slice(&cat_bytes, &mut pos) {
            Ok(v) => v,
            Err(_) => break,
        };
        if rec_type == 0 {
            break;
        }

        // Cấu trúc Catalog Entry chuẩn B1 v0.2:
        // rec_type (1 = File, 3 = Folder), vol, blk_off, in_blk_off, obj_id, parent_raw, name_len, name, attr, mtime, extra_raw, [size nếu là File]
        let _vol = read_b1_u64_slice(&cat_bytes, &mut pos)?;
        let blk_off = read_b1_u64_slice(&cat_bytes, &mut pos)?;
        let in_blk_off = read_b1_u64_slice(&cat_bytes, &mut pos)?;
        let obj_id = read_b1_u64_slice(&cat_bytes, &mut pos)?;
        let parent_raw = read_varint_raw_slice(&cat_bytes, &mut pos)?;
        let parent_id = if parent_raw == 1 { 0 } else { parent_raw >> 1 };

        let name_len = read_b1_u64_slice(&cat_bytes, &mut pos)? as usize;
        if pos + name_len > cat_bytes.len() {
            break;
        }
        let name = String::from_utf8_lossy(&cat_bytes[pos..pos + name_len]).into_owned();
        pos += name_len;

        let _attr = read_varint_raw_slice(&cat_bytes, &mut pos)?;
        let mtime = read_b1_u64_slice(&cat_bytes, &mut pos)?;
        let _extra_raw = read_varint_raw_slice(&cat_bytes, &mut pos)?;

        let is_dir = rec_type == 3 || rec_type == 2;
        let size = if is_dir {
            0
        } else {
            read_b1_u64_slice(&cat_bytes, &mut pos)?
        };

        id_to_name.insert(obj_id, (name.clone(), parent_id));
        raw_entries.push(B1Entry {
            id: obj_id,
            path: name,
            is_dir,
            uncompressed_size: size,
            compressed_size: size,
            compression: cat_comp_flag,
            adler32: 0,
            data_offset: blk_off,
            in_block_offset: in_blk_off,
            parent_id,
            mtime,
        });
    }

    // Ghép đường dẫn đầy đủ theo parent_id
    for entry in &mut raw_entries {
        if entry.parent_id != 0 {
            let mut parts = vec![entry.path.clone()];
            let mut cur_parent = entry.parent_id;
            let mut depth = 0;
            while cur_parent != 0 && depth < 64 {
                if let Some((pname, pparent)) = id_to_name.get(&cur_parent) {
                    parts.push(pname.clone());
                    cur_parent = *pparent;
                } else {
                    break;
                }
                depth += 1;
            }
            parts.reverse();
            entry.path = parts.join("/");
        }
    }

    Ok(B1ArchiveIndex {
        archive_path: path.to_path_buf(),
        file_size,
        entries: raw_entries,
    })
}

/// Chống Zip-Slip / Path Traversal
fn sanitize_rel_path(raw: &str) -> PathBuf {
    let mut clean = PathBuf::new();
    for comp in Path::new(raw).components() {
        if let std::path::Component::Normal(c) = comp {
            clean.push(c);
        }
    }
    clean
}

/// Stream đọc dữ liệu liên tục qua nhiều B1 block bắt đầu từ `(blk_off, in_blk_off)`
struct B1BlockStream {
    reader: BufReader<File>,
    file_size: u64,
    buf: Vec<u8>,
    pos: usize,
}

impl B1BlockStream {
    fn open_at(path: &Path, file_size: u64, blk_off: u64, in_blk_off: u64) -> io::Result<Self> {
        let mut file = File::open(path)?;
        file.seek(SeekFrom::Start(blk_off))?;
        let mut reader = BufReader::with_capacity(IO_BUF_SIZE, file);
        let (_, first_blk) = read_next_block(&mut reader, file_size)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "Empty block at entry offset"))?;
        let start = (in_blk_off as usize).min(first_blk.len());
        Ok(Self {
            reader,
            file_size,
            buf: first_blk,
            pos: start,
        })
    }

    fn refill(&mut self) -> io::Result<bool> {
        if let Some((_, next_blk)) = read_next_block(&mut self.reader, self.file_size)? {
            self.buf = next_blk;
            self.pos = 0;
            Ok(true)
        } else {
            Ok(false)
        }
    }
}

impl Read for B1BlockStream {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        while self.pos >= self.buf.len() {
            if !self.refill()? {
                return Ok(0);
            }
        }
        let avail = self.buf.len() - self.pos;
        let n = avail.min(out.len());
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// Đọc qua local header của 1 entry trong logical stream để tới đúng byte đầu tiên của payload
fn skip_local_entry_header<R: Read>(stream: &mut R) -> io::Result<u64> {
    let _l_type = read_b1_u64(stream)?;
    let _l_id = read_b1_u64(stream)?;
    let _l_parent = read_varint_raw(stream)?;
    let l_nlen = read_b1_u64(stream)? as usize;
    let mut name_buf = vec![0u8; l_nlen];
    stream.read_exact(&mut name_buf)?;
    let _l_attr = read_varint_raw(stream)?;
    let _l_mtime = read_b1_u64(stream)?;
    let _l_extra = read_varint_raw(stream)?;
    let l_size = read_b1_u64(stream)?;
    Ok(l_size)
}

/// Giải nén các entry được chọn (hoặc tất cả nếu `selected_ids` rỗng) ra `dest_dir` dạng streaming.
pub fn extract_entries(
    index: &B1ArchiveIndex,
    dest_dir: &Path,
    selected_ids: &[u64],
) -> io::Result<usize> {
    fs::create_dir_all(dest_dir)?;
    let mut extracted_count = 0usize;
    let extract_all = selected_ids.is_empty();

    // Nếu người dùng tick vào 1 thư mục, tự động giải nén toàn bộ file con bên trong thư mục đó
    let selected_dir_prefixes: Vec<String> = if extract_all {
        Vec::new()
    } else {
        index
            .entries
            .iter()
            .filter(|e| e.is_dir && selected_ids.contains(&e.id))
            .map(|e| format!("{}/", e.path.trim_end_matches('/')))
            .collect()
    };

    for entry in &index.entries {
        let is_selected = extract_all
            || selected_ids.contains(&entry.id)
            || selected_dir_prefixes.iter().any(|p| entry.path.starts_with(p));
        if !is_selected {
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

        let mut stream = B1BlockStream::open_at(
            &index.archive_path,
            index.file_size,
            entry.data_offset,
            entry.in_block_offset,
        )?;
        let expected_size = skip_local_entry_header(&mut stream)?;
        let out_file = File::create(&out_path)?;
        let mut writer = BufWriter::with_capacity(IO_BUF_SIZE, out_file);
        let mut limited = stream.take(expected_size);
        io::copy(&mut limited, &mut writer)?;
        writer.flush()?;
        extracted_count += 1;
    }

    Ok(extracted_count)
}

/// Writer ghi chuẩn B1 v0.2 Plain blocks (mỗi block tối đa 1 MiB - 1 + Adler-32 big-endian)
struct B1PlainBlockWriter<W: Write + Seek> {
    writer: W,
    buf: Vec<u8>,
    current_block_file_offset: u64,
}

impl<W: Write + Seek> B1PlainBlockWriter<W> {
    fn new(mut writer: W) -> io::Result<Self> {
        let off = writer.stream_position()?;
        Ok(Self {
            writer,
            buf: Vec::with_capacity(MAX_PLAIN_BLOCK_SIZE),
            current_block_file_offset: off,
        })
    }

    fn current_pointer(&self) -> (u64, u64) {
        (self.current_block_file_offset, self.buf.len() as u64)
    }

    fn flush_block(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let mut adler = Adler32::new();
        adler.write_slice(&self.buf);
        let chk = adler.checksum();

        write_b1_u64(&mut self.writer, BLOCK_TYPE_PLAIN)?;
        write_b1_u64(&mut self.writer, self.buf.len() as u64)?;
        self.writer.write_all(&self.buf)?;
        write_b1_u64(&mut self.writer, 0)?;
        self.writer.write_all(&chk.to_be_bytes())?;

        self.buf.clear();
        self.current_block_file_offset = self.writer.stream_position()?;
        Ok(())
    }

    fn write_bytes(&mut self, mut data: &[u8]) -> io::Result<()> {
        while !data.is_empty() {
            let space = MAX_PLAIN_BLOCK_SIZE - self.buf.len();
            if space == 0 {
                self.flush_block()?;
                continue;
            }
            let take = space.min(data.len());
            self.buf.extend_from_slice(&data[..take]);
            data = &data[take..];
        }
        Ok(())
    }

    fn copy_from_reader<R: Read>(&mut self, reader: &mut R) -> io::Result<u64> {
        let mut tmp = vec![0u8; IO_BUF_SIZE];
        let mut total = 0u64;
        loop {
            let n = reader.read(&mut tmp)?;
            if n == 0 {
                break;
            }
            self.write_bytes(&tmp[..n])?;
            total += n as u64;
        }
        Ok(total)
    }

    fn into_inner(mut self) -> io::Result<W> {
        self.flush_block()?;
        Ok(self.writer)
    }
}

fn encode_local_header(id: u64, name: &str, mtime: u64, size: u64) -> io::Result<Vec<u8>> {
    let mut v = Vec::new();
    write_b1_u64(&mut v, 2)?; // local file record type (0x04)
    write_b1_u64(&mut v, id)?;
    write_varint_raw(&mut v, 1)?; // parent_raw = 0x01 (root)
    let nb = name.as_bytes();
    write_b1_u64(&mut v, nb.len() as u64)?;
    v.extend_from_slice(nb);
    write_varint_raw(&mut v, 0)?; // attr = 0
    write_b1_u64(&mut v, mtime)?;
    write_varint_raw(&mut v, 1)?; // extra = 0x01
    write_b1_u64(&mut v, size)?;
    Ok(v)
}

fn encode_catalog_record(
    blk_off: u64,
    in_blk_off: u64,
    id: u64,
    name: &str,
    mtime: u64,
    size: u64,
) -> io::Result<Vec<u8>> {
    let mut v = Vec::new();
    write_b1_u64(&mut v, 1)?; // catalog file entry type (0x02)
    write_b1_u64(&mut v, 1)?; // volume 1
    write_b1_u64(&mut v, blk_off)?;
    write_b1_u64(&mut v, in_blk_off)?;
    write_b1_u64(&mut v, id)?;
    write_varint_raw(&mut v, 1)?; // parent_raw = 0x01 (root)
    let nb = name.as_bytes();
    write_b1_u64(&mut v, nb.len() as u64)?;
    v.extend_from_slice(nb);
    write_varint_raw(&mut v, 0)?; // attr = 0
    write_b1_u64(&mut v, mtime)?;
    write_varint_raw(&mut v, 1)?; // extra = 0x01
    write_b1_u64(&mut v, size)?;
    Ok(v)
}

fn finish_b1_archive<W: Write + Seek>(mut writer: W, catalog_bytes: &[u8]) -> io::Result<()> {
    let cat_offset = writer.stream_position()?;

    let mut cat_writer = B1PlainBlockWriter::new(writer)?;
    cat_writer.write_bytes(catalog_bytes)?;
    writer = cat_writer.into_inner()?;

    let mut end_adler = Adler32::new();
    end_adler.write_slice(&[0x01]);
    write_b1_u64(&mut writer, BLOCK_TYPE_PLAIN)?;
    write_b1_u64(&mut writer, 1)?;
    writer.write_all(&[0x01])?;
    write_b1_u64(&mut writer, 0)?;
    writer.write_all(&end_adler.checksum().to_be_bytes())?;
    writer.write_all(&[0x01])?;

    let trailer = format!("c:1/{cat_offset}/0 b1:ae");
    writer.write_all(&[B1_SEP])?;
    writer.write_all(trailer.as_bytes())?;
    writer.flush()?;
    Ok(())
}

/// Thêm file mới vào file `.b1` có sẵn (ghi ra file tạm chuẩn B1 v0.2 rồi đổi tên nguyên tử).
pub fn add_files_to_archive(
    index: &B1ArchiveIndex,
    file_paths: &[PathBuf],
    _use_lzma: bool,
) -> io::Result<B1ArchiveIndex> {
    let tmp_path = index.archive_path.with_extension("b1.tmp");
    {
        let out_file = File::create(&tmp_path)?;
        let mut bw = BufWriter::with_capacity(IO_BUF_SIZE, out_file);
        bw.write_all(b"b1:as v:0.2 a:b1viewerRustAndroid== n:1")?;
        bw.write_all(&[B1_SEP])?;

        let mut blk_writer = B1PlainBlockWriter::new(bw)?;
        let mut catalog_buf = Vec::new();
        let mut next_id: u64 = 1;

        for entry in &index.entries {
            if entry.is_dir {
                continue;
            }
            let (blk_off, in_blk_off) = blk_writer.current_pointer();
            let mut stream = B1BlockStream::open_at(
                &index.archive_path,
                index.file_size,
                entry.data_offset,
                entry.in_block_offset,
            )?;
            let sz = skip_local_entry_header(&mut stream)?;
            let lhdr = encode_local_header(entry.id, &entry.path, entry.mtime, sz)?;
            blk_writer.write_bytes(&lhdr)?;
            let mut limited = stream.take(sz);
            blk_writer.copy_from_reader(&mut limited)?;

            let crec = encode_catalog_record(blk_off, in_blk_off, entry.id, &entry.path, entry.mtime, sz)?;
            catalog_buf.extend_from_slice(&crec);
            if entry.id >= next_id {
                next_id = entry.id + 1;
            }
        }

        for p in file_paths {
            if !p.exists() || !p.is_file() {
                continue;
            }
            let file_name = p
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("file_{next_id}"));
            let mut src = File::open(p)?;
            let sz = src.metadata()?.len();
            let (blk_off, in_blk_off) = blk_writer.current_pointer();

            let lhdr = encode_local_header(next_id, &file_name, 0, sz)?;
            blk_writer.write_bytes(&lhdr)?;
            blk_writer.copy_from_reader(&mut src)?;

            let crec = encode_catalog_record(blk_off, in_blk_off, next_id, &file_name, 0, sz)?;
            catalog_buf.extend_from_slice(&crec);
            next_id += 1;
        }

        let writer = blk_writer.into_inner()?;
        finish_b1_archive(writer, &catalog_buf)?;
    }

    fs::rename(&tmp_path, &index.archive_path)?;
    open_and_index(&index.archive_path)
}

/// Xoá các entry theo ID khỏi file `.b1` có sẵn.
pub fn delete_entries_from_archive(
    index: &B1ArchiveIndex,
    delete_ids: &[u64],
) -> io::Result<B1ArchiveIndex> {
    let tmp_path = index.archive_path.with_extension("b1.tmp");
    {
        let out_file = File::create(&tmp_path)?;
        let mut bw = BufWriter::with_capacity(IO_BUF_SIZE, out_file);
        bw.write_all(b"b1:as v:0.2 a:b1viewerRustAndroid== n:1")?;
        bw.write_all(&[B1_SEP])?;

        let mut blk_writer = B1PlainBlockWriter::new(bw)?;
        let mut catalog_buf = Vec::new();

        let deleted_dir_prefixes: Vec<String> = index
            .entries
            .iter()
            .filter(|e| e.is_dir && delete_ids.contains(&e.id))
            .map(|e| format!("{}/", e.path.trim_end_matches('/')))
            .collect();

        for entry in &index.entries {
            if entry.is_dir
                || delete_ids.contains(&entry.id)
                || deleted_dir_prefixes.iter().any(|p| entry.path.starts_with(p))
            {
                continue;
            }
            let (blk_off, in_blk_off) = blk_writer.current_pointer();
            let mut stream = B1BlockStream::open_at(
                &index.archive_path,
                index.file_size,
                entry.data_offset,
                entry.in_block_offset,
            )?;
            let sz = skip_local_entry_header(&mut stream)?;
            let lhdr = encode_local_header(entry.id, &entry.path, entry.mtime, sz)?;
            blk_writer.write_bytes(&lhdr)?;
            let mut limited = stream.take(sz);
            blk_writer.copy_from_reader(&mut limited)?;

            let crec = encode_catalog_record(blk_off, in_blk_off, entry.id, &entry.path, entry.mtime, sz)?;
            catalog_buf.extend_from_slice(&crec);
        }

        let writer = blk_writer.into_inner()?;
        finish_b1_archive(writer, &catalog_buf)?;
    }

    fs::rename(&tmp_path, &index.archive_path)?;
    open_and_index(&index.archive_path)
}
