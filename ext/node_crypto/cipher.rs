// Copyright 2018-2026 the Deno authors. MIT license.

use std::borrow::Cow;
use std::cell::RefCell;
use std::mem::MaybeUninit;
use std::rc::Rc;

use aes::cipher::BlockDecryptMut;
use aes::cipher::BlockEncryptMut;
use aes::cipher::KeyIvInit;
use aes::cipher::KeySizeUser;
use aes::cipher::block_padding::Pkcs7;
use aes::cipher::block_padding::RawPadding;
use deno_core::Resource;
use deno_error::JsErrorClass;
use digest::generic_array::GenericArray;
use subtle::ConstantTimeEq;

type Tag = Option<Vec<u8>>;

#[derive(Debug, thiserror::Error, deno_error::JsError)]
pub enum AesWrapError {
  #[class(range)]
  #[error("Invalid key length")]
  InvalidKeyLength,
  #[class(type)]
  #[error("Invalid initialization vector")]
  InvalidIv,
  #[class(range)]
  #[error("Invalid input length")]
  InvalidInputLength,
  #[class(type)]
  #[error("AES wrap failed")]
  WrapFailed,
  #[class(type)]
  #[error("AES unwrap failed")]
  UnwrapFailed,
}

/// AES Key Wrap (RFC 3394) with optional custom IV.
///
/// For standard wrap (`aes128-wrap`, `aes192-wrap`, `aes256-wrap`):
///   - iv: 8-byte IV (NULL → default 0xA6A6A6A6A6A6A6A6)
///   - input must be a multiple of 8 and at least 16 bytes
///   - output = input_len + 8
///
/// For padded wrap (`id-aes128-wrap-pad`, `id-aes192-wrap-pad`, `id-aes256-wrap-pad`):
///   - iv: 4-byte constant (prepended; padded AIV = iv || MLI)
///   - input can be any length >= 1
///   - output = ceil(input_len / 8) * 8 + 8
pub fn aes_wrap_key(
  algorithm: &str,
  key: &[u8],
  iv: &[u8],
  data: &[u8],
) -> Result<Vec<u8>, AesWrapError> {
  let bits = match key.len() {
    16 => 128,
    24 => 192,
    32 => 256,
    _ => return Err(AesWrapError::InvalidKeyLength),
  };

  // SAFETY: AES_KEY is an opaque type; MaybeUninit lets us avoid zeroing.
  let mut aes_key = MaybeUninit::<aws_lc_sys::AES_KEY>::uninit();
  // SAFETY: key slice is valid and bits matches key.len().
  let ret = unsafe {
    aws_lc_sys::AES_set_encrypt_key(key.as_ptr(), bits, aes_key.as_mut_ptr())
  };
  if ret != 0 {
    return Err(AesWrapError::InvalidKeyLength);
  }
  // SAFETY: AES_set_encrypt_key succeeded so aes_key is fully initialised.
  let aes_key = unsafe { aes_key.assume_init() };

  let is_pad = algorithm.ends_with("-pad");

  if is_pad {
    // Padded wrap (RFC 5649). iv must be 4 bytes (the constant part of AIV).
    if iv.len() != 4 {
      return Err(AesWrapError::InvalidIv);
    }
    if data.is_empty() {
      return Err(AesWrapError::InvalidInputLength);
    }
    let mli = data.len() as u32;

    // AIV = iv_constant || MLI (big-endian)
    let mut aiv = [0u8; 8];
    aiv[..4].copy_from_slice(iv);
    aiv[4..].copy_from_slice(&mli.to_be_bytes());

    if data.len() <= 8 {
      // Single-block case: wrap = AES_encrypt(AIV || data_padded).
      // AES_wrap_key requires padded_len >= 16, so handle this explicitly.
      let mut block = [0u8; 16];
      block[..8].copy_from_slice(&aiv);
      block[8..8 + data.len()].copy_from_slice(data);
      let mut out = vec![0u8; 16];
      // SAFETY: aes_key is initialised; block and out are 16 bytes.
      unsafe {
        aws_lc_sys::AES_encrypt(block.as_ptr(), out.as_mut_ptr(), &aes_key);
      }
      return Ok(out);
    }

    let padded_len = data.len().next_multiple_of(8);
    let mut padded = vec![0u8; padded_len];
    padded[..data.len()].copy_from_slice(data);

    let out_len = padded_len + 8;
    let mut out = vec![0u8; out_len];
    // SAFETY: aes_key is initialised; aiv, out, padded are valid slices.
    let ret = unsafe {
      aws_lc_sys::AES_wrap_key(
        &aes_key,
        aiv.as_ptr(),
        out.as_mut_ptr(),
        padded.as_ptr(),
        padded_len,
      )
    };
    if ret < 0 {
      return Err(AesWrapError::WrapFailed);
    }
    Ok(out)
  } else {
    // Standard wrap (RFC 3394). iv must be 8 bytes or empty (→ default IV).
    if !iv.is_empty() && iv.len() != 8 {
      return Err(AesWrapError::InvalidIv);
    }
    if data.len() < 16 || !data.len().is_multiple_of(8) {
      return Err(AesWrapError::InvalidInputLength);
    }
    let iv_ptr = if iv.is_empty() {
      std::ptr::null()
    } else {
      iv.as_ptr()
    };
    let out_len = data.len() + 8;
    let mut out = vec![0u8; out_len];
    // SAFETY: aes_key is initialised; pointers and lengths are valid.
    let ret = unsafe {
      aws_lc_sys::AES_wrap_key(
        &aes_key,
        iv_ptr,
        out.as_mut_ptr(),
        data.as_ptr(),
        data.len(),
      )
    };
    if ret < 0 {
      return Err(AesWrapError::WrapFailed);
    }
    Ok(out)
  }
}

// RFC 3394 / 5649 inverse step: unwrap n+1 blocks → n plaintext blocks
// and the recovered AIV. Mirrors aws-lc's static `aes_unwrap_key_inner`
// (crypto/fipsmodule/aes/key_wrap.c) so we can validate the AIV ourselves
// in constant time — needed because `AES_unwrap_key` does the IV check
// internally and rejects any non-default AIV.
fn aes_unwrap_inner(
  key: &aws_lc_sys::AES_KEY,
  data: &[u8],
) -> (Vec<u8>, [u8; 8]) {
  debug_assert!(data.len().is_multiple_of(8) && data.len() >= 24);
  let n = data.len() / 8 - 1;
  let mut out = vec![0u8; data.len() - 8];
  let mut a = [0u8; 8];
  a.copy_from_slice(&data[..8]);
  out.copy_from_slice(&data[8..]);

  let mut block = [0u8; 16];
  for j in (0..6u32).rev() {
    for i in (1..=n).rev() {
      let t = (n as u32) * j + i as u32;
      a[7] ^= (t & 0xff) as u8;
      a[6] ^= ((t >> 8) & 0xff) as u8;
      a[5] ^= ((t >> 16) & 0xff) as u8;
      a[4] ^= ((t >> 24) & 0xff) as u8;
      block[..8].copy_from_slice(&a);
      block[8..].copy_from_slice(&out[(i - 1) * 8..i * 8]);
      // SAFETY: key is initialised; block is a valid 16-byte buffer.
      unsafe {
        aws_lc_sys::AES_decrypt(block.as_ptr(), block.as_mut_ptr(), key);
      }
      a.copy_from_slice(&block[..8]);
      out[(i - 1) * 8..i * 8].copy_from_slice(&block[8..]);
    }
  }
  (out, a)
}

/// AES Key Unwrap (RFC 3394 / RFC 5649) with optional custom IV.
pub fn aes_unwrap_key(
  algorithm: &str,
  key: &[u8],
  iv: &[u8],
  data: &[u8],
) -> Result<Vec<u8>, AesWrapError> {
  let bits = match key.len() {
    16 => 128,
    24 => 192,
    32 => 256,
    _ => return Err(AesWrapError::InvalidKeyLength),
  };

  // SAFETY: AES_KEY is an opaque type; MaybeUninit avoids zeroing.
  let mut aes_key = MaybeUninit::<aws_lc_sys::AES_KEY>::uninit();
  // SAFETY: key slice and bits are valid.
  let ret = unsafe {
    aws_lc_sys::AES_set_decrypt_key(key.as_ptr(), bits, aes_key.as_mut_ptr())
  };
  if ret != 0 {
    return Err(AesWrapError::InvalidKeyLength);
  }
  // SAFETY: AES_set_decrypt_key succeeded so aes_key is initialised.
  let aes_key = unsafe { aes_key.assume_init() };

  let is_pad = algorithm.ends_with("-pad");

  if is_pad {
    // Padded unwrap (RFC 5649). iv is the 4-byte AIV constant.
    if iv.len() != 4 {
      return Err(AesWrapError::InvalidIv);
    }
    if data.len() < 16 || !data.len().is_multiple_of(8) {
      return Err(AesWrapError::InvalidInputLength);
    }

    // Decrypt once, recover AIV. Two cases per RFC 5649:
    //   - len == 16: single-block (MLI ≤ 8); decrypt one block, AIV is high
    //     half, plaintext (zero-padded to 8 bytes) is low half.
    //   - len  > 16: standard unwrap inverse, AIV is the recovered A.
    let (mut out, recovered_aiv) = if data.len() == 16 {
      let mut block = [0u8; 16];
      // SAFETY: aes_key is initialised; data and block are 16 bytes.
      unsafe {
        aws_lc_sys::AES_decrypt(data.as_ptr(), block.as_mut_ptr(), &aes_key);
      }
      let mut aiv = [0u8; 8];
      aiv.copy_from_slice(&block[..8]);
      let mut pt = vec![0u8; 8];
      pt.copy_from_slice(&block[8..]);
      (pt, aiv)
    } else {
      aes_unwrap_inner(&aes_key, data)
    };

    // Validate AIV constant in constant time.
    let constant_ok = recovered_aiv[..4].ct_eq(iv).unwrap_u8();
    let mli = u32::from_be_bytes([
      recovered_aiv[4],
      recovered_aiv[5],
      recovered_aiv[6],
      recovered_aiv[7],
    ]) as usize;

    // MLI must satisfy: (n-1)*8 < MLI <= n*8, where n = ceil(MLI/8) blocks.
    // i.e. ceil(MLI/8) == out.len()/8, and MLI >= 1.
    let n_blocks = out.len() / 8;
    let mli_blocks = mli.div_ceil(8);
    let len_ok = (mli >= 1 && mli_blocks == n_blocks) as u8;

    // Padding bytes (out[mli..]) must all be zero.
    let pad_ok = if mli <= out.len() {
      let mut acc = 0u8;
      for &b in &out[mli.min(out.len())..] {
        acc |= b;
      }
      (acc == 0) as u8
    } else {
      0
    };

    if (constant_ok & len_ok & pad_ok) != 1 {
      return Err(AesWrapError::UnwrapFailed);
    }
    out.truncate(mli);
    Ok(out)
  } else {
    // Standard unwrap (RFC 3394). iv must be 8 bytes or empty (→ default IV).
    if !iv.is_empty() && iv.len() != 8 {
      return Err(AesWrapError::InvalidIv);
    }
    if data.len() < 24 || !data.len().is_multiple_of(8) {
      return Err(AesWrapError::InvalidInputLength);
    }
    let (out, recovered_aiv) = aes_unwrap_inner(&aes_key, data);
    let expected: &[u8] = if iv.is_empty() { &[0xa6; 8] } else { iv };
    if recovered_aiv.ct_eq(expected).unwrap_u8() != 1 {
      return Err(AesWrapError::UnwrapFailed);
    }
    Ok(out)
  }
}

enum CipherInitError {
  ContextAllocation,
  InitFailed,
}

/// `EVP_CipherUpdate` takes an `int` length, and refuses block-mode input
/// within one block of `INT_MAX`.
const MAX_EVP_UPDATE_LEN: usize = 1 << 30;

struct EvpCipherCtx {
  ctx: *mut aws_lc_sys::EVP_CIPHER_CTX,
  block_size: usize,
}

impl EvpCipherCtx {
  fn new(
    cipher: unsafe extern "C" fn() -> *const aws_lc_sys::EVP_CIPHER,
    key: &[u8],
    iv: &[u8],
    encrypting: bool,
  ) -> Result<Self, CipherInitError> {
    // SAFETY: EVP_CIPHER_CTX_new returns a new context, or NULL.
    let ctx = unsafe { aws_lc_sys::EVP_CIPHER_CTX_new() };
    if ctx.is_null() {
      return Err(CipherInitError::ContextAllocation);
    }
    let mut this = Self { ctx, block_size: 0 };
    let iv_len =
      i32::try_from(iv.len()).map_err(|_| CipherInitError::InitFailed)?;
    let enc = i32::from(encrypting);
    // SAFETY: ctx is valid and `cipher` returns a static cipher. The checks
    // below make EVP's key and IV lengths equal the slice lengths.
    unsafe {
      let cipher = cipher();
      if key.len() != aws_lc_sys::EVP_CIPHER_key_length(cipher) as usize {
        return Err(CipherInitError::InitFailed);
      }
      if aws_lc_sys::EVP_CipherInit_ex(
        ctx,
        cipher,
        std::ptr::null_mut(),
        std::ptr::null(),
        std::ptr::null(),
        enc,
      ) != 1
      {
        return Err(CipherInitError::InitFailed);
      }
      if iv.len() != aws_lc_sys::EVP_CIPHER_iv_length(cipher) as usize
        && aws_lc_sys::EVP_CIPHER_CTX_ctrl(
          ctx,
          aws_lc_sys::EVP_CTRL_AEAD_SET_IVLEN,
          iv_len,
          std::ptr::null_mut(),
        ) != 1
      {
        return Err(CipherInitError::InitFailed);
      }
      let iv = if iv.is_empty() {
        std::ptr::null()
      } else {
        iv.as_ptr()
      };
      if aws_lc_sys::EVP_CipherInit_ex(
        ctx,
        std::ptr::null(),
        std::ptr::null_mut(),
        key.as_ptr(),
        iv,
        enc,
      ) != 1
      {
        return Err(CipherInitError::InitFailed);
      }
      // `r#final` adds and checks PKCS#7 padding itself.
      aws_lc_sys::EVP_CIPHER_CTX_set_padding(ctx, 0);
      this.block_size = aws_lc_sys::EVP_CIPHER_CTX_block_size(ctx) as usize;
    }
    Ok(this)
  }

  fn update(&mut self, input: &[u8], output: &mut [u8]) {
    assert!(output.len() >= input.len());
    assert!(input.len().is_multiple_of(self.block_size));
    for (input, output) in input
      .chunks(MAX_EVP_UPDATE_LEN)
      .zip(output.chunks_mut(MAX_EVP_UPDATE_LEN))
    {
      let mut out_len = 0;
      // SAFETY: with whole blocks and padding off, EVP writes input.len()
      // bytes, which output has room for.
      let ret = unsafe {
        aws_lc_sys::EVP_CipherUpdate(
          self.ctx,
          output.as_mut_ptr(),
          &mut out_len,
          input.as_ptr(),
          input.len() as i32,
        )
      };
      assert_eq!(ret, 1, "EVP_CipherUpdate failed");
    }
  }

  fn update_aad(&mut self, aad: &[u8]) -> bool {
    aad.chunks(MAX_EVP_UPDATE_LEN).all(|aad| {
      let mut out_len = 0;
      // SAFETY: a NULL output makes the input AAD; EVP writes nothing.
      let ret = unsafe {
        aws_lc_sys::EVP_CipherUpdate(
          self.ctx,
          std::ptr::null_mut(),
          &mut out_len,
          aad.as_ptr(),
          aad.len() as i32,
        )
      };
      ret == 1
    })
  }

  fn finish(&mut self) -> bool {
    let mut out_len = 0;
    // SAFETY: AEAD ciphers write no output at the end.
    unsafe {
      aws_lc_sys::EVP_CipherFinal_ex(
        self.ctx,
        std::ptr::null_mut(),
        &mut out_len,
      ) == 1
    }
  }

  fn get_tag(&mut self, tag: &mut [u8]) -> bool {
    let Ok(tag_len) = i32::try_from(tag.len()) else {
      return false;
    };
    // SAFETY: EVP writes at most `tag_len` bytes into tag.
    unsafe {
      aws_lc_sys::EVP_CIPHER_CTX_ctrl(
        self.ctx,
        aws_lc_sys::EVP_CTRL_AEAD_GET_TAG,
        tag_len,
        tag.as_mut_ptr().cast(),
      ) == 1
    }
  }

  fn set_tag(&mut self, tag: &[u8]) -> bool {
    let Ok(tag_len) = i32::try_from(tag.len()) else {
      return false;
    };
    // SAFETY: EVP reads at most `tag_len` bytes from tag.
    unsafe {
      aws_lc_sys::EVP_CIPHER_CTX_ctrl(
        self.ctx,
        aws_lc_sys::EVP_CTRL_AEAD_SET_TAG,
        tag_len,
        tag.as_ptr().cast_mut().cast(),
      ) == 1
    }
  }
}

impl Drop for EvpCipherCtx {
  fn drop(&mut self) {
    // SAFETY: this struct owns ctx and frees it only here.
    unsafe {
      aws_lc_sys::EVP_CIPHER_CTX_free(self.ctx);
    }
  }
}

struct AeadCipher {
  ctx: EvpCipherCtx,
  /// aws-lc's GCM refuses AAD after data, and that poisons the context.
  started: bool,
  auth_tag_length: usize,
}

impl AeadCipher {
  fn new(
    cipher: unsafe extern "C" fn() -> *const aws_lc_sys::EVP_CIPHER,
    key: &[u8],
    iv: &[u8],
    auth_tag_length: usize,
    encrypting: bool,
  ) -> Result<Self, CipherInitError> {
    Ok(AeadCipher {
      ctx: EvpCipherCtx::new(cipher, key, iv, encrypting)?,
      started: false,
      auth_tag_length,
    })
  }

  fn set_aad(&mut self, aad: &[u8]) -> bool {
    !self.started && self.ctx.update_aad(aad)
  }

  fn update(&mut self, input: &[u8], output: &mut [u8]) {
    self.started = true;
    self.ctx.update(input, output);
  }

  fn compute_tag(mut self) -> Vec<u8> {
    assert!(self.ctx.finish(), "EVP_CipherFinal_ex failed");
    let mut tag = vec![0u8; self.auth_tag_length];
    assert!(self.ctx.get_tag(&mut tag), "EVP_CTRL_AEAD_GET_TAG failed");
    tag
  }

  fn verify_tag(mut self, auth_tag: &[u8]) -> bool {
    auth_tag.len() == self.auth_tag_length
      && self.ctx.set_tag(auth_tag)
      && self.ctx.finish()
  }
}

fn cipher_init_error(err: CipherInitError) -> CipherError {
  match err {
    CipherInitError::ContextAllocation => {
      panic!("Failed to allocate EVP_CIPHER_CTX")
    }
    CipherInitError::InitFailed => CipherError::InvalidKeyLength,
  }
}

fn decipher_init_error(err: CipherInitError) -> DecipherError {
  match err {
    CipherInitError::ContextAllocation => {
      panic!("Failed to allocate EVP_CIPHER_CTX")
    }
    CipherInitError::InitFailed => DecipherError::InvalidKeyLength,
  }
}

/// Raw ChaCha20 stream cipher backed by aws-lc-sys (BoringSSL).
///
/// Matches OpenSSL's `EVP_chacha20` semantics used by Node.js: the 16-byte
/// IV consists of a 32-bit little-endian block counter followed by a
/// 96-bit nonce.
struct ChaCha20Cipher {
  key: [u8; 32],
  nonce: [u8; 12],
  counter: u32,
  /// Number of keystream bytes consumed so far.
  pos: u64,
  /// Keystream of the 64-byte block containing `pos`. Only meaningful
  /// while `pos` is mid-block (`pos % 64 != 0`); the bytes from
  /// `pos % 64` on are not yet consumed.
  keystream_block: [u8; 64],
}

impl ChaCha20Cipher {
  fn new(key: &[u8], iv: &[u8]) -> Self {
    debug_assert_eq!(key.len(), 32);
    debug_assert_eq!(iv.len(), 16);
    let mut key_arr = [0u8; 32];
    key_arr.copy_from_slice(key);
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&iv[4..16]);
    let counter = u32::from_le_bytes([iv[0], iv[1], iv[2], iv[3]]);
    Self {
      key: key_arr,
      nonce,
      counter,
      pos: 0,
      keystream_block: [0u8; 64],
    }
  }

  /// Fills `keystream_block` with the keystream of the block containing
  /// `pos` by encrypting 64 zero bytes.
  fn refill_keystream_block(&mut self) {
    debug_assert_eq!(self.pos % 64, 0);
    let counter = self.counter.wrapping_add((self.pos / 64) as u32);
    self.keystream_block = [0u8; 64];
    // SAFETY: keystream_block is a valid 64-byte buffer for in-place
    // encryption (in == out is allowed); key and nonce have the exact
    // sizes CRYPTO_chacha_20 requires (32 and 12 bytes).
    unsafe {
      aws_lc_sys::CRYPTO_chacha_20(
        self.keystream_block.as_mut_ptr(),
        self.keystream_block.as_ptr(),
        self.keystream_block.len(),
        self.key.as_ptr(),
        self.nonce.as_ptr(),
        counter,
      );
    }
  }

  /// XORs the keystream into `input`, writing to `output`. First consumes
  /// any keystream left over in `keystream_block` from a previous
  /// mid-block call, then processes the remaining whole blocks in one
  /// pass, and finally caches the keystream of a trailing partial block
  /// for the next call — no per-call allocation.
  fn apply_keystream(&mut self, input: &[u8], output: &mut [u8]) {
    assert!(output.len() >= input.len());

    // Use up the cached keystream of the current partial block.
    let offset = (self.pos % 64) as usize;
    let mut consumed = 0;
    if offset != 0 {
      consumed = input.len().min(64 - offset);
      for ((out, inp), key) in output
        .iter_mut()
        .zip(input)
        .zip(&self.keystream_block[offset..])
      {
        *out = inp ^ key;
      }
      self.pos += consumed as u64;
    }
    let input = &input[consumed..];
    let output = &mut output[consumed..];

    // Process all remaining whole blocks directly input -> output.
    let whole = input.len() - input.len() % 64;
    if whole != 0 {
      let counter = self.counter.wrapping_add((self.pos / 64) as u32);
      // SAFETY: input and output are valid for `whole` bytes (output
      // length asserted above); key and nonce have the exact sizes
      // CRYPTO_chacha_20 requires (32 and 12 bytes).
      unsafe {
        aws_lc_sys::CRYPTO_chacha_20(
          output.as_mut_ptr(),
          input.as_ptr(),
          whole,
          self.key.as_ptr(),
          self.nonce.as_ptr(),
          counter,
        );
      }
      self.pos += whole as u64;
    }

    // A trailing partial block: cache its keystream and XOR from it.
    let tail = &input[whole..];
    if !tail.is_empty() {
      self.refill_keystream_block();
      for ((out, inp), key) in output[whole..]
        .iter_mut()
        .zip(tail)
        .zip(&self.keystream_block)
      {
        *out = inp ^ key;
      }
      self.pos += tail.len() as u64;
    }
  }
}

enum Cipher {
  AesCbc(EvpCipherCtx),
  AesEcb(EvpCipherCtx),
  AesCtr(EvpCipherCtx),
  AesGcm(Box<AeadCipher>),
  DesEde3Cbc(Box<cbc::Encryptor<des::TdesEde3>>),
  ChaCha20(Box<ChaCha20Cipher>),
  ChaCha20Poly1305(Box<AeadCipher>),
  // TODO(kt3k): add more algorithms Aes192Cbc, etc.
}

enum Decipher {
  AesCbc(EvpCipherCtx),
  AesEcb(EvpCipherCtx),
  AesCtr(EvpCipherCtx),
  AesGcm(Box<AeadCipher>, Option<usize>),
  DesEde3Cbc(Box<cbc::Decryptor<des::TdesEde3>>),
  ChaCha20(Box<ChaCha20Cipher>),
  ChaCha20Poly1305(Box<AeadCipher>, Option<usize>),
  // TODO(kt3k): add more algorithms Aes192Cbc, Aes128GCM, etc.
}

pub struct CipherContext {
  cipher: Rc<RefCell<Cipher>>,
}

pub struct DecipherContext {
  decipher: Rc<RefCell<Decipher>>,
}

#[derive(Debug, thiserror::Error, deno_error::JsError)]
pub enum CipherContextError {
  #[class(type)]
  #[error("Cipher context is already in use")]
  ContextInUse,
  #[class(inherit)]
  #[error("{0}")]
  Resource(#[from] deno_core::error::ResourceError),
  #[class(inherit)]
  #[error(transparent)]
  Cipher(#[from] CipherError),
}

impl CipherContext {
  pub fn new(
    algorithm: &str,
    key: &[u8],
    iv: &[u8],
    auth_tag_length: Option<usize>,
  ) -> Result<Self, CipherContextError> {
    Ok(Self {
      cipher: Rc::new(RefCell::new(Cipher::new(
        algorithm,
        key,
        iv,
        auth_tag_length,
      )?)),
    })
  }

  pub fn set_aad(&self, aad: &[u8]) -> bool {
    self.cipher.borrow_mut().set_aad(aad)
  }

  pub fn encrypt(&self, input: &[u8], output: &mut [u8]) {
    self.cipher.borrow_mut().encrypt(input, output);
  }

  pub fn take_tag(self) -> Tag {
    Rc::try_unwrap(self.cipher).ok()?.into_inner().take_tag()
  }

  pub fn r#final(
    self,
    auto_pad: bool,
    input: &[u8],
    output: &mut [u8],
  ) -> Result<Tag, CipherContextError> {
    Rc::try_unwrap(self.cipher)
      .map_err(|_| CipherContextError::ContextInUse)?
      .into_inner()
      .r#final(auto_pad, input, output)
      .map_err(Into::into)
  }
}

#[derive(Debug, thiserror::Error, deno_error::JsError)]
pub enum DecipherContextError {
  #[class(type)]
  #[error("Decipher context is already in use")]
  ContextInUse,
  #[class(inherit)]
  #[error("{0}")]
  Resource(#[from] deno_core::error::ResourceError),
  #[class(inherit)]
  #[error(transparent)]
  Decipher(#[from] DecipherError),
}

impl DecipherContext {
  pub fn new(
    algorithm: &str,
    key: &[u8],
    iv: &[u8],
    auth_tag_length: Option<usize>,
  ) -> Result<Self, DecipherContextError> {
    Ok(Self {
      decipher: Rc::new(RefCell::new(Decipher::new(
        algorithm,
        key,
        iv,
        auth_tag_length,
      )?)),
    })
  }

  pub fn validate_auth_tag(
    &self,
    length: usize,
  ) -> Result<(), DecipherContextError> {
    self.decipher.borrow().validate_auth_tag(length)?;

    Ok(())
  }

  pub fn set_aad(&self, aad: &[u8]) -> bool {
    self.decipher.borrow_mut().set_aad(aad)
  }

  pub fn decrypt(&self, input: &[u8], output: &mut [u8]) {
    self.decipher.borrow_mut().decrypt(input, output);
  }

  pub fn r#final(
    self,
    auto_pad: bool,
    input: &[u8],
    output: &mut [u8],
    auth_tag: &[u8],
  ) -> Result<(), DecipherContextError> {
    Rc::try_unwrap(self.decipher)
      .map_err(|_| DecipherContextError::ContextInUse)?
      .into_inner()
      .r#final(auto_pad, input, output, auth_tag)
      .map_err(Into::into)
  }
}

impl Resource for CipherContext {
  fn name(&self) -> Cow<'_, str> {
    "cryptoCipher".into()
  }
}

impl Resource for DecipherContext {
  fn name(&self) -> Cow<'_, str> {
    "cryptoDecipher".into()
  }
}

#[derive(Debug, thiserror::Error, deno_error::JsError)]
pub enum CipherError {
  #[class(type)]
  #[error("IV length must be 12 bytes")]
  InvalidIvLength,
  #[class(range)]
  #[error("Invalid key length")]
  InvalidKeyLength,
  #[class(type)]
  #[error("Invalid initialization vector")]
  InvalidInitializationVector,
  #[class(type)]
  #[error("bad decrypt")]
  CannotPadInputData,
  #[class(type)]
  #[error("Unknown cipher {0}")]
  UnknownCipher(String),
  #[class(type)]
  #[error("Invalid authentication tag length: {0}")]
  InvalidAuthTag(usize),
}

fn is_valid_chacha20_poly1305_tag_length(tag_len: usize) -> bool {
  (1..=16).contains(&tag_len)
}

fn evp_cipher(
  cipher: unsafe extern "C" fn() -> *const aws_lc_sys::EVP_CIPHER,
  key: &[u8],
  iv: &[u8],
) -> Result<EvpCipherCtx, CipherError> {
  EvpCipherCtx::new(cipher, key, iv, true).map_err(cipher_init_error)
}

fn encrypt_pkcs7(
  ctx: &mut EvpCipherCtx,
  input: &[u8],
  output: &mut [u8],
) -> Result<(), CipherError> {
  let whole = input.len() - input.len() % 16;
  let output = output
    .get_mut(..whole + 16)
    .ok_or(CipherError::CannotPadInputData)?;
  let (whole_output, last_output) = output.split_at_mut(whole);
  ctx.update(&input[..whole], whole_output);
  let rest = &input[whole..];
  let mut block = [0u8; 16];
  block[..rest.len()].copy_from_slice(rest);
  Pkcs7::raw_pad(&mut block, rest.len());
  ctx.update(&block, last_output);
  Ok(())
}

impl Cipher {
  fn new(
    algorithm_name: &str,
    key: &[u8],
    iv: &[u8],
    auth_tag_length: Option<usize>,
  ) -> Result<Self, CipherError> {
    use Cipher::*;
    Ok(match algorithm_name {
      "aes128" | "aes-128-cbc" => {
        if key.len() != 16 {
          return Err(CipherError::InvalidKeyLength);
        }
        if iv.len() != 16 {
          return Err(CipherError::InvalidInitializationVector);
        }
        AesCbc(evp_cipher(aws_lc_sys::EVP_aes_128_cbc, key, iv)?)
      }
      "aes-128-ecb" => {
        if key.len() != 16 {
          return Err(CipherError::InvalidKeyLength);
        }
        if !iv.is_empty() {
          return Err(CipherError::InvalidInitializationVector);
        }
        AesEcb(evp_cipher(aws_lc_sys::EVP_aes_128_ecb, key, iv)?)
      }
      "aes-192-ecb" => {
        if key.len() != 24 {
          return Err(CipherError::InvalidKeyLength);
        }
        if !iv.is_empty() {
          return Err(CipherError::InvalidInitializationVector);
        }
        AesEcb(evp_cipher(aws_lc_sys::EVP_aes_192_ecb, key, iv)?)
      }
      "aes-256-ecb" => {
        if key.len() != 32 {
          return Err(CipherError::InvalidKeyLength);
        }
        if !iv.is_empty() {
          return Err(CipherError::InvalidInitializationVector);
        }
        AesEcb(evp_cipher(aws_lc_sys::EVP_aes_256_ecb, key, iv)?)
      }
      "aes-128-gcm" => {
        if key.len() != aes::Aes128::key_size() {
          return Err(CipherError::InvalidKeyLength);
        }
        if iv.is_empty() {
          return Err(CipherError::InvalidInitializationVector);
        }

        if let Some(tag_len) = auth_tag_length
          && !is_valid_gcm_tag_length(tag_len)
        {
          return Err(CipherError::InvalidAuthTag(tag_len));
        }

        AesGcm(Box::new(
          AeadCipher::new(
            aws_lc_sys::EVP_aes_128_gcm,
            key,
            iv,
            auth_tag_length.unwrap_or(16),
            true,
          )
          .map_err(cipher_init_error)?,
        ))
      }
      "aes-256-gcm" => {
        if key.len() != aes::Aes256::key_size() {
          return Err(CipherError::InvalidKeyLength);
        }
        if iv.is_empty() {
          return Err(CipherError::InvalidInitializationVector);
        }

        if let Some(tag_len) = auth_tag_length
          && !is_valid_gcm_tag_length(tag_len)
        {
          return Err(CipherError::InvalidAuthTag(tag_len));
        }

        AesGcm(Box::new(
          AeadCipher::new(
            aws_lc_sys::EVP_aes_256_gcm,
            key,
            iv,
            auth_tag_length.unwrap_or(16),
            true,
          )
          .map_err(cipher_init_error)?,
        ))
      }
      "aes256" | "aes-256-cbc" => {
        if key.len() != 32 {
          return Err(CipherError::InvalidKeyLength);
        }
        if iv.len() != 16 {
          return Err(CipherError::InvalidInitializationVector);
        }

        AesCbc(evp_cipher(aws_lc_sys::EVP_aes_256_cbc, key, iv)?)
      }
      "aes-256-ctr" => {
        if key.len() != 32 {
          return Err(CipherError::InvalidKeyLength);
        }
        if iv.len() != 16 {
          return Err(CipherError::InvalidInitializationVector);
        }
        AesCtr(evp_cipher(aws_lc_sys::EVP_aes_256_ctr, key, iv)?)
      }
      "aes-192-ctr" => {
        if key.len() != 24 {
          return Err(CipherError::InvalidKeyLength);
        }
        if iv.len() != 16 {
          return Err(CipherError::InvalidInitializationVector);
        }
        AesCtr(evp_cipher(aws_lc_sys::EVP_aes_192_ctr, key, iv)?)
      }
      "aes-128-ctr" => {
        if key.len() != 16 {
          return Err(CipherError::InvalidKeyLength);
        }
        if iv.len() != 16 {
          return Err(CipherError::InvalidInitializationVector);
        }
        AesCtr(evp_cipher(aws_lc_sys::EVP_aes_128_ctr, key, iv)?)
      }
      "des-ede3-cbc" => {
        if key.len() != 24 {
          return Err(CipherError::InvalidKeyLength);
        }
        if iv.len() != 8 {
          return Err(CipherError::InvalidInitializationVector);
        }
        DesEde3Cbc(Box::new(cbc::Encryptor::new(key.into(), iv.into())))
      }
      "chacha20" => {
        if key.len() != 32 {
          return Err(CipherError::InvalidKeyLength);
        }
        if iv.len() != 16 {
          return Err(CipherError::InvalidInitializationVector);
        }
        ChaCha20(Box::new(ChaCha20Cipher::new(key, iv)))
      }
      "chacha20-poly1305" => {
        if key.len() != 32 {
          return Err(CipherError::InvalidKeyLength);
        }
        if iv.len() != 12 {
          return Err(CipherError::InvalidInitializationVector);
        }
        let tag_len = auth_tag_length.unwrap_or(16);
        if !is_valid_chacha20_poly1305_tag_length(tag_len) {
          return Err(CipherError::InvalidAuthTag(tag_len));
        }
        ChaCha20Poly1305(Box::new(
          AeadCipher::new(
            aws_lc_sys::EVP_chacha20_poly1305,
            key,
            iv,
            tag_len,
            true,
          )
          .map_err(cipher_init_error)?,
        ))
      }
      _ => return Err(CipherError::UnknownCipher(algorithm_name.to_string())),
    })
  }

  fn set_aad(&mut self, aad: &[u8]) -> bool {
    use Cipher::*;
    match self {
      AesGcm(cipher) | ChaCha20Poly1305(cipher) => cipher.set_aad(aad),
      _ => true,
    }
  }

  /// encrypt encrypts the data in the middle of the input.
  fn encrypt(&mut self, input: &[u8], output: &mut [u8]) {
    use Cipher::*;
    match self {
      AesCbc(ctx) | AesEcb(ctx) | AesCtr(ctx) => {
        ctx.update(input, output);
      }
      AesGcm(cipher) => {
        cipher.update(input, output);
      }
      DesEde3Cbc(encryptor) => {
        assert!(input.len().is_multiple_of(8));
        for (input, output) in input.chunks(8).zip(output.chunks_mut(8)) {
          encryptor.encrypt_block_b2b_mut(input.into(), output.into());
        }
      }
      ChaCha20(cipher) => {
        cipher.apply_keystream(input, output);
      }
      ChaCha20Poly1305(cipher) => {
        cipher.update(input, output);
      }
    }
  }

  /// r#final encrypts the last block of the input data.
  fn r#final(
    self,
    auto_pad: bool,
    input: &[u8],
    output: &mut [u8],
  ) -> Result<Tag, CipherError> {
    use Cipher::*;
    match (self, auto_pad) {
      (AesCbc(mut ctx) | AesEcb(mut ctx), true) => {
        encrypt_pkcs7(&mut ctx, input, output)?;
        Ok(None)
      }
      (AesCbc(mut ctx) | AesEcb(mut ctx), false) => {
        ctx.update(input, output);
        Ok(None)
      }
      (AesCtr(_) | ChaCha20(_), _) => Ok(None),
      (AesGcm(cipher) | ChaCha20Poly1305(cipher), _) => {
        Ok(Some(cipher.compute_tag()))
      }
      (DesEde3Cbc(encryptor), true) => {
        let _ = (*encryptor)
          .encrypt_padded_b2b_mut::<Pkcs7>(input, output)
          .map_err(|_| CipherError::CannotPadInputData)?;
        Ok(None)
      }
      (DesEde3Cbc(mut encryptor), false) => {
        encryptor.encrypt_block_b2b_mut(
          GenericArray::from_slice(input),
          GenericArray::from_mut_slice(output),
        );
        Ok(None)
      }
    }
  }

  fn take_tag(self) -> Tag {
    use Cipher::*;
    match self {
      AesGcm(cipher) | ChaCha20Poly1305(cipher) => Some(cipher.compute_tag()),
      _ => None,
    }
  }
}

#[derive(Debug, thiserror::Error, deno_error::JsError)]
#[property("library" = "Provider routines")]
#[property("reason" = self.reason())]
#[property("code" = self.code())]
pub enum DecipherError {
  #[class(type)]
  #[error("IV length must be 12 bytes")]
  InvalidIvLength,
  #[class(range)]
  #[error("Invalid key length")]
  InvalidKeyLength,
  #[class(type)]
  #[error("Invalid authentication tag length: {0}")]
  InvalidAuthTag(usize),
  #[class(range)]
  #[error("error:1C80006B:Provider routines::wrong final block length")]
  InvalidFinalBlockLength,
  #[class(type)]
  #[error("Invalid initialization vector")]
  InvalidInitializationVector,
  #[class(type)]
  #[error("bad decrypt")]
  CannotUnpadInputData,
  #[class(type)]
  #[error("Unsupported state or unable to authenticate data")]
  DataAuthenticationFailed,
  #[class(type)]
  #[error("Unknown cipher {0}")]
  UnknownCipher(String),
}

impl DecipherError {
  fn code(&self) -> deno_error::PropertyValue {
    match self {
      Self::InvalidIvLength => {
        deno_error::PropertyValue::String("ERR_CRYPTO_INVALID_IV_LENGTH".into())
      }
      Self::InvalidKeyLength => deno_error::PropertyValue::String(
        "ERR_CRYPTO_INVALID_KEY_LENGTH".into(),
      ),
      Self::InvalidAuthTag(_) => {
        deno_error::PropertyValue::String("ERR_CRYPTO_INVALID_AUTH_TAG".into())
      }
      Self::InvalidFinalBlockLength => deno_error::PropertyValue::String(
        "ERR_OSSL_WRONG_FINAL_BLOCK_LENGTH".into(),
      ),
      Self::CannotUnpadInputData => {
        deno_error::PropertyValue::String("ERR_OSSL_EVP_BAD_DECRYPT".into())
      }
      _ => deno_error::PropertyValue::String("ERR_CRYPTO_DECIPHER".into()),
    }
  }

  fn reason(&self) -> deno_error::PropertyValue {
    match self {
      Self::InvalidFinalBlockLength => {
        deno_error::PropertyValue::String("wrong final block length".into())
      }
      _ => deno_error::PropertyValue::String(self.get_message()),
    }
  }
}

macro_rules! assert_block_len {
  ($input:expr, $len:expr) => {
    if $input != $len {
      return Err(DecipherError::InvalidFinalBlockLength);
    }
  };
}

fn is_valid_gcm_tag_length(tag_len: usize) -> bool {
  tag_len == 4 || tag_len == 8 || (12..=16).contains(&tag_len)
}

fn evp_decipher(
  cipher: unsafe extern "C" fn() -> *const aws_lc_sys::EVP_CIPHER,
  key: &[u8],
  iv: &[u8],
) -> Result<EvpCipherCtx, DecipherError> {
  EvpCipherCtx::new(cipher, key, iv, false).map_err(decipher_init_error)
}

impl Decipher {
  fn new(
    algorithm_name: &str,
    key: &[u8],
    iv: &[u8],
    auth_tag_length: Option<usize>,
  ) -> Result<Self, DecipherError> {
    use Decipher::*;
    Ok(match algorithm_name {
      "aes-128-cbc" => {
        if key.len() != 16 {
          return Err(DecipherError::InvalidKeyLength);
        }
        if iv.len() != 16 {
          return Err(DecipherError::InvalidInitializationVector);
        }
        AesCbc(evp_decipher(aws_lc_sys::EVP_aes_128_cbc, key, iv)?)
      }
      "aes-128-ecb" => {
        if key.len() != 16 {
          return Err(DecipherError::InvalidKeyLength);
        }
        if !iv.is_empty() {
          return Err(DecipherError::InvalidInitializationVector);
        }
        AesEcb(evp_decipher(aws_lc_sys::EVP_aes_128_ecb, key, iv)?)
      }
      "aes-192-ecb" => {
        if key.len() != 24 {
          return Err(DecipherError::InvalidKeyLength);
        }
        if !iv.is_empty() {
          return Err(DecipherError::InvalidInitializationVector);
        }
        AesEcb(evp_decipher(aws_lc_sys::EVP_aes_192_ecb, key, iv)?)
      }
      "aes-256-ecb" => {
        if key.len() != 32 {
          return Err(DecipherError::InvalidKeyLength);
        }
        if !iv.is_empty() {
          return Err(DecipherError::InvalidInitializationVector);
        }
        AesEcb(evp_decipher(aws_lc_sys::EVP_aes_256_ecb, key, iv)?)
      }
      "aes-128-gcm" => {
        if key.len() != aes::Aes128::key_size() {
          return Err(DecipherError::InvalidKeyLength);
        }
        if iv.is_empty() {
          return Err(DecipherError::InvalidInitializationVector);
        }

        if let Some(tag_len) = auth_tag_length
          && !is_valid_gcm_tag_length(tag_len)
        {
          return Err(DecipherError::InvalidAuthTag(tag_len));
        }

        AesGcm(
          Box::new(
            AeadCipher::new(
              aws_lc_sys::EVP_aes_128_gcm,
              key,
              iv,
              auth_tag_length.unwrap_or(16),
              false,
            )
            .map_err(decipher_init_error)?,
          ),
          auth_tag_length,
        )
      }
      "aes-256-gcm" => {
        if key.len() != aes::Aes256::key_size() {
          return Err(DecipherError::InvalidKeyLength);
        }
        if iv.is_empty() {
          return Err(DecipherError::InvalidInitializationVector);
        }

        if let Some(tag_len) = auth_tag_length
          && !is_valid_gcm_tag_length(tag_len)
        {
          return Err(DecipherError::InvalidAuthTag(tag_len));
        }

        AesGcm(
          Box::new(
            AeadCipher::new(
              aws_lc_sys::EVP_aes_256_gcm,
              key,
              iv,
              auth_tag_length.unwrap_or(16),
              false,
            )
            .map_err(decipher_init_error)?,
          ),
          auth_tag_length,
        )
      }
      "aes256" | "aes-256-cbc" => {
        if key.len() != 32 {
          return Err(DecipherError::InvalidKeyLength);
        }
        if iv.len() != 16 {
          return Err(DecipherError::InvalidInitializationVector);
        }

        AesCbc(evp_decipher(aws_lc_sys::EVP_aes_256_cbc, key, iv)?)
      }
      "aes-256-ctr" => {
        if key.len() != 32 {
          return Err(DecipherError::InvalidKeyLength);
        }
        if iv.len() != 16 {
          return Err(DecipherError::InvalidInitializationVector);
        }
        AesCtr(evp_decipher(aws_lc_sys::EVP_aes_256_ctr, key, iv)?)
      }
      "aes-192-ctr" => {
        if key.len() != 24 {
          return Err(DecipherError::InvalidKeyLength);
        }
        if iv.len() != 16 {
          return Err(DecipherError::InvalidInitializationVector);
        }
        AesCtr(evp_decipher(aws_lc_sys::EVP_aes_192_ctr, key, iv)?)
      }
      "aes-128-ctr" => {
        if key.len() != 16 {
          return Err(DecipherError::InvalidKeyLength);
        }
        if iv.len() != 16 {
          return Err(DecipherError::InvalidInitializationVector);
        }
        AesCtr(evp_decipher(aws_lc_sys::EVP_aes_128_ctr, key, iv)?)
      }
      "des-ede3-cbc" => {
        if key.len() != 24 {
          return Err(DecipherError::InvalidKeyLength);
        }
        if iv.len() != 8 {
          return Err(DecipherError::InvalidInitializationVector);
        }
        DesEde3Cbc(Box::new(cbc::Decryptor::new(key.into(), iv.into())))
      }
      "chacha20" => {
        if key.len() != 32 {
          return Err(DecipherError::InvalidKeyLength);
        }
        if iv.len() != 16 {
          return Err(DecipherError::InvalidInitializationVector);
        }
        ChaCha20(Box::new(ChaCha20Cipher::new(key, iv)))
      }
      "chacha20-poly1305" => {
        if key.len() != 32 {
          return Err(DecipherError::InvalidKeyLength);
        }
        if iv.len() != 12 {
          return Err(DecipherError::InvalidInitializationVector);
        }
        let tag_len = auth_tag_length.unwrap_or(16);
        if !is_valid_chacha20_poly1305_tag_length(tag_len) {
          return Err(DecipherError::InvalidAuthTag(tag_len));
        }
        ChaCha20Poly1305(
          Box::new(
            AeadCipher::new(
              aws_lc_sys::EVP_chacha20_poly1305,
              key,
              iv,
              tag_len,
              false,
            )
            .map_err(decipher_init_error)?,
          ),
          auth_tag_length,
        )
      }
      _ => {
        return Err(DecipherError::UnknownCipher(algorithm_name.to_string()));
      }
    })
  }

  fn validate_auth_tag(&self, length: usize) -> Result<(), DecipherError> {
    match self {
      Decipher::AesGcm(_, Some(tag_len)) if *tag_len != length => {
        return Err(DecipherError::InvalidAuthTag(length));
      }
      Decipher::AesGcm(_, None) if !is_valid_gcm_tag_length(length) => {
        return Err(DecipherError::InvalidAuthTag(length));
      }
      Decipher::ChaCha20Poly1305(_, Some(tag_len)) if *tag_len != length => {
        return Err(DecipherError::InvalidAuthTag(length));
      }
      Decipher::ChaCha20Poly1305(_, None) if length != 16 => {
        // Default tag length is 16; reject anything else
        return Err(DecipherError::InvalidAuthTag(length));
      }
      _ => {}
    }
    Ok(())
  }

  fn set_aad(&mut self, aad: &[u8]) -> bool {
    use Decipher::*;
    match self {
      AesGcm(decipher, _) | ChaCha20Poly1305(decipher, _) => {
        decipher.set_aad(aad)
      }
      _ => true,
    }
  }

  /// decrypt decrypts the data in the middle of the input.
  fn decrypt(&mut self, input: &[u8], output: &mut [u8]) {
    use Decipher::*;
    match self {
      AesCbc(ctx) | AesEcb(ctx) | AesCtr(ctx) => {
        ctx.update(input, output);
      }
      AesGcm(decipher, _) => {
        decipher.update(input, output);
      }
      DesEde3Cbc(decryptor) => {
        assert!(input.len().is_multiple_of(8));
        for (input, output) in input.chunks(8).zip(output.chunks_mut(8)) {
          decryptor.decrypt_block_b2b_mut(input.into(), output.into());
        }
      }
      ChaCha20(decipher) => {
        decipher.apply_keystream(input, output);
      }
      ChaCha20Poly1305(decipher, _) => {
        decipher.update(input, output);
      }
    }
  }

  /// r#final decrypts the last block of the input data.
  fn r#final(
    self,
    auto_pad: bool,
    input: &[u8],
    output: &mut [u8],
    auth_tag: &[u8],
  ) -> Result<(), DecipherError> {
    use Decipher::*;

    if input.is_empty()
      && !matches!(self, AesEcb(..) | AesGcm(..) | ChaCha20Poly1305(..))
    {
      return Ok(());
    }

    match (self, auto_pad) {
      (AesCbc(mut ctx) | AesEcb(mut ctx), true) => {
        assert_block_len!(input.len(), 16);
        let output = output
          .get_mut(..16)
          .ok_or(DecipherError::CannotUnpadInputData)?;
        ctx.update(input, output);
        Pkcs7::raw_unpad(output)
          .map_err(|_| DecipherError::CannotUnpadInputData)?;
        Ok(())
      }
      (AesCbc(mut ctx) | AesEcb(mut ctx), false) => {
        if !input.is_empty() {
          assert_block_len!(input.len(), 16);
          ctx.update(input, output);
        }
        Ok(())
      }
      (AesGcm(decipher, _) | ChaCha20Poly1305(decipher, _), _) => {
        if decipher.verify_tag(auth_tag) {
          Ok(())
        } else {
          Err(DecipherError::DataAuthenticationFailed)
        }
      }
      (AesCtr(mut ctx), _) => {
        ctx.update(input, output);
        Ok(())
      }
      (ChaCha20(mut decipher), _) => {
        decipher.apply_keystream(input, output);
        Ok(())
      }
      (DesEde3Cbc(decryptor), true) => {
        assert_block_len!(input.len(), 8);
        let _ = (*decryptor)
          .decrypt_padded_b2b_mut::<Pkcs7>(input, output)
          .map_err(|_| DecipherError::CannotUnpadInputData)?;
        Ok(())
      }
      (DesEde3Cbc(mut decryptor), false) => {
        if !input.is_empty() {
          assert_block_len!(input.len(), 8);
          decryptor.decrypt_block_b2b_mut(
            GenericArray::from_slice(input),
            GenericArray::from_mut_slice(output),
          );
        }
        Ok(())
      }
    }
  }
}
