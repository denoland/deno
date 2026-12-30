// Copyright 2018-2026 the Deno authors. MIT license.

use std::collections::BTreeMap;
use std::collections::HashMap;

use deno_ast::MediaType;
use deno_ast::ParsedSource;
use deno_ast::oxc::ast::ast::Argument;
use deno_ast::oxc::ast::ast::AssignmentOperator;
use deno_ast::oxc::ast::ast::CallExpression;
use deno_ast::oxc::ast::ast::Expression;
use deno_ast::oxc::ast::ast::MemberExpression;
use deno_ast::oxc::ast::ast::Statement;
use deno_error::JsErrorBox;
use url::Url;

use super::ModuleExportAnalyzer;
use crate::cache::ParsedSourceCacheRc;

pub struct DenoAstModuleExportAnalyzer {
  #[allow(dead_code, reason = "parsed sources can no longer be cached")]
  parsed_source_cache: ParsedSourceCacheRc,
}

impl DenoAstModuleExportAnalyzer {
  pub fn new(parsed_source_cache: ParsedSourceCacheRc) -> Self {
    Self {
      parsed_source_cache,
    }
  }
}

#[allow(
  clippy::disallowed_types,
  reason = "source text is always stored as Arc<str>"
)]
type ArcStr = std::sync::Arc<str>;

impl ModuleExportAnalyzer for DenoAstModuleExportAnalyzer {
  fn parse_module(
    &self,
    specifier: Url,
    media_type: MediaType,
    source: ArcStr,
  ) -> Result<Box<dyn super::ModuleForExportAnalysis>, JsErrorBox> {
    // The oxc based ParsedSource borrows from an arena allocator, so it
    // can't be returned. Instead, eagerly compute all the analysis
    // results while the allocator is alive.
    let allocator = deno_ast::oxc::allocator::Allocator::default();
    let parsed_source = deno_ast::parse_program(
      &allocator,
      deno_ast::ParseParams {
        specifier,
        text: source,
        media_type,
        capture_tokens: true,
        scope_analysis: false,
        maybe_source_type: None,
      },
    )
    .map_err(JsErrorBox::from_err)?;
    Ok(Box::new(AnalyzedModule::new(&parsed_source)))
  }
}

struct AnalyzedModule {
  specifier: Url,
  is_script: bool,
  cjs: super::ModuleExportsAndReExports,
  es_runtime: super::ModuleExportsAndReExports,
  member_export_props: BTreeMap<String, Vec<String>>,
}

impl AnalyzedModule {
  fn new(parsed_source: &ParsedSource<'_>) -> Self {
    Self {
      specifier: parsed_source.specifier().clone(),
      is_script: parsed_source.compute_is_script(),
      cjs: analyze_cjs(parsed_source),
      es_runtime: analyze_es_runtime_exports(parsed_source),
      member_export_props: analyze_member_export_props(parsed_source),
    }
  }
}

impl super::ModuleForExportAnalysis for AnalyzedModule {
  fn specifier(&self) -> &Url {
    &self.specifier
  }

  fn compute_is_script(&self) -> bool {
    self.is_script
  }

  fn analyze_cjs(&self) -> super::ModuleExportsAndReExports {
    self.cjs.clone()
  }

  fn analyze_es_runtime_exports(&self) -> super::ModuleExportsAndReExports {
    self.es_runtime.clone()
  }

  fn analyze_member_export_props(&self) -> BTreeMap<String, Vec<String>> {
    self.member_export_props.clone()
  }
}

fn analyze_cjs(ps: &ParsedSource<'_>) -> super::ModuleExportsAndReExports {
  let analysis = ps.analyze_cjs();
  let exports = analysis.exports;
  let reexports = analysis.reexports;
  let mut member_reexports = Vec::new();

  // Fallback for the shape `module.exports = require("./inner").MEMBER;`
  // (e.g. graphql-tag@2's main entry). deno_ast's CJS analyzer
  // recognizes the bare-call form but not the member-access form, so
  // it surfaces no exports here. Detect this top-level pattern and
  // record it as a member-scoped re-export. The recursive analyzer
  // then narrows the inner module's exports to those statically
  // attached to MEMBER, so unrelated names from the inner module
  // are not advertised by the wrapper.
  if exports.is_empty()
    && reexports.is_empty()
    && let Some((specifier, member)) = find_module_exports_require_member(ps)
  {
    member_reexports.push(super::MemberReExport { specifier, member });
  }

  super::ModuleExportsAndReExports {
    exports,
    reexports,
    member_reexports,
  }
}

fn analyze_es_runtime_exports(
  ps: &ParsedSource<'_>,
) -> super::ModuleExportsAndReExports {
  let analysis = ps.analyze_es_runtime_exports();
  super::ModuleExportsAndReExports {
    exports: analysis.exports,
    reexports: analysis.reexports,
    member_reexports: Vec::new(),
  }
}

fn analyze_member_export_props(
  ps: &ParsedSource<'_>,
) -> BTreeMap<String, Vec<String>> {
  // Single walk of top-level statements: collect
  //   `exports.MEMBER = IDENT`  →  exports_aliases[MEMBER] = IDENT
  //   `IDENT.X = …`             →  ident_props[IDENT] += [X]
  // then compose into `MEMBER → sorted/deduped [X]`. Only members
  // whose IDENT also has at least one property assignment are kept,
  // since the caller's narrowing semantics are "advertise exactly the
  // names statically attached to MEMBER".
  let mut exports_aliases: Vec<(String, String)> = Vec::new();
  let mut ident_props: HashMap<String, Vec<String>> = HashMap::new();
  for stmt in &ps.program().body {
    if let Some((member, ident)) = match_exports_member_to_ident(stmt) {
      exports_aliases.push((member, ident));
    } else if let Some((ident, prop)) = match_identifier_property(stmt) {
      ident_props.entry(ident).or_default().push(prop);
    }
  }

  let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
  for (member, ident) in exports_aliases {
    let Some(props) = ident_props.get(&ident) else {
      continue;
    };
    let mut props = props.clone();
    props.sort();
    props.dedup();
    out.insert(member, props);
  }
  out
}

fn find_module_exports_require_member(
  ps: &ParsedSource<'_>,
) -> Option<(String, String)> {
  ps.program()
    .body
    .iter()
    .find_map(match_module_exports_require_member)
}

/// Gets the `a = b` assignment expression of an expression statement
/// returning the assignment target as a member expression.
fn stmt_member_assign<'a, 'b>(
  stmt: &'b Statement<'a>,
) -> Option<(&'b MemberExpression<'a>, &'b Expression<'a>)> {
  let Statement::ExpressionStatement(e) = stmt else {
    return None;
  };
  let Expression::AssignmentExpression(assign) = &e.expression else {
    return None;
  };
  if assign.operator != AssignmentOperator::Assign {
    return None;
  }
  let member = assign.left.as_member_expression()?;
  Some((member, &assign.right))
}

/// Gets the property name of a member expression where the property is
/// an identifier or a computed string literal (`a.b` or `a["b"]`).
fn member_prop_name(m: &MemberExpression<'_>) -> Option<String> {
  match m {
    MemberExpression::StaticMemberExpression(s) => {
      Some(s.property.name.to_string())
    }
    MemberExpression::ComputedMemberExpression(c) => match &c.expression {
      Expression::StringLiteral(s) => s.value.as_str().map(|s| s.to_string()),
      _ => None,
    },
    MemberExpression::PrivateFieldExpression(_) => None,
  }
}

fn match_module_exports_require_member(
  stmt: &Statement<'_>,
) -> Option<(String, String)> {
  let (target_member, right) = stmt_member_assign(stmt)?;
  if !is_module_exports_member(target_member) {
    return None;
  }
  // RHS shape: exactly one `.MEMBER` member access wrapping a
  // `require("…")` call. Narrower than the previous walk (which
  // accepted nested member accesses) because the narrowing in
  // `analyze_member_export_props` only resolves a single hop.
  let outer_member = right.as_member_expression()?;
  let member_name = member_prop_name(outer_member)?;
  let Expression::CallExpression(call) = outer_member.object() else {
    return None;
  };
  let spec = call_expr_require_spec(call)?;
  Some((spec, member_name))
}

/// Match `exports.MEMBER = IDENT` (or `module.exports.MEMBER = IDENT`)
/// and return `(MEMBER, IDENT)`.
fn match_exports_member_to_ident(
  stmt: &Statement<'_>,
) -> Option<(String, String)> {
  let (target_member, right) = stmt_member_assign(stmt)?;
  let member_name = exports_member_name(target_member)?;
  let Expression::Identifier(ident) = right else {
    return None;
  };
  Some((member_name, ident.name.to_string()))
}

/// Match `IDENT.X = …` and return `(IDENT, X)`.
fn match_identifier_property(stmt: &Statement<'_>) -> Option<(String, String)> {
  let (m, _) = stmt_member_assign(stmt)?;
  let Expression::Identifier(obj_ident) = m.object() else {
    return None;
  };
  let prop = member_prop_name(m)?;
  Some((obj_ident.name.to_string(), prop))
}

/// If `m` is `exports.NAME` or `module.exports.NAME`, return `NAME`.
fn exports_member_name(m: &MemberExpression<'_>) -> Option<String> {
  let prop = member_prop_name(m)?;
  let obj_is_exports = match m.object() {
    Expression::Identifier(i) => i.name == "exports",
    expr => expr
      .as_member_expression()
      .map(is_module_exports_member)
      .unwrap_or(false),
  };
  if obj_is_exports { Some(prop) } else { None }
}

fn is_module_exports_member(m: &MemberExpression<'_>) -> bool {
  let Expression::Identifier(obj_ident) = m.object() else {
    return false;
  };
  if obj_ident.name != "module" {
    return false;
  }
  member_prop_name(m).as_deref() == Some("exports")
}

fn call_expr_require_spec(call: &CallExpression<'_>) -> Option<String> {
  let Expression::Identifier(ident) = &call.callee else {
    return None;
  };
  if ident.name != "require" {
    return None;
  }
  let arg = call.arguments.first()?;
  if matches!(arg, Argument::SpreadElement(_)) {
    return None;
  }
  match arg.as_expression()? {
    Expression::StringLiteral(s) => s.value.as_str().map(|s| s.to_string()),
    _ => None,
  }
}
