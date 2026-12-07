// Copyright 2018-2026 the Deno authors. MIT license.

//! Strip-only TypeScript type removal for `module.stripTypeScriptTypes()`.
//!
//! This replaces TypeScript-only syntax with whitespace so that the
//! positions of the remaining JavaScript code are preserved (no source map
//! is needed). TypeScript syntax that requires code generation (ex. enums,
//! instantiated namespaces, parameter properties) is an error, matching the
//! "strip-only" mode of Node.js.

use deno_ast::MediaType;
use deno_ast::oxc::allocator::Allocator;
use deno_ast::oxc::ast::ast::*;
use deno_ast::oxc::ast_visit::Visit;
use deno_ast::oxc::ast_visit::walk;
use deno_ast::oxc::parser::Kind;
use deno_ast::oxc::parser::Token;
use deno_ast::oxc::span::GetSpan;
use deno_ast::oxc::span::Span;
use deno_core::url::Url;
use deno_error::JsErrorBox;

/// Strips TypeScript types from the code by replacing them with whitespace.
pub fn type_strip(specifier: &Url, code: &str) -> Result<String, JsErrorBox> {
  let allocator = Allocator::default();
  let parsed_source = deno_ast::parse_program(
    &allocator,
    deno_ast::ParseParams {
      specifier: specifier.clone(),
      text: code.into(),
      media_type: MediaType::TypeScript,
      capture_tokens: true,
      scope_analysis: false,
      maybe_source_type: None,
    },
  )
  .map_err(JsErrorBox::from_err)?;
  let text = parsed_source.text();

  let mut collector = Collector {
    tokens: parsed_source.tokens(),
    blanks: Vec::new(),
    removed: Vec::new(),
    forced_semicolons: Vec::new(),
    in_statement_list: false,
    error: None,
  };
  collector.visit_program(parsed_source.program());
  if let Some((span, message)) = collector.error {
    let (line, col) = line_and_col(text, span.start as usize);
    return Err(JsErrorBox::generic(format!(
      "{message} at {specifier}:{line}:{col}"
    )));
  }

  let mut blanks = collector.blanks;
  blanks.sort_by_key(|s| s.start);
  let is_blanked =
    |pos: u32| blanks.iter().any(|s| s.start <= pos && pos < s.end);

  // ASI protection: when a whole statement or class member was removed and
  // the next remaining token could continue the previous statement, start the
  // removed range with a semicolon.
  let tokens = parsed_source.tokens();
  let mut semicolons = collector.forced_semicolons.clone();
  for span in &collector.removed {
    let next = tokens
      .iter()
      .skip(tokens.partition_point(|t| t.start() < span.end))
      .find(|t| !is_blanked(t.start()) && t.kind() != Kind::Eof);
    let Some(next) = next else {
      continue;
    };
    let is_hazard = matches!(
      next.kind(),
      Kind::LParen
        | Kind::LBrack
        | Kind::NoSubstitutionTemplate
        | Kind::TemplateHead
        | Kind::Plus
        | Kind::Minus
        | Kind::Slash
        | Kind::SlashEq
        | Kind::RegExp
    );
    if !is_hazard {
      continue;
    }
    let prev = tokens[..tokens.partition_point(|t| t.start() < span.start)]
      .iter()
      .rev()
      .find(|t| !is_blanked(t.start()));
    let needs_semi = match prev {
      None => false,
      Some(prev) => !matches!(prev.kind(), Kind::Semicolon | Kind::LCurly),
    };
    if needs_semi {
      semicolons.push(span.start as usize);
    }
  }

  let mut output = String::with_capacity(text.len());
  for (index, ch) in text.char_indices() {
    if semicolons.contains(&index) {
      output.push(';');
    } else if ch == '\n' || ch == '\r' || !is_blanked(index as u32) {
      output.push(ch);
    } else {
      // keep both the byte length and the UTF-16 length the same (this
      // matches what swc_ts_fast_strip did)
      match ch.len_utf8() {
        1 => output.push(' '),
        2 => output.push('\u{a0}'),
        3 => output.push('\u{feff}'),
        _ => output.push_str(" \u{feff}"),
      }
    }
  }
  Ok(output)
}

fn line_and_col(text: &str, byte_index: usize) -> (usize, usize) {
  let before = &text[..byte_index.min(text.len())];
  let line = before.matches('\n').count() + 1;
  let line_start = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
  (line, before[line_start..].chars().count() + 1)
}

struct Collector<'t> {
  tokens: &'t [Token],
  blanks: Vec<Span>,
  /// Whole statements or class members that were removed.
  removed: Vec<Span>,
  /// Positions of removed statements that weren't in a statement list (ex.
  /// the body of an `if` statement), which need to be replaced with `;`.
  forced_semicolons: Vec<usize>,
  in_statement_list: bool,
  error: Option<(Span, String)>,
}

impl Collector<'_> {
  fn blank(&mut self, span: Span) {
    if span.start < span.end {
      self.blanks.push(span);
    }
  }

  fn remove(&mut self, span: Span) {
    self.blank(span);
    self.removed.push(span);
  }

  fn unsupported(&mut self, span: Span, what: &str) {
    if self.error.is_none() {
      self.error = Some((
        span,
        format!("{what} is not supported in strip-only mode"),
      ));
    }
  }

  fn tokens_in(&self, start: u32, end: u32) -> impl Iterator<Item = &Token> {
    let from = self.tokens.partition_point(|t| t.start() < start);
    self.tokens[from..]
      .iter()
      .take_while(move |t| t.start() < end)
  }

  fn token_at_or_after(&self, pos: u32) -> Option<&Token> {
    let from = self.tokens.partition_point(|t| t.start() < pos);
    self.tokens.get(from)
  }

  /// Blanks the TypeScript-only modifiers found before a class member key.
  fn blank_modifiers(
    &mut self,
    member_start: u32,
    decorators: &[Decorator],
    key: &PropertyKey,
  ) {
    let start = decorators
      .iter()
      .map(|d| d.span.end)
      .max()
      .unwrap_or(member_start);
    let key_start = key.span().start;
    let spans = self
      .tokens_in(start, key_start)
      .filter(|t| {
        matches!(
          t.kind(),
          Kind::Public
            | Kind::Private
            | Kind::Protected
            | Kind::Readonly
            | Kind::Override
            | Kind::Declare
            | Kind::Abstract
        )
      })
      .map(|t| Span::new(t.start(), t.end()))
      .collect::<Vec<_>>();
    for span in spans {
      self.blank(span);
    }
  }

  /// Blanks an optional `?` or definite `!` that follows a class member key.
  fn blank_key_suffix(&mut self, key: &PropertyKey, kind: Kind) {
    let mut pos = key.span().end;
    if let Some(t) = self.token_at_or_after(pos)
      && t.kind() == Kind::RBrack
    {
      pos = t.end();
    }
    if let Some(t) = self.token_at_or_after(pos)
      && t.kind() == kind
    {
      let span = Span::new(t.start(), t.end());
      self.blank(span);
    }
  }

  fn blank_token_after(&mut self, pos: u32, kind: Kind) {
    if let Some(t) = self.token_at_or_after(pos)
      && t.kind() == kind
    {
      let span = Span::new(t.start(), t.end());
      self.blank(span);
    }
  }

  /// Blanks a list item along with its trailing comma.
  fn blank_list_item(&mut self, span: Span) {
    let mut end = span.end;
    if let Some(t) = self.token_at_or_after(span.end)
      && t.kind() == Kind::Comma
    {
      end = t.end();
    }
    self.blank(Span::new(span.start, end));
  }

  fn handle_export_specifiers(&mut self, specifiers: &[ExportSpecifier]) {
    for specifier in specifiers {
      if specifier.export_kind == ImportOrExportKind::Type {
        self.blank_list_item(specifier.span);
      }
    }
  }

  /// Handles a declaration, returning `true` if it was fully TypeScript only
  /// and should be removed.
  fn is_removable_decl(&mut self, decl: &Declaration) -> bool {
    match decl {
      Declaration::TSTypeAliasDeclaration(_)
      | Declaration::TSInterfaceDeclaration(_)
      | Declaration::TSExternalModuleDeclaration(_)
      | Declaration::TSGlobalDeclaration(_) => true,
      Declaration::VariableDeclaration(d) => d.declare,
      Declaration::FunctionDeclaration(f) => f.declare || f.body.is_none(),
      Declaration::ClassDeclaration(c) => c.declare,
      Declaration::TSEnumDeclaration(e) => {
        if e.declare {
          true
        } else {
          self.unsupported(e.span, "TypeScript enum");
          false
        }
      }
      Declaration::TSNamespaceDeclaration(n) => {
        if !n.declare && n.kind == TSNamespaceDeclarationKind::Module {
          if self.error.is_none() {
            self.error = Some((
              n.span,
              "`module` keyword is not supported. Use `namespace` instead."
                .to_string(),
            ));
          }
          false
        } else if n.declare || !is_namespace_instantiated(n) {
          true
        } else {
          self.unsupported(
            n.span,
            if n.kind == TSNamespaceDeclarationKind::Module {
              "TypeScript module declaration"
            } else {
              "TypeScript namespace declaration"
            },
          );
          false
        }
      }
      Declaration::TSImportEqualsDeclaration(d) => {
        if d.import_kind == ImportOrExportKind::Type {
          true
        } else {
          self.unsupported(d.span, "TypeScript import equals declaration");
          false
        }
      }
    }
  }
}

fn is_namespace_instantiated(n: &TSNamespaceDeclaration) -> bool {
  if n.declare {
    return false;
  }
  match &n.body {
    TSNamespaceDeclarationBody::TSNamespaceDeclaration(n) => {
      is_namespace_instantiated(n)
    }
    TSNamespaceDeclarationBody::TSModuleBlock(block) => {
      block.body.iter().any(is_statement_instantiated)
    }
  }
}

fn is_decl_instantiated(decl: &Declaration) -> bool {
  match decl {
    Declaration::TSTypeAliasDeclaration(_)
    | Declaration::TSInterfaceDeclaration(_) => false,
    Declaration::VariableDeclaration(d) => !d.declare,
    Declaration::FunctionDeclaration(f) => !f.declare,
    Declaration::ClassDeclaration(c) => !c.declare,
    Declaration::TSEnumDeclaration(e) => !e.declare,
    Declaration::TSNamespaceDeclaration(n) => is_namespace_instantiated(n),
    Declaration::TSImportEqualsDeclaration(d) => {
      d.import_kind != ImportOrExportKind::Type
    }
    Declaration::TSExternalModuleDeclaration(_)
    | Declaration::TSGlobalDeclaration(_) => false,
  }
}

fn is_statement_instantiated(stmt: &Statement) -> bool {
  if let Some(decl) = stmt.as_declaration() {
    return is_decl_instantiated(decl);
  }
  match stmt {
    Statement::ExportDeclaration(d) => is_decl_instantiated(&d.declaration),
    Statement::ExportNamedDeclaration(d) => {
      d.export_kind != ImportOrExportKind::Type
        && d
          .specifiers
          .iter()
          .any(|s| s.export_kind != ImportOrExportKind::Type)
    }
    Statement::EmptyStatement(_) => false,
    _ => true,
  }
}

impl Collector<'_> {
  fn visit_statement_inner<'a>(&mut self, stmt: &Statement<'a>) {
    if let Some(decl) = stmt.as_declaration() {
      if self.is_removable_decl(decl) {
        self.remove(stmt.span());
      } else if self.error.is_none() {
        walk::walk_statement(self, stmt);
      }
      return;
    }
    match stmt {
      Statement::ImportDeclaration(d) => {
        if d.import_kind == ImportOrExportKind::Type {
          self.remove(d.span);
        } else if let Some(specifiers) = &d.specifiers {
          for specifier in specifiers {
            if let ImportDeclarationSpecifier::ImportSpecifier(s) = specifier
              && s.import_kind == ImportOrExportKind::Type
            {
              self.blank_list_item(s.span);
            }
          }
        }
      }
      Statement::ExportNamedDeclaration(d) => {
        if d.export_kind == ImportOrExportKind::Type {
          self.remove(d.span);
        } else {
          self.handle_export_specifiers(&d.specifiers);
        }
      }
      Statement::ExportFromDeclaration(d) => {
        if d.export_kind == ImportOrExportKind::Type {
          self.remove(d.span);
        } else {
          self.handle_export_specifiers(&d.specifiers);
        }
      }
      Statement::ExportAllDeclaration(d) => {
        if d.export_kind == ImportOrExportKind::Type {
          self.remove(d.span);
        }
      }
      Statement::ExportDeclaration(d) => {
        if self.is_removable_decl(&d.declaration) {
          self.remove(d.span);
        } else if self.error.is_none() {
          walk::walk_statement(self, stmt);
        }
      }
      Statement::ExportDefaultDeclaration(d) => match &d.declaration {
        ExportDefaultDeclarationKind::TSInterfaceDeclaration(_) => {
          self.remove(d.span);
        }
        ExportDefaultDeclarationKind::FunctionDeclaration(f)
          if f.body.is_none() =>
        {
          self.remove(d.span);
        }
        _ => walk::walk_statement(self, stmt),
      },
      Statement::TSExportAssignment(d) => {
        self.unsupported(d.span, "TypeScript export assignment");
      }
      Statement::TSNamespaceExportDeclaration(d) => {
        self.remove(d.span);
      }
      _ => walk::walk_statement(self, stmt),
    }
  }
}

impl<'a> Visit<'a> for Collector<'_> {
  fn visit_statements(
    &mut self,
    stmts: &deno_ast::oxc::allocator::Vec<'a, Statement<'a>>,
  ) {
    for stmt in stmts {
      self.in_statement_list = true;
      self.visit_statement(stmt);
    }
  }

  fn visit_statement(&mut self, stmt: &Statement<'a>) {
    let in_statement_list = std::mem::replace(&mut self.in_statement_list, false);
    if self.error.is_some() {
      return;
    }
    let removed_count = self.removed.len();
    self.visit_statement_inner(stmt);
    if !in_statement_list
      && self.removed.len() > removed_count
      && self.removed.last().map(|s| s.start) == Some(stmt.span().start)
    {
      self.forced_semicolons.push(stmt.span().start as usize);
    }
  }


  fn visit_ts_type_annotation(&mut self, it: &TSTypeAnnotation<'a>) {
    self.blank(it.span);
  }

  fn visit_ts_type_parameter_declaration(
    &mut self,
    it: &TSTypeParameterDeclaration<'a>,
  ) {
    self.blank(it.span);
  }

  fn visit_ts_type_parameter_instantiation(
    &mut self,
    it: &TSTypeParameterInstantiation<'a>,
  ) {
    self.blank(it.span);
  }

  fn visit_ts_this_parameter(&mut self, it: &TSThisParameter<'a>) {
    self.blank_list_item(it.span);
  }

  fn visit_ts_as_expression(&mut self, it: &TSAsExpression<'a>) {
    self.blank(Span::new(it.expression.span().end, it.span.end));
    self.visit_expression(&it.expression);
  }

  fn visit_ts_satisfies_expression(&mut self, it: &TSSatisfiesExpression<'a>) {
    self.blank(Span::new(it.expression.span().end, it.span.end));
    self.visit_expression(&it.expression);
  }

  fn visit_ts_non_null_expression(&mut self, it: &TSNonNullExpression<'a>) {
    self.blank(Span::new(it.span.end - 1, it.span.end));
    self.visit_expression(&it.expression);
  }

  fn visit_ts_type_assertion(&mut self, it: &TSTypeAssertion<'a>) {
    if self.error.is_none() {
      self.error = Some((
        it.span,
        "The angle-bracket syntax for type assertions, `<T>expr`, is not supported in type strip mode. Instead, use the 'as' syntax: `expr as T`.".to_string(),
      ));
    }
  }

  fn visit_variable_declarator(&mut self, it: &VariableDeclarator<'a>) {
    if it.definite {
      self.blank_token_after(it.id.span().end, Kind::Bang);
    }
    walk::walk_variable_declarator(self, it);
  }

  fn visit_formal_parameter(&mut self, it: &FormalParameter<'a>) {
    if it.accessibility.is_some() || it.readonly || it.r#override {
      self.unsupported(it.pattern.span(), "TypeScript parameter property");
      return;
    }
    if it.optional {
      self.blank_token_after(it.pattern.span().end, Kind::Question);
    }
    walk::walk_formal_parameter(self, it);
  }

  fn visit_class(&mut self, it: &Class<'a>) {
    if it.r#abstract {
      let start = it
        .decorators
        .iter()
        .map(|d| d.span.end)
        .max()
        .unwrap_or(it.span.start);
      let span = self
        .tokens_in(start, it.span.end)
        .find(|t| t.kind() == Kind::Abstract)
        .map(|t| Span::new(t.start(), t.end()));
      if let Some(span) = span {
        self.blank(span);
      }
    }
    if let (Some(first), Some(last)) = (it.implements.first(), it.implements.last())
    {
      let implements_start = self
        .tokens_in(it.span.start, first.span.start)
        .filter(|t| t.kind() == Kind::Implements)
        .last()
        .map(|t| t.start())
        .unwrap_or(first.span.start);
      self.blank(Span::new(implements_start, last.span.end));
    }
    for decorator in &it.decorators {
      self.visit_decorator(decorator);
    }
    if let Some(type_parameters) = &it.type_parameters {
      self.visit_ts_type_parameter_declaration(type_parameters);
    }
    if let Some(heritage) = &it.heritage {
      self.visit_expression(&heritage.expression);
      if let Some(type_arguments) = &heritage.type_arguments {
        self.visit_ts_type_parameter_instantiation(type_arguments);
      }
    }
    for element in &it.body.body {
      if self.error.is_some() {
        return;
      }
      match element {
        ClassElement::TSIndexSignature(s) => self.remove(s.span),
        ClassElement::MethodDefinition(m) => {
          if m.r#type == MethodDefinitionType::TSAbstractMethodDefinition
            || m.value.body.is_none()
          {
            self.remove(m.span);
            continue;
          }
          self.blank_modifiers(m.span.start, &m.decorators, &m.key);
          if m.optional {
            self.blank_key_suffix(&m.key, Kind::Question);
          }
          self.visit_class_element(element);
        }
        ClassElement::PropertyDefinition(p) => {
          if p.declare
            || p.r#type == PropertyDefinitionType::TSAbstractPropertyDefinition
          {
            self.remove(p.span);
            continue;
          }
          self.blank_modifiers(p.span.start, &p.decorators, &p.key);
          if p.optional {
            self.blank_key_suffix(&p.key, Kind::Question);
          }
          if p.definite {
            self.blank_key_suffix(&p.key, Kind::Bang);
          }
          self.visit_class_element(element);
        }
        ClassElement::AccessorProperty(p) => {
          if p.r#type == AccessorPropertyType::TSAbstractAccessorProperty {
            self.remove(p.span);
            continue;
          }
          self.blank_modifiers(p.span.start, &p.decorators, &p.key);
          if p.definite {
            self.blank_key_suffix(&p.key, Kind::Bang);
          }
          self.visit_class_element(element);
        }
        ClassElement::StaticBlock(_) => self.visit_class_element(element),
      }
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn strip(code: &str) -> Result<String, String> {
    let specifier = Url::parse("file:///test.ts").unwrap();
    type_strip(&specifier, code).map_err(|e| e.to_string())
  }

  #[test]
  fn strips_types() {
    assert_eq!(strip("const a: number = 1;").unwrap(), "const a         = 1;");
    assert_eq!(
      strip("function f<T>(this: Window, a?: T, ...r: number[]): void {}")
        .unwrap(),
      "function f   (              a    , ...r          )       {}"
    );
    assert_eq!(
      strip("let x = y as any; let z = w!; let q = v satisfies T;").unwrap(),
      "let x = y       ; let z = w ; let q = v            ;"
    );
    assert_eq!(
      strip("import { type A, b } from './a.ts';").unwrap(),
      "import {         b } from './a.ts';"
    );
    assert_eq!(
      strip("const s: 'é😀' = 'é😀' as 'é😀';").unwrap(),
      "const s   \u{a0} \u{feff}  = 'é😀'     \u{a0} \u{feff} ;"
    );
  }

  #[test]
  fn asi() {
    assert_eq!(
      strip("let x = 1\ninterface A {}\n(1)").unwrap(),
      "let x = 1\n;             \n(1)"
    );
    assert_eq!(
      strip("if (a) interface I {}").unwrap(),
      "if (a) ;             "
    );
  }

  #[test]
  fn unsupported() {
    assert!(strip("enum A { B }").is_err());
    assert!(strip("namespace A { export const a = 1; }").is_err());
    assert!(strip("module M { export type T = 1 }").is_err());
    assert!(strip("class A { constructor(private a: string) {} }").is_err());
    assert!(strip("export = 1;").is_err());
    assert!(strip("let a = <any>b;").is_err());
    assert!(strip("import a = require('a');").is_err());
  }
}
