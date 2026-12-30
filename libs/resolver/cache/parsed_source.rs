// Copyright 2018-2026 the Deno authors. MIT license.

use std::collections::HashMap;

use deno_ast::OwnedParsedSource;
use deno_ast::ParsedSource;
use deno_ast::oxc::allocator::Allocator;
use deno_graph::analysis::ModuleInfo;
use deno_graph::ast::CapturingEsParser;
use deno_graph::ast::DefaultEsParser;
use deno_graph::ast::EsParser;
use deno_graph::ast::ParserModuleAnalyzer;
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

/// Stores parsed sources so that a module that was parsed for module
/// analysis while building the graph doesn't need to be parsed again
/// in order to be transpiled.
///
/// With the oxc based deno_ast, a `ParsedSource` borrows from an arena
/// allocator, so this stores `OwnedParsedSource`s, which own their allocator.
/// Those can't be cloned, so a stored parsed source can only be taken out of
/// the cache (see `remove_or_parse_module`). Other methods always parse into
/// the provided allocator.
#[derive(Debug, Default)]
pub struct ParsedSourceCache {
  sources: parking_lot::Mutex<HashMap<Url, OwnedParsedSource>>,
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

  /// Parses the module, analyzes it, then stores the parsed source in
  /// the cache so it can be reused for transpiling.
  #[allow(
    clippy::result_large_err,
    reason = "ParseDiagnostic is intentionally large"
  )]
  pub fn parse_and_analyze_module(
    &self,
    specifier: &Url,
    media_type: MediaType,
    source: ArcStr,
  ) -> Result<ModuleInfo, deno_ast::ParseDiagnostic> {
    let parsed_source = parse_owned(specifier, media_type, source)?;
    let module_info =
      parsed_source.with_parsed_source(ParserModuleAnalyzer::module_info);
    self.sources.lock().insert(specifier.clone(), parsed_source);
    Ok(module_info)
  }

  /// Takes the parsed source out of the cache if it matches the provided
  /// source, or otherwise parses it.
  #[allow(
    clippy::result_large_err,
    clippy::disallowed_types,
    reason = "ParseDiagnostic is intentionally large, ArcStr type alias"
  )]
  pub fn remove_or_parse_module(
    &self,
    specifier: &Url,
    media_type: MediaType,
    source: ArcStr,
  ) -> Result<OwnedParsedSource, deno_ast::ParseDiagnostic> {
    let maybe_parsed_source = self.sources.lock().remove(specifier);
    if let Some(parsed_source) = maybe_parsed_source
      && parsed_source.media_type() == media_type
      && parsed_source.text().as_ref() == source.as_ref()
    {
      // note: message used tests
      log::debug!("Removed parsed source: {}", specifier);
      return Ok(parsed_source);
    }
    parse_owned(specifier, media_type, source)
  }

  /// Frees the parsed source from memory.
  pub fn free(&self, specifier: &Url) {
    self.sources.lock().remove(specifier);
  }

  /// Frees all parsed sources from memory.
  pub fn free_all(&self) {
    self.sources.lock().clear();
  }

  /// Creates a parser for use with deno_graph.
  pub fn as_capturing_parser(&self) -> CapturingEsParser<'_> {
    CapturingEsParser::new(None)
  }

  #[allow(
    clippy::len_without_is_empty,
    reason = "is_empty is not needed for this type"
  )]
  pub fn len(&self) -> usize {
    self.sources.lock().len()
  }
}

#[allow(
  clippy::result_large_err,
  reason = "ParseDiagnostic is intentionally large"
)]
fn parse_owned(
  specifier: &Url,
  media_type: MediaType,
  source: ArcStr,
) -> Result<OwnedParsedSource, deno_ast::ParseDiagnostic> {
  // keep in sync with DefaultEsParser
  OwnedParsedSource::parse_program(deno_ast::ParseParams {
    specifier: specifier.clone(),
    text: source,
    media_type,
    capture_tokens: false,
    scope_analysis: false,
    maybe_source_type: None,
  })
}
