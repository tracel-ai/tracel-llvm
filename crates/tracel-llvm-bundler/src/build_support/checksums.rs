use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};

use anyhow::Context as _;

const READ_BUFFER_BYTES: usize = 64 * 1024;
const BLOCK_BYTES: usize = 64;
const FINAL_BLOCK_DATA_LIMIT_BYTES: usize = 56;
const DIGEST_BYTES: usize = 32;
const HEX_DIGEST_LEN_BYTES: usize = 64;
const BITS_PER_BYTE_COUNT: u64 = 8;
const WORD_BYTES: usize = 4;
const WINDOWS_SEPARATOR: char = '\\';
const POSIX_SEPARATOR: &str = "/";
const NEWLINE_BYTES: &[u8] = b"\n";

/// Computes the lowercase hex SHA-256 digest of the file at `path`.
///
/// # Assumptions
///
/// - `path` refers to a readable file whose byte length fits within SHA-256's
///   64-bit bit-length counter (fewer than `2^61` bytes).
///
/// # Guarantees
///
/// - Streams the file in fixed-size chunks without loading the entire file into memory.
/// - Returns a 64-character lowercase hexadecimal FIPS 180-4 SHA-256 digest.
///
/// # Panics
///
/// - Panics if the file byte length exceeds `2^61 - 1` bytes, violating the length assumption.
pub fn sha256_file_hex(path: &Path) -> anyhow::Result<String> {
    let mut file = File::open(path).with_context(|| "file should be opened")?;
    let mut hasher = Sha256Hasher::new();
    let mut buf = vec![0u8; READ_BUFFER_BYTES];
    hasher.hash_reader(&mut file, &mut buf)?;
    Ok(encode_hex(hasher.finalize()))
}

/// Computes the stable lowercase hex SHA-256 content digest of all regular files under `root`.
///
/// # Assumptions
///
/// - `root` is a readable directory tree whose total hashed byte stream fits within
///   SHA-256's 64-bit bit-length counter (fewer than `2^61` bytes).
///
/// # Guarantees
///
/// - Traverses `root` recursively, includes regular files only (skipping symlinks),
///   normalizes relative paths to forward slashes, and sorts them lexicographically.
/// - Hashes each file as `<rel_path>\n<byte_len>\n<bytes>` using the file length
///   from the opened handle, returning a 64-character lowercase hexadecimal digest.
///
/// # Panics
///
/// - Panics if the total hashed byte stream exceeds `2^61 - 1` bytes, violating the length assumption.
pub fn sha256_tree_content_hex(root: &Path) -> anyhow::Result<String> {
    let mut items: Vec<(String, PathBuf)> = Vec::new();
    collect_files(root, root, &mut items)?;
    items.sort_by(|a, b| a.0.cmp(&b.0));

    let mut hasher = Sha256Hasher::new();
    let mut buf = vec![0u8; READ_BUFFER_BYTES];
    for (rel, full) in items {
        hasher.hash_bytes(rel.as_bytes());
        hasher.hash_bytes(NEWLINE_BYTES);

        let mut file = File::open(&full).with_context(|| "file should be opened")?;
        let meta = file
            .metadata()
            .with_context(|| "file metadata should be read")?;
        hasher.hash_bytes(meta.len().to_string().as_bytes());
        hasher.hash_bytes(NEWLINE_BYTES);

        hasher.hash_reader(&mut file, &mut buf)?;
    }

    Ok(encode_hex(hasher.finalize()))
}

fn collect_files(
    root: &Path,
    dir: &Path,
    items: &mut Vec<(String, PathBuf)>,
) -> anyhow::Result<()> {
    for entry in
        fs::read_dir(dir).with_context(|| format!("directory should be read: {}", dir.display()))?
    {
        collect_entry(root, entry?, items)?;
    }
    Ok(())
}

fn collect_entry(
    root: &Path,
    entry: fs::DirEntry,
    items: &mut Vec<(String, PathBuf)>,
) -> anyhow::Result<()> {
    let file_type = entry.file_type()?;
    let path = entry.path();
    if file_type.is_dir() {
        return collect_files(root, &path, items);
    }
    if !file_type.is_file() {
        return Ok(());
    }
    let rel = path
        .strip_prefix(root)
        .expect("directory entry should be under root")
        .to_string_lossy()
        .replace(WINDOWS_SEPARATOR, POSIX_SEPARATOR);
    items.push((rel, path));
    Ok(())
}

fn encode_hex(bytes: [u8; DIGEST_BYTES]) -> String {
    const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(HEX_DIGEST_LEN_BYTES);
    for b in bytes {
        out.push(HEX_DIGITS[(b >> 4) as usize] as char);
        out.push(HEX_DIGITS[(b & 0x0f) as usize] as char);
    }
    out
}

/// Self-contained FIPS 180-4 SHA-256 streaming hasher.
struct Sha256Hasher {
    /// Running SHA-256 state words (Position Usage).
    state: [u32; 8],
    /// Pending partial 64-byte message block (Position Usage).
    buffer: [u8; BLOCK_BYTES],
    buffer_len: usize,
    total_bytes: u64,
}

impl Sha256Hasher {
    pub fn new() -> Self {
        Self {
            state: Self::INITIAL_STATE,
            buffer: [0u8; BLOCK_BYTES],
            buffer_len: 0,
            total_bytes: 0,
        }
    }

    pub fn hash_bytes(&mut self, data: &[u8]) {
        self.total_bytes = self
            .total_bytes
            .checked_add(data.len() as u64)
            .expect("SHA-256 input length overflow");

        let Some(remaining) = self.consume_buffered_prefix(data) else {
            return;
        };

        let mut chunks = remaining.chunks_exact(BLOCK_BYTES);
        for chunk in chunks.by_ref() {
            let block: &[u8; BLOCK_BYTES] = chunk.try_into().expect("chunk is 64 bytes");
            self.compress(block);
        }

        self.buffer_remainder(chunks.remainder());
    }

    pub fn hash_reader<R: Read>(&mut self, reader: &mut R, buf: &mut [u8]) -> anyhow::Result<()> {
        loop {
            let read_count = reader
                .read(buf)
                .with_context(|| "file read should succeed")?;
            if read_count == 0 {
                return Ok(());
            }
            self.hash_bytes(&buf[..read_count]);
        }
    }

    pub fn finalize(mut self) -> [u8; DIGEST_BYTES] {
        let total_bits = self
            .total_bytes
            .checked_mul(BITS_PER_BYTE_COUNT)
            .expect("SHA-256 bit length overflow");

        self.buffer[self.buffer_len] = 0x80;
        self.buffer_len += 1;
        self.flush_overflow_padding();

        self.buffer[self.buffer_len..FINAL_BLOCK_DATA_LIMIT_BYTES].fill(0);
        self.buffer[FINAL_BLOCK_DATA_LIMIT_BYTES..BLOCK_BYTES]
            .copy_from_slice(&total_bits.to_be_bytes());
        let block = self.buffer;
        self.compress(&block);

        let mut digest = [0u8; DIGEST_BYTES];
        for (chunk, word) in digest.chunks_exact_mut(WORD_BYTES).zip(self.state) {
            chunk.copy_from_slice(&word.to_be_bytes());
        }
        digest
    }
}

impl Sha256Hasher {
    const INITIAL_STATE: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];

    fn consume_buffered_prefix<'a>(&mut self, data: &'a [u8]) -> Option<&'a [u8]> {
        if self.buffer_len == 0 {
            return Some(data);
        }
        let need = BLOCK_BYTES - self.buffer_len;
        if data.len() < need {
            self.buffer[self.buffer_len..self.buffer_len + data.len()].copy_from_slice(data);
            self.buffer_len += data.len();
            return None;
        }
        self.buffer[self.buffer_len..BLOCK_BYTES].copy_from_slice(&data[..need]);
        let block = self.buffer;
        self.compress(&block);
        self.buffer_len = 0;
        Some(&data[need..])
    }

    fn buffer_remainder(&mut self, remainder: &[u8]) {
        if remainder.is_empty() {
            return;
        }
        self.buffer[..remainder.len()].copy_from_slice(remainder);
        self.buffer_len = remainder.len();
    }

    fn flush_overflow_padding(&mut self) {
        if self.buffer_len <= FINAL_BLOCK_DATA_LIMIT_BYTES {
            return;
        }
        self.buffer[self.buffer_len..BLOCK_BYTES].fill(0);
        let block = self.buffer;
        self.compress(&block);
        self.buffer_len = 0;
    }

    fn compress(&mut self, block: &[u8; BLOCK_BYTES]) {
        let mut w = [0u32; 64];
        for (i, chunk) in block.chunks_exact(WORD_BYTES).enumerate() {
            w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;

        for (k, word) in Self::K.into_iter().zip(w) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k)
                .wrapping_add(word);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha256_hex(data: &[u8]) -> String {
        let mut hasher = Sha256Hasher::new();
        hasher.hash_bytes(data);
        encode_hex(hasher.finalize())
    }

    #[test]
    fn fips_180_4_empty() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn fips_180_4_abc() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn fips_180_4_448_bits() {
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn fips_180_4_896_bits() {
        assert_eq!(
            sha256_hex(
                b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu"
            ),
            "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1"
        );
    }

    #[test]
    fn fips_180_4_million_a() {
        let mut hasher = Sha256Hasher::new();
        let chunk = [b'a'; 1000];
        for _ in 0..1000 {
            hasher.hash_bytes(&chunk);
        }
        assert_eq!(
            encode_hex(hasher.finalize()),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn streaming_matches_single_shot_across_block_boundaries() {
        let data: Vec<u8> = (0u8..=200).collect();
        let expected = sha256_hex(&data);
        for step in [1, 3, 7, 55, 56, 63, 64, 65] {
            let mut hasher = Sha256Hasher::new();
            for chunk in data.chunks(step) {
                hasher.hash_bytes(chunk);
            }
            assert_eq!(encode_hex(hasher.finalize()), expected, "step={step}");
        }
    }
}
