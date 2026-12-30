// Copyright 2018-2026 the Deno authors. MIT license.

use deno_ast::ParsedSource;
use deno_error::JsErrorBox;
use oxc::serialize_oxc_to_buffer;

use crate::util::text_encoding::Utf16Map;

mod buffer;
mod oxc;
mod ts_estree;

pub fn serialize_ast_to_buffer(
  parsed_source: &ParsedSource,
  utf16_map: &Utf16Map,
) -> Result<Vec<u8>, JsErrorBox> {
  // TODO: We could support multiple languages here
  Ok(serialize_oxc_to_buffer(parsed_source, utf16_map))
}
