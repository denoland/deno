// Copyright 2018-2026 the Deno authors. MIT license.

use deno_ast::ParsedSource;
use deno_error::JsErrorBox;

use crate::util::text_encoding::Utf16Map;

/// The JS lint plugin AST serializer was written against swc's AST and has
/// not been ported to oxc yet, so lint plugins are not supported at the
/// moment.
///
/// TODO(oxc): port the serializer to oxc.
pub fn serialize_ast_to_buffer(
  _parsed_source: &ParsedSource,
  _utf16_map: &Utf16Map,
) -> Result<Vec<u8>, JsErrorBox> {
  Err(JsErrorBox::generic(
    "Lint plugins are not supported in this build (the plugin AST serializer has not been ported to oxc).",
  ))
}
