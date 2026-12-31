//! Disk-cached FXC shader compilation with pure-Rust 256-bit source fingerprinting
//! and PID-scoped atomic cache persistence (caches both `material.hlsl` and `quad.hlsl`).

use crate::error::{GlassError, Result};
use crate::theme::persist::atomic_write_bytes;
use std::path::{Path, PathBuf};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::core::PCSTR;

const CACHE_MAGIC: &[u8; 4] = b"LGW1";

/// Computes a deterministic 256-bit digest over HLSL source bytes without external crypto crates.
pub fn shader_digest(data: &[u8]) -> [u8; 32] {
    let mut s = [
        0x6a09_e667_f3bc_c908u64,
        0xbb67_ae85_84ca_a73bu64,
        0x3c6e_f372_fe94_f82bu64,
        0xa54f_f53a_5f1d_36f1u64,
    ];
    for (i, &b) in data.iter().enumerate() {
        let lane = i & 3;
        s[lane] = (s[lane] ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
        s[lane] ^= s[(lane + 1) & 3].rotate_left(13);
    }
    for _ in 0..4 {
        for lane in 0..4 {
            s[lane] = s[lane].wrapping_mul(0x94d0_49bb_1331_11eb) ^ (s[(lane + 1) & 3] >> 29);
        }
    }
    let mut out = [0u8; 32];
    for (i, word) in s.iter().enumerate() {
        out[i * 8..(i + 1) * 8].copy_from_slice(&word.to_le_bytes());
    }
    out
}

/// Default per-user shader cache directory (`%LOCALAPPDATA%\liquid-glass-win`).
pub fn default_cache_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|p| p.join("liquid-glass-win"))
}

/// Compiles a single HLSL entry point via `D3DCompile` (`D3DCOMPILE_OPTIMIZATION_LEVEL3`),
/// preserving compiler diagnostics on failure.
pub fn compile_hlsl(
    source: &[u8],
    entry_nul: &'static [u8],
    target_nul: &'static [u8],
) -> Result<Vec<u8>> {
    let (mut code, mut error) = (None, None);
    // SAFETY: `source` is a valid byte slice; `entry_nul` and `target_nul` are NUL-terminated ASCII C strings.
    unsafe {
        let hr = D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            PCSTR::null(),
            None,
            None,
            PCSTR(entry_nul.as_ptr()),
            PCSTR(target_nul.as_ptr()),
            1 << 15, // D3DCOMPILE_OPTIMIZATION_LEVEL3
            0,
            &raw mut code,
            Some(&raw mut error),
        );
        if let Some(err_blob) = error
            && hr.is_err()
        {
            let msg = std::slice::from_raw_parts(
                err_blob.GetBufferPointer().cast::<u8>(),
                err_blob.GetBufferSize(),
            );
            return Err(GlassError::Shader(
                String::from_utf8_lossy(msg).trim().to_owned(),
            ));
        }
        hr?;
        let blob =
            code.ok_or_else(|| GlassError::Shader("D3DCompile returned null blob".into()))?;
        Ok(
            std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
                .to_vec(),
        )
    }
}

/// Loads `N` compiled DXBC blobs from `cache_file` if its embedded digest matches `source`,
/// otherwise compiles all `entries` and persists them atomically. Returns `(blobs, from_cache)`.
pub fn load_or_compile<const N: usize>(
    cache_file: Option<&Path>,
    source: &[u8],
    entries: [(&'static [u8], &'static [u8]); N],
) -> Result<([Vec<u8>; N], bool)> {
    let hash = shader_digest(source);
    if let Some(path) = cache_file
        && let Some(cached) = read_cache::<N>(path, &hash)
    {
        return Ok((cached, true));
    }
    let compiled = compile_batch(source, entries)?;
    if let Some(path) = cache_file {
        write_cache(path, &hash, &compiled);
    }
    Ok((compiled, false))
}

/// Compiles `N` HLSL entry points unconditionally and updates `cache_file` if supplied.
pub fn recompile_and_cache<const N: usize>(
    cache_file: Option<&Path>,
    source: &[u8],
    entries: [(&'static [u8], &'static [u8]); N],
) -> Result<[Vec<u8>; N]> {
    let compiled = compile_batch(source, entries)?;
    if let Some(path) = cache_file {
        write_cache(path, &shader_digest(source), &compiled);
    }
    Ok(compiled)
}

fn compile_batch<const N: usize>(
    source: &[u8],
    entries: [(&'static [u8], &'static [u8]); N],
) -> Result<[Vec<u8>; N]> {
    let mut vecs = Vec::with_capacity(N);
    for (entry, target) in entries {
        vecs.push(compile_hlsl(source, entry, target)?);
    }
    vecs.try_into()
        .map_err(|_| GlassError::Shader("shader batch length mismatch".into()))
}

fn read_cache<const N: usize>(path: &Path, expected_hash: &[u8; 32]) -> Option<[Vec<u8>; N]> {
    let bytes = std::fs::read(path).ok()?;
    let header_len = 4 + 32 + 4 * N;
    if bytes.len() < header_len
        || bytes.get(..4) != Some(CACHE_MAGIC.as_slice())
        || bytes.get(4..36) != Some(expected_hash.as_slice())
    {
        return None;
    }
    let mut off = 36usize;
    let mut lens = [0usize; N];
    for len in &mut lens {
        let raw: [u8; 4] = bytes.get(off..off + 4)?.try_into().ok()?;
        *len = u32::from_le_bytes(raw) as usize;
        off += 4;
        if *len == 0 || *len > 2 * 1024 * 1024 {
            return None;
        }
    }
    let total: usize = lens.iter().sum();
    if off.checked_add(total) != Some(bytes.len()) {
        return None;
    }
    let mut out = Vec::with_capacity(N);
    for len in lens {
        out.push(bytes.get(off..off + len)?.to_vec());
        off += len;
    }
    out.try_into().ok()
}

fn write_cache<const N: usize>(path: &Path, hash: &[u8; 32], blobs: &[Vec<u8>; N]) {
    let total: usize = 4 + 32 + 4 * N + blobs.iter().map(Vec::len).sum::<usize>();
    let mut buf = Vec::with_capacity(total);
    buf.extend_from_slice(CACHE_MAGIC);
    buf.extend_from_slice(hash);
    for b in blobs {
        buf.extend_from_slice(&(b.len() as u32).to_le_bytes());
    }
    for b in blobs {
        buf.extend_from_slice(b);
    }
    let _ = atomic_write_bytes(path, &buf);
}
