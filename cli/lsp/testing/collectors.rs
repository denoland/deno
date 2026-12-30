// Copyright 2018-2026 the Deno authors. MIT license.

use std::collections::HashMap;
use std::collections::HashSet;

use deno_ast::SourceTextInfo;
use deno_ast::oxc::ast::ast;
use deno_ast::oxc::ast_visit::Visit;
use deno_ast::oxc::ast_visit::walk;
use deno_ast::oxc::span::Span;
use deno_ast::oxc::syntax::scope::ScopeFlags;
use deno_core::ModuleSpecifier;
use lsp::Range;
use tower_lsp::lsp_types as lsp;

use super::definitions::TestModule;
use crate::lsp::analysis::source_range_to_lsp_range;

pub(crate) fn string_lit_lossy(lit: &ast::StringLiteral) -> String {
  use deno_ast::JSStrExt;
  lit.value.to_string_lossy()
}

/// Gets the name of a non-computed identifier property key.
pub(crate) fn ident_key_name<'b>(key: &'b ast::PropertyKey) -> Option<&'b str> {
  match key {
    ast::PropertyKey::StaticIdentifier(ident) => Some(ident.name.as_str()),
    _ => None,
  }
}

/// Gets the first argument's expression (ignoring a spread like swc did).
pub(crate) fn arg_expr<'b, 'a>(
  arg: Option<&'b ast::Argument<'a>>,
) -> Option<&'b ast::Expression<'a>> {
  match arg? {
    ast::Argument::SpreadElement(spread) => Some(&spread.argument),
    arg => arg.as_expression(),
  }
}

fn visit_arrow(
  arrow_expr: &ast::ArrowFunctionExpression,
  parent_id: &str,
  text_info: &SourceTextInfo,
  test_module: &mut TestModule,
  is_describe: bool,
) {
  let (maybe_test_context, maybe_step_var) = if is_describe {
    (None, None)
  } else {
    match parse_test_context_param(
      arrow_expr.params.items.first().map(|p| &p.pattern),
    ) {
      Some(r) => r,
      None => return,
    }
  };
  let mut collector = TestStepCollector::new(
    maybe_test_context,
    maybe_step_var,
    parent_id,
    text_info,
    test_module,
    is_describe,
  );
  collector.visit_arrow_function_body(&arrow_expr.body);
}

fn visit_fn(
  function: &ast::Function,
  parent_id: &str,
  text_info: &SourceTextInfo,
  test_module: &mut TestModule,
  is_describe: bool,
) {
  let (maybe_test_context, maybe_step_var) = if is_describe {
    (None, None)
  } else {
    match parse_test_context_param(
      function.params.items.first().map(|p| &p.pattern),
    ) {
      Some(r) => r,
      None => return,
    }
  };
  let mut collector = TestStepCollector::new(
    maybe_test_context,
    maybe_step_var,
    parent_id,
    text_info,
    test_module,
    is_describe,
  );
  if let Some(body) = &function.body {
    collector.visit_function_body(body);
  }
}

// Deno.test(async (t) => {})
// Deno.test(async function (t) {})
// Deno.test(async ({ step }) => {})
// Deno.test(async function ({ step }) {})
// Deno.test(async ({ step: s }) => {})
// Deno.test(async function ({ step: s }) {})
// Deno.test(async ({ ...t }) => {})
// Deno.test(async function ({ ...t }) {})
pub(crate) fn parse_test_context_param(
  param: Option<&ast::BindingPattern>,
) -> Option<(Option<String>, Option<String>)> {
  let mut maybe_test_context = None;
  let mut maybe_step_var = None;
  match param {
    Some(ast::BindingPattern::BindingIdentifier(binding_ident)) => {
      maybe_test_context = Some(binding_ident.name.to_string());
    }
    Some(ast::BindingPattern::ObjectPattern(object_pattern)) => {
      let mut did_break = false;
      for prop in &object_pattern.properties {
        if prop.shorthand {
          // `{ step }` or `{ step = value }`
          if ident_key_name(&prop.key) == Some("step") {
            maybe_step_var = Some("step".to_string());
            did_break = true;
            break;
          }
          continue;
        }
        let is_step_key = match &prop.key {
          ast::PropertyKey::StaticIdentifier(ident) => ident.name == "step",
          ast::PropertyKey::StaticStringLiteral(string) => {
            string.value.as_str() == Some("step")
          }
          _ => false,
        };
        if is_step_key {
          if let ast::BindingPattern::BindingIdentifier(ident) = &prop.value {
            maybe_step_var = Some(ident.name.to_string());
          }
          did_break = true;
          break;
        }
      }
      if !did_break
        && let Some(rest) = &object_pattern.rest
        && let ast::BindingPattern::BindingIdentifier(ident) = &rest.argument
      {
        maybe_test_context = Some(ident.name.to_string());
      }
    }
    _ => return None,
  }
  if maybe_test_context.is_none() && maybe_step_var.is_none() {
    None
  } else {
    Some((maybe_test_context, maybe_step_var))
  }
}

/// Gets the name from a template literal with only a single quasi.
pub(crate) fn tpl_single_quasi_raw(
  tpl: &ast::TemplateLiteral,
) -> Option<String> {
  if tpl.quasis.len() == 1 {
    Some(tpl.quasis[0].value.raw.to_string())
  } else {
    None
  }
}

/// Whether the property is a plain `key: value` property.
pub(crate) fn is_key_value_prop(prop: &ast::ObjectProperty) -> bool {
  !prop.shorthand
}

fn visit_call_expr(
  node: &ast::CallExpression,
  fns: Option<&HashMap<String, &ast::Function>>,
  range: Range,
  parent_id: Option<&str>,
  text_info: &SourceTextInfo,
  test_module: &mut TestModule,
  is_describe: bool,
) {
  // Don't recurse into describe blocks within describe blocks.
  let should_recurse = !(is_describe && parent_id.is_some());
  if let Some(expr) = arg_expr(node.arguments.first()) {
    match expr {
      ast::Expression::ObjectExpression(obj_lit) => {
        let mut maybe_name = None;
        for prop in &obj_lit.properties {
          let ast::ObjectPropertyKind::ObjectProperty(prop) = prop else {
            continue;
          };
          if !is_key_value_prop(prop) {
            continue;
          }
          let Some(sym) = ident_key_name(&prop.key) else {
            continue;
          };
          if sym == "name" {
            match &prop.value {
              // matches string literals (e.g. "test name" or
              // 'test name')
              ast::Expression::StringLiteral(lit_str) => {
                maybe_name = Some(string_lit_lossy(lit_str));
              }
              // matches template literals with only a single quasis
              // (e.g. `test name`)
              ast::Expression::TemplateLiteral(tpl) => {
                if let Some(name) = tpl_single_quasi_raw(tpl) {
                  maybe_name = Some(name);
                }
              }
              _ => {}
            }
            break;
          }
        }
        let name = match maybe_name {
          Some(n) => n,
          None => return,
        };
        let (id, _) = test_module.register(
          name,
          Some(range),
          false,
          parent_id.map(str::to_owned),
        );
        if !should_recurse {
          return;
        }
        for prop in &obj_lit.properties {
          let prop = match prop {
            ast::ObjectPropertyKind::ObjectProperty(prop) => prop,
            ast::ObjectPropertyKind::MethodProperty(method) => {
              if method.kind != ast::ObjectMethodKind::Method
                || ident_key_name(&method.key) != Some("fn")
              {
                continue;
              }
              visit_fn(&method.value, &id, text_info, test_module, is_describe);
              break;
            }
            ast::ObjectPropertyKind::SpreadProperty(_) => continue,
          };
          if prop.shorthand {
            continue;
          }
          let Some(sym) = ident_key_name(&prop.key) else {
            continue;
          };
          if sym != "fn" {
            continue;
          }
          match &prop.value {
            ast::Expression::ArrowFunctionExpression(arrow_expr) => {
              visit_arrow(arrow_expr, &id, text_info, test_module, is_describe);
            }
            ast::Expression::FunctionExpression(fn_expr) => {
              visit_fn(fn_expr, &id, text_info, test_module, is_describe);
            }
            _ => {}
          }
          break;
        }
      }
      ast::Expression::FunctionExpression(fn_expr) => {
        if let Some(ident) = fn_expr.id.as_ref() {
          let name = ident.name.to_string();
          let (id, _) = test_module.register(
            name,
            Some(range),
            false,
            parent_id.map(str::to_owned),
          );
          if !should_recurse {
            return;
          }
          visit_fn(fn_expr, &id, text_info, test_module, is_describe);
        }
      }
      ast::Expression::StringLiteral(lit_str) => {
        let name = string_lit_lossy(lit_str);
        let (id, _) = test_module.register(
          name,
          Some(range),
          false,
          parent_id.map(str::to_owned),
        );
        if !should_recurse {
          return;
        }
        match arg_expr(node.arguments.get(1)) {
          Some(ast::Expression::FunctionExpression(fn_expr)) => {
            visit_fn(fn_expr, &id, text_info, test_module, is_describe);
          }
          Some(ast::Expression::ArrowFunctionExpression(arrow_expr)) => {
            visit_arrow(arrow_expr, &id, text_info, test_module, is_describe);
          }
          _ => {}
        }
      }
      ast::Expression::TemplateLiteral(tpl) => {
        if let Some(name) = tpl_single_quasi_raw(tpl) {
          let (id, _) = test_module.register(
            name,
            Some(range),
            false,
            parent_id.map(str::to_owned),
          );
          if !should_recurse {
            return;
          }
          match arg_expr(node.arguments.get(1)) {
            Some(ast::Expression::FunctionExpression(fn_expr)) => {
              visit_fn(fn_expr, &id, text_info, test_module, is_describe);
            }
            Some(ast::Expression::ArrowFunctionExpression(arrow_expr)) => {
              visit_arrow(arrow_expr, &id, text_info, test_module, is_describe);
            }
            _ => {}
          }
        }
      }
      ast::Expression::Identifier(ident) => {
        let name = ident.name.to_string();
        if let Some(fn_expr) = fns.and_then(|fns| fns.get(&name)) {
          let (parent_id, _) = test_module.register(
            name,
            Some(range),
            false,
            parent_id.map(str::to_owned),
          );
          if !should_recurse {
            return;
          }
          visit_fn(fn_expr, &parent_id, text_info, test_module, is_describe);
        }
      }
      _ => {
        if parent_id.is_none() {
          let indexes =
            text_info.line_and_column_display(node.span.start as usize);
          test_module.register(
            format!("Test {}:{}", indexes.line_number, indexes.column_number),
            Some(range),
            false,
            None,
          );
        }
      }
    }
  }
}

/// Gets the property chain of a callee (ex. `Deno.test` -> `["Deno", "test"]`)
/// along with the range of the rightmost symbol.
pub(crate) fn get_callee_prop_chain<'b, const N: usize>(
  callee: &'b ast::Expression,
) -> Option<([&'b str; N], Span)> {
  let mut prop_chain = [""; N];
  let mut current_segment = callee;
  let mut rightmost_symbol_range = None;
  for (i, name) in prop_chain.iter_mut().enumerate().rev() {
    match current_segment {
      ast::Expression::Identifier(ident) => {
        *name = ident.name.as_str();
        rightmost_symbol_range.get_or_insert(ident.span);
        break;
      }
      ast::Expression::StaticMemberExpression(member_expr) => {
        if i == 0 {
          return None;
        }
        let right = &member_expr.property;
        *name = right.name.as_str();
        rightmost_symbol_range.get_or_insert(right.span);
        current_segment = &member_expr.object;
      }
      _ => return None,
    }
  }
  let Some(rightmost_symbol_range) = rightmost_symbol_range else {
    debug_assert!(false, "rightmost symbol range should always be defined");
    return None;
  };
  Some((prop_chain, rightmost_symbol_range))
}

/// A structure which can be used to walk a branch of AST determining if the
/// branch contains any testing steps.
struct TestStepCollector<'a> {
  maybe_test_context: Option<String>,
  vars: HashSet<String>,
  parent_id: &'a str,
  text_info: &'a SourceTextInfo,
  test_module: &'a mut TestModule,
  is_describe: bool,
}

impl<'a> TestStepCollector<'a> {
  fn new(
    maybe_test_context: Option<String>,
    maybe_step_var: Option<String>,
    parent_id: &'a str,
    text_info: &'a SourceTextInfo,
    test_module: &'a mut TestModule,
    is_describe: bool,
  ) -> Self {
    let mut vars = HashSet::new();
    if let Some(var) = maybe_step_var {
      vars.insert(var);
    }
    Self {
      maybe_test_context,
      vars,
      parent_id,
      text_info,
      test_module,
      is_describe,
    }
  }
}

impl<'a> Visit<'a> for TestStepCollector<'_> {
  // note: like the swc implementation, this does not visit the children
  // of call expressions or variable declarations
  fn visit_call_expression(&mut self, node: &ast::CallExpression<'a>) {
    let Some((prop_chain, rightmost_symbol_range)) =
      get_callee_prop_chain::<2>(&node.callee)
    else {
      return;
    };
    match (
      self.is_describe,
      self.maybe_test_context.as_deref(),
      prop_chain,
    ) {
      (true, _, ["", "it"] | ["it", "ignore" | "only" | "skip"]) => {}
      (false, Some(c), [s, "step"]) if s == c => {}
      (false, _, ["", s]) if self.vars.contains(s) => {}
      _ => return,
    }
    visit_call_expr(
      node,
      None,
      source_range_to_lsp_range(&rightmost_symbol_range, self.text_info),
      Some(self.parent_id),
      self.text_info,
      self.test_module,
      self.is_describe,
    );
  }

  fn visit_variable_declaration(
    &mut self,
    node: &ast::VariableDeclaration<'a>,
  ) {
    if let Some(test_context) = &self.maybe_test_context {
      for decl in &node.declarations {
        let Some(init) = &decl.init else {
          continue;
        };

        match init {
          // Identify destructured assignments of `step` from test context
          ast::Expression::Identifier(ident) => {
            if ident.name != test_context.as_str() {
              continue;
            }
            let ast::BindingPattern::ObjectPattern(object_pat) = &decl.id
            else {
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
          // Identify variable assignments where the init is test context
          // `.step`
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
}

/// Walk an AST and determine if it contains any `Deno.test` tests.
pub struct TestCollector<'b> {
  test_module: TestModule,
  vars: HashSet<String>,
  fns: HashMap<String, &'b ast::Function<'b>>,
  text_info: SourceTextInfo,
}

impl<'b> TestCollector<'b> {
  pub fn new(specifier: ModuleSpecifier, text_info: SourceTextInfo) -> Self {
    Self {
      test_module: TestModule::new(specifier),
      vars: HashSet::new(),
      fns: HashMap::new(),
      text_info,
    }
  }

  /// Collects the tests in the program.
  pub fn collect(mut self, program: &'b ast::Program<'b>) -> TestModule {
    self.visit_program(program);
    self.test_module
  }
}

impl<'b> Visit<'b> for TestCollector<'b> {
  // note: like the swc implementation, this does not visit the children
  // of call expressions or variable declarations
  fn visit_call_expression(&mut self, node: &ast::CallExpression<'b>) {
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
      ["", "", s] if self.vars.contains(s) => false,
      _ => return,
    };
    visit_call_expr(
      node,
      Some(&self.fns),
      source_range_to_lsp_range(&rightmost_symbol_range, &self.text_info),
      None,
      &self.text_info,
      &mut self.test_module,
      is_describe,
    );
  }

  fn visit_variable_declaration(
    &mut self,
    node: &ast::VariableDeclaration<'b>,
  ) {
    for decl in &node.declarations {
      let Some(init) = &decl.init else { continue };

      match init {
        // Identify destructured assignments of `test` from `Deno`
        ast::Expression::Identifier(ident) => {
          if ident.name != "Deno" {
            continue;
          }

          let ast::BindingPattern::ObjectPattern(object_pat) = &decl.id else {
            continue;
          };

          for prop in &object_pat.properties {
            if prop.shorthand {
              if let Some(name) = ident_key_name(&prop.key)
                && name == "test"
              {
                self.vars.insert(name.to_string());
              }
            } else {
              let Some(key_name) = ident_key_name(&prop.key) else {
                continue;
              };

              if key_name == "test"
                && let ast::BindingPattern::BindingIdentifier(value_ident) =
                  &prop.value
              {
                self.vars.insert(value_ident.name.to_string());
              }
            }
          }
        }
        // Identify variable assignments where the init is `Deno.test`
        ast::Expression::StaticMemberExpression(member_expr) => {
          let ast::Expression::Identifier(obj_ident) = &member_expr.object
          else {
            continue;
          };

          if obj_ident.name != "Deno" {
            continue;
          };

          if member_expr.property.name != "test" {
            continue;
          }

          if let ast::BindingPattern::BindingIdentifier(binding_ident) =
            &decl.id
          {
            self.vars.insert(binding_ident.name.to_string());
          }
        }
        _ => (),
      }
    }
  }

  fn visit_function(&mut self, n: &ast::Function<'b>, flags: ScopeFlags) {
    if n.is_declaration() {
      if let Some(id) = &n.id {
        // SAFETY: the visited program is borrowed for `'b` (see
        // `TestCollector::collect`), so its nodes live at least that long.
        let function: &'b ast::Function<'b> =
          unsafe { &*(n as *const ast::Function<'b>) };
        self.fns.insert(id.name.to_string(), function);
      }
      // like swc, don't visit the children of function declarations
      return;
    }
    walk::walk_function(self, n, flags);
  }
}

#[cfg(test)]
pub mod tests {
  use deno_core::resolve_url;
  use lsp::Position;
  use pretty_assertions::assert_eq;

  use super::*;
  use crate::lsp::testing::definitions::TestDefinition;

  pub fn new_range(l1: u32, c1: u32, l2: u32, c2: u32) -> Range {
    Range::new(Position::new(l1, c1), Position::new(l2, c2))
  }

  fn collect(source: &str) -> TestModule {
    let specifier = resolve_url("file:///a/example.ts").unwrap();

    let allocator = deno_ast::oxc::allocator::Allocator::default();
    let parsed_module = deno_ast::parse_module(
      &allocator,
      deno_ast::ParseParams {
        specifier: specifier.clone(),
        text: source.into(),
        media_type: deno_ast::MediaType::TypeScript,
        capture_tokens: true,
        scope_analysis: true,
        maybe_source_type: None,
      },
    )
    .unwrap();
    let text_info = parsed_module.text_info_lazy().clone();
    let collector = TestCollector::new(specifier, text_info);
    collector.collect(parsed_module.program())
  }

  #[test]
  fn test_test_collector_test() {
    let test_module = collect(
      r#"
      Deno.test("test", () => {});
    "#,
    );

    assert_eq!(
      &test_module,
      &TestModule {
        specifier: test_module.specifier.clone(),
        defs: vec![(
          "4ebb361c93f76a0f1bac300638675609f1cf481e6f3b9006c3c98604b3a184e9"
            .to_string(),
          TestDefinition {
            id:
              "4ebb361c93f76a0f1bac300638675609f1cf481e6f3b9006c3c98604b3a184e9"
                .to_string(),
            name: "test".to_string(),
            name_index: 0,
            range: Some(new_range(1, 11, 1, 15)),
            is_dynamic: false,
            parent_id: None,
            step_ids: Default::default(),
          }
        ),]
        .into_iter()
        .collect(),
      }
    );
  }

  #[test]
  fn test_test_collector_test_tpl() {
    let test_module = collect(
      r#"
      Deno.test(`test`, () => {});
    "#,
    );

    assert_eq!(
      &test_module,
      &TestModule {
        specifier: test_module.specifier.clone(),
        defs: vec![(
          "4ebb361c93f76a0f1bac300638675609f1cf481e6f3b9006c3c98604b3a184e9"
            .to_string(),
          TestDefinition {
            id:
              "4ebb361c93f76a0f1bac300638675609f1cf481e6f3b9006c3c98604b3a184e9"
                .to_string(),
            name: "test".to_string(),
            name_index: 0,
            range: Some(new_range(1, 11, 1, 15)),
            is_dynamic: false,
            parent_id: None,
            step_ids: Default::default(),
          }
        ),]
        .into_iter()
        .collect(),
      }
    );
  }

  #[test]
  fn test_test_collector_a() {
    let test_module = collect(
      r#"
      Deno.test({
        name: "test",
        async fn(t) {
          await t.step("step", ({ step }) => {
            await step({
              name: "sub step",
              fn() {}
            })
          });
        }
      });
    "#,
    );

    assert_eq!(
      &test_module,
      &TestModule {
        specifier: test_module.specifier.clone(),
        defs: vec![
          (
            "4ebb361c93f76a0f1bac300638675609f1cf481e6f3b9006c3c98604b3a184e9".to_string(),
            TestDefinition {
              id: "4ebb361c93f76a0f1bac300638675609f1cf481e6f3b9006c3c98604b3a184e9".to_string(),
              name: "test".to_string(),
              name_index: 0,
              range: Some(new_range(1, 11, 1, 15)),
              is_dynamic: false,
              parent_id: None,
              step_ids: vec!["704d24083fd4a3e1bd204faa20827dc594334812245e5d45dda222b3edc60a0c".to_string()].into_iter().collect(),
            }
          ),
          (
            "704d24083fd4a3e1bd204faa20827dc594334812245e5d45dda222b3edc60a0c".to_string(),
            TestDefinition {
              id: "704d24083fd4a3e1bd204faa20827dc594334812245e5d45dda222b3edc60a0c".to_string(),
              name: "step".to_string(),
              name_index: 0,
              range: Some(new_range(4, 18, 4, 22)),
              is_dynamic: false,
              parent_id: Some("4ebb361c93f76a0f1bac300638675609f1cf481e6f3b9006c3c98604b3a184e9".to_string()),
              step_ids: vec!["0d006a4ec0abaa9cc1d18256b1ccd2677a4c882ff5cb807123890f7528ab1e8d".to_string()].into_iter().collect(),
            }
          ),
          (
            "0d006a4ec0abaa9cc1d18256b1ccd2677a4c882ff5cb807123890f7528ab1e8d".to_string(),
            TestDefinition {
              id: "0d006a4ec0abaa9cc1d18256b1ccd2677a4c882ff5cb807123890f7528ab1e8d".to_string(),
              name: "sub step".to_string(),
              name_index: 0,
              range: Some(new_range(5, 18, 5, 22)),
              is_dynamic: false,
              parent_id: Some("704d24083fd4a3e1bd204faa20827dc594334812245e5d45dda222b3edc60a0c".to_string()),
              step_ids: Default::default(),
            }
          ),
        ].into_iter().collect(),
      }
    );
  }

  #[test]
  fn test_test_collector_a_tpl() {
    let test_module = collect(
      r#"
      Deno.test({
        name: `test`,
        async fn(t) {
          await t.step(`step`, ({ step }) => {
            await step({
              name: `sub step`,
              fn() {}
            })
          });
        }
      });
    "#,
    );

    assert_eq!(
      &test_module,
      &TestModule {
        specifier: test_module.specifier.clone(),
        defs: vec![
          (
            "4ebb361c93f76a0f1bac300638675609f1cf481e6f3b9006c3c98604b3a184e9".to_string(),
            TestDefinition {
              id: "4ebb361c93f76a0f1bac300638675609f1cf481e6f3b9006c3c98604b3a184e9".to_string(),
              name: "test".to_string(),
              name_index: 0,
              range: Some(new_range(1, 11, 1, 15)),
              is_dynamic: false,
              parent_id: None,
              step_ids: vec!["704d24083fd4a3e1bd204faa20827dc594334812245e5d45dda222b3edc60a0c".to_string()].into_iter().collect(),
            }
          ),
          (
            "704d24083fd4a3e1bd204faa20827dc594334812245e5d45dda222b3edc60a0c".to_string(),
            TestDefinition {
              id: "704d24083fd4a3e1bd204faa20827dc594334812245e5d45dda222b3edc60a0c".to_string(),
              name: "step".to_string(),
              name_index: 0,
              range: Some(new_range(4, 18, 4, 22)),
              is_dynamic: false,
              parent_id: Some("4ebb361c93f76a0f1bac300638675609f1cf481e6f3b9006c3c98604b3a184e9".to_string()),
              step_ids: vec!["0d006a4ec0abaa9cc1d18256b1ccd2677a4c882ff5cb807123890f7528ab1e8d".to_string()].into_iter().collect(),
            }
          ),
          (
            "0d006a4ec0abaa9cc1d18256b1ccd2677a4c882ff5cb807123890f7528ab1e8d".to_string(),
            TestDefinition {
              id: "0d006a4ec0abaa9cc1d18256b1ccd2677a4c882ff5cb807123890f7528ab1e8d".to_string(),
              name: "sub step".to_string(),
              name_index: 0,
              range: Some(new_range(5, 18, 5, 22)),
              is_dynamic: false,
              parent_id: Some("704d24083fd4a3e1bd204faa20827dc594334812245e5d45dda222b3edc60a0c".to_string()),
              step_ids: Default::default(),
            }
          ),
        ].into_iter().collect(),
      }
    );
  }

  #[test]
  fn test_test_collector_destructure() {
    let test_module = collect(
      r#"
      const { test } = Deno;
      test("test", () => {});
    "#,
    );

    assert_eq!(
      &test_module,
      &TestModule {
        specifier: test_module.specifier.clone(),
        defs: vec![(
          "4ebb361c93f76a0f1bac300638675609f1cf481e6f3b9006c3c98604b3a184e9"
            .to_string(),
          TestDefinition {
            id:
              "4ebb361c93f76a0f1bac300638675609f1cf481e6f3b9006c3c98604b3a184e9"
                .to_string(),
            name: "test".to_string(),
            name_index: 0,
            range: Some(new_range(2, 6, 2, 10)),
            is_dynamic: false,
            parent_id: None,
            step_ids: Default::default(),
          }
        ),]
        .into_iter()
        .collect(),
      }
    );
  }

  #[test]
  fn test_test_collector_destructure_rebind_step() {
    let test_module = collect(
      r#"
      Deno.test(async function useFnName({ step: s }) {
        await s("step", () => {});
      });
    "#,
    );

    assert_eq!(
      &test_module,
      &TestModule {
        specifier: test_module.specifier.clone(),
        defs: vec![
          (
            "86b4c821900e38fc89f24bceb0e45193608ab3f9d2a6019c7b6a5aceff5d7df2".to_string(),
            TestDefinition {
              id: "86b4c821900e38fc89f24bceb0e45193608ab3f9d2a6019c7b6a5aceff5d7df2".to_string(),
              name: "useFnName".to_string(),
              name_index: 0,
              range: Some(new_range(1, 11, 1, 15)),
              is_dynamic: false,
              parent_id: None,
              step_ids: vec!["dac8a169b8f8c6babf11122557ea545de2733bfafed594d044b22bc6863a0856".to_string()].into_iter().collect(),
            }
          ),
          (
            "dac8a169b8f8c6babf11122557ea545de2733bfafed594d044b22bc6863a0856".to_string(),
            TestDefinition {
              id: "dac8a169b8f8c6babf11122557ea545de2733bfafed594d044b22bc6863a0856".to_string(),
              name: "step".to_string(),
              name_index: 0,
              range: Some(new_range(2, 14, 2, 15)),
              is_dynamic: false,
              parent_id: Some("86b4c821900e38fc89f24bceb0e45193608ab3f9d2a6019c7b6a5aceff5d7df2".to_string()),
              step_ids: Default::default(),
            }
          ),
        ].into_iter().collect(),
      }
    );
  }

  #[test]
  fn test_test_collector_rebind() {
    let test_module = collect(
      r#"
      const t = Deno.test;
      t("test", () => {});
    "#,
    );

    assert_eq!(
      &test_module,
      &TestModule {
        specifier: test_module.specifier.clone(),
        defs: vec![(
          "4ebb361c93f76a0f1bac300638675609f1cf481e6f3b9006c3c98604b3a184e9"
            .to_string(),
          TestDefinition {
            id:
              "4ebb361c93f76a0f1bac300638675609f1cf481e6f3b9006c3c98604b3a184e9"
                .to_string(),
            name: "test".to_string(),
            name_index: 0,
            range: Some(new_range(2, 6, 2, 7)),
            is_dynamic: false,
            parent_id: None,
            step_ids: Default::default(),
          }
        ),]
        .into_iter()
        .collect(),
      }
    );
  }

  #[test]
  fn test_test_collector_separate_test_function_with_string_name() {
    let test_module = collect(
      r#"
      function someFunction() {}
      Deno.test("test", someFunction);
    "#,
    );

    assert_eq!(
      &test_module,
      &TestModule {
        specifier: test_module.specifier.clone(),
        defs: vec![(
          "4ebb361c93f76a0f1bac300638675609f1cf481e6f3b9006c3c98604b3a184e9"
            .to_string(),
          TestDefinition {
            id:
              "4ebb361c93f76a0f1bac300638675609f1cf481e6f3b9006c3c98604b3a184e9"
                .to_string(),
            name: "test".to_string(),
            name_index: 0,
            range: Some(new_range(2, 11, 2, 15)),
            is_dynamic: false,
            parent_id: None,
            step_ids: Default::default(),
          }
        ),]
        .into_iter()
        .collect(),
      }
    );
  }

  #[test]
  fn test_test_collector_function_only() {
    let test_module = collect(
      r#"
      Deno.test(async function someFunction() {});
      Deno.test.ignore(function foo() {});
      Deno.test.only(function bar() {});
    "#,
    );

    assert_eq!(
      &test_module,
      &TestModule {
        specifier: test_module.specifier.clone(),
        defs: vec![
          (
            "87f28e06f5ddadd90a74a93b84df2e31b9edced8301b0ad4c8fbab8d806ec99d".to_string(),
            TestDefinition {
              id: "87f28e06f5ddadd90a74a93b84df2e31b9edced8301b0ad4c8fbab8d806ec99d".to_string(),
              name: "foo".to_string(),
              name_index: 0,
              range: Some(new_range(2, 16, 2, 22)),
              is_dynamic: false,
              parent_id: None,
              step_ids: Default::default(),
            },
          ),
          (
            "e0f6a73647b763f82176c98a019e54200b799a32007f9859fb782aaa9e308568".to_string(),
            TestDefinition {
              id: "e0f6a73647b763f82176c98a019e54200b799a32007f9859fb782aaa9e308568".to_string(),
              name: "someFunction".to_string(),
              name_index: 0,
              range: Some(new_range(1, 11, 1, 15)),
              is_dynamic: false,
              parent_id: None,
              step_ids: Default::default(),
            }
          ),
          (
            "e1bd61cdaf5e64863d3d85baffe3e43bd57cdb8dc0b5d6a9e03ade18b7f68d47".to_string(),
            TestDefinition {
              id: "e1bd61cdaf5e64863d3d85baffe3e43bd57cdb8dc0b5d6a9e03ade18b7f68d47".to_string(),
              name: "bar".to_string(),
              name_index: 0,
              range: Some(new_range(3, 16, 3, 20)),
                is_dynamic: false,
                parent_id: None,
                step_ids: Default::default(),
            }
          )
        ]
        .into_iter()
        .collect(),
      }
    );
  }

  #[test]
  fn test_test_collector_separate_test_function() {
    let test_module = collect(
      r#"
      async function someFunction() {}
      Deno.test(someFunction);
    "#,
    );

    assert_eq!(
      &test_module,
      &TestModule {
        specifier: test_module.specifier.clone(),
        defs: vec![(
          "e0f6a73647b763f82176c98a019e54200b799a32007f9859fb782aaa9e308568"
            .to_string(),
          TestDefinition {
            id:
              "e0f6a73647b763f82176c98a019e54200b799a32007f9859fb782aaa9e308568"
                .to_string(),
            name: "someFunction".to_string(),
            name_index: 0,
            range: Some(new_range(2, 11, 2, 15)),
            is_dynamic: false,
            parent_id: None,
            step_ids: Default::default(),
          }
        ),]
        .into_iter()
        .collect(),
      }
    );
  }

  #[test]
  fn test_test_collector_unknown_test() {
    let test_module = collect(
      r#"
      const someFunction = () => ({ name: "test", fn: () => {} });
      Deno.test(someFunction());
    "#,
    );

    assert_eq!(
      &test_module,
      &TestModule {
        specifier: test_module.specifier.clone(),
        defs: vec![(
          "6d05d6dc35548b86a1e70acaf24a5bc2dd35db686b35b685ad5931d201b4a918"
            .to_string(),
          TestDefinition {
            id:
              "6d05d6dc35548b86a1e70acaf24a5bc2dd35db686b35b685ad5931d201b4a918"
                .to_string(),
            name: "Test 3:7".to_string(),
            name_index: 0,
            range: Some(new_range(2, 11, 2, 15)),
            is_dynamic: false,
            parent_id: None,
            step_ids: Default::default(),
          }
        ),]
        .into_iter()
        .collect(),
      }
    );
  }

  // Regression test for https://github.com/denoland/vscode_deno/issues/656.
  #[test]
  fn test_test_collector_nested_steps_same_name_and_level() {
    let test_module = collect(
      r#"
      Deno.test("1", async (t) => {
        await t.step("step 1", async (t) => {
          await t.step("nested step", () => {});
        });
        await t.step("step 2", async (t) => {
          await t.step("nested step", () => {});
        });
      });
    "#,
    );

    assert_eq!(
      &test_module,
      &TestModule {
        specifier: test_module.specifier.clone(),
        defs: vec![
          (
            "3799fc549a32532145ffc8532b0cd943e025bbc19a02e2cde9be94f87bceb829".to_string(),
            TestDefinition {
              id: "3799fc549a32532145ffc8532b0cd943e025bbc19a02e2cde9be94f87bceb829".to_string(),
              name: "1".to_string(),
              name_index: 0,
              range: Some(new_range(1, 11, 1, 15)),
              is_dynamic: false,
              parent_id: None,
              step_ids: vec![
                "e714fc695c0895327bf7148a934c3303ad515af029a14906be46f80340c6d7e3".to_string(),
                "ec6b03d3dd3dde78d2d11ed981d3386083aeca701510cc049189d74bd79f8587".to_string(),
              ].into_iter().collect()
            }
          ),
          (
            "e714fc695c0895327bf7148a934c3303ad515af029a14906be46f80340c6d7e3".to_string(),
            TestDefinition {
              id: "e714fc695c0895327bf7148a934c3303ad515af029a14906be46f80340c6d7e3".to_string(),
              name: "step 1".to_string(),
              name_index: 0,
              range: Some(new_range(2, 16, 2, 20)),
              is_dynamic: false,
              parent_id: Some("3799fc549a32532145ffc8532b0cd943e025bbc19a02e2cde9be94f87bceb829".to_string()),
              step_ids: vec!["d874949e18dfc297e15c52ff13f13b4e6ae911ec1818b2c761e3313bc018a3ab".to_string()].into_iter().collect()
            }
          ),
          (
            "d874949e18dfc297e15c52ff13f13b4e6ae911ec1818b2c761e3313bc018a3ab".to_string(),
            TestDefinition {
              id: "d874949e18dfc297e15c52ff13f13b4e6ae911ec1818b2c761e3313bc018a3ab".to_string(),
              name: "nested step".to_string(),
              name_index: 0,
              range: Some(new_range(3, 18, 3, 22)),
              is_dynamic: false,
              parent_id: Some("e714fc695c0895327bf7148a934c3303ad515af029a14906be46f80340c6d7e3".to_string()),
              step_ids: Default::default(),
            }
          ),
          (
            "ec6b03d3dd3dde78d2d11ed981d3386083aeca701510cc049189d74bd79f8587".to_string(),
            TestDefinition {
              id: "ec6b03d3dd3dde78d2d11ed981d3386083aeca701510cc049189d74bd79f8587".to_string(),
              name: "step 2".to_string(),
              name_index: 0,
              range: Some(new_range(5, 16, 5, 20)),
              is_dynamic: false,
              parent_id: Some("3799fc549a32532145ffc8532b0cd943e025bbc19a02e2cde9be94f87bceb829".to_string()),
              step_ids: vec!["96729f1f1608e50160b0bf11946719384b4021fd1d26b14eff7765034b3d2684".to_string()].into_iter().collect()
            }
          ),
          (
            "96729f1f1608e50160b0bf11946719384b4021fd1d26b14eff7765034b3d2684".to_string(),
            TestDefinition {
              id: "96729f1f1608e50160b0bf11946719384b4021fd1d26b14eff7765034b3d2684".to_string(),
              name: "nested step".to_string(),
              name_index: 0,
              range: Some(new_range(6, 18, 6, 22)),
              is_dynamic: false,
              parent_id: Some("ec6b03d3dd3dde78d2d11ed981d3386083aeca701510cc049189d74bd79f8587".to_string()),
              step_ids: Default::default(),
            }
          ),
        ].into_iter().collect(),
      }
    );
  }

  #[test]
  fn test_test_collector_describe_it() {
    let test_module = collect(
      r#"
      describe("foo", () => {
        it("foo step 1", () => {});
        it.ignore("foo step 2", () => {});
        it.only("foo step 3", () => {});
        it.skip("foo step 4", () => {});
      });
      describe.ignore("bar", () => {});
      describe.only("baz", () => {});
      describe.skip("qux", () => {});
    "#,
    );
    assert_eq!(
      &test_module,
      &TestModule {
        specifier: test_module.specifier.clone(),
        defs: vec![
          (
            "87f28e06f5ddadd90a74a93b84df2e31b9edced8301b0ad4c8fbab8d806ec99d".to_string(),
            TestDefinition {
              id: "87f28e06f5ddadd90a74a93b84df2e31b9edced8301b0ad4c8fbab8d806ec99d".to_string(),
              name: "foo".to_string(),
              name_index: 0,
              range: Some(new_range(1, 6, 1, 14)),
              is_dynamic: false,
              parent_id: None,
              step_ids: [
                "757cd9c4ee3042df742884fd8ebc3f8f60a523c13f09f2b425112424d704d1c1".to_string(),
                "5be2a4c1f46c2efb816381a3b1a22fe271f59a91e695ad6324780168d9ed17b1".to_string(),
                "821a21d7a8c0a0c09538ad10e683a8ea5907d14048d0ee264bcc300efb86f09d".to_string(),
                "778232aa6936db81c7f94c67c7ec9c60340f5aea76247fa183798264b690ef56".to_string(),
              ].into_iter().collect(),
            },
          ),
          (
            "821a21d7a8c0a0c09538ad10e683a8ea5907d14048d0ee264bcc300efb86f09d".to_string(),
            TestDefinition {
              id: "821a21d7a8c0a0c09538ad10e683a8ea5907d14048d0ee264bcc300efb86f09d".to_string(),
              name: "foo step 1".to_string(),
              name_index: 0,
              range: Some(new_range(2, 8, 2, 10)),
              is_dynamic: false,
              parent_id: Some("87f28e06f5ddadd90a74a93b84df2e31b9edced8301b0ad4c8fbab8d806ec99d".to_string()),
              step_ids: Default::default(),
            },
          ),
          (
            "778232aa6936db81c7f94c67c7ec9c60340f5aea76247fa183798264b690ef56".to_string(),
            TestDefinition {
              id: "778232aa6936db81c7f94c67c7ec9c60340f5aea76247fa183798264b690ef56".to_string(),
              name: "foo step 2".to_string(),
              name_index: 0,
              range: Some(new_range(3, 11, 3, 17)),
              is_dynamic: false,
              parent_id: Some("87f28e06f5ddadd90a74a93b84df2e31b9edced8301b0ad4c8fbab8d806ec99d".to_string()),
              step_ids: Default::default(),
            },
          ),
          (
            "5be2a4c1f46c2efb816381a3b1a22fe271f59a91e695ad6324780168d9ed17b1".to_string(),
            TestDefinition {
              id: "5be2a4c1f46c2efb816381a3b1a22fe271f59a91e695ad6324780168d9ed17b1".to_string(),
              name: "foo step 3".to_string(),
              name_index: 0,
              range: Some(new_range(4, 11, 4, 15)),
              is_dynamic: false,
              parent_id: Some("87f28e06f5ddadd90a74a93b84df2e31b9edced8301b0ad4c8fbab8d806ec99d".to_string()),
              step_ids: Default::default(),
            },
          ),
          (
            "757cd9c4ee3042df742884fd8ebc3f8f60a523c13f09f2b425112424d704d1c1".to_string(),
            TestDefinition {
              id: "757cd9c4ee3042df742884fd8ebc3f8f60a523c13f09f2b425112424d704d1c1".to_string(),
              name: "foo step 4".to_string(),
              name_index: 0,
              range: Some(new_range(5, 11, 5, 15)),
              is_dynamic: false,
              parent_id: Some("87f28e06f5ddadd90a74a93b84df2e31b9edced8301b0ad4c8fbab8d806ec99d".to_string()),
              step_ids: Default::default(),
            },
          ),
          (
            "4e3802608de755b3b67088cc5146f14f5a5757f050f7f506b9c33e94eb4b7c73".to_string(),
            TestDefinition {
              id: "4e3802608de755b3b67088cc5146f14f5a5757f050f7f506b9c33e94eb4b7c73".to_string(),
              name: "qux".to_string(),
              name_index: 0,
              range: Some(new_range(9, 15, 9, 19)),
              is_dynamic: false,
              parent_id: None,
              step_ids: Default::default(),
            },
          ),
          (
            "e1bd61cdaf5e64863d3d85baffe3e43bd57cdb8dc0b5d6a9e03ade18b7f68d47".to_string(),
            TestDefinition {
              id: "e1bd61cdaf5e64863d3d85baffe3e43bd57cdb8dc0b5d6a9e03ade18b7f68d47".to_string(),
              name: "bar".to_string(),
              name_index: 0,
              range: Some(new_range(7, 15, 7, 21)),
              is_dynamic: false,
              parent_id: None,
              step_ids: Default::default(),
            },
          ),
          (
            "3899772fca803def19cb92f852057a0117e3dfdd0dc6cd25e9180bef221605d4".to_string(),
            TestDefinition {
              id: "3899772fca803def19cb92f852057a0117e3dfdd0dc6cd25e9180bef221605d4".to_string(),
              name: "baz".to_string(),
              name_index: 0,
              range: Some(new_range(8, 15, 8, 19)),
              is_dynamic: false,
              parent_id: None,
              step_ids: Default::default(),
            },
          ),
        ]
        .into_iter()
        .collect(),
      }
    );
  }

  // Regression test for https://github.com/denoland/deno/issues/20371.
  // Tests with duplicate names at the same level should each be discovered
  // and assigned a unique id (disambiguated via `name_index`).
  #[test]
  fn test_test_collector_duplicate_test_names() {
    let test_module = collect(
      r#"
      Deno.test(function foo() {});
      Deno.test(function foo() {});
      Deno.test(function foo() {});
    "#,
    );

    let foos: Vec<_> = test_module
      .defs
      .values()
      .filter(|d| d.parent_id.is_none() && d.name == "foo")
      .collect();
    assert_eq!(
      foos.len(),
      3,
      "all three duplicate-named tests should be registered"
    );
    let mut indices: Vec<u32> = foos.iter().map(|d| d.name_index).collect();
    indices.sort();
    assert_eq!(indices, vec![0, 1, 2]);
    let mut ids: Vec<&str> = foos.iter().map(|d| d.id.as_str()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(
      ids.len(),
      3,
      "each duplicate-named test should have a unique id"
    );
  }

  // Steps with duplicate names inside duplicate-named parent tests should
  // also each get a unique id.
  #[test]
  fn test_test_collector_duplicate_test_names_with_steps() {
    let test_module = collect(
      r#"
      Deno.test("foo", async (t) => {
        await t.step("step", () => {});
      });
      Deno.test("foo", async (t) => {
        await t.step("step", () => {});
      });
    "#,
    );

    let foos: Vec<_> = test_module
      .defs
      .values()
      .filter(|d| d.parent_id.is_none() && d.name == "foo")
      .collect();
    assert_eq!(foos.len(), 2);
    let steps: Vec<_> = test_module
      .defs
      .values()
      .filter(|d| d.name == "step")
      .collect();
    assert_eq!(steps.len(), 2);
    // Each foo should own exactly one step.
    for foo in &foos {
      assert_eq!(foo.step_ids.len(), 1);
    }
    // The two steps belong to different parents.
    let parent_ids: std::collections::HashSet<_> =
      steps.iter().map(|d| d.parent_id.clone()).collect();
    assert_eq!(parent_ids.len(), 2);
  }
}
