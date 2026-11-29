//! Unified Steam `Bundles2/` and standalone `Content.ggpk` reader with pure-Rust Oodle decompression.

use oozextract::Extractor;
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub const MURMUR_SEED: u64 = 0x1337_B33F;

// @spec CAP-01#4
#[inline]
pub fn read_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes(b[off..off + 2].try_into().expect("u16 bounds"))
}

// @spec CAP-01#4
#[inline]
pub fn read_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().expect("u32 bounds"))
}

// @spec CAP-01#4
#[inline]
pub fn read_u64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(b[off..off + 8].try_into().expect("u64 bounds"))
}

/// MurmurHash64A (PoE2 bundle index path hash with seed `0x1337B33F` on lowercase UTF-8 path).
// @spec CAP-01#4
pub fn murmurhash64a(data: &[u8], seed: u64) -> u64 {
    const M: u64 = 0xc6a4a7935bd1e995;
    const R: u32 = 47;
    let len = data.len();
    let mut h: u64 = seed ^ ((len as u64).wrapping_mul(M));

    let nblocks = len / 8;
    for i in 0..nblocks {
        let mut k = read_u64(data, i * 8);
        k = k.wrapping_mul(M);
        k ^= k >> R;
        k = k.wrapping_mul(M);
        h ^= k;
        h = h.wrapping_mul(M);
    }

    let tail = &data[nblocks * 8..];
    let rem = len & 7;
    if rem >= 7 {
        h ^= u64::from(tail[6]) << 48;
    }
    if rem >= 6 {
        h ^= u64::from(tail[5]) << 40;
    }
    if rem >= 5 {
        h ^= u64::from(tail[4]) << 32;
    }
    if rem >= 4 {
        h ^= u64::from(tail[3]) << 24;
    }
    if rem >= 3 {
        h ^= u64::from(tail[2]) << 16;
    }
    if rem >= 2 {
        h ^= u64::from(tail[1]) << 8;
    }
    if rem >= 1 {
        h ^= u64::from(tail[0]);
        h = h.wrapping_mul(M);
    }

    h ^= h >> R;
    h = h.wrapping_mul(M);
    h ^= h >> R;
    h
}

/// Unified storage backend for either a Steam loose `Bundles2/` directory or standalone `Content.ggpk`.
pub enum BundleSource {
    SteamDir {
        bundles_dir: PathBuf,
    },
    GgpkArchive {
        path: PathBuf,
        /// Lowercase virtual path (e.g. `"bundles2/_.index.bin"`) -> `(data_offset, data_len)`.
        files: HashMap<String, (u64, u64)>,
    },
}

impl BundleSource {
    /// Auto-detect Steam install dir (containing `Bundles2/_.index.bin`) or standalone `Content.ggpk`.
    // @spec CAP-01#4, CAP-01#5
    pub fn open(path: impl AsRef<Path>) -> Result<Self, String> {
        let p = path.as_ref();
        if p.is_file() {
            return Self::open_ggpk(p);
        }
        let steam_bundles = p.join("Bundles2");
        if steam_bundles.join("_.index.bin").is_file() {
            return Ok(BundleSource::SteamDir { bundles_dir: steam_bundles });
        }
        if p.join("_.index.bin").is_file() {
            return Ok(BundleSource::SteamDir { bundles_dir: p.to_path_buf() });
        }
        let direct_ggpk = p.join("Content.ggpk");
        if direct_ggpk.is_file() {
            return Self::open_ggpk(&direct_ggpk);
        }
        Err(format!("cannot find Bundles2/_.index.bin or Content.ggpk under {}", p.display()))
    }

    /// Pure-Rust GGPK container parser (`GGPK` -> `PDIR` -> `FILE` records, UTF-16LE names).
    // @spec CAP-01#4, CAP-01#5
    pub fn open_ggpk(path: &Path) -> Result<Self, String> {
        let mut f = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
        let mut hdr = [0u8; 12];
        f.read_exact(&mut hdr).map_err(|e| format!("read GGPK header: {e}"))?;
        let rec_len = read_u32(&hdr, 0) as usize;
        if &hdr[4..8] != b"GGPK" {
            return Err(format!("not a GGPK file (magic {:?})", &hdr[4..8]));
        }
        let child_count = read_u32(&hdr, 8) as usize;
        if rec_len < 12 + child_count * 8 {
            return Err("corrupt GGPK root record length".into());
        }
        let mut off_buf = vec![0u8; child_count * 8];
        f.read_exact(&mut off_buf).map_err(|e| e.to_string())?;
        let mut root_offsets = Vec::with_capacity(child_count);
        for i in 0..child_count {
            root_offsets.push(read_u64(&off_buf, i * 8));
        }

        let mut files = HashMap::new();
        for roff in root_offsets {
            walk_ggpk_record(&mut f, roff, "", &mut files)?;
        }
        Ok(BundleSource::GgpkArchive { path: path.to_path_buf(), files })
    }

    // @spec CAP-01#4
    pub fn kind_name(&self) -> &'static str {
        match self {
            BundleSource::SteamDir { .. } => "steam-bundles2-dir",
            BundleSource::GgpkArchive { .. } => "standalone-content-ggpk",
        }
    }

    /// Read an entire bundle file relative to `Bundles2/` (e.g. `"_.index.bin"`).
    // @spec CAP-01#4, CAP-01#5
    pub fn read_bundle_all(&self, rel_under_bundles2: &str) -> Result<Vec<u8>, String> {
        match self {
            BundleSource::SteamDir { bundles_dir } => {
                let p = bundles_dir.join(rel_under_bundles2);
                fs::read(&p).map_err(|e| format!("read {}: {e}", p.display()))
            }
            BundleSource::GgpkArchive { path, files } => {
                let key = format!("bundles2/{}", rel_under_bundles2.replace('\\', "/").to_ascii_lowercase());
                let &(off, len) = files.get(&key).ok_or_else(|| format!("GGPK missing {key}"))?;
                let mut f = File::open(path).map_err(|e| e.to_string())?;
                f.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
                let mut buf = vec![0u8; len as usize];
                f.read_exact(&mut buf).map_err(|e| e.to_string())?;
                Ok(buf)
            }
        }
    }

    /// Open a seekable handle positioned at the start of a bundle file inside `Bundles2/`.
    // @spec CAP-01#4, CAP-01#5
    pub fn open_bundle_stream(&self, rel_under_bundles2: &str) -> Result<(File, u64), String> {
        match self {
            BundleSource::SteamDir { bundles_dir } => {
                let p = bundles_dir.join(rel_under_bundles2);
                let f = File::open(&p).map_err(|e| format!("open {}: {e}", p.display()))?;
                Ok((f, 0))
            }
            BundleSource::GgpkArchive { path, files } => {
                let key = format!("bundles2/{}", rel_under_bundles2.replace('\\', "/").to_ascii_lowercase());
                let &(off, _len) = files.get(&key).ok_or_else(|| format!("GGPK missing {key}"))?;
                let f = File::open(path).map_err(|e| e.to_string())?;
                Ok((f, off))
            }
        }
    }
}

// @spec CAP-01#4
fn read_utf16_fixed(b: &[u8]) -> String {
    let mut units = Vec::with_capacity(b.len() / 2);
    for chunk in b.chunks_exact(2) {
        let u = u16::from_le_bytes([chunk[0], chunk[1]]);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    String::from_utf16_lossy(&units)
}

// @spec CAP-01#4
fn walk_ggpk_record(
    f: &mut File,
    offset: u64,
    prefix: &str,
    files: &mut HashMap<String, (u64, u64)>,
) -> Result<(), String> {
    f.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
    let mut hdr = [0u8; 8];
    f.read_exact(&mut hdr).map_err(|e| e.to_string())?;
    let rec_len = u64::from(read_u32(&hdr, 0));
    let tag = &hdr[4..8];

    match tag {
        b"PDIR" => {
            let mut meta = [0u8; 40];
            f.read_exact(&mut meta).map_err(|e| e.to_string())?;
            let name_len = read_u32(&meta, 0) as usize;
            let entry_count = read_u32(&meta, 4) as usize;
            let mut name_bytes = vec![0u8; name_len * 2];
            f.read_exact(&mut name_bytes).map_err(|e| e.to_string())?;
            let name = read_utf16_fixed(&name_bytes);
            let dir_path = if prefix.is_empty() {
                name.to_ascii_lowercase()
            } else if name.is_empty() {
                prefix.to_string()
            } else {
                format!("{prefix}/{}", name.to_ascii_lowercase())
            };
            let mut ent_buf = vec![0u8; entry_count * 12];
            f.read_exact(&mut ent_buf).map_err(|e| e.to_string())?;
            for i in 0..entry_count {
                let child_off = read_u64(&ent_buf, i * 12 + 4);
                walk_ggpk_record(f, child_off, &dir_path, files)?;
            }
            Ok(())
        }
        b"FILE" => {
            let mut meta = [0u8; 36];
            f.read_exact(&mut meta).map_err(|e| e.to_string())?;
            let name_len = read_u32(&meta, 0) as usize;
            let mut name_bytes = vec![0u8; name_len * 2];
            f.read_exact(&mut name_bytes).map_err(|e| e.to_string())?;
            let name = read_utf16_fixed(&name_bytes);
            let full = if prefix.is_empty() {
                name.to_ascii_lowercase()
            } else {
                format!("{prefix}/{}", name.to_ascii_lowercase())
            };
            let header_total = 8u64 + 36 + (name_len as u64) * 2;
            let data_off = offset + header_total;
            let data_len = rec_len.saturating_sub(header_total);
            files.insert(full, (data_off, data_len));
            Ok(())
        }
        _ => Ok(()),
    }
}

pub struct BundleHeader {
    pub uncompressed_size: u64,
    pub chunk_granularity: u32,
    pub chunk_sizes: Vec<u32>,
    pub data_start: u64,
}

// @spec CAP-01#4
pub fn parse_bundle_header(b: &[u8]) -> Result<BundleHeader, String> {
    if b.len() < 60 {
        return Err(format!("bundle too small: {} bytes", b.len()));
    }
    let head_payload_size = read_u32(b, 8);
    let uncompressed_size = read_u64(b, 20);
    let entry_count = read_u32(b, 36) as usize;
    let chunk_granularity = read_u32(b, 40);
    let mut chunk_sizes = Vec::with_capacity(entry_count);
    let mut pos = 60usize;
    for _ in 0..entry_count {
        if pos + 4 > b.len() {
            return Err("truncated chunk_sizes".into());
        }
        chunk_sizes.push(read_u32(b, pos));
        pos += 4;
    }
    Ok(BundleHeader {
        uncompressed_size,
        chunk_granularity,
        chunk_sizes,
        data_start: 12u64 + u64::from(head_payload_size),
    })
}

// @spec CAP-01#4, CAP-01#5
pub fn decompress_bundle_all(
    b: &[u8],
    codec_hist: &mut BTreeMap<String, usize>,
) -> Result<Vec<u8>, String> {
    let hdr = parse_bundle_header(b)?;
    let mut out = vec![0u8; hdr.uncompressed_size as usize];
    let mut extractor = Extractor::new();
    let mut in_off = hdr.data_start as usize;
    let mut out_off = 0usize;
    let gran = hdr.chunk_granularity as usize;

    for (ci, &csz) in hdr.chunk_sizes.iter().enumerate() {
        let csz = csz as usize;
        let want = gran.min(out.len() - out_off);
        let chunk_in = &b[in_off..in_off + csz];
        if chunk_in.len() >= 2 {
            let tag = format!("{:02x}_{:02x}", chunk_in[0], chunk_in[1]);
            *codec_hist.entry(tag).or_insert(0) += 1;
        }
        let n = extractor
            .read_from_slice(chunk_in, &mut out[out_off..out_off + want])
            .map_err(|e| format!("chunk {ci} ooz error: {e:?}"))?;
        if n != want {
            return Err(format!("chunk {ci} short decode: {n} != {want}"));
        }
        in_off += csz;
        out_off += want;
    }
    Ok(out)
}

// @spec CAP-01#4, CAP-01#5
pub fn decompress_bundle_range(
    source: &BundleSource,
    rel_under_bundles2: &str,
    file_off: u64,
    file_size: u64,
    codec_hist: &mut BTreeMap<String, usize>,
) -> Result<Vec<u8>, String> {
    if file_size == 0 {
        return Ok(Vec::new());
    }
    let (mut f, base_off) = source.open_bundle_stream(rel_under_bundles2)?;
    let mut head_prefix = [0u8; 60];
    f.seek(SeekFrom::Start(base_off)).map_err(|e| e.to_string())?;
    f.read_exact(&mut head_prefix).map_err(|e| e.to_string())?;
    let head_payload_size = read_u32(&head_prefix, 8) as usize;
    let mut head_buf = vec![0u8; 12 + head_payload_size];
    f.seek(SeekFrom::Start(base_off)).map_err(|e| e.to_string())?;
    f.read_exact(&mut head_buf).map_err(|e| e.to_string())?;
    let hdr = parse_bundle_header(&head_buf)?;

    let gran = u64::from(hdr.chunk_granularity);
    let first_chunk = (file_off / gran) as usize;
    let last_chunk = ((file_off + file_size - 1) / gran) as usize;
    let mut in_off = base_off + hdr.data_start;
    for &csz in &hdr.chunk_sizes[..first_chunk] {
        in_off += u64::from(csz);
    }

    let mut extractor = Extractor::new();
    let mut result = Vec::with_capacity(file_size as usize);
    let mut chunk_buf = Vec::new();
    let mut out_buf = vec![0u8; gran as usize];

    for ci in first_chunk..=last_chunk {
        let csz = hdr.chunk_sizes[ci] as usize;
        let chunk_uncomp_start = (ci as u64) * gran;
        let want = gran.min(hdr.uncompressed_size - chunk_uncomp_start) as usize;
        chunk_buf.resize(csz, 0);
        f.seek(SeekFrom::Start(in_off)).map_err(|e| e.to_string())?;
        f.read_exact(&mut chunk_buf).map_err(|e| e.to_string())?;
        in_off += csz as u64;

        if chunk_buf.len() >= 2 {
            let tag = format!("{:02x}_{:02x}", chunk_buf[0], chunk_buf[1]);
            *codec_hist.entry(tag).or_insert(0) += 1;
        }
        let n = extractor
            .read_from_slice(&chunk_buf, &mut out_buf[..want])
            .map_err(|e| format!("{rel_under_bundles2} chunk {ci} ooz error: {e:?}"))?;
        if n != want {
            return Err(format!("{rel_under_bundles2} chunk {ci} short decode: {n} != {want}"));
        }

        let slice_start = if ci == first_chunk {
            (file_off - chunk_uncomp_start) as usize
        } else {
            0
        };
        let slice_end = if ci == last_chunk {
            ((file_off + file_size) - chunk_uncomp_start) as usize
        } else {
            want
        };
        result.extend_from_slice(&out_buf[slice_start..slice_end]);
    }
    Ok(result)
}

#[derive(Debug, Clone, Copy)]
pub struct FileEntry {
    pub bundle_idx: u32,
    pub offset: u32,
    pub size: u32,
}

pub struct BundleIndex {
    pub source: BundleSource,
    pub bundles: Vec<String>,
    pub files_by_hash: HashMap<u64, FileEntry>,
    pub paths: Vec<String>,
    pub index_codecs: BTreeMap<String, usize>,
    pub pathrep_codecs: BTreeMap<String, usize>,
}

impl BundleIndex {
    // @spec CAP-01#4, CAP-01#5
    pub fn open(path: impl AsRef<Path>) -> Result<Self, String> {
        let source = BundleSource::open(path)?;
        let raw = source.read_bundle_all("_.index.bin")?;
        let mut index_codecs = BTreeMap::new();
        let uncomp = decompress_bundle_all(&raw, &mut index_codecs)?;

        let mut pos = 0usize;
        let bundle_count = read_u32(&uncomp, pos) as usize;
        pos += 4;
        let mut bundles = Vec::with_capacity(bundle_count);
        for _ in 0..bundle_count {
            let name_len = read_u32(&uncomp, pos) as usize;
            pos += 4;
            let name = String::from_utf8_lossy(&uncomp[pos..pos + name_len]).into_owned();
            pos += name_len + 4;
            bundles.push(name);
        }

        let file_count = read_u32(&uncomp, pos) as usize;
        pos += 4;
        let mut files_by_hash = HashMap::with_capacity(file_count);
        for _ in 0..file_count {
            let hash = read_u64(&uncomp, pos);
            let bundle_idx = read_u32(&uncomp, pos + 8);
            let offset = read_u32(&uncomp, pos + 12);
            let size = read_u32(&uncomp, pos + 16);
            pos += 20;
            files_by_hash.insert(hash, FileEntry { bundle_idx, offset, size });
        }

        let path_rep_count = read_u32(&uncomp, pos) as usize;
        pos += 4;
        let mut path_reps = Vec::with_capacity(path_rep_count);
        for _ in 0..path_rep_count {
            let pay_off = read_u32(&uncomp, pos + 8) as usize;
            let pay_sz = read_u32(&uncomp, pos + 12) as usize;
            pos += 20;
            path_reps.push((pay_off, pay_sz));
        }

        let mut pathrep_codecs = BTreeMap::new();
        let path_payload = decompress_bundle_all(&uncomp[pos..], &mut pathrep_codecs)?;
        let mut paths = Vec::with_capacity(file_count);
        for (off, sz) in path_reps {
            if off + sz <= path_payload.len() {
                decode_path_rep_block(&path_payload[off..off + sz], &mut paths);
            }
        }

        Ok(BundleIndex {
            source,
            bundles,
            files_by_hash,
            paths,
            index_codecs,
            pathrep_codecs,
        })
    }

    // @spec CAP-01#4
    pub fn lookup(&self, virtual_path: &str) -> Option<FileEntry> {
        let lower = virtual_path.replace('\\', "/").to_ascii_lowercase();
        let h = murmurhash64a(lower.as_bytes(), MURMUR_SEED);
        self.files_by_hash.get(&h).copied()
    }

    // @spec CAP-01#4, CAP-01#5
    pub fn extract(
        &self,
        virtual_path: &str,
        codec_hist: &mut BTreeMap<String, usize>,
    ) -> Result<Vec<u8>, String> {
        let fe = self
            .lookup(virtual_path)
            .ok_or_else(|| format!("virtual path not in _.index.bin: {virtual_path}"))?;
        let bname = &self.bundles[fe.bundle_idx as usize];
        let rel = format!("{bname}.bundle.bin");
        decompress_bundle_range(
            &self.source,
            &rel,
            u64::from(fe.offset),
            u64::from(fe.size),
            codec_hist,
        )
    }
}

// @spec CAP-01#4
pub fn decode_path_rep_block(block: &[u8], out: &mut Vec<String>) {
    let mut base_mode = false;
    let mut templates: Vec<String> = Vec::new();
    let mut pos = 0usize;
    while pos + 4 <= block.len() {
        let cmd = read_u32(block, pos);
        pos += 4;
        if cmd == 0 {
            base_mode = !base_mode;
            if base_mode {
                templates.clear();
            }
            continue;
        }
        let start = pos;
        while pos < block.len() && block[pos] != 0 {
            pos += 1;
        }
        let s = String::from_utf8_lossy(&block[start..pos]).into_owned();
        if pos < block.len() {
            pos += 1;
        }
        let idx = (cmd - 1) as usize;
        let full = if idx < templates.len() {
            format!("{}{}", templates[idx], s)
        } else {
            s
        };
        if base_mode {
            templates.push(full);
        } else {
            out.push(full);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec CAP-01#4, CAP-01#5
    #[test]
    fn synthetic_ggpk_roundtrip() {
        let mut buf: Vec<u8> = Vec::new();
        buf.extend_from_slice(&20u32.to_le_bytes());
        buf.extend_from_slice(b"GGPK");
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&20u64.to_le_bytes());

        let utf16z = |s: &str| -> Vec<u8> {
            let mut v = Vec::new();
            for u in s.encode_utf16() {
                v.extend_from_slice(&u.to_le_bytes());
            }
            v.extend_from_slice(&0u16.to_le_bytes());
            v
        };

        let root_name = utf16z("");
        let root_len = 8 + 40 + root_name.len() + 12;
        let b2_off = 20 + root_len as u64;
        buf.extend_from_slice(&(root_len as u32).to_le_bytes());
        buf.extend_from_slice(b"PDIR");
        buf.extend_from_slice(&((root_name.len() / 2) as u32).to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&[0u8; 32]);
        buf.extend_from_slice(&root_name);
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&b2_off.to_le_bytes());

        let b2_name = utf16z("Bundles2");
        let b2_len = 8 + 40 + b2_name.len() + 12;
        let file_off = b2_off + b2_len as u64;
        buf.extend_from_slice(&(b2_len as u32).to_le_bytes());
        buf.extend_from_slice(b"PDIR");
        buf.extend_from_slice(&((b2_name.len() / 2) as u32).to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&[0u8; 32]);
        buf.extend_from_slice(&b2_name);
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&file_off.to_le_bytes());

        let fname = utf16z("test.bin");
        let payload = b"hello-poe2";
        let flen = 8 + 36 + fname.len() + payload.len();
        buf.extend_from_slice(&(flen as u32).to_le_bytes());
        buf.extend_from_slice(b"FILE");
        buf.extend_from_slice(&((fname.len() / 2) as u32).to_le_bytes());
        buf.extend_from_slice(&[0u8; 32]);
        buf.extend_from_slice(&fname);
        buf.extend_from_slice(payload);

        let tmp = std::env::temp_dir().join("pob2_ggpk_synth_wt_test.ggpk");
        fs::write(&tmp, &buf).expect("write tmp ggpk");
        let src = BundleSource::open(&tmp).expect("open ggpk");
        assert_eq!(src.kind_name(), "standalone-content-ggpk");
        assert_eq!(src.read_bundle_all("test.bin").expect("read payload"), payload);
        let _ = fs::remove_file(&tmp);
    }

    // @spec CAP-01#4
    #[test]
    fn murmur_and_path_rep_roundtrip() {
        let mut block = Vec::new();
        block.extend_from_slice(&0u32.to_le_bytes()); // enter base mode
        block.extend_from_slice(&1u32.to_le_bytes());
        block.extend_from_slice(b"data/balance/\0");
        block.extend_from_slice(&0u32.to_le_bytes()); // exit base mode
        block.extend_from_slice(&1u32.to_le_bytes());
        block.extend_from_slice(b"passiveskills.datc64\0");

        let mut paths = Vec::new();
        decode_path_rep_block(&block, &mut paths);
        assert_eq!(paths, vec!["data/balance/passiveskills.datc64"]);
        assert_ne!(murmurhash64a(paths[0].as_bytes(), MURMUR_SEED), 0);
    }
}
