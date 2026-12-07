// Copyright 2018-2026 the Deno authors. MIT license.

use std::collections::HashMap;

use deno_ast::SourceTextInfo;
use deno_ast::oxc::ast::ast;
use deno_ast::oxc::ast_visit::Visit;
use deno_ast::oxc::ast_visit::walk;
use deno_ast::oxc::span::GetSpan;
use deno_ast::oxc::span::Span;
use tower_lsp::lsp_types as lsp;

use super::analysis::source_range_to_lsp_range;

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
enum TestToggleKind {
  Ignore,
  Only,
}

impl TestToggleKind {
  fn property_name(self) -> &'static str {
    match self {
      Self::Ignore => "ignore",
      Self::Only => "only",
    }
  }

  fn enable_title(self) -> &'static str {
    match self {
      Self::Ignore => "Ignore test",
      Self::Only => "Only test",
    }
  }

  fn disable_title(self) -> &'static str {
    match self {
      Self::Ignore => "Unignore test",
      Self::Only => "Unfocus test",
    }
  }
}

struct TestCodeActionCollector<'a> {
  actions: Vec<lsp::CodeAction>,
  uri: &'a lsp::Uri,
  text_info: &'a SourceTextInfo,
  range: lsp::Range,
}

impl<'a> TestCodeActionCollector<'a> {
  fn new(
    uri: &'a lsp::Uri,
    text_info: &'a SourceTextInfo,
    range: lsp::Range,
  ) -> Self {
    Self {
      actions: Vec::new(),
      uri,
      text_info,
      range,
    }
  }

  fn take(self) -> Vec<lsp::CodeAction> {
    self.actions
  }

  fn add_actions_for_call(&mut self, node: &ast::CallExpression) {
    if !ranges_intersect(
      self.range,
      source_range_to_lsp_range(&node.span, self.text_info),
    ) {
      return;
    }

    let Some((is_deno_test, maybe_modifier)) = deno_test_call(node) else {
      return;
    };
    if !is_deno_test {
      return;
    }

    match maybe_modifier {
      Some(TestToggleKind::Ignore) => {
        self.push_replace_callee_action(
          TestToggleKind::Ignore.disable_title(),
          node,
          "Deno.test",
        );
      }
      Some(TestToggleKind::Only) => {
        self.push_replace_callee_action(
          TestToggleKind::Only.disable_title(),
          node,
          "Deno.test",
        );
      }
      None => {
        if let Some(ast::Expression::ObjectExpression(obj_lit)) =
          node.arguments.first().map(|arg| match arg {
            ast::Argument::SpreadElement(spread) => &spread.argument,
            arg => arg.to_expression(),
          })
        {
          for kind in [TestToggleKind::Ignore, TestToggleKind::Only] {
            self.push_object_toggle_action(obj_lit, kind);
          }
        } else {
          for kind in [TestToggleKind::Ignore, TestToggleKind::Only] {
            self.push_convert_call_action(node, kind);
          }
        }
      }
    }
  }

  fn push_replace_callee_action(
    &mut self,
    title: &str,
    node: &ast::CallExpression,
    new_text: &str,
  ) {
    let callee = &node.callee;
    self.push_action(
      title,
      lsp::TextEdit {
        range: source_range_to_lsp_range(&callee.span(), self.text_info),
        new_text: new_text.to_string(),
      },
    );
  }

  fn push_convert_call_action(
    &mut self,
    node: &ast::CallExpression,
    kind: TestToggleKind,
  ) {
    let Some(name_arg) = node.arguments.first() else {
      return;
    };
    let Some(fn_arg) = node.arguments.get(1) else {
      return;
    };
    let (Some(name_expr), Some(fn_expr)) =
      (name_arg.as_expression(), fn_arg.as_expression())
    else {
      // spread argument
      return;
    };

    let text_info = self.text_info;
    let name_range = name_expr.span();
    let fn_range = fn_expr.span();
    let new_text = format!(
      "{{ name: {}, fn: {}, {}: true }}",
      text_info.span_text(name_range),
      text_info.span_text(fn_range),
      kind.property_name(),
    );
    self.push_action(
      kind.enable_title(),
      lsp::TextEdit {
        range: source_range_to_lsp_range(
          &Span::new(name_range.start, fn_range.end),
          text_info,
        ),
        new_text,
      },
    );
  }

  fn push_object_toggle_action(
    &mut self,
    obj_lit: &ast::ObjectExpression,
    kind: TestToggleKind,
  ) {
    let text_info = self.text_info;
    for prop in &obj_lit.properties {
      let ast::ObjectPropertyKind::ObjectProperty(key_value_prop) = prop else {
        continue;
      };
      if key_value_prop.kind != ast::PropertyKind::Init
        || key_value_prop.method
        || key_value_prop.shorthand
      {
        continue;
      }
      if !prop_name_matches(&key_value_prop.key, kind.property_name()) {
        continue;
      }
      let enabled = matches!(
        &key_value_prop.value,
        ast::Expression::BooleanLiteral(lit) if lit.value
      );
      self.push_action(
        if enabled {
          kind.disable_title()
        } else {
          kind.enable_title()
        },
        lsp::TextEdit {
          range: source_range_to_lsp_range(
            &key_value_prop.value.span(),
            text_info,
          ),
          new_text: (!enabled).to_string(),
        },
      );
      return;
    }

    let obj_range = obj_lit.span;
    let obj_text = text_info.span_text(obj_range);
    let Some(close_brace) = obj_text.rfind('}') else {
      return;
    };
    let close_brace_pos = obj_range.start + close_brace as u32;
    let insert_range = Span::new(close_brace_pos, close_brace_pos);
    self.push_action(
      kind.enable_title(),
      lsp::TextEdit {
        range: source_range_to_lsp_range(&insert_range, text_info),
        new_text: if obj_lit.properties.is_empty() {
          format!("{}: true", kind.property_name())
        } else {
          format!(", {}: true", kind.property_name())
        },
      },
    );
  }

  fn push_action(&mut self, title: &str, edit: lsp::TextEdit) {
    self.actions.push(lsp::CodeAction {
      title: title.to_string(),
      kind: Some(lsp::CodeActionKind::REFACTOR_REWRITE),
      edit: Some(lsp::WorkspaceEdit {
        changes: Some(HashMap::from([(self.uri.clone(), vec![edit])])),
        ..Default::default()
      }),
      ..Default::default()
    });
  }
}

impl<'a> Visit<'a> for TestCodeActionCollector<'_> {
  fn visit_call_expression(&mut self, node: &ast::CallExpression<'a>) {
    self.add_actions_for_call(node);
    walk::walk_call_expression(self, node);
  }
}

pub fn collect_test_code_actions(
  uri: &lsp::Uri,
  parsed_source: &super::documents::LspParsedSource,
  range: lsp::Range,
) -> Vec<lsp::CodeAction> {
  let mut collector =
    TestCodeActionCollector::new(uri, parsed_source.text_info_lazy(), range);
  parsed_source.with_parsed(|parsed_source| {
    collector.visit_program(parsed_source.program());
  });
  collector.take()
}

fn deno_test_call(
  node: &ast::CallExpression,
) -> Option<(bool, Option<TestToggleKind>)> {
  let mut prop_chain = ["", "", ""];
  let mut current_segment = &node.callee;
  for (i, name) in prop_chain.iter_mut().enumerate().rev() {
    match current_segment {
      ast::Expression::Identifier(ident) => {
        *name = ident.name.as_str();
        break;
      }
      ast::Expression::StaticMemberExpression(member_expr) => {
        if i == 0 {
          return None;
        }
        *name = member_expr.property.name.as_str();
        current_segment = &member_expr.object;
      }
      _ => return None,
    }
  }

  match prop_chain {
    ["", "Deno", "test"] => Some((true, None)),
    ["Deno", "test", "ignore"] => Some((true, Some(TestToggleKind::Ignore))),
    ["Deno", "test", "only"] => Some((true, Some(TestToggleKind::Only))),
    _ => None,
  }
}

fn prop_name_matches(prop_name: &ast::PropertyKey, name: &str) -> bool {
  match prop_name {
    ast::PropertyKey::StaticIdentifier(ident) => ident.name == name,
    ast::PropertyKey::StaticStringLiteral(str_) => {
      str_.value.as_str() == Some(name)
    }
    _ => false,
  }
}

fn ranges_intersect(a: lsp::Range, b: lsp::Range) -> bool {
  position_le(a.start, b.end) && position_le(b.start, a.end)
}

fn position_le(a: lsp::Position, b: lsp::Position) -> bool {
  a.line < b.line || (a.line == b.line && a.character <= b.character)
}

#[cfg(test)]
mod tests {
  use deno_ast::MediaType;
  use deno_core::resolve_url;
  use pretty_assertions::assert_eq;

  use super::*;

  fn collect(source: &str, line: u32, character: u32) -> Vec<lsp::CodeAction> {
    let specifier = resolve_url("file:///a/example.ts").unwrap();
    let parsed_source = crate::lsp::documents::LspParsedSource::new_for_test(
      specifier,
      MediaType::TypeScript,
      source,
    );
    collect_test_code_actions(
      &"file:///a/example.ts".parse().unwrap(),
      &parsed_source,
      lsp::Range::new(
        lsp::Position::new(line, character),
        lsp::Position::new(line, character),
      ),
    )
  }

  fn action_texts(actions: &[lsp::CodeAction]) -> Vec<(&str, &str)> {
    actions
      .iter()
      .map(|action| {
        let edit = action
          .edit
          .as_ref()
          .unwrap()
          .changes
          .as_ref()
          .unwrap()
          .values()
          .next()
          .unwrap()
          .first()
          .unwrap();
        (action.title.as_str(), edit.new_text.as_str())
      })
      .collect()
  }

  #[test]
  fn test_basic_test_actions() {
    let actions = collect(r#"Deno.test("name", () => {});"#, 0, 5);
    assert_eq!(
      action_texts(&actions),
      vec![
        (
          "Ignore test",
          r#"{ name: "name", fn: () => {}, ignore: true }"#
        ),
        ("Only test", r#"{ name: "name", fn: () => {}, only: true }"#),
      ]
    );
  }

  #[test]
  fn test_object_test_actions() {
    let actions = collect(
      r#"Deno.test({ name: "name", fn: () => {}, only: false });"#,
      0,
      5,
    );
    assert_eq!(
      action_texts(&actions),
      vec![("Ignore test", r#", ignore: true"#), ("Only test", "true"),]
    );
  }

  #[test]
  fn test_object_test_disable_actions() {
    let actions = collect(
      r#"Deno.test({ name: "name", fn: () => {}, ignore: true, only: true });"#,
      0,
      5,
    );
    assert_eq!(
      action_texts(&actions),
      vec![("Unignore test", "false"), ("Unfocus test", "false")]
    );
  }

  #[test]
  fn test_modifier_test_disable_action() {
    let actions = collect(r#"Deno.test.ignore("name", () => {});"#, 0, 15);
    assert_eq!(action_texts(&actions), vec![("Unignore test", "Deno.test")]);
  }
}
