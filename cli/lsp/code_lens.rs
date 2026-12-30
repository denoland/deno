// Copyright 2018-2026 the Deno authors. MIT license.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use deno_ast::SourceTextInfo;
use deno_ast::oxc::ast::ast;
use deno_ast::oxc::ast_visit::Visit;
use deno_ast::oxc::span::Span;
use deno_core::ModuleSpecifier;
use deno_core::error::AnyError;
use deno_core::serde::Deserialize;
use deno_core::serde::Serialize;
use deno_core::serde_json;
use deno_core::serde_json::json;
use lazy_regex::lazy_regex;
use lsp_types::Uri;
use once_cell::sync::Lazy;
use regex::Regex;
use tokio_util::sync::CancellationToken;
use tower_lsp::jsonrpc::Error as LspError;
use tower_lsp::jsonrpc::Result as LspResult;
use tower_lsp::lsp_types as lsp;

use super::analysis::source_range_to_lsp_range;
use super::config::CodeLensSettings;
use super::language_server;
use super::testing::collectors::arg_expr;
use super::testing::collectors::get_callee_prop_chain;
use super::testing::collectors::ident_key_name;
use super::testing::collectors::is_key_value_prop;
use super::testing::collectors::parse_test_context_param;
use super::testing::collectors::string_lit_lossy;
use super::testing::collectors::tpl_single_quasi_raw;
use super::text::LineIndex;
use super::tsc;
use super::tsc::NavigationTree;

static ABSTRACT_MODIFIER: Lazy<Regex> = lazy_regex!(r"\babstract\b");

static EXPORT_MODIFIER: Lazy<Regex> = lazy_regex!(r"\bexport\b");

#[derive(Debug, Copy, Clone, Eq, PartialEq, Deserialize, Serialize)]
pub enum CodeLensSource {
  #[serde(rename = "implementations")]
  Implementations,
  #[serde(rename = "references")]
  References,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeLensData {
  pub source: CodeLensSource,
  pub uri: Uri,
}

/// The body of a test or test step registration call, i.e. the function passed
/// to `Deno.test(...)`, `t.step(...)`, `describe(...)`, `it(...)`, etc.
enum TestFnBody<'b, 'a> {
  Arrow(&'b ast::ArrowFunctionExpression<'a>),
  Fn(&'b ast::Function<'a>),
}

/// Extract the name of a test or test step from its registration call, mirroring
/// the static collector in [`super::testing::collectors`]. Only string and
/// single-quasi template literal names (and named function expressions) are
/// resolvable statically.
fn find_test_name(node: &ast::CallExpression) -> Option<String> {
  match arg_expr(node.arguments.first())? {
    ast::Expression::ObjectExpression(obj_lit) => {
      for prop in &obj_lit.properties {
        if let ast::ObjectPropertyKind::ObjectProperty(prop) = prop
          && is_key_value_prop(prop)
          && ident_key_name(&prop.key) == Some("name")
        {
          match &prop.value {
            ast::Expression::StringLiteral(lit_str) => {
              return Some(string_lit_lossy(lit_str));
            }
            ast::Expression::TemplateLiteral(tpl) => {
              if let Some(name) = tpl_single_quasi_raw(tpl) {
                return Some(name);
              }
            }
            _ => {}
          }
        }
      }
      None
    }
    ast::Expression::FunctionExpression(fn_expr) => {
      fn_expr.id.as_ref().map(|ident| ident.name.to_string())
    }
    ast::Expression::StringLiteral(lit_str) => Some(string_lit_lossy(lit_str)),
    ast::Expression::TemplateLiteral(tpl) => tpl_single_quasi_raw(tpl),
    _ => None,
  }
}

/// Locate the test function body of a test or test step registration call so it
/// can be searched for nested steps.
fn find_test_fn_body<'b, 'a>(
  node: &'b ast::CallExpression<'a>,
) -> Option<TestFnBody<'b, 'a>> {
  match arg_expr(node.arguments.first()) {
    Some(ast::Expression::ObjectExpression(obj_lit)) => {
      for prop in &obj_lit.properties {
        let prop = match prop {
          ast::ObjectPropertyKind::ObjectProperty(prop) => prop,
          ast::ObjectPropertyKind::MethodProperty(method) => {
            if method.kind == ast::ObjectMethodKind::Method
              && ident_key_name(&method.key) == Some("fn")
            {
              return Some(TestFnBody::Fn(&method.value));
            }
            continue;
          }
          ast::ObjectPropertyKind::SpreadProperty(_) => continue,
        };
        if prop.shorthand {
          continue;
        }
        if ident_key_name(&prop.key) != Some("fn") {
          continue;
        }
        match &prop.value {
          ast::Expression::ArrowFunctionExpression(arrow_expr) => {
            return Some(TestFnBody::Arrow(arrow_expr));
          }
          ast::Expression::FunctionExpression(fn_expr) => {
            return Some(TestFnBody::Fn(fn_expr));
          }
          _ => {}
        }
      }
      None
    }
    Some(ast::Expression::FunctionExpression(fn_expr)) => {
      Some(TestFnBody::Fn(fn_expr))
    }
    Some(ast::Expression::ArrowFunctionExpression(arrow_expr)) => {
      Some(TestFnBody::Arrow(arrow_expr))
    }
    _ => match arg_expr(node.arguments.get(1)) {
      Some(ast::Expression::FunctionExpression(fn_expr)) => {
        Some(TestFnBody::Fn(fn_expr))
      }
      Some(ast::Expression::ArrowFunctionExpression(arrow_expr)) => {
        Some(TestFnBody::Arrow(arrow_expr))
      }
      _ => None,
    },
  }
}

/// Push the "Run Test" and "Debug" code lenses for a test or test step. For a
/// test step, `name` is the name of the enclosing top-level test (the only
/// granularity `deno test --filter` supports), so debugging a step runs its
/// parent test under the inspector.
fn add_test_code_lenses(
  code_lenses: &mut Vec<lsp::CodeLens>,
  specifier: &ModuleSpecifier,
  text_info: &SourceTextInfo,
  name: &str,
  range: &Span,
) {
  let range = source_range_to_lsp_range(range, text_info);
  for (title, inspect) in [("▶\u{fe0e} Run Test", false), ("Debug", true)] {
    code_lenses.push(lsp::CodeLens {
      range,
      command: Some(lsp::Command {
        title: title.to_string(),
        command: "deno.client.test".to_string(),
        arguments: Some(vec![
          json!(specifier),
          json!(name),
          json!({ "inspect": inspect }),
        ]),
      }),
      data: None,
    });
  }
}

/// Walk a test function body and emit a "Run Test"/"Debug" code lens for each
/// test step (`t.step(...)`, destructured `step(...)`, or BDD `it(...)`) found
/// in it. Every step's lens filters by `root_name` — the enclosing top-level
/// test — so it runs the same test the gutter "play" button does, but with the
/// option to attach the debugger.
fn collect_step_code_lenses(
  code_lenses: &mut Vec<lsp::CodeLens>,
  specifier: &ModuleSpecifier,
  text_info: &SourceTextInfo,
  root_name: &str,
  body: TestFnBody,
  is_describe: bool,
) {
  let param = match &body {
    TestFnBody::Arrow(arrow_expr) => {
      arrow_expr.params.items.first().map(|p| &p.pattern)
    }
    TestFnBody::Fn(function) => {
      function.params.items.first().map(|param| &param.pattern)
    }
  };
  let (maybe_test_context, maybe_step_var) = if is_describe {
    (None, None)
  } else {
    match parse_test_context_param(param) {
      Some(r) => r,
      None => return,
    }
  };
  let mut vars = HashSet::new();
  if let Some(var) = maybe_step_var {
    vars.insert(var);
  }
  let mut collector = DenoTestStepCollector {
    code_lenses,
    specifier,
    text_info,
    root_name,
    maybe_test_context,
    vars,
    is_describe,
  };
  match body {
    TestFnBody::Arrow(arrow_expr) => {
      collector.visit_arrow_function_body(&arrow_expr.body)
    }
    TestFnBody::Fn(function) => {
      if let Some(body) = &function.body {
        collector.visit_function_body(body)
      }
    }
  }
}

struct DenoTestCollector {
  code_lenses: Vec<lsp::CodeLens>,
  text_info: SourceTextInfo,
  specifier: ModuleSpecifier,
  test_vars: HashSet<String>,
}

impl DenoTestCollector {
  pub fn new(specifier: ModuleSpecifier, text_info: SourceTextInfo) -> Self {
    Self {
      code_lenses: Vec::new(),
      text_info,
      specifier,
      test_vars: HashSet::new(),
    }
  }

  fn check_call_expr(
    &mut self,
    node: &ast::CallExpression,
    range: &Span,
    is_describe: bool,
  ) {
    let Some(name) = find_test_name(node) else {
      return;
    };
    add_test_code_lenses(
      &mut self.code_lenses,
      &self.specifier,
      &self.text_info,
      &name,
      range,
    );
    if let Some(body) = find_test_fn_body(node) {
      collect_step_code_lenses(
        &mut self.code_lenses,
        &self.specifier,
        &self.text_info,
        &name,
        body,
        is_describe,
      );
    }
  }

  /// Move out the code lenses from the collector.
  fn take(self) -> Vec<lsp::CodeLens> {
    self.code_lenses
  }
}

impl<'a> Visit<'a> for DenoTestCollector {
  // note: like the swc implementation, this does not visit the children
  // of call expressions or variable declarations
  fn visit_call_expression(&mut self, node: &ast::CallExpression<'a>) {
    let Some((prop_chain, rightmost_symbol_range)) =
      get_callee_prop_chain::<3>(&node.callee)
    else {
      return;
    };
    let is_describe = match prop_chain {
      ["", "Deno", "test"] | ["Deno", "test", "ignore" | "only"] => false,
      ["", "", "describe"] | ["", "describe", "ignore" | "only" | "skip"] => {
        true
      }
      ["", "", s] if self.test_vars.contains(s) => false,
      _ => return,
    };
    self.check_call_expr(node, &rightmost_symbol_range, is_describe);
  }

  fn visit_variable_declaration(
    &mut self,
    node: &ast::VariableDeclaration<'a>,
  ) {
    for decl in &node.declarations {
      if let Some(init) = &decl.init {
        match init {
          // Identify destructured assignments of `test` from `Deno`
          ast::Expression::Identifier(ident) => {
            if ident.name == "Deno"
              && let ast::BindingPattern::ObjectPattern(object_pat) = &decl.id
            {
              for prop in &object_pat.properties {
                if prop.shorthand {
                  if ident_key_name(&prop.key) == Some("test") {
                    self.test_vars.insert("test".to_string());
                  }
                } else if ident_key_name(&prop.key) == Some("test")
                  && let ast::BindingPattern::BindingIdentifier(value_ident) =
                    &prop.value
                {
                  self.test_vars.insert(value_ident.name.to_string());
                }
              }
            }
          }
          // Identify variable assignments where the init is `Deno.test`
          ast::Expression::StaticMemberExpression(member_expr) => {
            if let ast::Expression::Identifier(obj_ident) = &member_expr.object
              && obj_ident.name == "Deno"
              && member_expr.property.name == "test"
              && let ast::BindingPattern::BindingIdentifier(binding_ident) =
                &decl.id
            {
              self.test_vars.insert(binding_ident.name.to_string());
            }
          }
          _ => (),
        }
      }
    }
  }
}

/// Walks a test function body emitting code lenses for each test step. Mirrors
/// the step-detection logic of `super::testing::collectors`'s
/// `TestStepCollector`, but instead of building a test hierarchy it pushes a
/// "Run Test"/"Debug" code lens for each step (filtering by the enclosing
/// top-level test `root_name`).
struct DenoTestStepCollector<'b> {
  code_lenses: &'b mut Vec<lsp::CodeLens>,
  specifier: &'b ModuleSpecifier,
  text_info: &'b SourceTextInfo,
  root_name: &'b str,
  maybe_test_context: Option<String>,
  vars: HashSet<String>,
  is_describe: bool,
}

impl<'a> Visit<'a> for DenoTestStepCollector<'_> {
  // note: like the swc implementation, this does not visit the children
  // of call expressions or variable declarations
  fn visit_call_expression(&mut self, node: &ast::CallExpression<'a>) {
    let Some((prop_chain, rightmost_symbol_range)) =
      get_callee_prop_chain::<2>(&node.callee)
    else {
      return;
    };
    // Only test steps are matched here: BDD `it(...)` inside a `describe`, a
    // `t.step(...)` call on the test context, or a destructured `step(...)`.
    match (
      self.is_describe,
      self.maybe_test_context.as_deref(),
      prop_chain,
    ) {
      (true, _, ["", "it"] | ["it", "ignore" | "only" | "skip"]) => {}
      (false, Some(c), [s, "step"]) if s == c => {}
      (false, _, ["", s]) if self.vars.contains(s) => {}
      _ => return,
    };
    add_test_code_lenses(
      self.code_lenses,
      self.specifier,
      self.text_info,
      self.root_name,
      &rightmost_symbol_range,
    );
    // A step body can itself contain nested steps (`t.step(...)` within a
    // `t.step(...)`), so descend into it as a `Deno.test`-style step body.
    if let Some(body) = find_test_fn_body(node) {
      collect_step_code_lenses(
        self.code_lenses,
        self.specifier,
        self.text_info,
        self.root_name,
        body,
        false,
      );
    }
  }

  fn visit_variable_declaration(
    &mut self,
    node: &ast::VariableDeclaration<'a>,
  ) {
    let Some(test_context) = &self.maybe_test_context else {
      return;
    };
    for decl in &node.declarations {
      let Some(init) = &decl.init else {
        continue;
      };
      match init {
        // Identify destructured assignments of `step` from the test context.
        ast::Expression::Identifier(ident) => {
          if ident.name != test_context.as_str() {
            continue;
          }
          let ast::BindingPattern::ObjectPattern(object_pat) = &decl.id else {
            continue;
          };
          for prop in &object_pat.properties {
            if prop.shorthand {
              if ident_key_name(&prop.key) == Some("step") {
                self.vars.insert("step".to_string());
              }
            } else if ident_key_name(&prop.key) == Some("step")
              && let ast::BindingPattern::BindingIdentifier(value_ident) =
                &prop.value
            {
              self.vars.insert(value_ident.name.to_string());
            }
          }
        }
        // Identify variable assignments where the init is test context `.step`.
        ast::Expression::StaticMemberExpression(member_expr) => {
          let ast::Expression::Identifier(obj_ident) = &member_expr.object
          else {
            continue;
          };
          if obj_ident.name != test_context.as_str() {
            continue;
          }
          if member_expr.property.name == "step"
            && let ast::BindingPattern::BindingIdentifier(binding_ident) =
              &decl.id
          {
            self.vars.insert(binding_ident.name.to_string());
          }
        }
        _ => (),
      }
    }
  }
}

async fn resolve_implementation_code_lens(
  code_lens: lsp::CodeLens,
  data: CodeLensData,
  language_server: &language_server::Inner,
  token: &CancellationToken,
) -> LspResult<lsp::CodeLens> {
  let locations = language_server
    .goto_implementation(
      lsp::request::GotoImplementationParams {
        text_document_position_params: lsp::TextDocumentPositionParams {
          text_document: lsp::TextDocumentIdentifier {
            uri: data.uri.clone(),
          },
          position: code_lens.range.start,
        },
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
      },
      token,
    )
    .await?
    .map(|r| match r {
      lsp::GotoDefinitionResponse::Scalar(location) => vec![location],
      lsp::GotoDefinitionResponse::Array(locations) => locations,
      lsp::GotoDefinitionResponse::Link(links) => links
        .into_iter()
        .map(|l| lsp::Location {
          uri: l.target_uri,
          range: l.target_selection_range,
        })
        .collect(),
    })
    .unwrap_or(Vec::new());
  let title = if locations.len() == 1 {
    "1 implementation".to_string()
  } else {
    format!("{} implementations", locations.len())
  };
  let command = if locations.is_empty() {
    lsp::Command {
      title,
      command: String::new(),
      arguments: None,
    }
  } else {
    lsp::Command {
      title,
      command: "deno.client.showReferences".to_string(),
      arguments: Some(vec![
        json!(data.uri),
        json!(code_lens.range.start),
        json!(locations),
      ]),
    }
  };
  Ok(lsp::CodeLens {
    range: code_lens.range,
    command: Some(command),
    data: None,
  })
}

async fn resolve_references_code_lens(
  code_lens: lsp::CodeLens,
  data: CodeLensData,
  language_server: &language_server::Inner,
  token: &CancellationToken,
) -> LspResult<lsp::CodeLens> {
  let locations = language_server
    .references(
      lsp::ReferenceParams {
        text_document_position: lsp::TextDocumentPositionParams {
          text_document: lsp::TextDocumentIdentifier {
            uri: data.uri.clone(),
          },
          position: code_lens.range.start,
        },
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
        context: lsp::ReferenceContext {
          include_declaration: false,
        },
      },
      token,
    )
    .await?
    .unwrap_or_default();
  let title = if locations.len() == 1 {
    "1 reference".to_string()
  } else {
    format!("{} references", locations.len())
  };
  let command = if locations.is_empty() {
    lsp::Command {
      title,
      command: String::new(),
      arguments: None,
    }
  } else {
    lsp::Command {
      title,
      command: "deno.client.showReferences".to_string(),
      arguments: Some(vec![
        json!(data.uri),
        json!(code_lens.range.start),
        json!(locations),
      ]),
    }
  };
  Ok(lsp::CodeLens {
    range: code_lens.range,
    command: Some(command),
    data: None,
  })
}

pub async fn resolve_code_lens(
  code_lens: lsp::CodeLens,
  language_server: &language_server::Inner,
  token: &CancellationToken,
) -> LspResult<lsp::CodeLens> {
  let data: CodeLensData =
    serde_json::from_value(code_lens.data.clone().unwrap()).map_err(|err| {
      LspError::invalid_params(format!(
        "Unable to parse code lens data: {:#}",
        err
      ))
    })?;
  match data.source {
    CodeLensSource::Implementations => {
      resolve_implementation_code_lens(code_lens, data, language_server, token)
        .await
    }
    CodeLensSource::References => {
      resolve_references_code_lens(code_lens, data, language_server, token)
        .await
    }
  }
}

pub fn collect_test(
  specifier: &ModuleSpecifier,
  parsed_source: &super::documents::LspParsedSource,
  _token: &CancellationToken,
) -> Result<Vec<lsp::CodeLens>, AnyError> {
  // TODO(nayeemrmn): Do cancellation checks while collecting tests.
  let mut collector = DenoTestCollector::new(
    specifier.clone(),
    parsed_source.text_info_lazy().clone(),
  );
  parsed_source.with_parsed(|parsed_source| {
    collector.visit_program(parsed_source.program());
  });
  Ok(collector.take())
}

/// Return tsc navigation tree code lenses.
pub fn collect_tsc(
  uri: &Uri,
  code_lens_settings: &CodeLensSettings,
  line_index: &LineIndex,
  navigation_tree: &NavigationTree,
  token: &CancellationToken,
) -> Result<Vec<lsp::CodeLens>, AnyError> {
  let code_lenses = Rc::new(RefCell::new(Vec::new()));
  navigation_tree.walk(token, &|i, mp| {
    let mut code_lenses = code_lenses.borrow_mut();

    // TSC Implementations Code Lens
    if code_lens_settings.implementations {
      let source = CodeLensSource::Implementations;
      match i.kind {
        tsc::ScriptElementKind::InterfaceElement => {
          code_lenses.push(i.to_code_lens(line_index, uri, source));
        }
        tsc::ScriptElementKind::ClassElement
        | tsc::ScriptElementKind::MemberFunctionElement
        | tsc::ScriptElementKind::MemberVariableElement
        | tsc::ScriptElementKind::MemberGetAccessorElement
        | tsc::ScriptElementKind::MemberSetAccessorElement
          if ABSTRACT_MODIFIER.is_match(&i.kind_modifiers) =>
        {
          code_lenses.push(i.to_code_lens(line_index, uri, source));
        }
        _ => (),
      }
    }

    // TSC References Code Lens
    if code_lens_settings.references {
      let source = CodeLensSource::References;
      if let Some(parent) = &mp
        && parent.kind == tsc::ScriptElementKind::EnumElement
      {
        code_lenses.push(i.to_code_lens(line_index, uri, source));
      }
      match i.kind {
        tsc::ScriptElementKind::FunctionElement
          if code_lens_settings.references_all_functions =>
        {
          code_lenses.push(i.to_code_lens(line_index, uri, source));
        }
        tsc::ScriptElementKind::ConstElement
        | tsc::ScriptElementKind::LetElement
        | tsc::ScriptElementKind::VariableElement
          if EXPORT_MODIFIER.is_match(&i.kind_modifiers) =>
        {
          code_lenses.push(i.to_code_lens(line_index, uri, source));
        }
        tsc::ScriptElementKind::ClassElement if i.text != "<class>" => {
          code_lenses.push(i.to_code_lens(line_index, uri, source));
        }
        tsc::ScriptElementKind::InterfaceElement
        | tsc::ScriptElementKind::TypeElement
        | tsc::ScriptElementKind::EnumElement => {
          code_lenses.push(i.to_code_lens(line_index, uri, source));
        }
        tsc::ScriptElementKind::LocalFunctionElement
        | tsc::ScriptElementKind::MemberFunctionElement
        | tsc::ScriptElementKind::MemberGetAccessorElement
        | tsc::ScriptElementKind::MemberSetAccessorElement
        | tsc::ScriptElementKind::ConstructorImplementationElement
        | tsc::ScriptElementKind::MemberVariableElement => {
          if let Some(parent) = &mp
            && parent.spans[0].start != i.spans[0].start
          {
            match parent.kind {
              tsc::ScriptElementKind::ClassElement
              | tsc::ScriptElementKind::InterfaceElement
              | tsc::ScriptElementKind::TypeElement => {
                code_lenses.push(i.to_code_lens(line_index, uri, source));
              }
              _ => (),
            }
          }
        }
        _ => (),
      }
    }
  })?;
  Ok(Rc::try_unwrap(code_lenses).unwrap().into_inner())
}

#[cfg(test)]
mod tests {
  use deno_ast::MediaType;
  use deno_core::resolve_url;

  use super::*;

  #[test]
  fn test_deno_test_collector() {
    let specifier = resolve_url("https://deno.land/x/mod.ts").unwrap();
    let source = r#"
      Deno.test({
        name: "test a",
        fn() {}
      });

      Deno.test(function useFnName() {});

      Deno.test("test b", function anotherTest() {});

      Deno.test.ignore("test ignore", () => {});

      Deno.test.only("test only", () => {});

      Deno.test(`test template literal name`, () => {});

      describe("test describe", () => {});

      describe.ignore("test describe ignore", () => {});

      describe.only("test describe only", () => {});

      describe.skip("test describe skip", () => {});
    "#;
    let allocator = deno_ast::oxc::allocator::Allocator::default();
    let parsed_module = deno_ast::parse_module(
      &allocator,
      deno_ast::ParseParams {
        specifier: specifier.clone(),
        text: source.into(),
        media_type: MediaType::TypeScript,
        capture_tokens: true,
        scope_analysis: true,
        maybe_source_type: None,
      },
    )
    .unwrap();
    let mut collector =
      DenoTestCollector::new(specifier, parsed_module.text_info_lazy().clone());
    collector.visit_program(parsed_module.program());
    assert_eq!(
      collector.take(),
      vec![
        lsp::CodeLens {
          range: lsp::Range {
            start: lsp::Position {
              line: 1,
              character: 11
            },
            end: lsp::Position {
              line: 1,
              character: 15
            }
          },
          command: Some(lsp::Command {
            title: "▶\u{fe0e} Run Test".to_string(),
            command: "deno.client.test".to_string(),
            arguments: Some(vec![
              json!("https://deno.land/x/mod.ts"),
              json!("test a"),
              json!({
                "inspect": false,
              }),
            ])
          }),
          data: None,
        },
        lsp::CodeLens {
          range: lsp::Range {
            start: lsp::Position {
              line: 1,
              character: 11
            },
            end: lsp::Position {
              line: 1,
              character: 15
            }
          },
          command: Some(lsp::Command {
            title: "Debug".to_string(),
            command: "deno.client.test".to_string(),
            arguments: Some(vec![
              json!("https://deno.land/x/mod.ts"),
              json!("test a"),
              json!({
                "inspect": true,
              }),
            ])
          }),
          data: None,
        },
        lsp::CodeLens {
          range: lsp::Range {
            start: lsp::Position {
              line: 6,
              character: 11
            },
            end: lsp::Position {
              line: 6,
              character: 15
            }
          },
          command: Some(lsp::Command {
            title: "▶\u{fe0e} Run Test".to_string(),
            command: "deno.client.test".to_string(),
            arguments: Some(vec![
              json!("https://deno.land/x/mod.ts"),
              json!("useFnName"),
              json!({
                "inspect": false,
              }),
            ])
          }),
          data: None,
        },
        lsp::CodeLens {
          range: lsp::Range {
            start: lsp::Position {
              line: 6,
              character: 11
            },
            end: lsp::Position {
              line: 6,
              character: 15
            }
          },
          command: Some(lsp::Command {
            title: "Debug".to_string(),
            command: "deno.client.test".to_string(),
            arguments: Some(vec![
              json!("https://deno.land/x/mod.ts"),
              json!("useFnName"),
              json!({
                "inspect": true,
              }),
            ])
          }),
          data: None,
        },
        lsp::CodeLens {
          range: lsp::Range {
            start: lsp::Position {
              line: 8,
              character: 11
            },
            end: lsp::Position {
              line: 8,
              character: 15
            }
          },
          command: Some(lsp::Command {
            title: "▶\u{fe0e} Run Test".to_string(),
            command: "deno.client.test".to_string(),
            arguments: Some(vec![
              json!("https://deno.land/x/mod.ts"),
              json!("test b"),
              json!({
                "inspect": false,
              }),
            ])
          }),
          data: None,
        },
        lsp::CodeLens {
          range: lsp::Range {
            start: lsp::Position {
              line: 8,
              character: 11
            },
            end: lsp::Position {
              line: 8,
              character: 15
            }
          },
          command: Some(lsp::Command {
            title: "Debug".to_string(),
            command: "deno.client.test".to_string(),
            arguments: Some(vec![
              json!("https://deno.land/x/mod.ts"),
              json!("test b"),
              json!({
                "inspect": true,
              }),
            ])
          }),
          data: None,
        },
        lsp::CodeLens {
          range: lsp::Range {
            start: lsp::Position {
              line: 10,
              character: 16,
            },
            end: lsp::Position {
              line: 10,
              character: 22,
            },
          },
          command: Some(lsp::Command {
            title: "▶\u{fe0e} Run Test".to_string(),
            command: "deno.client.test".to_string(),
            arguments: Some(vec![
              json!("https://deno.land/x/mod.ts"),
              json!("test ignore"),
              json!({
                "inspect": false,
              }),
            ]),
          }),
          data: None,
        },
        lsp::CodeLens {
          range: lsp::Range {
            start: lsp::Position {
              line: 10,
              character: 16,
            },
            end: lsp::Position {
              line: 10,
              character: 22,
            },
          },
          command: Some(lsp::Command {
            title: "Debug".to_string(),
            command: "deno.client.test".to_string(),
            arguments: Some(vec![
              json!("https://deno.land/x/mod.ts"),
              json!("test ignore"),
              json!({
                "inspect": true,
              }),
            ]),
          }),
          data: None,
        },
        lsp::CodeLens {
          range: lsp::Range {
            start: lsp::Position {
              line: 12,
              character: 16,
            },
            end: lsp::Position {
              line: 12,
              character: 20,
            },
          },
          command: Some(lsp::Command {
            title: "▶\u{fe0e} Run Test".to_string(),
            command: "deno.client.test".to_string(),
            arguments: Some(vec![
              json!("https://deno.land/x/mod.ts"),
              json!("test only"),
              json!({
                "inspect": false,
              }),
            ]),
          }),
          data: None,
        },
        lsp::CodeLens {
          range: lsp::Range {
            start: lsp::Position {
              line: 12,
              character: 16,
            },
            end: lsp::Position {
              line: 12,
              character: 20,
            },
          },
          command: Some(lsp::Command {
            title: "Debug".to_string(),
            command: "deno.client.test".to_string(),
            arguments: Some(vec![
              json!("https://deno.land/x/mod.ts"),
              json!("test only"),
              json!({
                "inspect": true,
              }),
            ]),
          }),
          data: None,
        },
        lsp::CodeLens {
          range: lsp::Range {
            start: lsp::Position {
              line: 14,
              character: 11,
            },
            end: lsp::Position {
              line: 14,
              character: 15,
            },
          },
          command: Some(lsp::Command {
            title: "▶\u{fe0e} Run Test".to_string(),
            command: "deno.client.test".to_string(),
            arguments: Some(vec![
              json!("https://deno.land/x/mod.ts"),
              json!("test template literal name"),
              json!({
                "inspect": false,
              }),
            ]),
          }),
          data: None,
        },
        lsp::CodeLens {
          range: lsp::Range {
            start: lsp::Position {
              line: 14,
              character: 11,
            },
            end: lsp::Position {
              line: 14,
              character: 15,
            },
          },
          command: Some(lsp::Command {
            title: "Debug".to_string(),
            command: "deno.client.test".to_string(),
            arguments: Some(vec![
              json!("https://deno.land/x/mod.ts"),
              json!("test template literal name"),
              json!({
                "inspect": true,
              }),
            ]),
          }),
          data: None,
        },
        lsp::CodeLens {
          range: lsp::Range {
            start: lsp::Position {
              line: 16,
              character: 6,
            },
            end: lsp::Position {
              line: 16,
              character: 14,
            },
          },
          command: Some(lsp::Command {
            title: "▶\u{fe0e} Run Test".to_string(),
            command: "deno.client.test".to_string(),
            arguments: Some(vec![
              json!("https://deno.land/x/mod.ts"),
              json!("test describe"),
              json!({
                "inspect": false,
              }),
            ]),
          }),
          data: None,
        },
        lsp::CodeLens {
          range: lsp::Range {
            start: lsp::Position {
              line: 16,
              character: 6,
            },
            end: lsp::Position {
              line: 16,
              character: 14,
            },
          },
          command: Some(lsp::Command {
            title: "Debug".to_string(),
            command: "deno.client.test".to_string(),
            arguments: Some(vec![
              json!("https://deno.land/x/mod.ts"),
              json!("test describe"),
              json!({
                "inspect": true,
              }),
            ]),
          }),
          data: None,
        },
        lsp::CodeLens {
          range: lsp::Range {
            start: lsp::Position {
              line: 18,
              character: 15,
            },
            end: lsp::Position {
              line: 18,
              character: 21,
            },
          },
          command: Some(lsp::Command {
            title: "▶\u{fe0e} Run Test".to_string(),
            command: "deno.client.test".to_string(),
            arguments: Some(vec![
              json!("https://deno.land/x/mod.ts"),
              json!("test describe ignore"),
              json!({
                "inspect": false,
              }),
            ]),
          }),
          data: None,
        },
        lsp::CodeLens {
          range: lsp::Range {
            start: lsp::Position {
              line: 18,
              character: 15,
            },
            end: lsp::Position {
              line: 18,
              character: 21,
            },
          },
          command: Some(lsp::Command {
            title: "Debug".to_string(),
            command: "deno.client.test".to_string(),
            arguments: Some(vec![
              json!("https://deno.land/x/mod.ts"),
              json!("test describe ignore"),
              json!({
                "inspect": true,
              }),
            ]),
          }),
          data: None,
        },
        lsp::CodeLens {
          range: lsp::Range {
            start: lsp::Position {
              line: 20,
              character: 15,
            },
            end: lsp::Position {
              line: 20,
              character: 19,
            },
          },
          command: Some(lsp::Command {
            title: "▶\u{fe0e} Run Test".to_string(),
            command: "deno.client.test".to_string(),
            arguments: Some(vec![
              json!("https://deno.land/x/mod.ts"),
              json!("test describe only"),
              json!({
                "inspect": false,
              }),
            ]),
          }),
          data: None,
        },
        lsp::CodeLens {
          range: lsp::Range {
            start: lsp::Position {
              line: 20,
              character: 15,
            },
            end: lsp::Position {
              line: 20,
              character: 19,
            },
          },
          command: Some(lsp::Command {
            title: "Debug".to_string(),
            command: "deno.client.test".to_string(),
            arguments: Some(vec![
              json!("https://deno.land/x/mod.ts"),
              json!("test describe only"),
              json!({
                "inspect": true,
              }),
            ]),
          }),
          data: None,
        },
        lsp::CodeLens {
          range: lsp::Range {
            start: lsp::Position {
              line: 22,
              character: 15,
            },
            end: lsp::Position {
              line: 22,
              character: 19,
            },
          },
          command: Some(lsp::Command {
            title: "▶\u{fe0e} Run Test".to_string(),
            command: "deno.client.test".to_string(),
            arguments: Some(vec![
              json!("https://deno.land/x/mod.ts"),
              json!("test describe skip"),
              json!({
                "inspect": false,
              }),
            ]),
          }),
          data: None,
        },
        lsp::CodeLens {
          range: lsp::Range {
            start: lsp::Position {
              line: 22,
              character: 15,
            },
            end: lsp::Position {
              line: 22,
              character: 19,
            },
          },
          command: Some(lsp::Command {
            title: "Debug".to_string(),
            command: "deno.client.test".to_string(),
            arguments: Some(vec![
              json!("https://deno.land/x/mod.ts"),
              json!("test describe skip"),
              json!({
                "inspect": true,
              }),
            ]),
          }),
          data: None,
        },
      ]
    );
  }

  /// Reduce a list of code lenses to `(line, title, filter_name, inspect)`
  /// tuples for compact assertions.
  fn summarize(
    code_lenses: &[lsp::CodeLens],
  ) -> Vec<(u32, String, String, bool)> {
    code_lenses
      .iter()
      .map(|cl| {
        let command = cl.command.as_ref().unwrap();
        let args = command.arguments.as_ref().unwrap();
        let name = args[1].as_str().unwrap().to_string();
        let inspect = args[2].get("inspect").unwrap().as_bool().unwrap();
        (cl.range.start.line, command.title.clone(), name, inspect)
      })
      .collect()
  }

  fn collect_code_lenses(source: &str) -> Vec<lsp::CodeLens> {
    let specifier = resolve_url("https://deno.land/x/mod.ts").unwrap();
    let allocator = deno_ast::oxc::allocator::Allocator::default();
    let parsed_module = deno_ast::parse_module(
      &allocator,
      deno_ast::ParseParams {
        specifier: specifier.clone(),
        text: source.into(),
        media_type: MediaType::TypeScript,
        capture_tokens: true,
        scope_analysis: true,
        maybe_source_type: None,
      },
    )
    .unwrap();
    let mut collector =
      DenoTestCollector::new(specifier, parsed_module.text_info_lazy().clone());
    collector.visit_program(parsed_module.program());
    collector.take()
  }

  #[test]
  fn test_deno_test_collector_steps() {
    // Each `t.step(...)` gets "Run Test"/"Debug" code lenses that filter by the
    // enclosing top-level test name, so debugging a step runs its parent test
    // under the inspector. Regression test for
    // https://github.com/denoland/deno/issues/21664.
    let source = r#"
      Deno.test("test a", async (t) => {
        await t.step("step 1", () => {});
        await t.step("step 2", async (t) => {
          await t.step("nested step", () => {});
        });
      });
    "#;
    assert_eq!(
      summarize(&collect_code_lenses(source)),
      vec![
        (
          1,
          "▶\u{fe0e} Run Test".to_string(),
          "test a".to_string(),
          false
        ),
        (1, "Debug".to_string(), "test a".to_string(), true),
        (
          2,
          "▶\u{fe0e} Run Test".to_string(),
          "test a".to_string(),
          false
        ),
        (2, "Debug".to_string(), "test a".to_string(), true),
        (
          3,
          "▶\u{fe0e} Run Test".to_string(),
          "test a".to_string(),
          false
        ),
        (3, "Debug".to_string(), "test a".to_string(), true),
        (
          4,
          "▶\u{fe0e} Run Test".to_string(),
          "test a".to_string(),
          false
        ),
        (4, "Debug".to_string(), "test a".to_string(), true),
      ]
    );
  }

  #[test]
  fn test_deno_test_collector_steps_destructured() {
    // Destructured `step` from the test context is also detected.
    let source = r#"
      Deno.test("test a", async ({ step }) => {
        await step("step 1", () => {});
      });
    "#;
    assert_eq!(
      summarize(&collect_code_lenses(source)),
      vec![
        (
          1,
          "▶\u{fe0e} Run Test".to_string(),
          "test a".to_string(),
          false
        ),
        (1, "Debug".to_string(), "test a".to_string(), true),
        (
          2,
          "▶\u{fe0e} Run Test".to_string(),
          "test a".to_string(),
          false
        ),
        (2, "Debug".to_string(), "test a".to_string(), true),
      ]
    );
  }

  #[test]
  fn test_deno_test_collector_bdd_steps() {
    // BDD `it(...)` inside `describe(...)` gets step code lenses filtering by
    // the enclosing `describe` name.
    let source = r#"
      describe("suite", () => {
        it("does a thing", () => {});
        it.only("does another", () => {});
      });
    "#;
    assert_eq!(
      summarize(&collect_code_lenses(source)),
      vec![
        (
          1,
          "▶\u{fe0e} Run Test".to_string(),
          "suite".to_string(),
          false
        ),
        (1, "Debug".to_string(), "suite".to_string(), true),
        (
          2,
          "▶\u{fe0e} Run Test".to_string(),
          "suite".to_string(),
          false
        ),
        (2, "Debug".to_string(), "suite".to_string(), true),
        (
          3,
          "▶\u{fe0e} Run Test".to_string(),
          "suite".to_string(),
          false
        ),
        (3, "Debug".to_string(), "suite".to_string(), true),
      ]
    );
  }
}
