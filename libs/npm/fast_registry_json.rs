// Copyright 2018-2026 the Deno authors. MIT license.

// JSON scanning adapted from the "stage 1" of https://github.com/simdjson/simdjson, though it diverges
// to optimize for this specific use case.
pub mod simd;

// lifted from `wide`
macro_rules! pick {
    ($(if #[cfg($($test:meta),*)] {
        $($if_tokens:tt)*
        })else+ else {
        $($else_tokens:tt)*
        }) => {
        pick!{
        @__forests [ ] ;
        $( [ {$($test),*} {$($if_tokens)*} ], )*
        [ { } {$($else_tokens)*} ],
        }
    };
    (if #[cfg($($if_meta:meta),*)] {
        $($if_tokens:tt)*
        } $(else if #[cfg($($else_meta:meta),*)] {
        $($else_tokens:tt)*
        })*) => {
        pick!{
        @__forests [ ] ;
        [ {$($if_meta),*} {$($if_tokens)*} ],
        $( [ {$($else_meta),*} {$($else_tokens)*} ], )*
        }
    };
    (@__forests [$($not:meta,)*];) => {
        /* halt expansion */
    };
    (@__forests [$($not:meta,)*]; [{$($m:meta),*} {$($tokens:tt)*}], $($rest:tt)*) => {
        #[cfg(all( $($m,)* not(any($($not),*)) ))]
        pick!{ @__identity $($tokens)* }
        pick!{ @__forests [ $($not,)* $($m,)* ] ; $($rest)* }
    };
    (@__identity $($tokens:tt)*) => {
        $($tokens)*
    };
}

pub(crate) use pick;

pub struct BufBlockReader<'a, const STEP_SIZE: usize> {
  buf: &'a [u8],
  len_minus_step: usize,
  idx: usize,
}

impl<'a, const STEP_SIZE: usize> BufBlockReader<'a, STEP_SIZE> {
  pub fn new(buf: &'a [u8]) -> Self {
    Self {
      len_minus_step: buf.len().saturating_sub(STEP_SIZE),
      idx: 0,
      buf,
    }
  }

  pub fn has_full_block(&self) -> bool {
    self.idx < self.len_minus_step
  }

  pub fn full_block(&self) -> &'a [u8; STEP_SIZE] {
    self.buf[self.idx..].first_chunk().unwrap()
  }

  pub fn get_remainder(&self, dest: &mut [u8]) -> usize {
    if self.buf.len() == self.idx {
      return 0;
    }

    dest[..STEP_SIZE].fill(0x20);
    let remainder = &self.buf[self.idx..];
    dest[..remainder.len()].copy_from_slice(remainder);
    self.buf.len() - self.idx
  }

  pub fn advance(&mut self) {
    self.idx += STEP_SIZE;
  }
}

#[derive(Default)]
struct JsonEscapeScanner {
  next_is_escaped: u64,
}

struct EscapedAndEscape {
  /// Mask of characters escaped by a preceding backslash. This excludes the
  /// backslashes that perform the escaping.
  escaped: u64,
}

impl JsonEscapeScanner {
  fn new() -> Self {
    Self::default()
  }

  fn next(&mut self, backslash: u64) -> EscapedAndEscape {
    // Work from runs of `\` characters. Even-length runs end unescaped;
    // odd-length runs escape the following byte. A trailing odd run carries
    // into the next block through `next_is_escaped`.
    let escape_and_terminal_code =
      Self::next_escape_and_terminal_code(backslash & !self.next_is_escaped);
    let escaped = escape_and_terminal_code ^ (backslash | self.next_is_escaped);
    let escape = escape_and_terminal_code & backslash;
    self.next_is_escaped = escape >> 63;
    EscapedAndEscape { escaped }
  }

  fn next_escape_and_terminal_code(potential_escape: u64) -> u64 {
    // Shift the candidate backslashes to the following byte, then use
    // subtraction plus an odd-bit mask to distinguish odd and even aligned
    // runs. The final xor leaves each escaping backslash and the byte it
    // escapes set in the returned mask.
    let maybe_escaped = potential_escape << 1;

    const ODD_BITS: u64 = 0xAAAAAAAAAAAAAAAA;

    let maybe_escaped_and_odd_bits = maybe_escaped | ODD_BITS;
    let even_series_codes_and_odd_bits =
      maybe_escaped_and_odd_bits.wrapping_sub(potential_escape);

    even_series_codes_and_odd_bits ^ ODD_BITS
  }
}

/// A block of JSON string processing results
#[derive(Debug)]
pub struct JsonStringBlock {
  // Escaped characters (characters following an escape character)
  escaped: u64,
  // Real (non-backslashed) quotes
  quote: u64,
  // String characters (includes start quote but not end quote)
  in_string: u64,
}

impl JsonStringBlock {
  pub fn new(escaped: u64, quote: u64, in_string: u64) -> Self {
    Self {
      escaped,
      quote,
      in_string,
    }
  }

  // Escaped characters (characters following an escape character)
  pub fn escaped(&self) -> u64 {
    self.escaped
  }

  // Real (non-backslashed) quotes
  pub fn quote(&self) -> u64 {
    self.quote
  }

  // Only characters inside the string (not including the quotes)
  pub fn string_content(&self) -> u64 {
    self.in_string & !self.quote
  }

  // Return a mask of whether the given characters are inside a string (only works on non-quotes)
  pub fn non_quote_inside_string(&self, mask: u64) -> u64 {
    mask & self.in_string
  }

  // Return a mask of whether the given characters are outside a string (only works on non-quotes)
  pub fn non_quote_outside_string(&self, mask: u64) -> u64 {
    mask & !self.in_string
  }

  // Tail of string (everything except the start quote)
  pub fn string_tail(&self) -> u64 {
    self.in_string ^ self.quote
  }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
  InputTooLong,
  UnclosedString,
  UnmatchedBrace(usize),
}

pub struct JsonStringScanner {
  // Scans for escape characters
  escape_scanner: JsonEscapeScanner,
  // Whether the last iteration was still inside a string (all 1's = true, all 0's = false).
  prev_in_string: u64,
}

impl Default for JsonStringScanner {
  fn default() -> Self {
    Self::new()
  }
}

impl JsonStringScanner {
  pub fn new() -> Self {
    Self {
      escape_scanner: JsonEscapeScanner::new(),
      prev_in_string: 0,
    }
  }

  /// Return a mask of all string characters plus end quotes.
  ///
  /// prev_escaped is overflow saying whether the next character is escaped.
  /// prev_in_string is overflow saying whether we're still in a string.
  ///
  /// Backslash sequences outside of quotes will be detected in stage 2.
  pub fn next(&mut self, input: &simd::Simd8x64<u8>) -> JsonStringBlock {
    let backslash = input.eq(b'\\');
    let escaped = self.escape_scanner.next(backslash).escaped;
    let quote = input.eq(b'"') & !escaped;

    // prefix_xor flips on bits inside the string (and flips off the end quote).
    // Then we xor with prev_in_string: if we were in a string already, its effect is flipped
    // (characters inside strings are outside, and characters outside strings are inside).
    let in_string = prefix_xor(quote) ^ self.prev_in_string;

    // Check if we're still in a string at the end of the box so the next block will know
    self.prev_in_string = (in_string as i64).wrapping_shr(63) as u64;

    JsonStringBlock::new(escaped, quote, in_string)
  }

  /// Returns either UnclosedString or Success
  pub fn finish(&self) -> Result<(), Error> {
    if self.prev_in_string != 0 {
      Err(Error::UnclosedString)
    } else {
      Ok(())
    }
  }
}

/// Performs a prefix XOR operation on a 64-bit value
///
/// This is equivalent to the prefix_xor function in the C++ code
fn prefix_xor(mask: u64) -> u64 {
  let mut result = mask;
  // Prefix XOR each bit with the previous bits
  result ^= result << 1;
  result ^= result << 2;
  result ^= result << 4;
  result ^= result << 8;
  result ^= result << 16;
  result ^= result << 32;
  result
}

/// Computes the 64-bit prefix XOR using carryless multiplication by all-ones
/// (`PCLMULQDQ`), where bit `i` of `clmul(mask, !0)` is the XOR parity of bits
/// `0..=i` of `mask`.
///
/// # Safety
/// Caller must ensure the CPU supports `pclmulqdq`.
#[cfg(all(feature = "simd", target_arch = "x86_64"))]
#[target_feature(enable = "pclmulqdq")]
#[inline]
unsafe fn prefix_xor_pclmulqdq(mask: u64) -> u64 {
  use std::arch::x86_64::_mm_clmulepi64_si128;
  use std::arch::x86_64::_mm_cvtsi64_si128;
  use std::arch::x86_64::_mm_cvtsi128_si64;
  use std::arch::x86_64::_mm_set1_epi8;

  let all_ones = _mm_set1_epi8(-1);
  let v = _mm_cvtsi64_si128(mask as i64);
  _mm_cvtsi128_si64(_mm_clmulepi64_si128(v, all_ones, 0)) as u64
}

/// A block of JSON character classification results
#[derive(Debug)]
pub struct JsonCharacterBlock {
  whitespace: u64,
  op: u64,
}

#[cfg(all(feature = "simd", target_arch = "x86_64"))]
type CharacterClassifier = fn(&simd::Simd8x64<u8>) -> JsonCharacterBlock;

mod classify {
  use super::*;

  #[inline(always)]
  #[allow(dead_code, reason = "fallback classifier used on some targets")]
  pub fn classify_by_comparison(
    input: &simd::Simd8x64<u8>,
  ) -> JsonCharacterBlock {
    let whitespace =
      input.eq(b' ') | input.eq(b'\t') | input.eq(b'\n') | input.eq(b'\r');
    let op = input.eq(b',')
      | input.eq(b'[')
      | input.eq(b'{')
      | input.eq(b']')
      | input.eq(b'}');

    JsonCharacterBlock { whitespace, op }
  }

  #[allow(dead_code, reason = "test/reference classifier")]
  pub fn classify_scalar(input: &simd::Simd8x64<u8>) -> JsonCharacterBlock {
    let mut buf = [0; 64];
    input.store(&mut buf);

    let mut whitespace = 0;
    let mut op = 0;
    for (i, b) in buf.into_iter().enumerate() {
      let bit = 1u64 << i;
      match b {
        b' ' | b'\t' | b'\n' | b'\r' => whitespace |= bit,
        b',' | b'[' | b'{' | b']' | b'}' => op |= bit,
        _ => {}
      }
    }

    JsonCharacterBlock { whitespace, op }
  }

  #[cfg(all(
    feature = "simd",
    target_arch = "aarch64",
    target_feature = "neon"
  ))]
  #[inline(always)]
  fn classify_aarch64_neon_bits(
    input: &simd::Simd8x64<u8>,
  ) -> simd::Simd8x64<u8> {
    use simd::width_128::Simd8;
    use simd::width_128::make_u8x16;
    let table1 =
      make_u8x16(16, 0, 0, 0, 0, 0, 0, 0, 0, 8, 12, 1, 2, 9, 0, 0).into();
    let table2 =
      make_u8x16(8, 0, 18, 4, 0, 1, 0, 1, 0, 0, 0, 3, 2, 1, 0, 0).into();

    simd::Simd8x64::from_chunks([
      (input.chunks[0] & Simd8::<u8>::splat(0xf)).lookup_16_table(table1)
        & (input.chunks[0].shr::<4>()).lookup_16_table(table2),
      (input.chunks[1] & Simd8::<u8>::splat(0xf)).lookup_16_table(table1)
        & (input.chunks[1].shr::<4>()).lookup_16_table(table2),
      (input.chunks[2] & Simd8::<u8>::splat(0xf)).lookup_16_table(table1)
        & (input.chunks[2].shr::<4>()).lookup_16_table(table2),
      (input.chunks[3] & Simd8::<u8>::splat(0xf)).lookup_16_table(table1)
        & (input.chunks[3].shr::<4>()).lookup_16_table(table2),
    ])
  }

  #[cfg(all(
    feature = "simd",
    target_arch = "aarch64",
    target_feature = "neon"
  ))]
  #[inline(always)]
  fn aarch64_neon_bits_mask(v: &simd::Simd8x64<u8>, bits: u8) -> u64 {
    use simd::width_128::Simd8x64;

    Simd8x64::from_chunks([
      v.chunks[0].any_bits_set(bits.into()),
      v.chunks[1].any_bits_set(bits.into()),
      v.chunks[2].any_bits_set(bits.into()),
      v.chunks[3].any_bits_set(bits.into()),
    ])
    .to_bitmask()
  }

  #[cfg(all(
    feature = "simd",
    target_arch = "aarch64",
    target_feature = "neon"
  ))]
  #[inline(always)]
  // https://github.com/simdjson/simdjson/blob/2887a17bab8ccf8970d3adcf28718a1071e8b836/src/arm64.cpp#L40
  pub fn classify_aarch64_neon(
    input: &simd::Simd8x64<u8>,
  ) -> JsonCharacterBlock {
    let v = classify_aarch64_neon_bits(input);
    let op = aarch64_neon_bits_mask(&v, 0x3);
    let whitespace = aarch64_neon_bits_mask(&v, 0x18);
    JsonCharacterBlock { whitespace, op }
  }

  #[cfg(all(feature = "simd", target_arch = "x86_64"))]
  #[target_feature(enable = "ssse3")]
  // https://github.com/simdjson/simdjson/blob/2887a17bab8ccf8970d3adcf28718a1071e8b836/src/icelake.cpp#L48
  pub unsafe fn classify_x86_ssse3(
    input: &simd::width_128::Simd8x64<u8>,
  ) -> JsonCharacterBlock {
    use simd::width_128::Simd8;
    use simd::width_128::Simd8x64;
    use simd::width_128::make_u8x16;
    // These lookups rely on the fact that anything < 127 will match the lower 4 bits, which is why
    // we can't use the generic lookup_16.
    let whitespace_table = make_u8x16(
      b' ', 100, 100, 100, 17, 100, 113, 2, 100, b'\t', b'\n', 112, 100, b'\r',
      100, 100,
    );
    // The 5 operator bytes needed by registry indexing (,[]{}) have these values:
    //
    // , 2C
    // [ 5B
    // { 7B
    // ] 5D
    // } 7D
    //
    // If you use | 0x20 to turn [ and ] into { and }, the lower 4 bits of each character is unique.
    // We exploit this, using a simd 4-bit lookup to tell us which character match against, and then
    // match it (against | 0x20).
    //
    // To prevent recognizing other characters, everything else gets compared with 0, which cannot
    // match due to the | 0x20.
    //
    // NOTE: Due to the | 0x20, this ALSO treats <FF> (control character 0C) like a comma.
    // This gets caught in stage 2, which checks the actual character to ensure the right
    // operators are in the right places.
    let op_table = make_u8x16(
      0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, b'{', // [ = 5B, { = 7B
      b',', b'}', 0, 0, // , = 2C, ] = 5D, } = 7D
    );

    #[inline(always)]
    fn shuffle(table: wide::u8x16, input: Simd8<u8>) -> Simd8<u8> {
      // SAFETY: `classify_x86_ssse3` is compiled with and must be called
      // only when SSSE3 is available. Both operands are 128-bit vector
      // values with the expected layout.
      unsafe {
        std::arch::x86_64::_mm_shuffle_epi8(
          bytemuck::must_cast(table),
          bytemuck::must_cast(input.base),
        )
      }
      .into()
    }

    // We compute whitespace and op separately. If the code later only use one or the
    // other, given the fact that all functions are aggressively inlined, we can
    // hope that useless computations will be omitted. This is namely case when
    // minifying (we only need whitespace).
    let whitespace = input.cmp_eq_mask(&Simd8x64::from_chunks([
      shuffle(whitespace_table, input.chunks[0]),
      shuffle(whitespace_table, input.chunks[1]),
      shuffle(whitespace_table, input.chunks[2]),
      shuffle(whitespace_table, input.chunks[3]),
    ]));

    let curlified = Simd8x64::from_chunks([
      input.chunks[0] | 0x20.into(),
      input.chunks[1] | 0x20.into(),
      input.chunks[2] | 0x20.into(),
      input.chunks[3] | 0x20.into(),
    ]);

    let op = curlified.cmp_eq_mask(&Simd8x64::from_chunks([
      shuffle(op_table, curlified.chunks[0]),
      shuffle(op_table, curlified.chunks[1]),
      shuffle(op_table, curlified.chunks[2]),
      shuffle(op_table, curlified.chunks[3]),
    ]));

    JsonCharacterBlock { whitespace, op }
  }

  #[cfg(all(feature = "simd", target_arch = "x86_64"))]
  fn classify_x86_ssse3_dispatch(
    input: &simd::width_128::Simd8x64<u8>,
  ) -> JsonCharacterBlock {
    // SAFETY: this function is only selected by `runtime_classifier` after
    // checking `is_x86_feature_detected!("ssse3")`.
    unsafe { classify_x86_ssse3(input) }
  }

  #[cfg(all(feature = "simd", target_arch = "x86_64"))]
  pub fn runtime_classifier() -> CharacterClassifier {
    static CLASSIFIER: std::sync::OnceLock<CharacterClassifier> =
      std::sync::OnceLock::new();
    *CLASSIFIER.get_or_init(|| {
      if std::is_x86_feature_detected!("ssse3") {
        classify_x86_ssse3_dispatch
      } else {
        classify_by_comparison
      }
    })
  }
}

impl JsonCharacterBlock {
  #[inline(always)]
  /// Classify a block of JSON text
  pub fn classify(input: &simd::Simd8x64<u8>) -> Self {
    #[cfg(all(
      feature = "simd",
      target_arch = "aarch64",
      target_feature = "neon"
    ))]
    {
      classify::classify_aarch64_neon(input)
    }
    #[cfg(all(feature = "simd", target_arch = "x86_64"))]
    {
      (classify::runtime_classifier())(input)
    }
    #[cfg(not(any(
      all(feature = "simd", target_arch = "aarch64", target_feature = "neon"),
      all(feature = "simd", target_arch = "x86_64")
    )))]
    {
      classify::classify_by_comparison(input)
    }
  }

  /// Returns a mask of whitespace characters
  pub fn whitespace(&self) -> u64 {
    self.whitespace
  }

  /// Returns a mask of operator characters
  pub fn op(&self) -> u64 {
    self.op
  }

  /// Returns a mask of scalar characters (not whitespace or operators)
  pub fn scalar(&self) -> u64 {
    !(self.op() | self.whitespace())
  }
}

/// Scans JSON for string ranges and structural character candidates.
///
/// String and character classification are intentionally computed separately:
/// the structural mask may include bytes inside strings, and callers combine it
/// with the string mask when deciding which bytes are real tokens.
pub(crate) struct JsonScanner {
  string_scanner: JsonStringScanner,
  #[cfg(all(feature = "simd", target_arch = "x86_64"))]
  character_classifier: CharacterClassifier,
}

impl JsonScanner {
  pub fn new() -> Self {
    Self {
      string_scanner: JsonStringScanner::new(),
      #[cfg(all(feature = "simd", target_arch = "x86_64"))]
      character_classifier: classify::runtime_classifier(),
    }
  }

  #[inline(always)]
  pub fn next(
    &mut self,
    input: &simd::Simd8x64<u8>,
  ) -> (JsonStringBlock, JsonCharacterBlock) {
    let strings = self.string_scanner.next(input);
    #[cfg(all(feature = "simd", target_arch = "x86_64"))]
    let characters = (self.character_classifier)(input);
    #[cfg(not(all(feature = "simd", target_arch = "x86_64")))]
    let characters = JsonCharacterBlock::classify(input);

    (strings, characters)
  }

  #[inline(always)]
  pub fn finish(&self) -> Result<(), Error> {
    self.string_scanner.finish()
  }
}

/// Scans one 64-byte block with 256-bit AVX2 and `PCLMULQDQ`, returning
/// `(ops, quotes)` where `ops` excludes bytes inside strings and `quotes`
/// excludes escaped quotes. Skips whitespace classification since neither
/// `Tokenizer` nor `pluck_packument_index` consumes whitespace masks.
///
/// # Safety
/// Caller must ensure the CPU supports `avx2` and `pclmulqdq`.
#[cfg(all(feature = "simd", target_arch = "x86_64"))]
#[target_feature(enable = "avx2,pclmulqdq")]
#[inline]
unsafe fn scan_block_ops_and_quotes_avx2(
  block: &[u8; 64],
  escape_scanner: &mut JsonEscapeScanner,
  prev_in_string: &mut u64,
) -> (u64, u64) {
  use std::arch::x86_64::__m256i;
  use std::arch::x86_64::_mm256_cmpeq_epi8;
  use std::arch::x86_64::_mm256_loadu_si256;
  use std::arch::x86_64::_mm256_movemask_epi8;
  use std::arch::x86_64::_mm256_or_si256;
  use std::arch::x86_64::_mm256_set1_epi8;
  use std::arch::x86_64::_mm256_setr_epi8;
  use std::arch::x86_64::_mm256_shuffle_epi8;

  let bs_splat = _mm256_set1_epi8(b'\\' as i8);
  let qt_splat = _mm256_set1_epi8(b'"' as i8);
  let bit5 = _mm256_set1_epi8(0x20);
  let op_table = _mm256_setr_epi8(
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, b'{' as i8, b',' as i8, b'}' as i8, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, b'{' as i8, b',' as i8, b'}' as i8, 0, 0,
  );

  let ptr = block.as_ptr().cast::<__m256i>();
  // SAFETY: `block` is `[u8; 64]`, so reading two unaligned 32-byte vectors at
  // offsets 0 and 32 is in bounds.
  let (v0, v1) =
    unsafe { (_mm256_loadu_si256(ptr), _mm256_loadu_si256(ptr.add(1))) };

  let bs0 = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v0, bs_splat)) as u32 as u64;
  let bs1 = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v1, bs_splat)) as u32 as u64;
  let backslash = bs0 | (bs1 << 32);

  let qt0 = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v0, qt_splat)) as u32 as u64;
  let qt1 = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v1, qt_splat)) as u32 as u64;
  let quote_raw = qt0 | (qt1 << 32);

  let escaped = escape_scanner.next(backslash).escaped;
  let quote = quote_raw & !escaped;

  // SAFETY: caller guarantees `pclmulqdq` is supported.
  let in_string = unsafe { prefix_xor_pclmulqdq(quote) } ^ *prev_in_string;
  *prev_in_string = (in_string as i64).wrapping_shr(63) as u64;

  let c0 = _mm256_or_si256(v0, bit5);
  let c1 = _mm256_or_si256(v1, bit5);
  let op0 = _mm256_movemask_epi8(_mm256_cmpeq_epi8(
    c0,
    _mm256_shuffle_epi8(op_table, c0),
  )) as u32 as u64;
  let op1 = _mm256_movemask_epi8(_mm256_cmpeq_epi8(
    c1,
    _mm256_shuffle_epi8(op_table, c1),
  )) as u32 as u64;
  let op_raw = op0 | (op1 << 32);

  (op_raw & !in_string, quote)
}

#[cfg(all(feature = "simd", target_arch = "x86_64"))]
#[inline(always)]
fn has_avx2_pclmul_bmi1() -> bool {
  std::is_x86_feature_detected!("avx2")
    && std::is_x86_feature_detected!("pclmulqdq")
    && std::is_x86_feature_detected!("bmi1")
}

pub(crate) struct BitIndexer {
  last_was_quote: bool,
}

impl BitIndexer {
  #[inline(always)]
  pub fn new() -> Self {
    Self {
      last_was_quote: false,
    }
  }

  #[inline(always)]
  pub fn write(
    &mut self,
    index: u32,
    mut bits: u64,
    quotes: u64,
    tail: &mut Vec<Token>,
  ) {
    while bits != 0 {
      let offset = bits.trailing_zeros();
      let pos = index + offset;
      let is_quote = quotes & (1u64 << offset) != 0;
      if is_quote {
        if self.last_was_quote {
          tail.last_mut().unwrap().set_end(pos);
          self.last_was_quote = false;
        } else {
          tail.push(Token::new(pos + 1, pos + 1, TokenKind::String));
          self.last_was_quote = true;
        }
      } else {
        tail.push(Token::new(pos, pos + 1, TokenKind::Operator));
        self.last_was_quote = false;
      }
      bits &= bits - 1;
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Token {
  data: u64,
}

impl Token {
  pub fn new(start: u32, end: u32, kind: TokenKind) -> Self {
    Self {
      data: (start as u64)
        | ((end as u64 & 0x7FFFFFFFFFFFFFFF) << 32)
        | ((kind as u64) << 63),
    }
  }

  pub fn start(self) -> u32 {
    (self.data & 0xFFFFFFFF) as u32
  }
  pub fn end(self) -> u32 {
    ((self.data & 0x7FFFFFFFFFFFFFFF) >> 32) as u32
  }

  pub fn set_end(&mut self, end: u32) {
    self.data = (self.data & 0x80000000_FFFFFFFF)
      | (((end as u64) & 0x7FFFFFFFFFFFFFFF) << 32);
  }

  pub fn kind(self) -> TokenKind {
    match self.data >> 63 {
      0 => TokenKind::Operator,
      1 => TokenKind::String,
      _ => unreachable!(),
    }
  }

  pub fn value<'a>(&self, input: &'a [u8]) -> &'a [u8] {
    &input[self.start() as usize..self.end() as usize]
  }

  pub fn string_value<'a>(&self, input: &'a str) -> &'a str {
    debug_assert_eq!(self.kind(), TokenKind::String);
    let bytes = self.value(input.as_bytes());
    // SAFETY: `input` is valid UTF-8, and string token boundaries are
    // quote-delimited byte positions from that same string. Quotes are ASCII
    // single-byte delimiters, so slicing just inside them preserves UTF-8
    // character boundaries.
    unsafe { std::str::from_utf8_unchecked(bytes) }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokenKind {
  Operator = 0,
  String = 1,
}
pub(crate) struct Tokenizer<'a> {
  scanner: JsonScanner,
  tokens: Vec<Token>,
  block_reader: BufBlockReader<'a, 64>,
  idx: u32,

  bit_indexer: BitIndexer,
}

impl<'a> Tokenizer<'a> {
  pub fn new(input: &'a [u8]) -> Result<Self, Error> {
    if input.len() > 0x7FFF_FFFF {
      return Err(Error::InputTooLong);
    }
    Ok(Self {
      scanner: JsonScanner::new(),
      tokens: Vec::with_capacity(input.len() / 4),
      block_reader: BufBlockReader::new(input),
      idx: 0,
      bit_indexer: BitIndexer::new(),
    })
  }

  #[inline(always)]
  fn process_json_block(
    &mut self,
    strings: JsonStringBlock,
    characters: JsonCharacterBlock,
  ) {
    let ops = characters.op() & !strings.in_string;
    let quotes = strings.quote;
    self
      .bit_indexer
      .write(self.idx, ops | quotes, quotes, &mut self.tokens);
  }

  #[cfg(all(feature = "simd", target_arch = "x86_64"))]
  /// Tokenizes the input using 256-bit AVX2, `PCLMULQDQ`, and `BMI1`.
  ///
  /// # Safety
  /// Caller must ensure the CPU supports `avx2`, `pclmulqdq`, and `bmi1`.
  #[target_feature(enable = "avx2,pclmulqdq,bmi1")]
  unsafe fn tokenize_avx2(mut self) -> Result<Vec<Token>, Error> {
    let mut escape_scanner = JsonEscapeScanner::new();
    let mut prev_in_string = 0u64;

    while self.block_reader.has_full_block() {
      let block = self.block_reader.full_block();
      // SAFETY: caller guarantees `avx2` and `pclmulqdq`.
      let (ops, quotes) = unsafe {
        scan_block_ops_and_quotes_avx2(
          block,
          &mut escape_scanner,
          &mut prev_in_string,
        )
      };
      self.block_reader.advance();
      self
        .bit_indexer
        .write(self.idx, ops | quotes, quotes, &mut self.tokens);
      self.idx += 64;
    }

    let mut remainder_buf = [0; 64];
    let _pad = self.block_reader.get_remainder(&mut remainder_buf);
    // SAFETY: caller guarantees `avx2` and `pclmulqdq`.
    let (ops, quotes) = unsafe {
      scan_block_ops_and_quotes_avx2(
        &remainder_buf,
        &mut escape_scanner,
        &mut prev_in_string,
      )
    };
    self.block_reader.advance();
    self
      .bit_indexer
      .write(self.idx, ops | quotes, quotes, &mut self.tokens);
    self.idx += 64;
    if prev_in_string != 0 {
      return Err(Error::UnclosedString);
    }
    Ok(self.tokens)
  }

  pub fn tokenize(mut self) -> Result<Vec<Token>, Error> {
    #[cfg(all(feature = "simd", target_arch = "x86_64"))]
    if has_avx2_pclmul_bmi1() {
      // SAFETY: `has_avx2_pclmul_bmi1` verified `avx2`, `pclmulqdq`, and
      // `bmi1` are supported on this CPU.
      return unsafe { self.tokenize_avx2() };
    }

    while self.block_reader.has_full_block() {
      let block = self.block_reader.full_block();
      let block = simd::Simd8x64::<u8>::load(block);
      let (strings, characters) = self.scanner.next(&block);
      self.block_reader.advance();
      self.process_json_block(strings, characters);
      self.idx += 64;
    }

    let mut remainder_buf = [0; 64];
    let _pad = self.block_reader.get_remainder(&mut remainder_buf);
    let block = simd::Simd8x64::<u8>::load(&remainder_buf);
    let (strings, characters) = self.scanner.next(&block);
    self.block_reader.advance();
    self.process_json_block(strings, characters);
    self.idx += 64;
    self.scanner.finish()?;
    Ok(self.tokens)
  }
}

fn structural_operator(input: &[u8], token: Token) -> Option<u8> {
  let byte = input[token.start() as usize];
  matches!(byte, b'{' | b'}' | b'[' | b']').then_some(byte)
}

pub(crate) fn pluck_versions_from_tokens(
  input: &str,
  tokens: Vec<Token>,
) -> Result<Versions<'_>, Error> {
  enum State<'i> {
    Start,
    InVersions,
    WantVersion,
    InDistTags,
    WantDistTagValue(&'i str),
  }
  let mut state = State::Start;
  let mut versions = Vec::new();

  let mut version_ranges = Vec::new();

  let mut dist_tags = rustc_hash::FxHashMap::<&str, &str>::default();
  let mut object_depth = 0;
  let mut finished_early = false;
  let input_bytes = input.as_bytes();
  for token in tokens {
    match token.kind() {
      TokenKind::String => {
        if object_depth == 1 {
          let v: &[u8] = token.value(input_bytes);
          if v == b"versions" {
            state = State::InVersions;
          } else if v == b"dist-tags" {
            state = State::InDistTags;
          }
        } else if object_depth == 2 && matches!(state, State::InVersions) {
          versions.push(token.string_value(input));
          state = State::WantVersion;
        } else if object_depth == 2 && matches!(state, State::InDistTags) {
          let key = token.string_value(input);
          dist_tags.insert(key, "");
          state = State::WantDistTagValue(key);
        } else if object_depth == 2
          && let State::WantDistTagValue(key) = state
        {
          let dist_tag = dist_tags.get_mut(key);
          if let Some(dist_tag) = dist_tag {
            *dist_tag = token.string_value(input);
          }
          state = State::InDistTags;
        }
      }
      TokenKind::Operator => {
        let Some(v) = structural_operator(input_bytes, token) else {
          continue;
        };
        if v == b'{' {
          object_depth += 1;
          if object_depth == 3 && matches!(state, State::WantVersion) {
            version_ranges.push((token.start(), token.end()));
          }
        } else if v == b'}' {
          if object_depth == 2
            && matches!(state, State::InVersions | State::InDistTags)
          {
            state = State::Start;
            if !dist_tags.is_empty() && !versions.is_empty() {
              finished_early = true;
              break;
            }
          } else if object_depth == 3 && matches!(state, State::WantVersion) {
            if let Some(last) = version_ranges.last_mut() {
              last.1 = token.end();
            }
            state = State::InVersions;
          }
          if object_depth == 0 {
            return Err(Error::UnmatchedBrace(token.start() as usize));
          }
          object_depth -= 1;
        } else if v == b'[' {
          object_depth += 1;
        } else if v == b']' {
          if object_depth == 0 {
            return Err(Error::UnmatchedBrace(token.start() as usize));
          }
          object_depth -= 1;
        }
      }
    }
  }
  if !finished_early && object_depth != 0 {
    return Err(Error::UnmatchedBrace(input.len()));
  }
  Ok(Versions {
    versions,
    version_ranges,
    dist_tags,
  })
}

#[derive(Debug, Clone)]
pub struct Versions<'i> {
  pub versions: Vec<&'i str>,
  pub version_ranges: Vec<(u32, u32)>,
  pub dist_tags: rustc_hash::FxHashMap<&'i str, &'i str>,
}

pub fn pluck_versions(input: &str) -> Result<Versions<'_>, Error> {
  let tokenizer = Tokenizer::new(input.as_bytes())?;
  let tokens = tokenizer.tokenize()?;
  pluck_versions_from_tokens(input, tokens)
}

#[cfg(test)]
pub(crate) fn pluck_packument_index_from_tokens(
  input: &str,
  tokens: Vec<Token>,
) -> Result<PackumentIndex<'_>, Error> {
  let mut indexer = PackumentIndexer::new(input);
  let input_bytes = input.as_bytes();
  for token in tokens {
    match token.kind() {
      TokenKind::String => {
        indexer.on_string(token.start(), token.end());
      }
      TokenKind::Operator => {
        let byte = input_bytes[token.start() as usize];
        match byte {
          b'{' | b'}' | b'[' | b']' => {
            indexer.on_operator(token.start(), byte)?
          }
          b',' | b':' => indexer.on_separator(byte),
          _ => {}
        }
      }
    }
  }

  indexer.finish()
}

#[derive(Clone, Copy)]
enum PackumentState<'i> {
  Start,
  WantNameValue,
  WantModifiedValue,
  WantDenoEtagValue,
  WantDenoPackumentFormatValue,
  InVersions,
  WantVersion(&'i str),
  InDistTags,
  WantDistTagValue(&'i str),
  InTime,
  WantTimeValue(&'i str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ObjectKind {
  Unknown,
  Version,
  Dist,
  NpmUser,
  Attestations,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingObject {
  Dist,
  NpmUser,
  Attestations,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ContainerKind {
  Array,
  Object { expect_key: bool },
}

#[derive(Debug, Default)]
struct TrustSignals {
  has_provenance: bool,
  has_trusted_publisher: bool,
  has_approver: bool,
}

impl TrustSignals {
  fn evidence(&self) -> TrustEvidence {
    if self.has_approver {
      TrustEvidence::StagedPublish
    } else if self.has_trusted_publisher && self.has_provenance {
      TrustEvidence::TrustedPublisher
    } else {
      TrustEvidence::Provenance
    }
  }
}

struct PackumentIndexer<'i> {
  input: &'i str,
  state: PackumentState<'i>,
  name: Option<&'i str>,
  modified: Option<&'i str>,
  deno_etag: Option<&'i str>,
  deno_packument_format: Option<&'i str>,
  versions: Vec<&'i str>,
  version_ranges: Vec<(u32, u32)>,
  dist_tags: rustc_hash::FxHashMap<&'i str, &'i str>,
  time: rustc_hash::FxHashMap<&'i str, &'i str>,
  trust_signals: rustc_hash::FxHashMap<&'i str, TrustSignals>,
  object_depth: usize,
  current_version: Option<&'i str>,
  object_kinds: Vec<ObjectKind>,
  containers: Vec<ContainerKind>,
  pending_object: Option<PendingObject>,
}

impl<'i> PackumentIndexer<'i> {
  fn new(input: &'i str) -> Self {
    Self {
      input,
      state: PackumentState::Start,
      name: None,
      modified: None,
      deno_etag: None,
      deno_packument_format: None,
      versions: Vec::new(),
      version_ranges: Vec::new(),
      dist_tags: rustc_hash::FxHashMap::default(),
      time: rustc_hash::FxHashMap::default(),
      trust_signals: rustc_hash::FxHashMap::default(),
      object_depth: 0,
      current_version: None,
      object_kinds: Vec::new(),
      containers: Vec::new(),
      pending_object: None,
    }
  }

  fn string_value(&self, start: u32, end: u32) -> &'i str {
    &self.input[start as usize..end as usize]
  }

  fn string_bytes(&self, start: u32, end: u32) -> &'i [u8] {
    &self.input.as_bytes()[start as usize..end as usize]
  }

  fn current_string_is_key(&self) -> bool {
    matches!(
      self.containers.last(),
      Some(ContainerKind::Object { expect_key: true })
    )
  }

  fn mark_key_read(&mut self) {
    if let Some(ContainerKind::Object { expect_key }) =
      self.containers.last_mut()
    {
      *expect_key = false;
    }
  }

  #[inline(always)]
  fn on_string(&mut self, start: u32, end: u32) {
    let is_key = self.current_string_is_key();
    if is_key {
      self.mark_key_read();
    }
    let v = self.string_bytes(start, end);
    if self.object_depth == 1 {
      if !is_key && matches!(self.state, PackumentState::WantNameValue) {
        self.name = Some(self.string_value(start, end));
        self.state = PackumentState::Start;
      } else if !is_key
        && matches!(self.state, PackumentState::WantModifiedValue)
      {
        self.modified = Some(self.string_value(start, end));
        self.state = PackumentState::Start;
      } else if !is_key
        && matches!(self.state, PackumentState::WantDenoEtagValue)
      {
        self.deno_etag = Some(self.string_value(start, end));
        self.state = PackumentState::Start;
      } else if !is_key
        && matches!(self.state, PackumentState::WantDenoPackumentFormatValue)
      {
        self.deno_packument_format = Some(self.string_value(start, end));
        self.state = PackumentState::Start;
      } else if is_key && v == b"name" {
        self.state = PackumentState::WantNameValue;
      } else if is_key && v == b"modified" {
        self.state = PackumentState::WantModifiedValue;
      } else if is_key && v == b"_deno.etag" {
        self.state = PackumentState::WantDenoEtagValue;
      } else if is_key && v == b"_deno.packumentFormat" {
        self.state = PackumentState::WantDenoPackumentFormatValue;
      } else if is_key && v == b"versions" {
        self.state = PackumentState::InVersions;
      } else if is_key && v == b"dist-tags" {
        self.state = PackumentState::InDistTags;
      } else if is_key && v == b"time" {
        self.state = PackumentState::InTime;
      }
    } else if self.object_depth == 2
      && is_key
      && matches!(self.state, PackumentState::InVersions)
    {
      let version = self.string_value(start, end);
      self.versions.push(version);
      self.state = PackumentState::WantVersion(version);
    } else if self.object_depth == 2
      && is_key
      && matches!(self.state, PackumentState::InDistTags)
    {
      let key = self.string_value(start, end);
      self.dist_tags.insert(key, "");
      self.state = PackumentState::WantDistTagValue(key);
    } else if self.object_depth == 2
      && is_key
      && matches!(self.state, PackumentState::InTime)
    {
      let key = self.string_value(start, end);
      self.time.insert(key, "");
      self.state = PackumentState::WantTimeValue(key);
    } else if self.object_depth == 2 && !is_key {
      match self.state {
        PackumentState::WantDistTagValue(key) => {
          let value = self.string_value(start, end);
          if let Some(dist_tag) = self.dist_tags.get_mut(key) {
            *dist_tag = value;
          }
          self.state = PackumentState::InDistTags;
        }
        PackumentState::WantTimeValue(key) => {
          let value = self.string_value(start, end);
          if let Some(time_value) = self.time.get_mut(key) {
            *time_value = value;
          }
          self.state = PackumentState::InTime;
        }
        _ => {}
      }
    } else if is_key && let Some(version) = self.current_version {
      match self
        .object_kinds
        .last()
        .copied()
        .unwrap_or(ObjectKind::Unknown)
      {
        ObjectKind::Version => {
          if v == b"dist" {
            self.pending_object = Some(PendingObject::Dist);
          } else if v == b"_npmUser" {
            self.pending_object = Some(PendingObject::NpmUser);
          } else {
            self.pending_object = None;
          }
        }
        ObjectKind::Dist => {
          if v == b"attestations" {
            self.pending_object = Some(PendingObject::Attestations);
          } else {
            self.pending_object = None;
          }
        }
        ObjectKind::NpmUser => {
          if v == b"approver" {
            self.trust_signals.entry(version).or_default().has_approver = true;
          } else if v == b"trustedPublisher" {
            self
              .trust_signals
              .entry(version)
              .or_default()
              .has_trusted_publisher = true;
          }
        }
        ObjectKind::Attestations => {
          if v == b"provenance" {
            self
              .trust_signals
              .entry(version)
              .or_default()
              .has_provenance = true;
          }
        }
        ObjectKind::Unknown => {}
      }
    }
  }

  #[inline(always)]
  fn on_operator(&mut self, start: u32, byte: u8) -> Result<(), Error> {
    if byte == b'{' {
      self.object_depth += 1;
      self
        .containers
        .push(ContainerKind::Object { expect_key: true });
      let kind = if self.object_depth == 3 {
        if let PackumentState::WantVersion(version) = self.state {
          self.version_ranges.push((start, start + 1));
          self.current_version = Some(version);
          ObjectKind::Version
        } else {
          ObjectKind::Unknown
        }
      } else {
        match (
          self.object_kinds.last().copied(),
          self.pending_object.take(),
        ) {
          (Some(ObjectKind::Version), Some(PendingObject::Dist)) => {
            ObjectKind::Dist
          }
          (Some(ObjectKind::Version), Some(PendingObject::NpmUser)) => {
            ObjectKind::NpmUser
          }
          (Some(ObjectKind::Dist), Some(PendingObject::Attestations)) => {
            ObjectKind::Attestations
          }
          _ => ObjectKind::Unknown,
        }
      };
      self.object_kinds.push(kind);
    } else if byte == b'}' {
      if self.object_depth == 2
        && matches!(
          self.state,
          PackumentState::InVersions
            | PackumentState::InDistTags
            | PackumentState::InTime
        )
      {
        self.state = PackumentState::Start;
      } else if self.object_depth == 3
        && matches!(self.state, PackumentState::WantVersion(_))
      {
        if let Some(last) = self.version_ranges.last_mut() {
          last.1 = start + 1;
        }
        self.state = PackumentState::InVersions;
        self.current_version = None;
        self.pending_object = None;
      }
      if self.object_depth == 0 {
        return Err(Error::UnmatchedBrace(start as usize));
      }
      self.object_depth -= 1;
      self.object_kinds.pop();
      self.containers.pop();
    } else if byte == b'[' {
      self.object_depth += 1;
      self.object_kinds.push(ObjectKind::Unknown);
      self.containers.push(ContainerKind::Array);
    } else if byte == b']' {
      if self.object_depth == 0 {
        return Err(Error::UnmatchedBrace(start as usize));
      }
      self.object_depth -= 1;
      self.object_kinds.pop();
      self.containers.pop();
    }
    Ok(())
  }

  #[inline(always)]
  fn on_separator(&mut self, byte: u8) {
    if byte == b','
      && let Some(ContainerKind::Object { expect_key }) =
        self.containers.last_mut()
    {
      *expect_key = true;
    }
  }

  fn finish(self) -> Result<PackumentIndex<'i>, Error> {
    if self.object_depth != 0 {
      return Err(Error::UnmatchedBrace(self.input.len()));
    }

    let trust_evidence = self
      .trust_signals
      .into_iter()
      .filter(|(_, signals)| signals.has_approver || signals.has_provenance)
      .map(|(version, signals)| (version, signals.evidence()))
      .collect();

    Ok(PackumentIndex {
      name: self.name,
      modified: self.modified,
      deno_etag: self.deno_etag,
      deno_packument_format: self.deno_packument_format,
      versions: self.versions,
      version_ranges: self.version_ranges,
      dist_tags: self.dist_tags,
      time: self.time,
      trust_evidence,
    })
  }
}

struct StreamingBitIndexer {
  string_start: Option<u32>,
}

impl StreamingBitIndexer {
  fn new() -> Self {
    Self { string_start: None }
  }

  #[inline(always)]
  fn write(
    &mut self,
    input: &[u8],
    index: u32,
    bits: u64,
    quotes: u64,
    indexer: &mut PackumentIndexer<'_>,
  ) -> Result<(), Error> {
    if bits == 0 {
      return Ok(());
    }

    let mut bits = bits;
    while bits != 0 {
      let offset = bits.trailing_zeros();
      let pos = index + offset;
      let is_quote = quotes & (1u64.wrapping_shl(offset)) != 0;
      if is_quote {
        if let Some(start) = self.string_start.take() {
          indexer.on_string(start, pos);
        } else {
          self.string_start = Some(pos + 1);
        }
      } else if let Some(byte) = input.get(pos as usize).copied() {
        match byte {
          b'{' | b'}' | b'[' | b']' => indexer.on_operator(pos, byte)?,
          b',' | b':' => indexer.on_separator(byte),
          _ => {}
        }
      }
      bits &= bits - 1;
    }
    Ok(())
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TrustEvidence {
  Provenance,
  TrustedPublisher,
  StagedPublish,
}

#[derive(Debug, Clone)]
pub struct PackumentIndex<'i> {
  pub name: Option<&'i str>,
  /// Top-level `modified` date of the abbreviated install manifest, which is
  /// the last time any version was published (or the package changed).
  pub modified: Option<&'i str>,
  pub deno_etag: Option<&'i str>,
  /// Custom top-level property written by the cache to record which format
  /// the packument was fetched in (currently only `"full"`).
  pub deno_packument_format: Option<&'i str>,
  pub versions: Vec<&'i str>,
  pub version_ranges: Vec<(u32, u32)>,
  pub dist_tags: rustc_hash::FxHashMap<&'i str, &'i str>,
  pub time: rustc_hash::FxHashMap<&'i str, &'i str>,
  pub trust_evidence: rustc_hash::FxHashMap<&'i str, TrustEvidence>,
}

#[cfg(all(feature = "simd", target_arch = "x86_64"))]
/// Streams a packument index using 256-bit AVX2, `PCLMULQDQ`, and `BMI1`.
///
/// # Safety
/// Caller must ensure the CPU supports `avx2`, `pclmulqdq`, and `bmi1`.
#[target_feature(enable = "avx2,pclmulqdq,bmi1")]
unsafe fn pluck_packument_index_avx2(
  input: &str,
) -> Result<PackumentIndex<'_>, Error> {
  let input_bytes = input.as_bytes();
  let mut escape_scanner = JsonEscapeScanner::new();
  let mut prev_in_string = 0u64;
  let mut block_reader = BufBlockReader::<64>::new(input_bytes);
  let mut idx = 0;
  let mut bit_indexer = StreamingBitIndexer::new();
  let mut packument_indexer = PackumentIndexer::new(input);

  while block_reader.has_full_block() {
    let block = block_reader.full_block();
    // SAFETY: caller guarantees `avx2` and `pclmulqdq`.
    let (ops, quotes) = unsafe {
      scan_block_ops_and_quotes_avx2(
        block,
        &mut escape_scanner,
        &mut prev_in_string,
      )
    };
    block_reader.advance();
    bit_indexer.write(
      input_bytes,
      idx,
      ops | quotes,
      quotes,
      &mut packument_indexer,
    )?;
    idx += 64;
  }

  let mut remainder_buf = [0; 64];
  let _pad = block_reader.get_remainder(&mut remainder_buf);
  // SAFETY: caller guarantees `avx2` and `pclmulqdq`.
  let (ops, quotes) = unsafe {
    scan_block_ops_and_quotes_avx2(
      &remainder_buf,
      &mut escape_scanner,
      &mut prev_in_string,
    )
  };
  block_reader.advance();
  bit_indexer.write(
    input_bytes,
    idx,
    ops | quotes,
    quotes,
    &mut packument_indexer,
  )?;
  if prev_in_string != 0 {
    return Err(Error::UnclosedString);
  }
  packument_indexer.finish()
}

pub fn pluck_packument_index(input: &str) -> Result<PackumentIndex<'_>, Error> {
  let input_bytes = input.as_bytes();
  if input_bytes.len() > 0x7FFF_FFFF {
    return Err(Error::InputTooLong);
  }

  #[cfg(all(feature = "simd", target_arch = "x86_64"))]
  if has_avx2_pclmul_bmi1() {
    // SAFETY: `has_avx2_pclmul_bmi1` verified `avx2`, `pclmulqdq`, and `bmi1`
    // are supported on this CPU.
    return unsafe { pluck_packument_index_avx2(input) };
  }

  let mut scanner = JsonScanner::new();
  let mut block_reader = BufBlockReader::<64>::new(input_bytes);
  let mut idx = 0;
  let mut bit_indexer = StreamingBitIndexer::new();
  let mut packument_indexer = PackumentIndexer::new(input);

  while block_reader.has_full_block() {
    let block = block_reader.full_block();
    let block = simd::Simd8x64::<u8>::load(block);
    let (strings, characters) = scanner.next(&block);
    block_reader.advance();
    let ops = characters.op() & !strings.in_string;
    bit_indexer.write(
      input_bytes,
      idx,
      ops | strings.quote,
      strings.quote,
      &mut packument_indexer,
    )?;
    idx += 64;
  }

  let mut remainder_buf = [0; 64];
  let _pad = block_reader.get_remainder(&mut remainder_buf);
  let block = simd::Simd8x64::<u8>::load(&remainder_buf);
  let (strings, characters) = scanner.next(&block);
  block_reader.advance();
  let ops = characters.op() & !strings.in_string;
  bit_indexer.write(
    input_bytes,
    idx,
    ops | strings.quote,
    strings.quote,
    &mut packument_indexer,
  )?;
  scanner.finish()?;
  packument_indexer.finish()
}

#[cfg(test)]
mod tests {
  use pretty_assertions::assert_eq;

  use super::*;
  #[test]
  fn bit_indexer_write_matches_naive_scan() {
    fn naive_write(
      last_was_quote: &mut bool,
      index: u32,
      bits: u64,
      quotes: u64,
      tail: &mut Vec<Token>,
    ) {
      for offset in 0..64u32 {
        if bits & (1u64 << offset) == 0 {
          continue;
        }
        let pos = index + offset;
        if quotes & (1u64 << offset) != 0 {
          if *last_was_quote {
            tail.last_mut().unwrap().set_end(pos);
            *last_was_quote = false;
          } else {
            tail.push(Token::new(pos + 1, pos + 1, TokenKind::String));
            *last_was_quote = true;
          }
        } else {
          tail.push(Token::new(pos, pos + 1, TokenKind::Operator));
          *last_was_quote = false;
        }
      }
    }

    let cases: &[(u64, u64)] = &[
      (0, 0),
      (1, 0),
      (1u64 << 63, 0),
      (0b1001, 0b1001),
      (!0u64, 0),
      (!0u64, !0u64),
      (0xAAAA_AAAA_AAAA_AAAA, 0x2222_2222_2222_2222),
      (0xFFFF_FFFF_FFFF_FFFF, 0x5555_5555_5555_5555),
    ];

    let mut bi = BitIndexer::new();
    let mut naive_last = false;
    let mut got = Vec::new();
    let mut expected = Vec::new();
    for (round, &(bits, quotes)) in cases.iter().enumerate() {
      let base = (round as u32) * 64;
      bi.write(base, bits, quotes, &mut got);
      naive_write(&mut naive_last, base, bits, quotes, &mut expected);
    }
    assert_eq!(got, expected);
  }

  #[test]
  fn prefix_xor_matches_bit_parity() {
    fn ref_prefix_xor(mask: u64) -> u64 {
      let mut out = 0u64;
      let mut parity = 0u64;
      for i in 0..64u32 {
        parity ^= (mask >> i) & 1;
        out |= parity << i;
      }
      out
    }

    let mut cases = vec![
      0u64,
      1,
      !0u64,
      1u64 << 63,
      0xAAAA_AAAA_AAAA_AAAA,
      0x5555_5555_5555_5555,
      0x8000_0000_0000_0001,
    ];
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    for _ in 0..256 {
      state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
      cases.push(state);
    }

    for mask in cases {
      let expected = ref_prefix_xor(mask);
      assert_eq!(prefix_xor(mask), expected);
      #[cfg(all(feature = "simd", target_arch = "x86_64"))]
      if std::is_x86_feature_detected!("pclmulqdq") {
        // SAFETY: `pclmulqdq` was verified above.
        assert_eq!(unsafe { prefix_xor_pclmulqdq(mask) }, expected);
      }
    }
  }

  #[cfg(all(feature = "simd", target_arch = "x86_64"))]
  #[test]
  fn x86_avx2_block_scanner_matches_json_scanner() {
    if !has_avx2_pclmul_bmi1() {
      return;
    }

    // Check every byte value 0..=255 in both 128-bit lanes (shifts 0 and 16),
    // plus multi-block escape and string carry across 64-byte boundaries.
    for shift in [0usize, 16] {
      let mut ref_scanner = JsonScanner::new();
      let mut escape_scanner = JsonEscapeScanner::new();
      let mut prev_in_string = 0u64;

      for block_idx in 0..4usize {
        let mut buf = [0u8; 64];
        for (j, slot) in buf.iter_mut().enumerate() {
          *slot = ((block_idx * 64 + j + shift) & 0xFF) as u8;
        }
        let simd_block = simd::Simd8x64::<u8>::load(&buf);
        let (strings, characters) = ref_scanner.next(&simd_block);
        let expected_ops = characters.op() & !strings.in_string;
        let expected_quotes = strings.quote;

        // SAFETY: `has_avx2_pclmul_bmi1` was verified above.
        let (ops, quotes) = unsafe {
          scan_block_ops_and_quotes_avx2(
            &buf,
            &mut escape_scanner,
            &mut prev_in_string,
          )
        };
        assert_eq!(ops, expected_ops);
        assert_eq!(quotes, expected_quotes);
      }
    }

    // Cross-block backslash and quote carry: trailing `\` escapes leading `"`.
    let mut b0 = [b'a'; 64];
    b0[0] = b'{';
    b0[1] = b'"';
    b0[63] = b'\\';
    let mut b1 = [b'b'; 64];
    b1[0] = b'"';
    b1[1] = b',';
    b1[2] = b'"';
    b1[3] = b'}';
    b1[62] = b'\\';
    b1[63] = b'\\';
    let mut b2 = [b'c'; 64];
    b2[0] = b'"';
    b2[1] = b'[';
    b2[2] = b'"';
    b2[3] = b']';

    let mut ref_scanner = JsonScanner::new();
    let mut escape_scanner = JsonEscapeScanner::new();
    let mut prev_in_string = 0u64;
    for blk in [&b0, &b1, &b2] {
      let simd_block = simd::Simd8x64::<u8>::load(blk);
      let (strings, characters) = ref_scanner.next(&simd_block);
      // SAFETY: `has_avx2_pclmul_bmi1` was verified above.
      let (ops, quotes) = unsafe {
        scan_block_ops_and_quotes_avx2(
          blk,
          &mut escape_scanner,
          &mut prev_in_string,
        )
      };
      assert_eq!(ops, characters.op() & !strings.in_string);
      assert_eq!(quotes, strings.quote);
    }
    assert_eq!(prev_in_string != 0, ref_scanner.finish().is_err());
  }

  fn string(start: u32, s: &str) -> Token {
    Token::new(start, start + s.len() as u32, TokenKind::String)
  }

  fn op(start: u32) -> Token {
    Token::new(start, start + 1, TokenKind::Operator)
  }

  struct TokensBuilder {
    tokens: Vec<Token>,
  }

  impl TokensBuilder {
    fn new() -> Self {
      Self { tokens: Vec::new() }
    }

    fn then(self, offset: u32, f: impl FnOnce(Self, u32) -> Self) -> Self {
      let last_end = self.tokens.last().map_or(0, |t| t.end());
      f(self, last_end + offset)
    }

    fn with_string(mut self, start: u32, s: &str) -> Self {
      self.tokens.push(string(start, s));
      self
    }

    fn with_op(mut self, start: u32) -> Self {
      self.tokens.push(op(start));
      self
    }

    fn string(self, offset: u32, s: &str) -> Self {
      self.then(offset, |b, i| b.with_string(i, s))
    }

    fn op(self, offset: u32) -> Self {
      self.then(offset, |b, i| b.with_op(i))
    }

    fn build(self) -> Vec<Token> {
      self.tokens
    }
  }

  fn assert_tokens_eq(input: &str, expected: Vec<Token>) {
    let tokens = Tokenizer::new(input.as_bytes())
      .unwrap()
      .tokenize()
      .unwrap();
    assert_eq!(tokens, expected);
  }

  fn assert_packument_projection_matches_serde(input: &str) {
    let index = pluck_packument_index(input).unwrap();
    let value: serde_json::Value = serde_json::from_str(input).unwrap();
    let object = value.as_object().unwrap();

    assert_eq!(index.name, object.get("name").and_then(|v| v.as_str()));

    let versions = object["versions"].as_object().unwrap();
    assert_eq!(index.versions.len(), versions.len());
    assert_eq!(index.version_ranges.len(), versions.len());

    for (version, range) in index.versions.iter().zip(&index.version_ranges) {
      assert!(
        versions.contains_key(*version),
        "indexed unknown version {version}"
      );
      let range_json: serde_json::Value =
        serde_json::from_str(&input[range.0 as usize..range.1 as usize])
          .unwrap();
      assert_eq!(range_json, versions[*version]);
    }

    let expected_dist_tags = object
      .get("dist-tags")
      .and_then(|v| v.as_object())
      .into_iter()
      .flatten()
      .filter_map(|(key, value)| {
        value.as_str().map(|value| (key.as_str(), value))
      })
      .collect::<rustc_hash::FxHashMap<_, _>>();
    assert_eq!(index.dist_tags, expected_dist_tags);

    let expected_time = object
      .get("time")
      .and_then(|v| v.as_object())
      .into_iter()
      .flatten()
      .filter_map(|(key, value)| {
        value.as_str().map(|value| (key.as_str(), value))
      })
      .collect::<rustc_hash::FxHashMap<_, _>>();
    assert_eq!(index.time, expected_time);
  }

  fn generated_packument(seed: u32) -> String {
    let version_count = 1 + seed as usize % 8;
    let mut input = String::new();
    input.push_str("{\"_rev\":\"");
    input.push_str(&seed.to_string());
    input.push_str("\",\"name\":\"@scope/pkg-");
    input.push_str(&seed.to_string());
    input
      .push_str("\",\"noise\":{\"versions\":{\"9.9.9\":{}}},\"dist-tags\":{");
    input.push_str("\"latest\":\"1.0.0\"");
    if version_count > 1 {
      input.push_str(",\"beta\":\"1.0.1\"");
    }
    input.push_str("},\"versions\":{");
    for i in 0..version_count {
      if i > 0 {
        input.push(',');
      }
      let version = format!("1.0.{i}");
      input.push('"');
      input.push_str(&version);
      input.push_str("\":{\"version\":\"");
      input.push_str(&version);
      input.push_str("\",\"description\":\"line \\\\n quote \\\" ok\",");
      input.push_str("\"dependencies\":{\"dep\":\"^");
      input.push_str(&i.to_string());
      input.push_str(".0.0\"},");
      if i % 3 == 0 {
        input.push_str("\"dist\":{\"tarball\":\"https://registry.example/pkg.tgz\",\"attestations\":{\"provenance\":true}},");
      }
      if i % 3 == 1 {
        input.push_str("\"dist\":{\"tarball\":\"https://registry.example/pkg.tgz\",\"attestations\":{\"provenance\":true}},");
        input.push_str(
          "\"_npmUser\":{\"trustedPublisher\":{\"id\":\"publisher\"}},",
        );
      }
      if i % 3 == 2 {
        input.push_str("\"_npmUser\":{\"approver\":{\"name\":\"approver\"}},");
      }
      input.push_str("\"nested\":{\"dist\":{\"attestations\":{\"provenance\":true}},\"_npmUser\":{\"approver\":true}}}");
    }
    input.push_str("},\"time\":{\"created\":\"2024-01-01T00:00:00.000Z\"");
    for i in 0..version_count {
      input.push_str(",\"1.0.");
      input.push_str(&i.to_string());
      input.push_str("\":\"2024-01-");
      input.push_str(&format!("{:02}", i + 2));
      input.push_str("T00:00:00.000Z\"");
    }
    input.push_str("}}");
    input
  }

  #[test]
  fn active_classifier_matches_scalar_classifier() {
    let mut input = [0u8; 64];
    let sample = br#" { "x": [1, 2, {"y": "\n"}] }	"#;
    input[..sample.len()].copy_from_slice(sample);
    input[sample.len()] = b'\r';
    // The x86 SSSE3 classifier is allowed to emit a few false-positive
    // operator candidates, which the streaming indexer validates against the
    // original input byte. Keep this exact-equivalence test to bytes without
    // known candidate collisions.

    let block = simd::Simd8x64::<u8>::load(&input);
    let active = JsonCharacterBlock::classify(&block);
    let comparison = classify::classify_by_comparison(&block);
    let scalar = classify::classify_scalar(&block);

    assert_eq!(active.whitespace(), comparison.whitespace());
    assert_eq!(active.op(), comparison.op());
    assert_eq!(active.whitespace(), scalar.whitespace());
    assert_eq!(active.op(), scalar.op());
  }

  #[test]
  fn incomplete_string_works() {
    let input = r#"{"versions":{"aaaaaaaaaaaaaaaaaaaaaaaaaaaaa":{},"bcdefghijkabcd":"asdf"}}"#;

    let expected = TokensBuilder::new()
      .op(0)
      .string(1, "versions")
      .op(2)
      .string(1, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
      .op(2) // {
      .op(0) // }
      .op(0) // ,
      .string(1, "bcdefghijkabcd")
      .string(3, "asdf")
      .op(1) // }
      .op(0) // }
      .build();
    assert_tokens_eq(input, expected);

    let input = r#"{"versions":{"aaaaaaaaaaaaaaaaaaaaaaaaaaaaa":{},"bcdefghijkab":"asdf"}}"#;
    let expected = TokensBuilder::new()
      .op(0)
      .string(1, "versions")
      .op(2) // {
      .string(1, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
      .op(2) // {
      .op(0) // }
      .op(0) // ,
      .string(1, "bcdefghijkab")
      .string(3, "asdf")
      .op(1) // }
      .op(0) // }
      .build();
    assert_tokens_eq(input, expected);
  }

  #[test]
  fn split_utf8_works() {
    let input = r#"{"versions":{"aaaaaaaaaaaaaaaaaaaaaaaaaaaaa":{},"bcdefghijkabc♥♥":{}}}"#;
    let builder = TokensBuilder::new();
    let expected = builder
      .op(0) // {
      .string(1, "versions")
      .op(2) // {
      .string(1, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
      .op(2) // {
      .op(0) // }
      .op(0) // ,
      .string(1, "bcdefghijkabc♥♥")
      .op(2) // {
      .op(0) // }
      .op(0) // }
      .op(0) // }
      .build();
    assert_tokens_eq(input, expected);
  }

  #[test]
  fn test_pluck_versions() {
    let input = r#"{"versions":{"aaaaaaaaaaaaaaaaaaaaaaaaaaaaa":{},"bcdefghijkabc♥♥":{}},"dist-tags":{"latest":"foo","bar":"baz"}}"#;
    let versions = pluck_versions(input).unwrap();
    assert_eq!(
      versions.versions,
      vec!["aaaaaaaaaaaaaaaaaaaaaaaaaaaaa", "bcdefghijkabc♥♥"]
    );
    assert_eq!(
      versions.dist_tags,
      vec![("latest", "foo"), ("bar", "baz")]
        .into_iter()
        .collect()
    );
  }

  #[test]
  fn test_pluck_packument_index() {
    let input = r#"{"name":"pkg","_deno.etag":"etag-1","dist-tags":{"latest":"1.1.0"},"versions":{"1.0.0":{"version":"1.0.0","dist":{"attestations":{"provenance":{"x":1}}}},"1.1.0":{"version":"1.1.0","_npmUser":{"trustedPublisher":{"x":1},"approver":{"name":"a"}}}},"time":{"created":"2024-01-01T00:00:00.000Z","modified":"2024-01-03T00:00:00.000Z","1.0.0":"2024-01-02T00:00:00.000Z","1.1.0":"2024-01-03T00:00:00.000Z"}}"#;
    let index = pluck_packument_index(input).unwrap();
    assert_eq!(index.name, Some("pkg"));
    assert_eq!(index.deno_etag, Some("etag-1"));
    assert_eq!(index.versions, vec!["1.0.0", "1.1.0"]);
    assert_eq!(
      index.dist_tags,
      vec![("latest", "1.1.0")].into_iter().collect()
    );
    assert_eq!(
      index.time,
      vec![
        ("created", "2024-01-01T00:00:00.000Z"),
        ("modified", "2024-01-03T00:00:00.000Z"),
        ("1.0.0", "2024-01-02T00:00:00.000Z"),
        ("1.1.0", "2024-01-03T00:00:00.000Z"),
      ]
      .into_iter()
      .collect()
    );
    assert_eq!(
      index.trust_evidence,
      vec![
        ("1.0.0", TrustEvidence::Provenance),
        ("1.1.0", TrustEvidence::StagedPublish),
      ]
      .into_iter()
      .collect()
    );

    let first_range = index.version_ranges[0];
    assert_eq!(
      &input[first_range.0 as usize..first_range.1 as usize],
      r#"{"version":"1.0.0","dist":{"attestations":{"provenance":{"x":1}}}}"#
    );
  }

  #[test]
  fn packument_index_ignores_nested_deno_etag() {
    let input = r#"{"name":"pkg","versions":{"1.0.0":{"version":"1.0.0","_deno.etag":"nested"}}}"#;
    let index = pluck_packument_index(input).unwrap();
    assert_eq!(index.name, Some("pkg"));
    assert_eq!(index.deno_etag, None);
    assert_eq!(index.versions, vec!["1.0.0"]);
  }

  #[test]
  fn packument_index_plucks_modified() {
    let input = r#"{"name":"pkg","dist-tags":{"latest":"1.0.0"},"versions":{"1.0.0":{"version":"1.0.0","modified":"nested"}},"modified":"2024-01-03T00:00:00.000Z"}"#;
    let index = pluck_packument_index(input).unwrap();
    assert_eq!(index.modified, Some("2024-01-03T00:00:00.000Z"));
  }

  #[test]
  fn packument_index_ignores_time_modified() {
    // the full packument only has `time.modified`, which is not the
    // top-level `modified` of the abbreviated install manifest
    let input = r#"{"name":"pkg","versions":{"1.0.0":{"version":"1.0.0"}},"time":{"modified":"2024-01-03T00:00:00.000Z","1.0.0":"2024-01-02T00:00:00.000Z"}}"#;
    let index = pluck_packument_index(input).unwrap();
    assert_eq!(index.modified, None);
    assert_eq!(index.time.len(), 2);
  }

  #[test]
  fn packument_index_plucks_deno_packument_format() {
    let input = r#"{"name":"pkg","versions":{"1.0.0":{"version":"1.0.0"}},"time":{},"_deno.packumentFormat":"full"}"#;
    let index = pluck_packument_index(input).unwrap();
    assert_eq!(index.deno_packument_format, Some("full"));
    assert_eq!(index.versions, vec!["1.0.0"]);
    assert!(index.time.is_empty());
  }

  #[test]
  fn packument_index_ignores_nested_deno_packument_format() {
    let input = r#"{"name":"pkg","versions":{"1.0.0":{"version":"1.0.0","_deno.packumentFormat":"full"}}}"#;
    let index = pluck_packument_index(input).unwrap();
    assert_eq!(index.deno_packument_format, None);
    assert_eq!(index.versions, vec!["1.0.0"]);
  }

  #[test]
  fn packument_index_distinguishes_keys_from_values() {
    let input = r#"{
          "name": "pkg",
          "description": "versions",
          "other": "time",
          "versions": {
            "1.0.0": {
              "version": "1.0.0",
              "description": "dist",
              "nested": "_npmUser",
              "dist": {
                "tarball": "provenance",
                "attestations": {"provenance": true}
              }
            }
          },
          "dist-tags": {
            "latest": "1.0.0",
            "label": "dist-tags"
          },
          "time": {
            "created": "2024-01-01T00:00:00.000Z",
            "1.0.0": "2024-01-02T00:00:00.000Z"
          }
        }"#;

    let index = pluck_packument_index(input).unwrap();
    assert_eq!(index.name, Some("pkg"));
    assert_eq!(index.versions, vec!["1.0.0"]);
    assert_eq!(
      index.dist_tags,
      vec![("latest", "1.0.0"), ("label", "dist-tags")]
        .into_iter()
        .collect()
    );
    assert_eq!(
      index.trust_evidence,
      vec![("1.0.0", TrustEvidence::Provenance)]
        .into_iter()
        .collect()
    );
  }

  #[test]
  fn packument_index_matches_serde_json_projection() {
    let input = r#"{
          "noise": {"versions": {"ignored": {}}},
          "name": "pkg",
          "dist-tags": {"latest": "2.0.0", "beta": "2.1.0-beta.0"},
          "versions": {
            "1.0.0": {
              "version": "1.0.0",
              "dist": {"attestations": {"provenance": true}},
              "nested": {"_npmUser": {"approver": true}}
            },
            "2.0.0": {
              "version": "2.0.0",
              "_npmUser": {"trustedPublisher": {"id": "pub"}},
              "dist": {"attestations": {"provenance": true}}
            },
            "2.1.0-beta.0": {
              "version": "2.1.0-beta.0",
              "_npmUser": {"approver": {"name": "approver"}}
            }
          },
          "time": {
            "created": "2024-01-01T00:00:00.000Z",
            "1.0.0": "2024-01-02T00:00:00.000Z",
            "2.0.0": "2024-01-03T00:00:00.000Z",
            "2.1.0-beta.0": "2024-01-04T00:00:00.000Z"
          }
        }"#;

    let index = pluck_packument_index(input).unwrap();
    let value: serde_json::Value = serde_json::from_str(input).unwrap();
    let object = value.as_object().unwrap();

    assert_eq!(index.name, object.get("name").and_then(|v| v.as_str()));

    let expected_versions = object["versions"]
      .as_object()
      .unwrap()
      .keys()
      .map(String::as_str)
      .collect::<Vec<_>>();
    assert_eq!(index.versions, expected_versions);

    for version in &index.versions {
      let range = index.version_ranges[index
        .versions
        .iter()
        .position(|candidate| candidate == version)
        .unwrap()];
      let range_json: serde_json::Value =
        serde_json::from_str(&input[range.0 as usize..range.1 as usize])
          .unwrap();
      assert_eq!(range_json, object["versions"][*version]);
    }

    let expected_dist_tags = object["dist-tags"]
      .as_object()
      .unwrap()
      .iter()
      .map(|(key, value)| (key.as_str(), value.as_str().unwrap()))
      .collect::<rustc_hash::FxHashMap<_, _>>();
    assert_eq!(index.dist_tags, expected_dist_tags);

    let expected_time = object["time"]
      .as_object()
      .unwrap()
      .iter()
      .map(|(key, value)| (key.as_str(), value.as_str().unwrap()))
      .collect::<rustc_hash::FxHashMap<_, _>>();
    assert_eq!(index.time, expected_time);

    assert_eq!(
      index.trust_evidence,
      vec![
        ("1.0.0", TrustEvidence::Provenance),
        ("2.0.0", TrustEvidence::TrustedPublisher),
        ("2.1.0-beta.0", TrustEvidence::StagedPublish),
      ]
      .into_iter()
      .collect()
    );
  }

  #[test]
  fn packument_index_handles_top_level_fields_in_any_order() {
    let input = r#"{
          "time": {
            "1.0.0": "2024-01-02T00:00:00.000Z",
            "created": "2024-01-01T00:00:00.000Z"
          },
          "metadata": {
            "versions": {"ignored": {}},
            "time": {"ignored": "2020-01-01T00:00:00.000Z"},
            "dist-tags": {"ignored": "0.0.0"}
          },
          "versions": {
            "1.0.0": {
              "version": "1.0.0",
              "files": [
                {"_npmUser": {"approver": true}},
                {"dist": {"attestations": {"provenance": true}}}
              ],
              "dist": {"attestations": {"provenance": true}}
            }
          },
          "name": "pkg",
          "dist-tags": {"latest": "1.0.0"}
        }"#;

    assert_packument_projection_matches_serde(input);
    let index = pluck_packument_index(input).unwrap();
    assert_eq!(
      index.trust_evidence,
      vec![("1.0.0", TrustEvidence::Provenance)]
        .into_iter()
        .collect()
    );
  }

  #[test]
  fn packument_index_ignores_trust_evidence_outside_direct_paths() {
    let input = r#"{
          "name": "pkg",
          "versions": {
            "1.0.0": {
              "version": "1.0.0",
              "nested": {
                "dist": {"attestations": {"provenance": true}},
                "_npmUser": {
                  "trustedPublisher": {"id": "publisher"},
                  "approver": {"name": "approver"}
                }
              }
            },
            "1.0.1": {
              "version": "1.0.1",
              "dist": {
                "nested": {"attestations": {"provenance": true}}
              },
              "_npmUser": {
                "nested": {
                  "trustedPublisher": {"id": "publisher"},
                  "approver": {"name": "approver"}
                }
              }
            }
          },
          "dist-tags": {"latest": "1.0.1"},
          "time": {
            "1.0.0": "2024-01-02T00:00:00.000Z",
            "1.0.1": "2024-01-03T00:00:00.000Z"
          }
        }"#;

    assert_packument_projection_matches_serde(input);
    let index = pluck_packument_index(input).unwrap();
    assert!(index.trust_evidence.is_empty());
  }

  #[test]
  fn packument_index_requires_provenance_for_trusted_publisher() {
    let input = r#"{
          "name": "pkg",
          "versions": {
            "1.0.0": {
              "version": "1.0.0",
              "_npmUser": {"trustedPublisher": {"id": "publisher"}}
            },
            "1.0.1": {
              "version": "1.0.1",
              "_npmUser": {"trustedPublisher": {"id": "publisher"}},
              "dist": {"attestations": {"provenance": true}}
            },
            "1.0.2": {
              "version": "1.0.2",
              "_npmUser": {"approver": {"name": "approver"}}
            }
          }
        }"#;

    let index = pluck_packument_index(input).unwrap();
    assert_eq!(
      index.trust_evidence,
      vec![
        ("1.0.1", TrustEvidence::TrustedPublisher),
        ("1.0.2", TrustEvidence::StagedPublish),
      ]
      .into_iter()
      .collect()
    );
  }

  #[test]
  fn generated_packuments_match_serde_json_projection() {
    for seed in 0..64 {
      let input = generated_packument(seed);
      assert_packument_projection_matches_serde(&input);

      let index = pluck_packument_index(&input).unwrap();
      let tokenized_index = pluck_packument_index_from_tokens(
        &input,
        Tokenizer::new(input.as_bytes())
          .unwrap()
          .tokenize()
          .unwrap(),
      )
      .unwrap();
      assert_eq!(index.name, tokenized_index.name);
      assert_eq!(index.deno_etag, tokenized_index.deno_etag);
      assert_eq!(index.versions, tokenized_index.versions);
      assert_eq!(index.version_ranges, tokenized_index.version_ranges);
      assert_eq!(index.dist_tags, tokenized_index.dist_tags);
      assert_eq!(index.time, tokenized_index.time);
      assert_eq!(index.trust_evidence, tokenized_index.trust_evidence);

      let expected_trust_evidence = index
        .versions
        .iter()
        .enumerate()
        .map(|(i, version)| {
          let evidence = match i % 3 {
            0 => TrustEvidence::Provenance,
            1 => TrustEvidence::TrustedPublisher,
            _ => TrustEvidence::StagedPublish,
          };
          (*version, evidence)
        })
        .collect::<rustc_hash::FxHashMap<_, _>>();
      assert_eq!(index.trust_evidence, expected_trust_evidence);
    }
  }

  #[test]
  fn escaped_quotes() {
    let input = r#"{"versions":{"aaa\"bbb":{}}}"#;
    let expected = TokensBuilder::new()
      .op(0)
      .string(1, "versions")
      .op(2)
      .string(1, r#"aaa\"bbb"#)
      .op(2)
      .op(0)
      .op(0)
      .op(0)
      .build();
    assert_tokens_eq(input, expected);
  }

  #[test]
  fn small_input() {
    let input = r#"{"foo":"bar"}"#;
    let expected = TokensBuilder::new()
      .op(0)
      .string(1, "foo")
      .string(3, "bar")
      .op(1)
      .build();
    assert_tokens_eq(input, expected);
  }

  #[test]
  fn invalid_input() {
    let input = r#"{"versions":{}}}"#;
    let _versions = pluck_versions(input);
  }

  #[test]
  fn unclosed_string() {
    let input = r#"{"versions:{}}"#;
    let error = pluck_versions(input).unwrap_err();
    assert_eq!(error, Error::UnclosedString);
  }

  #[test]
  fn unclosed_object() {
    let input = r#"{"versions":{"1.0.0":{}"#;
    let error = pluck_versions(input).unwrap_err();
    assert_eq!(error, Error::UnmatchedBrace(input.len()));

    let error = pluck_packument_index(input).unwrap_err();
    assert_eq!(error, Error::UnmatchedBrace(input.len()));
  }

  #[test]
  fn malformed_inputs_do_not_panic() {
    let inputs = [
      "",
      "{",
      "}",
      "[",
      "]",
      "{{{{",
      "}}}}",
      r#"{"versions":["1.0.0"]}"#,
      r#"{"versions":{"1.0.0":null}}"#,
      r#"{"versions":{"1.0.0":[]}}"#,
      r#"{"versions":{"1.0.0":{"version":"1.0.0"}"#,
      r#"{"dist-tags":{"latest":null},"versions":{}}"#,
      r#"{"time":{"1.0.0":null},"versions":{}}"#,
      r#"{"name":null,"versions":{}}"#,
      r#"{"versions":{"\"":{}},"dist-tags":{"latest":"\""}}"#,
    ];

    for input in inputs {
      let _ = pluck_versions(input);
      let _ = pluck_packument_index(input);
    }
  }

  #[test]
  fn false_positive_operator_candidates_do_not_panic() {
    let input = std::str::from_utf8(&[
      123, 34, 118, 101, 114, 115, 105, 111, 110, 115, 34, 58, 123, 34, 49, 46,
      48, 46, 48, 34, 58, 123, 34, 118, 101, 114, 115, 105, 111, 110, 34, 58,
      34, 49, 46, 48, 34, 34, 34, 34, 34, 34, 35, 34, 34, 34, 34, 105, 115,
      101, 34, 205, 132, 221, 137, 101, 114, 115, 105, 111, 110, 34, 34, 34,
      34, 34, 34, 34, 34, 34, 42, 34, 34, 34, 34, 34, 34, 34, 34, 34, 92, 0, 0,
      0, 34, 34, 34, 34, 34, 34, 92, 0, 0, 0, 34, 34, 34, 34, 34, 34, 34, 34,
      34, 34, 34, 34, 34, 34, 34, 34, 34, 34, 34, 34, 34, 34, 34, 48, 34, 58,
      34, 50, 48, 50, 52, 45, 48, 49, 45, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
      0, 0, 0, 0, 0, 115, 34, 58, 123, 34, 57, 46, 39, 57, 46, 57, 34, 58, 123,
      125, 125, 45, 34, 100, 105, 115, 116, 45, 116, 97, 46, 48, 34, 125,
    ])
    .unwrap();

    let _ = pluck_versions(input);
    let _ = pluck_packument_index(input);
  }
}
