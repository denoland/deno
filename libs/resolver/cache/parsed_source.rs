// Copyright 2018-2026 the Deno authors. MIT license.

use deno_ast::ParsedSource;
use deno_ast::oxc::allocator::Allocator;
use deno_graph::ast::CapturingEsParser;
use deno_graph::ast::DefaultEsParser;
use deno_graph::ast::EsParser;
use deno_media_type::MediaType;
use url::Url;

/// Lazily parses JS/TS sources from a `deno_graph::ModuleGraph` given
/// a `ParsedSourceCache`.
#[derive(Clone, Copy)]
pub struct LazyGraphSourceParser<'a> {
  cache: &'a ParsedSourceCache,
  graph: &'a deno_graph::ModuleGraph,
}

impl<'a> LazyGraphSourceParser<'a> {
  pub fn new(
    cache: &'a ParsedSourceCache,
    graph: &'a deno_graph::ModuleGraph,
  ) -> Self {
    Self { cache, graph }
  }

  #[allow(
    clippy::result_large_err,
    reason = "ParseDiagnostic is intentionally large"
  )]
  pub fn get_or_parse_source<'b>(
    &self,
    allocator: &'b Allocator,
    module_specifier: &Url,
  ) -> Result<Option<ParsedSource<'b>>, deno_ast::ParseDiagnostic> {
    let Some(deno_graph::Module::Js(module)) = self.graph.get(module_specifier)
    else {
      return Ok(None);
    };
    self
      .cache
      .get_parsed_source_from_js_module(allocator, module)
      .map(Some)
  }
}

#[allow(
  clippy::disallowed_types,
  reason = "source text is always stored as Arc<str>"
)]
type ArcStr = std::sync::Arc<str>;

#[allow(clippy::disallowed_types, reason = "definition")]
pub type ParsedSourceCacheRc = deno_maybe_sync::MaybeArc<ParsedSourceCache>;

/// With the oxc based deno_ast, a `ParsedSource` borrows from an arena
/// allocator, so parsed sources can no longer be stored across calls.
/// This type is kept as the single entry point for parsing modules, but
/// it always parses into the provided allocator.
#[derive(Debug, Default)]
pub struct ParsedSourceCache {
  _private: (),
}

impl ParsedSourceCache {
  #[allow(
    clippy::result_large_err,
    reason = "ParseDiagnostic is intentionally large"
  )]
  pub fn get_parsed_source_from_js_module<'a>(
    &self,
    allocator: &'a Allocator,
    module: &deno_graph::JsModule,
  ) -> Result<ParsedSource<'a>, deno_ast::ParseDiagnostic> {
    self.get_matching_parsed_source(
      allocator,
      &module.specifier,
      module.media_type,
      module.source.text.clone(),
    )
  }

  #[allow(
    clippy::result_large_err,
    reason = "ParseDiagnostic is intentionally large"
  )]
  pub fn get_matching_parsed_source<'a>(
    &self,
    allocator: &'a Allocator,
    specifier: &Url,
    media_type: MediaType,
    source: ArcStr,
  ) -> Result<ParsedSource<'a>, deno_ast::ParseDiagnostic> {
    DefaultEsParser.parse_program(
      allocator,
      deno_graph::ast::ParseOptions {
        specifier,
        source,
        media_type,
        scope_analysis: false,
      },
    )
  }

  #[allow(
    clippy::result_large_err,
    clippy::disallowed_types,
    reason = "ParseDiagnostic is intentionally large, ArcStr type alias"
  )]
  pub fn remove_or_parse_module<'a>(
    &self,
    allocator: &'a Allocator,
    specifier: &Url,
    media_type: MediaType,
    source: ArcStr,
  ) -> Result<ParsedSource<'a>, deno_ast::ParseDiagnostic> {
    self.get_matching_parsed_source(allocator, specifier, media_type, source)
  }

  /// Frees the parsed source from memory (no-op).
  pub fn free(&self, _specifier: &Url) {}

  /// Frees all parsed sources from memory (no-op).
  pub fn free_all(&self) {}

  /// Creates a parser for use with deno_graph.
  pub fn as_capturing_parser(&self) -> CapturingEsParser<'_> {
    CapturingEsParser::new(None)
  }

  #[allow(
    clippy::len_without_is_empty,
    reason = "is_empty is not needed for this type"
  )]
  pub fn len(&self) -> usize {
    0
  }
}
