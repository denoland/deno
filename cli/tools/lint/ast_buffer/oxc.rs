// Copyright 2018-2026 the Deno authors. MIT license.

//! Serializes an oxc AST into the TS-ESTree shaped buffer consumed by the
//! JS lint plugin host (`cli/js/40_lint.js`).
//!
//! This was originally written against swc's AST. The output is kept
//! identical to what the swc based serializer produced, including some of
//! its quirks, so that plugins see the same AST shape as before.

use std::borrow::Cow;

use deno_ast::MediaType;
use deno_ast::ParsedSource;
use deno_ast::oxc::allocator::Allocator;
use deno_ast::oxc::ast::ast::*;
use deno_ast::oxc::ast_visit::Visit;
use deno_ast::oxc::ast_visit::walk;
use deno_ast::oxc::span::GetSpan;
use deno_ast::oxc::span::Span;
use deno_ast::oxc::str::JSStr;
use deno_ast::oxc::syntax::scope::ScopeFlags;
use deno_ast::oxc::syntax::xml_entities::decode_entities;

use super::buffer::AstBufSerializer;
use super::buffer::CommentKind;
use super::buffer::NodeRef;
use super::ts_estree::MethodKind as TsEstreeMethodKind;
use super::ts_estree::PlusMinusTrue;
use super::ts_estree::PropertyKind as TsEstreePropertyKind;
use super::ts_estree::SourceKind;
use super::ts_estree::TsEsTreeBuilder;
use super::ts_estree::TsKeywordKind;
use super::ts_estree::TsModuleKind;
use crate::util::text_encoding::Utf16Map;

pub fn serialize_oxc_to_buffer(
  parsed_source: &ParsedSource,
  utf16_map: &Utf16Map,
) -> Vec<u8> {
  let program = parsed_source.program();
  let mut s = Serializer {
    ctx: TsEsTreeBuilder::new(),
    src: program.source_text,
    extend_ident_span: false,
    extend_pattern_span: false,
    declarator_start: None,
    allocator: Allocator::default(),
  };

  let mut children = Vec::with_capacity(program.body.len());
  for directive in &program.directives {
    children.push(s.serialize_directive(directive));
  }
  for stmt in &program.body {
    children.push(s.serialize_stmt(stmt));
  }

  // swc's program span starts at the first token and ends at the last one
  let first = program
    .directives
    .first()
    .map(|d| d.span)
    .or_else(|| program.body.first().map(|s| s.span()));
  let last = program
    .body
    .last()
    .map(|s| s.span())
    .or_else(|| program.directives.last().map(|d| d.span));
  let mut span = match (first, last) {
    // decorators in front of `export` aren't part of the export declaration
    (Some(_), Some(last)) => {
      Span::new(s.skip_trivia(0).min(last.end), last.end)
    }
    _ => Span::default(),
  };
  // the hashbang was part of swc's program
  if let Some(hashbang) = &program.hashbang {
    span = Span::new(0, span.end.max(hashbang.span.end));
  }

  let source_kind = if is_module(parsed_source) {
    SourceKind::Module
  } else {
    SourceKind::Script
  };
  s.ctx.write_program(&span, source_kind, children);

  for comment in parsed_source.comments() {
    let kind = if comment.is_line() {
      CommentKind::Line
    } else {
      CommentKind::Block
    };
    let text = comment.content_span().source_text(s.src);
    s.ctx.write_comment(kind, text, &comment.span);
  }

  s.ctx.map_utf8_spans_to_utf16(utf16_map);
  s.ctx.serialize()
}

/// swc parsed a program as a module once it encountered module syntax:
/// module declarations (including `import x = y` in TypeScript),
/// `import.meta` and `await` in a top level statement outside of nested
/// statements and functions.
fn is_module(parsed_source: &ParsedSource) -> bool {
  let program = parsed_source.program();
  if matches!(
    parsed_source.media_type(),
    MediaType::Mjs
      | MediaType::Mts
      | MediaType::Dmts
      | MediaType::Cts
      | MediaType::Dcts
  ) {
    return true;
  }
  if !parsed_source.module_record().import_metas.is_empty()
    || program.body.iter().any(|stmt| {
      stmt.as_module_declaration().is_some()
        || matches!(stmt, Statement::TSImportEqualsDeclaration(_))
    })
  {
    return true;
  }
  let mut finder = TopLevelAwaitFinder {
    depth: 0,
    found: false,
  };
  for stmt in &program.body {
    finder.visit_statement(stmt);
    if finder.found {
      return true;
    }
  }
  false
}

struct TopLevelAwaitFinder {
  depth: u32,
  found: bool,
}

impl<'a> Visit<'a> for TopLevelAwaitFinder {
  fn visit_statement(&mut self, it: &Statement<'a>) {
    // only expressions of top level statements count
    if self.depth == 0 && !self.found {
      self.depth += 1;
      walk::walk_statement(self, it);
      self.depth -= 1;
    }
  }

  fn visit_await_expression(&mut self, _it: &AwaitExpression<'a>) {
    self.found = true;
  }

  fn visit_variable_declaration(&mut self, it: &VariableDeclaration<'a>) {
    if it.kind == VariableDeclarationKind::AwaitUsing {
      self.found = true;
    }
    walk::walk_variable_declaration(self, it);
  }

  fn visit_function(&mut self, _it: &Function<'a>, _flags: ScopeFlags) {}

  fn visit_arrow_function_expression(
    &mut self,
    _it: &ArrowFunctionExpression<'a>,
  ) {
  }
}

fn js_str_lossy<'a>(value: JSStr<'a>) -> Cow<'a, str> {
  match value.as_str() {
    Some(s) => Cow::Borrowed(s),
    None => Cow::Owned(String::from_utf16_lossy(
      &value.encode_utf16().collect::<Vec<_>>(),
    )),
  }
}

fn accessibility_to_str(accessibility: TSAccessibility) -> String {
  match accessibility {
    TSAccessibility::Public => "public".to_string(),
    TSAccessibility::Protected => "protected".to_string(),
    TSAccessibility::Private => "private".to_string(),
  }
}

fn plus_minus(
  value: Option<TSMappedTypeModifierOperator>,
) -> Option<PlusMinusTrue> {
  value.map(|v| match v {
    TSMappedTypeModifierOperator::True => PlusMinusTrue::True,
    TSMappedTypeModifierOperator::Plus => PlusMinusTrue::Plus,
    TSMappedTypeModifierOperator::Minus => PlusMinusTrue::Minus,
  })
}

/// Extend the span of a pattern to cover its type annotation, like swc
/// does for array, object and rest patterns.
fn extend_span(span: Span, type_ann: Option<&TSTypeAnnotation>) -> Span {
  match type_ann {
    Some(type_ann) if type_ann.span.end > span.end => {
      Span::new(span.start, type_ann.span.end)
    }
    _ => span,
  }
}

#[derive(Clone, Copy)]
enum ChainLink<'b, 'a> {
  Member(&'b MemberExpression<'a>),
  Call(&'b CallExpression<'a>),
  NonNull(&'b TSNonNullExpression<'a>),
  Other(&'b Expression<'a>),
}

impl<'b, 'a> ChainLink<'b, 'a> {
  fn from_expr(expr: &'b Expression<'a>) -> Self {
    match expr {
      Expression::CallExpression(call) => ChainLink::Call(call),
      Expression::TSNonNullExpression(non_null) => ChainLink::NonNull(non_null),
      expr => match expr.as_member_expression() {
        Some(member) => ChainLink::Member(member),
        None => ChainLink::Other(expr),
      },
    }
  }

  /// Whether this element or one in front of it is an optional link.
  fn has_optional(self) -> bool {
    match self {
      ChainLink::Member(member) => {
        member.optional() || Self::from_expr(member.object()).has_optional()
      }
      ChainLink::Call(call) => {
        call.optional || Self::from_expr(&call.callee).has_optional()
      }
      ChainLink::NonNull(non_null) => {
        Self::from_expr(&non_null.expression).has_optional()
      }
      ChainLink::Other(_) => false,
    }
  }
}

struct Serializer<'s> {
  ctx: TsEsTreeBuilder,
  src: &'s str,
  /// swc parsed arrow function parameters as expressions first, which made
  /// the span of a top level identifier parameter cover its type annotation.
  extend_ident_span: bool,
  /// swc extended the span of array and object patterns of parameters to
  /// cover their type annotation.
  extend_pattern_span: bool,
  declarator_start: Option<u32>,
  /// Scratch allocator for decoding JSX entities.
  allocator: Allocator,
}

impl Serializer<'_> {
  /// The span of the `...` token at or after `start`. swc used the span of
  /// the `...` token for spread elements.
  fn dot3_span(&self, span: Span) -> Span {
    let start = span.start as usize;
    let end = (span.end as usize).min(self.src.len());
    let offset = self
      .src
      .get(start..end)
      .and_then(|s| s.find("..."))
      .unwrap_or(0) as u32;
    Span::new(span.start + offset, span.start + offset + 3)
  }

  /// The position of the first token at or after `pos`.
  fn skip_trivia(&self, pos: u32) -> u32 {
    let bytes = self.src.as_bytes();
    let mut i = pos as usize;
    while i < bytes.len() {
      let rest = &self.src[i..];
      if rest.starts_with("//") {
        i += rest.find('\n').unwrap_or(rest.len());
      } else if rest.starts_with("/*") {
        i += rest.find("*/").map_or(rest.len(), |end| end + 2);
      } else if let Some(c) = rest.chars().next()
        && c.is_whitespace()
      {
        i += c.len_utf8();
      } else {
        break;
      }
    }
    i as u32
  }

  /// Find the span starting at the first `{` in `span`.
  fn block_span_in(&self, span: Span) -> Span {
    let start = span.start as usize;
    let end = (span.end as usize).min(self.src.len());
    let offset = self
      .src
      .get(start..end)
      .and_then(|s| s.find('{'))
      .unwrap_or(0) as u32;
    Span::new(span.start + offset, span.end)
  }

  fn serialize_directive(&mut self, directive: &Directive) -> NodeRef {
    let expr = self.serialize_str(&directive.expression);
    self.ctx.write_expr_stmt(&directive.span, expr)
  }

  fn serialize_stmts(
    &mut self,
    directives: &[Directive],
    stmts: &[Statement],
  ) -> Vec<NodeRef> {
    let mut out = Vec::with_capacity(directives.len() + stmts.len());
    for directive in directives {
      out.push(self.serialize_directive(directive));
    }
    for stmt in stmts {
      out.push(self.serialize_stmt(stmt));
    }
    out
  }

  fn serialize_block(&mut self, block: &BlockStatement) -> NodeRef {
    let children = self.serialize_stmts(&[], &block.body);
    self.ctx.write_block_stmt(&block.span, children)
  }

  fn serialize_fn_body(&mut self, body: &FunctionBody) -> NodeRef {
    let children = self.serialize_stmts(&body.directives, &body.statements);
    self.ctx.write_block_stmt(&body.span, children)
  }

  // ---------------------------------------------------------------------
  // Module declarations
  // ---------------------------------------------------------------------

  fn serialize_import_attrs(
    &mut self,
    with_clause: &Option<oxc_box::Box<WithClause>>,
  ) -> Vec<NodeRef> {
    let Some(with_clause) = with_clause else {
      return vec![];
    };
    with_clause
      .with_entries
      .iter()
      .map(|attr| {
        let key = match &attr.key {
          ImportAttributeKey::Identifier(ident) => {
            self.serialize_ident_name(ident)
          }
          ImportAttributeKey::StringLiteral(lit) => self.serialize_str(lit),
        };
        let value = self.serialize_str(&attr.value);
        self.ctx.write_import_attr(&attr.span, key, value)
      })
      .collect()
  }

  fn serialize_module_export_name(
    &mut self,
    name: &ModuleExportName,
  ) -> NodeRef {
    match name {
      ModuleExportName::IdentifierName(ident) => {
        self.serialize_ident_name(ident)
      }
      ModuleExportName::IdentifierReference(ident) => {
        self.serialize_ident_ref(ident)
      }
      ModuleExportName::StringLiteral(lit) => self.serialize_str(lit),
    }
  }

  fn serialize_module_decl(&mut self, decl: &ModuleDeclaration) -> NodeRef {
    match decl {
      ModuleDeclaration::ImportDeclaration(node) => {
        let src = self.serialize_str(&node.source);
        let attrs = self.serialize_import_attrs(&node.with_clause);

        let specifiers = node
          .specifiers
          .iter()
          .flatten()
          .map(|spec| match spec {
            ImportDeclarationSpecifier::ImportSpecifier(spec) => {
              let local = self.serialize_binding_ident(&spec.local, None);
              let imported = self.serialize_module_export_name(&spec.imported);
              self.ctx.write_import_spec(
                &spec.span,
                spec.import_kind.is_type(),
                local,
                imported,
              )
            }
            ImportDeclarationSpecifier::ImportDefaultSpecifier(spec) => {
              let local = self.serialize_binding_ident(&spec.local, None);
              self.ctx.write_import_default_spec(&spec.span, local)
            }
            ImportDeclarationSpecifier::ImportNamespaceSpecifier(spec) => {
              let local = self.serialize_binding_ident(&spec.local, None);
              self.ctx.write_import_ns_spec(&spec.span, local)
            }
          })
          .collect::<Vec<_>>();

        self.ctx.write_import_decl(
          &node.span,
          node.import_kind.is_type(),
          src,
          specifiers,
          attrs,
        )
      }
      ModuleDeclaration::ExportDeclaration(node) => {
        if let Declaration::TSImportEqualsDeclaration(import_equals) =
          &node.declaration
        {
          // swc represented `export import a = b` as a single node
          return self.serialize_ts_import_equals(&node.span, import_equals);
        }
        let is_type_only = matches!(
          &node.declaration,
          Declaration::TSInterfaceDeclaration(_)
            | Declaration::TSTypeAliasDeclaration(_)
            | Declaration::TSEnumDeclaration(_)
            | Declaration::TSExternalModuleDeclaration(_)
            | Declaration::TSNamespaceDeclaration(_)
            | Declaration::TSGlobalDeclaration(_)
        );
        let decl = match &node.declaration {
          Declaration::ClassDeclaration(class) => {
            self.serialize_class_decl(class, Some(node.span.start))
          }
          decl => self.serialize_decl(decl),
        };
        self.ctx.write_export_named_decl(
          &node.span,
          is_type_only,
          vec![],
          None,
          vec![],
          Some(decl),
        )
      }
      ModuleDeclaration::ExportNamedDeclaration(node) => {
        let specifiers = self.serialize_export_specifiers(&node.specifiers);
        self.ctx.write_export_named_decl(
          &node.span,
          node.export_kind.is_type(),
          specifiers,
          None,
          vec![],
          None,
        )
      }
      ModuleDeclaration::ExportFromDeclaration(node) => {
        let attrs = self.serialize_import_attrs(&node.with_clause);
        let source = self.serialize_str(&node.source);
        let specifiers = self.serialize_export_specifiers(&node.specifiers);
        self.ctx.write_export_named_decl(
          &node.span,
          node.export_kind.is_type(),
          specifiers,
          Some(source),
          attrs,
          None,
        )
      }
      ModuleDeclaration::ExportDefaultDeclaration(node) => {
        let (is_type_only, decl) = match &node.declaration {
          ExportDefaultDeclarationKind::ClassDeclaration(class) => (
            false,
            self.serialize_class_decl(class, Some(node.span.start)),
          ),
          ExportDefaultDeclarationKind::FunctionDeclaration(func) => {
            (false, self.serialize_fn_decl(func, true))
          }
          ExportDefaultDeclarationKind::TSInterfaceDeclaration(decl) => {
            (true, self.serialize_ts_interface(decl))
          }
          kind => {
            let expr = kind
              .as_expression()
              .map_or(NodeRef(0), |expr| self.serialize_expr(expr));
            (false, expr)
          }
        };
        self
          .ctx
          .write_export_default_decl(&node.span, is_type_only, decl)
      }
      ModuleDeclaration::ExportAllDeclaration(node) => {
        let src = self.serialize_str(&node.source);
        let attrs = self.serialize_import_attrs(&node.with_clause);
        let exported = node
          .exported
          .as_ref()
          .map(|name| self.serialize_module_export_name(name));
        self.ctx.write_export_all_decl(
          &node.span,
          node.export_kind.is_type(),
          src,
          exported,
          attrs,
        )
      }
      ModuleDeclaration::TSExportAssignment(node) => {
        let expr = self.serialize_expr(&node.expression);
        self.ctx.write_export_assign(&node.span, expr)
      }
      ModuleDeclaration::TSNamespaceExportDeclaration(node) => {
        let decl = self.serialize_ident_name(&node.id);
        self.ctx.write_export_ts_namespace(&node.span, decl)
      }
    }
  }

  fn serialize_export_specifiers(
    &mut self,
    specifiers: &[ExportSpecifier],
  ) -> Vec<NodeRef> {
    specifiers
      .iter()
      .map(|spec| {
        let local = self.serialize_module_export_name(&spec.local);
        let exported = self.serialize_module_export_name(&spec.exported);
        self.ctx.write_export_spec(
          &spec.span,
          spec.export_kind.is_type(),
          local,
          exported,
        )
      })
      .collect()
  }

  fn serialize_ts_import_equals(
    &mut self,
    span: &Span,
    node: &TSImportEqualsDeclaration,
  ) -> NodeRef {
    let ident = self.serialize_binding_ident(&node.id, None);
    let module_ref = match &node.module_reference {
      TSModuleReference::ExternalModuleReference(external) => {
        let expr = self.serialize_str(&external.expression);
        self.ctx.write_ts_external_mod_ref(&external.span, expr)
      }
      TSModuleReference::IdentifierReference(ident) => {
        self.serialize_ident_ref(ident)
      }
      TSModuleReference::QualifiedName(name) => {
        self.serialize_ts_qualified_name(name)
      }
    };
    self.ctx.write_export_ts_import_equals(
      span,
      node.import_kind.is_type(),
      ident,
      module_ref,
    )
  }

  // ---------------------------------------------------------------------
  // Statements
  // ---------------------------------------------------------------------

  fn serialize_stmt(&mut self, stmt: &Statement) -> NodeRef {
    match stmt {
      Statement::BlockStatement(node) => self.serialize_block(node),
      Statement::EmptyStatement(_) => NodeRef(0),
      Statement::DebuggerStatement(node) => {
        self.ctx.write_debugger_stmt(&node.span)
      }
      Statement::WithStatement(node) => {
        let obj = self.serialize_expr(&node.object);
        let body = self.serialize_stmt(&node.body);
        self.ctx.write_with_stmt(&node.span, obj, body)
      }
      Statement::ReturnStatement(node) => {
        let arg = node.argument.as_ref().map(|arg| self.serialize_expr(arg));
        self.ctx.write_return_stmt(&node.span, arg)
      }
      Statement::LabeledStatement(node) => {
        let ident = self.serialize_label(&node.label);
        let stmt = self.serialize_stmt(&node.body);
        self.ctx.write_labeled_stmt(&node.span, ident, stmt)
      }
      Statement::BreakStatement(node) => {
        let arg = node.label.as_ref().map(|label| self.serialize_label(label));
        self.ctx.write_break_stmt(&node.span, arg)
      }
      Statement::ContinueStatement(node) => {
        let arg = node.label.as_ref().map(|label| self.serialize_label(label));
        self.ctx.write_continue_stmt(&node.span, arg)
      }
      Statement::IfStatement(node) => {
        let test = self.serialize_expr(&node.test);
        let cons = self.serialize_stmt(&node.consequent);
        let alt = node.alternate.as_ref().map(|alt| self.serialize_stmt(alt));
        self.ctx.write_if_stmt(&node.span, test, cons, alt)
      }
      Statement::SwitchStatement(node) => {
        let disc = self.serialize_expr(&node.discriminant);
        let cases = node
          .cases
          .iter()
          .map(|case| {
            let test = case.test.as_ref().map(|test| self.serialize_expr(test));
            let cons = case
              .consequent
              .iter()
              .map(|cons| self.serialize_stmt(cons))
              .collect::<Vec<_>>();
            self.ctx.write_switch_case(&case.span, test, cons)
          })
          .collect::<Vec<_>>();
        self.ctx.write_switch_stmt(&node.span, disc, cases)
      }
      Statement::ThrowStatement(node) => {
        let arg = self.serialize_expr(&node.argument);
        self.ctx.write_throw_stmt(&node.span, arg)
      }
      Statement::TryStatement(node) => {
        let block = self.serialize_block(&node.block);
        let handler = node.handler.as_ref().map(|catch| {
          let param = catch.param.as_ref().map(|param| {
            self.serialize_binding_pattern(
              &param.pattern,
              param.type_annotation.as_deref(),
              false,
              None,
            )
          });
          let body = self.serialize_block(&catch.body);
          self.ctx.write_catch_clause(&catch.span, param, body)
        });
        let finalizer = node
          .finalizer
          .as_ref()
          .map(|finalizer| self.serialize_block(finalizer));
        self
          .ctx
          .write_try_stmt(&node.span, block, handler, finalizer)
      }
      Statement::WhileStatement(node) => {
        let test = self.serialize_expr(&node.test);
        let stmt = self.serialize_stmt(&node.body);
        self.ctx.write_while_stmt(&node.span, test, stmt)
      }
      Statement::DoWhileStatement(node) => {
        let expr = self.serialize_expr(&node.test);
        let stmt = self.serialize_stmt(&node.body);
        self.ctx.write_do_while_stmt(&node.span, expr, stmt)
      }
      Statement::ForStatement(node) => {
        let init = node.init.as_ref().map(|init| match init {
          ForStatementInit::VariableDeclaration(decl) => {
            self.serialize_var_decl(decl)
          }
          init => init
            .as_expression()
            .map_or(NodeRef(0), |expr| self.serialize_expr(expr)),
        });
        let test = node.test.as_ref().map(|expr| self.serialize_expr(expr));
        let update = node.update.as_ref().map(|expr| self.serialize_expr(expr));
        let body = self.serialize_stmt(&node.body);
        self
          .ctx
          .write_for_stmt(&node.span, init, test, update, body)
      }
      Statement::ForInStatement(node) => {
        let left = self.serialize_for_left(&node.left);
        let right = self.serialize_expr(&node.right);
        let body = self.serialize_stmt(&node.body);
        self.ctx.write_for_in_stmt(&node.span, left, right, body)
      }
      Statement::ForOfStatement(node) => {
        let left = self.serialize_for_left(&node.left);
        let right = self.serialize_expr(&node.right);
        let body = self.serialize_stmt(&node.body);
        self
          .ctx
          .write_for_of_stmt(&node.span, node.r#await, left, right, body)
      }
      Statement::ExpressionStatement(node) => {
        let expr = self.serialize_expr(&node.expression);
        self.ctx.write_expr_stmt(&node.span, expr)
      }
      stmt => {
        if let Some(decl) = stmt.as_declaration() {
          self.serialize_decl(decl)
        } else if let Some(decl) = stmt.as_module_declaration() {
          self.serialize_module_decl(decl)
        } else {
          NodeRef(0)
        }
      }
    }
  }

  fn serialize_for_left(&mut self, left: &ForStatementLeft) -> NodeRef {
    match left {
      ForStatementLeft::VariableDeclaration(decl) => {
        if matches!(
          decl.kind,
          VariableDeclarationKind::Using | VariableDeclarationKind::AwaitUsing
        ) {
          // swc's declarator of a `using` in a for head started at `using`
          self.declarator_start = Some(decl.span.start);
        }
        let node = self.serialize_var_decl(decl);
        self.declarator_start = None;
        node
      }
      left => left
        .as_assignment_target()
        .map_or(NodeRef(0), |target| self.serialize_assign_target(target)),
    }
  }

  // ---------------------------------------------------------------------
  // Declarations
  // ---------------------------------------------------------------------

  fn serialize_decl(&mut self, decl: &Declaration) -> NodeRef {
    match decl {
      Declaration::VariableDeclaration(node) => self.serialize_var_decl(node),
      Declaration::FunctionDeclaration(node) => {
        self.serialize_fn_decl(node, false)
      }
      Declaration::ClassDeclaration(node) => {
        self.serialize_class_decl(node, None)
      }
      Declaration::TSTypeAliasDeclaration(node) => {
        let ident = self.serialize_binding_ident(&node.id, None);
        let type_ann = self.serialize_ts_type(&node.type_annotation);
        let type_param =
          self.maybe_serialize_ts_type_param_decl(&node.type_parameters);
        self.ctx.write_ts_type_alias(
          &node.span,
          node.declare,
          ident,
          type_param,
          type_ann,
        )
      }
      Declaration::TSInterfaceDeclaration(node) => {
        self.serialize_ts_interface(node)
      }
      Declaration::TSEnumDeclaration(node) => {
        let id = self.serialize_binding_ident(&node.id, None);
        let members = node
          .body
          .members
          .iter()
          .map(|member| {
            let ident = match &member.id {
              TSEnumMemberName::Identifier(ident) => {
                self.serialize_ident_name(ident)
              }
              TSEnumMemberName::String(lit)
              | TSEnumMemberName::ComputedString(lit) => {
                self.serialize_str(lit)
              }
              TSEnumMemberName::ComputedTemplateString(tpl) => {
                self.serialize_tpl(tpl)
              }
            };
            let init = member
              .initializer
              .as_ref()
              .map(|init| self.serialize_expr(init));
            self.ctx.write_ts_enum_member(&member.span, ident, init)
          })
          .collect::<Vec<_>>();
        // swc used the span of the declaration for the body
        let body = self.ctx.write_ts_enum_body(&node.span, members);
        self
          .ctx
          .write_ts_enum(&node.span, node.declare, node.r#const, id, body)
      }
      Declaration::TSExternalModuleDeclaration(node) => {
        let ident = self.serialize_str(&node.id);
        let body = node
          .body
          .as_ref()
          .map(|body| self.serialize_ts_module_block(body));
        self.ctx.write_ts_module_decl(
          &node.span,
          node.declare,
          TsModuleKind::Module,
          ident,
          body,
        )
      }
      Declaration::TSNamespaceDeclaration(node) => {
        self.serialize_ts_namespace(node, TsModuleKind::Module)
      }
      Declaration::TSGlobalDeclaration(node) => {
        let ident = self.ctx.write_identifier(
          &node.global_span,
          "global",
          false,
          None,
          None,
        );
        let body = self.serialize_ts_module_block(&node.body);
        self.ctx.write_ts_module_decl(
          &node.span,
          node.declare,
          TsModuleKind::Global,
          ident,
          Some(body),
        )
      }
      Declaration::TSImportEqualsDeclaration(node) => {
        self.serialize_ts_import_equals(&node.span, node)
      }
    }
  }

  fn serialize_ts_namespace(
    &mut self,
    node: &TSNamespaceDeclaration,
    kind: TsModuleKind,
  ) -> NodeRef {
    let ident = self.serialize_binding_ident(&node.id, None);
    let body = match &node.body {
      TSNamespaceDeclarationBody::TSModuleBlock(block) => {
        self.serialize_ts_module_block(block)
      }
      TSNamespaceDeclarationBody::TSNamespaceDeclaration(nested) => {
        self.serialize_ts_namespace(nested, TsModuleKind::Namespace)
      }
    };
    self.ctx.write_ts_module_decl(
      &node.span,
      node.declare,
      kind,
      ident,
      Some(body),
    )
  }

  fn serialize_ts_module_block(&mut self, block: &TSModuleBlock) -> NodeRef {
    let items = self.serialize_stmts(&block.directives, &block.body);
    self.ctx.write_ts_module_block(&block.span, items)
  }

  fn serialize_var_decl(&mut self, node: &VariableDeclaration) -> NodeRef {
    let children = node
      .declarations
      .iter()
      .map(|decl| {
        let ident = self.serialize_binding_pattern(
          &decl.id,
          decl.type_annotation.as_deref(),
          false,
          None,
        );
        let init = decl.init.as_ref().map(|init| self.serialize_expr(init));
        let mut span = decl.span;
        if let Some(start) = self.declarator_start {
          span.start = start;
        }
        self
          .ctx
          .write_var_declarator(&span, ident, init, decl.definite)
      })
      .collect::<Vec<_>>();

    let (kind, declare) = match node.kind {
      VariableDeclarationKind::Var => ("var", node.declare),
      VariableDeclarationKind::Let => ("let", node.declare),
      VariableDeclarationKind::Const => ("const", node.declare),
      VariableDeclarationKind::Using => ("using", false),
      VariableDeclarationKind::AwaitUsing => ("await using", false),
    };
    self.ctx.write_var_decl(&node.span, declare, kind, children)
  }

  /// `with_param_decorators` mirrors whether swc serialized the parameters
  /// with their decorators (which also adds an empty `decorators` array to
  /// identifiers).
  fn serialize_fn_decl(
    &mut self,
    func: &Function,
    with_param_decorators: bool,
  ) -> NodeRef {
    let ident = func
      .id
      .as_ref()
      .map(|ident| self.serialize_binding_ident(ident, None));
    let type_params =
      self.maybe_serialize_ts_type_param_decl(&func.type_parameters);
    let params = self.serialize_params(
      &func.params,
      func.this_param.as_deref(),
      with_param_decorators,
    );
    let return_type = self.maybe_serialize_ts_type_ann(&func.return_type);
    let body = func.body.as_ref().map(|body| self.serialize_fn_body(body));

    if let Some(body) = body {
      self.ctx.write_fn_decl(
        &func.span,
        func.declare,
        func.r#async,
        func.generator,
        ident,
        type_params,
        return_type,
        body,
        params,
      )
    } else {
      self.ctx.write_ts_decl_fn(
        &func.span,
        func.declare,
        func.r#async,
        func.generator,
        ident,
        type_params,
        return_type,
        params,
      )
    }
  }

  fn serialize_fn_expr(&mut self, func: &Function) -> NodeRef {
    self.serialize_fn_expr_with_span(func, &func.span)
  }

  fn serialize_fn_expr_with_span(
    &mut self,
    func: &Function,
    span: &Span,
  ) -> NodeRef {
    let ident = func
      .id
      .as_ref()
      .map(|ident| self.serialize_binding_ident(ident, None));
    let type_params =
      self.maybe_serialize_ts_type_param_decl(&func.type_parameters);
    let params =
      self.serialize_params(&func.params, func.this_param.as_deref(), true);
    let return_type = self.maybe_serialize_ts_type_ann(&func.return_type);
    let body = func.body.as_ref().map(|body| self.serialize_fn_body(body));

    self.ctx.write_fn_expr(
      span,
      func.r#async,
      func.generator,
      ident,
      type_params,
      params,
      return_type,
      body,
    )
  }

  fn serialize_ts_interface(
    &mut self,
    node: &TSInterfaceDeclaration,
  ) -> NodeRef {
    let ident_id = self.serialize_binding_ident(&node.id, None);
    let type_param =
      self.maybe_serialize_ts_type_param_decl(&node.type_parameters);

    let extend_ids = node
      .extends
      .iter()
      .map(|item| {
        let expr = self.serialize_ts_type_name_as_expr(&item.type_name);
        let type_args = item
          .type_arguments
          .as_ref()
          .map(|args| self.serialize_ts_param_inst(args));
        self
          .ctx
          .write_ts_interface_heritage(&item.span, expr, type_args)
      })
      .collect::<Vec<_>>();

    let body_elem_ids = node
      .body
      .body
      .iter()
      .map(|item| self.serialize_ts_signature(item))
      .collect::<Vec<_>>();
    let body_pos = self
      .ctx
      .write_ts_interface_body(&node.body.span, body_elem_ids);

    self.ctx.write_ts_interface_decl(
      &node.span,
      node.declare,
      ident_id,
      type_param,
      extend_ids,
      body_pos,
    )
  }

  // ---------------------------------------------------------------------
  // Classes
  // ---------------------------------------------------------------------

  fn serialize_class_parts(
    &mut self,
    class: &Class,
    span: &Span,
  ) -> (Option<NodeRef>, Option<NodeRef>, Vec<NodeRef>, NodeRef) {
    let ident = class
      .id
      .as_ref()
      .map(|ident| self.serialize_binding_ident(ident, None));
    let super_class = class
      .heritage
      .as_ref()
      .map(|heritage| self.serialize_expr(&heritage.expression));
    let implements = class
      .implements
      .iter()
      .map(|item| {
        let expr = self.serialize_ts_type_name_as_expr(&item.expression);
        let type_args = item
          .type_arguments
          .as_ref()
          .map(|args| self.serialize_ts_param_inst(args));
        self
          .ctx
          .write_ts_class_implements(&item.span, expr, type_args)
      })
      .collect::<Vec<_>>();
    let members = class
      .body
      .body
      .iter()
      .map(|member| self.serialize_class_member(member))
      .collect::<Vec<_>>();
    // swc used the span of the class for its body
    let body = self.ctx.write_class_body(span, members);
    (ident, super_class, implements, body)
  }

  /// `export_start` is the start of the export declaration of the class.
  fn serialize_class_decl(
    &mut self,
    class: &Class,
    export_start: Option<u32>,
  ) -> NodeRef {
    // swc's class span didn't include decorators after `export`
    let mut span = class.span;
    if let (Some(export_start), Some(last)) =
      (export_start, class.decorators.last())
      && class.decorators[0].span.start > export_start
    {
      span.start = self.skip_trivia(last.span.end);
    }
    let (ident, super_class, implements, body) =
      self.serialize_class_parts(class, &span);
    let decorators = self.serialize_decorators(&class.decorators);
    self.ctx.write_class_decl(
      &span,
      false,
      class.r#abstract,
      ident,
      super_class,
      implements,
      body,
      decorators,
    )
  }

  fn serialize_class_expr(&mut self, class: &Class) -> NodeRef {
    let type_params =
      self.maybe_serialize_ts_type_param_decl(&class.type_parameters);
    let (ident, super_class, implements, body) =
      self.serialize_class_parts(class, &class.span);
    let super_type_args = class
      .heritage
      .as_ref()
      .and_then(|heritage| heritage.type_arguments.as_ref())
      .map(|args| self.serialize_ts_param_inst(args));
    self.ctx.write_class_expr(
      &class.span,
      false,
      class.r#abstract,
      ident,
      super_class,
      super_type_args,
      type_params,
      implements,
      body,
    )
  }

  fn serialize_class_member(&mut self, member: &ClassElement) -> NodeRef {
    match member {
      ClassElement::MethodDefinition(node) => {
        if node.kind == MethodDefinitionKind::Constructor {
          self.serialize_constructor(node)
        } else {
          self.serialize_class_method(node)
        }
      }
      ClassElement::PropertyDefinition(node) => {
        let a11y = node.accessibility.map(accessibility_to_str);
        let key = self.serialize_prop_key(&node.key);
        let is_private = matches!(node.key, PropertyKey::PrivateIdentifier(_));
        let value = node.value.as_ref().map(|expr| self.serialize_expr(expr));
        let decorators = self.serialize_decorators(&node.decorators);
        let type_ann = self.maybe_serialize_ts_type_ann(&node.type_annotation);

        if node.r#type == PropertyDefinitionType::TSAbstractPropertyDefinition {
          self.ctx.write_ts_abstract_prop_def(
            &node.span,
            false,
            node.optional,
            node.r#override,
            node.r#static,
            node.definite,
            node.readonly,
            node.declare,
            a11y,
            decorators,
            key,
            type_ann,
          )
        } else {
          self.ctx.write_class_prop(
            &node.span,
            !is_private && node.declare,
            false,
            node.optional,
            node.r#override,
            node.readonly,
            node.r#static,
            a11y,
            decorators,
            key,
            value,
            type_ann,
          )
        }
      }
      ClassElement::AccessorProperty(node) => {
        let a11y = node.accessibility.map(accessibility_to_str);
        let decorators = self.serialize_decorators(&node.decorators);
        let key = self.serialize_prop_key(&node.key);
        let value = node.value.as_ref().map(|expr| self.serialize_expr(expr));
        self.ctx.write_accessor_property(
          &node.span,
          false,
          false,
          false,
          node.r#override,
          false,
          node.r#static,
          a11y,
          decorators,
          key,
          value,
        )
      }
      ClassElement::TSIndexSignature(node) => self.serialize_ts_index_sig(node),
      ClassElement::StaticBlock(node) => {
        let children = self.serialize_stmts(&[], &node.body);
        let block_span = self.block_span_in(node.span);
        let body = self.ctx.write_block_stmt(&block_span, children);
        self.ctx.write_static_block(&node.span, body)
      }
    }
  }

  fn serialize_constructor(&mut self, node: &MethodDefinition) -> NodeRef {
    let a11y = node.accessibility.map(accessibility_to_str);
    let key = self.serialize_prop_key(&node.key);
    let func = &node.value;

    let mut params = Vec::new();
    if let Some(this_param) = &func.this_param {
      params.push(self.serialize_this_param(this_param, None));
    }
    for param in &func.params.items {
      if param.accessibility.is_some() || param.readonly || param.r#override {
        let decorators = self.serialize_decorators(&param.decorators);
        let parameter = self.serialize_formal_param(param, None);
        // swc used the accessibility of the constructor here
        let a11y = node.accessibility.map(accessibility_to_str);
        params.push(self.ctx.write_ts_param_prop(
          &param.span,
          param.r#override,
          param.readonly,
          a11y,
          decorators,
          parameter,
        ));
      } else {
        params.push(self.serialize_formal_param(param, None));
      }
    }
    if let Some(rest) = &func.params.rest {
      params.push(self.serialize_rest_param(rest, None));
    }

    let body = func.body.as_ref().map(|body| self.serialize_fn_body(body));
    let value = self
      .ctx
      .write_fn_expr(&node.span, false, false, None, None, params, None, body);

    self.ctx.write_class_method(
      &node.span,
      false,
      false,
      node.optional,
      false,
      false,
      TsEstreeMethodKind::Constructor,
      a11y,
      key,
      value,
      vec![],
    )
  }

  fn serialize_class_method(&mut self, node: &MethodDefinition) -> NodeRef {
    let key = self.serialize_prop_key(&node.key);
    let func = &node.value;

    let kind = match node.kind {
      MethodDefinitionKind::Get => TsEstreeMethodKind::Get,
      MethodDefinitionKind::Set => TsEstreeMethodKind::Set,
      MethodDefinitionKind::Method | MethodDefinitionKind::Constructor => {
        TsEstreeMethodKind::Method
      }
    };

    let type_params =
      self.maybe_serialize_ts_type_param_decl(&func.type_parameters);
    let params =
      self.serialize_params(&func.params, func.this_param.as_deref(), true);
    let return_type = self.maybe_serialize_ts_type_ann(&func.return_type);
    let body = func.body.as_ref().map(|body| self.serialize_fn_body(body));

    let value = if let Some(body) = body {
      // swc's function spanned the whole method
      self.ctx.write_fn_expr(
        &node.span,
        func.r#async,
        func.generator,
        None,
        type_params,
        params,
        return_type,
        Some(body),
      )
    } else {
      self.ctx.write_ts_empty_body_fn_expr(
        &node.span,
        false,
        false,
        func.r#async,
        func.generator,
        type_params,
        params,
        return_type,
      )
    };

    let a11y = node.accessibility.map(accessibility_to_str);

    if node.r#type == MethodDefinitionType::TSAbstractMethodDefinition {
      self.ctx.write_ts_abstract_method_def(
        &node.span,
        false,
        node.optional,
        node.r#override,
        false,
        a11y,
        key,
        value,
      )
    } else {
      let decorators = self.serialize_decorators(&node.decorators);
      self.ctx.write_class_method(
        &node.span,
        false,
        false,
        node.optional,
        node.r#override,
        node.r#static,
        kind,
        a11y,
        key,
        value,
        decorators,
      )
    }
  }

  fn serialize_decorators(&mut self, decorators: &[Decorator]) -> Vec<NodeRef> {
    decorators
      .iter()
      .map(|deco| {
        let expr = self.serialize_expr(&deco.expression);
        self.ctx.write_decorator(&deco.span, expr)
      })
      .collect()
  }

  // ---------------------------------------------------------------------
  // Parameters and patterns
  // ---------------------------------------------------------------------

  fn serialize_params(
    &mut self,
    params: &FormalParameters,
    this_param: Option<&TSThisParameter>,
    with_decorators: bool,
  ) -> Vec<NodeRef> {
    let mut out = Vec::with_capacity(params.items.len() + 2);
    if let Some(this_param) = this_param {
      let decorators = with_decorators.then(Vec::new);
      out.push(self.serialize_this_param(this_param, decorators));
    }
    for param in &params.items {
      let decorators =
        with_decorators.then(|| self.serialize_decorators(&param.decorators));
      out.push(self.serialize_formal_param(param, decorators));
    }
    if let Some(rest) = &params.rest {
      let decorators =
        with_decorators.then(|| self.serialize_decorators(&rest.decorators));
      out.push(self.serialize_rest_param(rest, decorators));
    }
    out
  }

  fn serialize_arrow_params(
    &mut self,
    params: &FormalParameters,
  ) -> Vec<NodeRef> {
    let mut out = Vec::with_capacity(params.items.len() + 1);
    for param in &params.items {
      self.extend_ident_span = true;
      out.push(self.serialize_formal_param(param, None));
    }
    self.extend_ident_span = false;
    if let Some(rest) = &params.rest {
      if rest.type_annotation.is_none() {
        // swc's span of an untyped rest parameter didn't include the `...`
        let arg = self.serialize_binding_pattern(
          &rest.rest.argument,
          None,
          false,
          None,
        );
        let span = rest.rest.argument.span();
        out.push(self.ctx.write_rest_elem(&span, None, arg, None));
      } else {
        out.push(self.serialize_rest_param(rest, None));
      }
    }
    out
  }

  fn serialize_this_param(
    &mut self,
    param: &TSThisParameter,
    decorators: Option<Vec<NodeRef>>,
  ) -> NodeRef {
    let type_ann = self.maybe_serialize_ts_type_ann(&param.type_annotation);
    self.ctx.write_identifier(
      &param.this_span,
      "this",
      false,
      type_ann,
      decorators,
    )
  }

  fn serialize_formal_param(
    &mut self,
    param: &FormalParameter,
    decorators: Option<Vec<NodeRef>>,
  ) -> NodeRef {
    self.extend_pattern_span = true;
    if let Some(init) = &param.initializer {
      let left = self.serialize_binding_pattern(
        &param.pattern,
        param.type_annotation.as_deref(),
        param.optional,
        None,
      );
      let right = self.serialize_expr(init);
      let span = Span::new(param.pattern.span().start, init.span().end);
      self.ctx.write_assign_pat(&span, left, right, decorators)
    } else {
      self.serialize_binding_pattern(
        &param.pattern,
        param.type_annotation.as_deref(),
        param.optional,
        decorators,
      )
    }
  }

  fn serialize_rest_param(
    &mut self,
    rest: &FormalParameterRest,
    decorators: Option<Vec<NodeRef>>,
  ) -> NodeRef {
    let type_ann = self.maybe_serialize_ts_type_ann(&rest.type_annotation);
    let arg =
      self.serialize_binding_pattern(&rest.rest.argument, None, false, None);
    let span = extend_span(rest.rest.span, rest.type_annotation.as_deref());
    self.ctx.write_rest_elem(&span, type_ann, arg, decorators)
  }

  fn serialize_binding_pattern(
    &mut self,
    pat: &BindingPattern,
    type_ann: Option<&TSTypeAnnotation>,
    optional: bool,
    decorators: Option<Vec<NodeRef>>,
  ) -> NodeRef {
    let extend_ident_span = std::mem::take(&mut self.extend_ident_span);
    let extend_pattern_span = std::mem::take(&mut self.extend_pattern_span);
    match pat {
      BindingPattern::BindingIdentifier(ident) => {
        let span = if extend_ident_span {
          extend_span(ident.span, type_ann)
        } else {
          ident.span
        };
        let type_ann = type_ann.map(|t| self.serialize_ts_type_ann(t));
        self.ctx.write_identifier(
          &span,
          ident.name.as_str(),
          optional,
          type_ann,
          decorators,
        )
      }
      BindingPattern::ArrayPattern(node) => {
        let span = if extend_pattern_span {
          extend_span(node.span, type_ann)
        } else {
          node.span
        };
        let type_ann = type_ann.map(|t| self.serialize_ts_type_ann(t));
        let mut children = node
          .elements
          .iter()
          .map(|elem| {
            elem.as_binding_pattern().map_or(NodeRef(0), |pat| {
              self.serialize_binding_pattern(pat, None, false, None)
            })
          })
          .collect::<Vec<_>>();
        if let Some(rest) = &node.rest {
          children.push(self.serialize_binding_rest(rest));
        }
        self
          .ctx
          .write_arr_pat(&span, optional, type_ann, children, decorators)
      }
      BindingPattern::ObjectPattern(node) => {
        let span = if extend_pattern_span {
          extend_span(node.span, type_ann)
        } else {
          node.span
        };
        let type_ann = type_ann.map(|t| self.serialize_ts_type_ann(t));
        let mut children = node
          .properties
          .iter()
          .map(|prop| self.serialize_binding_property(prop, &span))
          .collect::<Vec<_>>();
        if let Some(rest) = &node.rest {
          children.push(self.serialize_binding_rest(rest));
        }
        self
          .ctx
          .write_obj_pat(&span, optional, type_ann, children, decorators)
      }
      BindingPattern::AssignmentPattern(node) => {
        let left =
          self.serialize_binding_pattern(&node.left, type_ann, optional, None);
        let right = self.serialize_expr(&node.right);
        self
          .ctx
          .write_assign_pat(&node.span, left, right, decorators)
      }
    }
  }

  fn serialize_binding_rest(&mut self, rest: &BindingRestElement) -> NodeRef {
    let arg = self.serialize_binding_pattern(&rest.argument, None, false, None);
    self.ctx.write_rest_elem(&rest.span, None, arg, None)
  }

  fn serialize_binding_property(
    &mut self,
    prop: &BindingProperty,
    obj_span: &Span,
  ) -> NodeRef {
    if prop.shorthand {
      // swc used the span of the object pattern for shorthand properties
      let (ident, init) = match &prop.value {
        BindingPattern::BindingIdentifier(ident) => (ident.as_ref(), None),
        BindingPattern::AssignmentPattern(assign) => match &assign.left {
          BindingPattern::BindingIdentifier(ident) => {
            (ident.as_ref(), Some(assign))
          }
          _ => return NodeRef(0),
        },
        _ => return NodeRef(0),
      };
      let key = self.serialize_binding_ident(ident, None);
      let mut value = self.serialize_binding_ident(ident, None);
      if let Some(assign) = init {
        let expr = self.serialize_expr(&assign.right);
        value = self.ctx.write_assign_pat(&assign.span, value, expr, None);
      }
      self.ctx.write_property(
        obj_span,
        init.is_none(),
        false,
        false,
        TsEstreePropertyKind::Init,
        key,
        value,
      )
    } else {
      let computed = prop.key.is_computed();
      let key = self.serialize_prop_key(&prop.key);
      let value =
        self.serialize_binding_pattern(&prop.value, None, false, None);
      self.ctx.write_property(
        &prop.span,
        false,
        computed,
        false,
        TsEstreePropertyKind::Init,
        key,
        value,
      )
    }
  }

  fn serialize_assign_target(&mut self, target: &AssignmentTarget) -> NodeRef {
    if let Some(simple) = target.as_simple_assignment_target() {
      return self.serialize_simple_assign_target(simple);
    }
    match target {
      AssignmentTarget::ArrayAssignmentTarget(node) => {
        let mut children = node
          .elements
          .iter()
          .map(|elem| {
            elem
              .as_assignment_target_maybe_default()
              .map_or(NodeRef(0), |elem| {
                self.serialize_assign_target_maybe_default(elem)
              })
          })
          .collect::<Vec<_>>();
        if let Some(rest) = &node.rest {
          children.push(self.serialize_assign_target_rest(rest));
        }
        self
          .ctx
          .write_arr_pat(&node.span, false, None, children, None)
      }
      AssignmentTarget::ObjectAssignmentTarget(node) => {
        let mut children = node
          .properties
          .iter()
          .map(|prop| match prop {
            AssignmentTargetProperty::AssignmentTargetPropertyIdentifier(
              prop,
            ) => {
              let key = self.serialize_ident_ref(&prop.binding);
              let mut value = self.serialize_ident_ref(&prop.binding);
              if let Some(init) = &prop.init {
                let expr = self.serialize_expr(init);
                value =
                  self.ctx.write_assign_pat(&prop.span, value, expr, None);
              }
              // swc used the span of the object pattern for shorthand
              // properties
              self.ctx.write_property(
                &node.span,
                prop.init.is_none(),
                false,
                false,
                TsEstreePropertyKind::Init,
                key,
                value,
              )
            }
            AssignmentTargetProperty::AssignmentTargetPropertyProperty(
              prop,
            ) => {
              let computed = prop.name.is_computed();
              let key = self.serialize_prop_key(&prop.name);
              let value =
                self.serialize_assign_target_maybe_default(&prop.binding);
              self.ctx.write_property(
                &prop.span,
                false,
                computed,
                false,
                TsEstreePropertyKind::Init,
                key,
                value,
              )
            }
          })
          .collect::<Vec<_>>();
        if let Some(rest) = &node.rest {
          children.push(self.serialize_assign_target_rest(rest));
        }
        self
          .ctx
          .write_obj_pat(&node.span, false, None, children, None)
      }
      _ => NodeRef(0),
    }
  }

  fn serialize_assign_target_rest(
    &mut self,
    rest: &AssignmentTargetRest,
  ) -> NodeRef {
    let arg = self.serialize_assign_target(&rest.target);
    self.ctx.write_rest_elem(&rest.span, None, arg, None)
  }

  fn serialize_assign_target_maybe_default(
    &mut self,
    target: &AssignmentTargetMaybeDefault,
  ) -> NodeRef {
    match target {
      AssignmentTargetMaybeDefault::AssignmentTargetWithDefault(node) => {
        let left = self.serialize_assign_target(&node.binding);
        let right = self.serialize_expr(&node.init);
        self.ctx.write_assign_pat(&node.span, left, right, None)
      }
      target => target
        .as_assignment_target()
        .map_or(NodeRef(0), |target| self.serialize_assign_target(target)),
    }
  }

  fn serialize_simple_assign_target(
    &mut self,
    target: &SimpleAssignmentTarget,
  ) -> NodeRef {
    match target {
      SimpleAssignmentTarget::AssignmentTargetIdentifier(ident) => {
        self.serialize_ident_ref(ident)
      }
      SimpleAssignmentTarget::TSAsExpression(node) => {
        self.serialize_ts_as(node)
      }
      SimpleAssignmentTarget::TSSatisfiesExpression(node) => {
        let expr = self.serialize_expr(&node.expression);
        let type_ann = self.serialize_ts_type(&node.type_annotation);
        self.ctx.write_ts_satisfies_expr(&node.span, expr, type_ann)
      }
      SimpleAssignmentTarget::TSNonNullExpression(node) => {
        let expr = self.serialize_expr(&node.expression);
        self.ctx.write_ts_non_null(&node.span, expr)
      }
      SimpleAssignmentTarget::TSTypeAssertion(node) => {
        let expr = self.serialize_expr(&node.expression);
        let type_ann = self.serialize_ts_type(&node.type_annotation);
        self.ctx.write_ts_type_assertion(&node.span, expr, type_ann)
      }
      target => target
        .as_member_expression()
        .map_or(NodeRef(0), |member| self.serialize_member_expr(member)),
    }
  }

  // ---------------------------------------------------------------------
  // Identifiers and literals
  // ---------------------------------------------------------------------

  fn serialize_ident_name(&mut self, ident: &IdentifierName) -> NodeRef {
    self.ctx.write_identifier(
      &ident.span,
      ident.name.as_str(),
      false,
      None,
      None,
    )
  }

  fn serialize_ident_ref(&mut self, ident: &IdentifierReference) -> NodeRef {
    self.ctx.write_identifier(
      &ident.span,
      ident.name.as_str(),
      false,
      None,
      None,
    )
  }

  fn serialize_label(&mut self, ident: &LabelIdentifier) -> NodeRef {
    self.ctx.write_identifier(
      &ident.span,
      ident.name.as_str(),
      false,
      None,
      None,
    )
  }

  fn serialize_binding_ident(
    &mut self,
    ident: &BindingIdentifier,
    type_ann: Option<NodeRef>,
  ) -> NodeRef {
    self.ctx.write_identifier(
      &ident.span,
      ident.name.as_str(),
      false,
      type_ann,
      None,
    )
  }

  fn serialize_private_name(&mut self, node: &PrivateIdentifier) -> NodeRef {
    self
      .ctx
      .write_private_identifier(&node.span, node.name.as_str())
  }

  fn serialize_prop_key(&mut self, key: &PropertyKey) -> NodeRef {
    match key {
      PropertyKey::StaticIdentifier(ident) => self.serialize_ident_name(ident),
      PropertyKey::StaticStringLiteral(lit) => self.serialize_str(lit),
      PropertyKey::StaticNumericLiteral(lit) => self.serialize_num(lit),
      PropertyKey::StaticBigIntLiteral(lit) => self.serialize_bigint(lit),
      PropertyKey::PrivateIdentifier(ident) => {
        self.serialize_private_name(ident)
      }
      key => key
        .as_expression()
        .map_or(NodeRef(0), |expr| self.serialize_expr(expr)),
    }
  }

  fn serialize_str(&mut self, node: &StringLiteral) -> NodeRef {
    let value = js_str_lossy(node.value);
    let raw = match &node.raw {
      Some(raw) => Cow::Borrowed(raw.as_str()),
      None => value.clone(),
    };
    self.ctx.write_str_lit(&node.span, &value, &raw)
  }

  fn serialize_num(&mut self, node: &NumericLiteral) -> NodeRef {
    let raw = match &node.raw {
      Some(raw) => raw.as_str().to_string(),
      None => format!("{}", node.value),
    };
    self.ctx.write_num_lit(&node.span, &raw, &raw)
  }

  fn serialize_bigint(&mut self, node: &BigIntLiteral) -> NodeRef {
    let raw = match &node.raw {
      Some(raw) => raw.as_str().to_string(),
      None => format!("{}n", node.value.as_str()),
    };
    let bigint_value = raw.strip_suffix('n').unwrap_or(&raw).to_string();
    self.ctx.write_bigint_lit(
      &node.span,
      node.value.as_str(),
      &raw,
      &bigint_value,
    )
  }

  fn serialize_regex(&mut self, node: &RegExpLiteral) -> NodeRef {
    let pattern = node.regex.pattern.text.as_str();
    let flags = match &node.raw {
      Some(raw) => raw
        .as_str()
        .rsplit_once('/')
        .map(|(_, flags)| flags.to_string())
        .unwrap_or_default(),
      None => node.regex.flags.to_string(),
    };
    let raw = format!("/{}/{}", pattern, flags);
    self
      .ctx
      .write_regex_lit(&node.span, pattern, &flags, &raw, &raw)
  }

  fn serialize_tpl_quasis(
    &mut self,
    quasis: &[TemplateElement],
  ) -> Vec<NodeRef> {
    quasis
      .iter()
      .map(|quasi| {
        let cooked = quasi
          .value
          .cooked
          .map(js_str_lossy)
          .unwrap_or(Cow::Borrowed(""));
        self.ctx.write_template_elem(
          &quasi.span,
          quasi.tail,
          quasi.value.raw.as_str(),
          &cooked,
        )
      })
      .collect()
  }

  fn serialize_tpl(&mut self, node: &TemplateLiteral) -> NodeRef {
    let quasis = self.serialize_tpl_quasis(&node.quasis);
    let exprs = node
      .expressions
      .iter()
      .map(|expr| self.serialize_expr(expr))
      .collect::<Vec<_>>();
    self.ctx.write_template_lit(&node.span, quasis, exprs)
  }

  // ---------------------------------------------------------------------
  // Expressions
  // ---------------------------------------------------------------------

  fn serialize_spread(&mut self, spread: &SpreadElement) -> NodeRef {
    let expr = self.serialize_expr(&spread.argument);
    // swc used the span of the `...` token
    let span = self.dot3_span(spread.span);
    self.ctx.write_spread(&span, expr)
  }

  fn serialize_args(&mut self, args: &[Argument]) -> Vec<NodeRef> {
    args
      .iter()
      .map(|arg| match arg {
        Argument::SpreadElement(spread) => self.serialize_spread(spread),
        arg => arg
          .as_expression()
          .map_or(NodeRef(0), |expr| self.serialize_expr(expr)),
      })
      .collect()
  }

  fn serialize_member_expr(&mut self, member: &MemberExpression) -> NodeRef {
    match member {
      MemberExpression::ComputedMemberExpression(node) => {
        let obj = self.serialize_expr(&node.object);
        let prop = self.serialize_expr(&node.expression);
        self
          .ctx
          .write_member_expr(&node.span, node.optional, true, obj, prop)
      }
      MemberExpression::StaticMemberExpression(node) => {
        let obj = self.serialize_expr(&node.object);
        let prop = self.serialize_ident_name(&node.property);
        self
          .ctx
          .write_member_expr(&node.span, node.optional, false, obj, prop)
      }
      MemberExpression::PrivateFieldExpression(node) => {
        let obj = self.serialize_expr(&node.object);
        let prop = self.serialize_private_name(&node.field);
        self
          .ctx
          .write_member_expr(&node.span, node.optional, false, obj, prop)
      }
    }
  }

  fn serialize_call_expr(&mut self, node: &CallExpression) -> NodeRef {
    let callee = self.serialize_expr(&node.callee);
    let type_args = node
      .type_arguments
      .as_ref()
      .map(|args| self.serialize_ts_param_inst(args));
    let args = self.serialize_args(&node.arguments);
    self
      .ctx
      .write_call_expr(&node.span, node.optional, callee, type_args, args)
  }

  fn serialize_ts_as(&mut self, node: &TSAsExpression) -> NodeRef {
    let expr = self.serialize_expr(&node.expression);
    let type_ann = match &node.type_annotation {
      // swc had a dedicated node for `as const` and used its span for the
      // synthesized `const` type reference
      TSType::TSTypeReference(type_ref)
        if type_ref.type_arguments.is_none()
          && matches!(
            &type_ref.type_name,
            TSTypeName::IdentifierReference(ident) if ident.name == "const"
          ) =>
      {
        let type_name = self
          .ctx
          .write_identifier(&node.span, "const", false, None, None);
        self.ctx.write_ts_type_ref(&node.span, type_name, None)
      }
      type_ann => self.serialize_ts_type(type_ann),
    };
    self.ctx.write_ts_as_expr(&node.span, expr, type_ann)
  }

  fn serialize_expr(&mut self, expr: &Expression) -> NodeRef {
    match expr {
      Expression::BooleanLiteral(node) => {
        self.ctx.write_bool_lit(&node.span, node.value)
      }
      Expression::NullLiteral(node) => self.ctx.write_null_lit(&node.span),
      Expression::NumericLiteral(node) => self.serialize_num(node),
      Expression::BigIntLiteral(node) => self.serialize_bigint(node),
      Expression::RegExpLiteral(node) => self.serialize_regex(node),
      Expression::StringLiteral(node) => self.serialize_str(node),
      Expression::TemplateLiteral(node) => self.serialize_tpl(node),
      Expression::Identifier(node) => self.serialize_ident_ref(node),
      Expression::Super(node) => self.ctx.write_super(&node.span),
      Expression::ThisExpression(node) => self.ctx.write_this_expr(&node.span),
      Expression::ArrayExpression(node) => {
        let elems = node
          .elements
          .iter()
          .map(|elem| match elem {
            ArrayExpressionElement::SpreadElement(spread) => {
              self.serialize_spread(spread)
            }
            ArrayExpressionElement::Elision(_) => NodeRef(0),
            elem => elem
              .as_expression()
              .map_or(NodeRef(0), |expr| self.serialize_expr(expr)),
          })
          .collect::<Vec<_>>();
        self.ctx.write_arr_expr(&node.span, elems)
      }
      Expression::ObjectExpression(node) => {
        let props = node
          .properties
          .iter()
          .map(|prop| self.serialize_object_prop(prop))
          .collect::<Vec<_>>();
        self.ctx.write_obj_expr(&node.span, props)
      }
      Expression::FunctionExpression(node) => self.serialize_fn_expr(node),
      Expression::ArrowFunctionExpression(node) => {
        let type_param =
          self.maybe_serialize_ts_type_param_decl(&node.type_parameters);
        // swc parsed generic async arrow functions like other functions
        let params = if node.r#async && node.type_parameters.is_some() {
          self.serialize_params(&node.params, None, false)
        } else {
          self.serialize_arrow_params(&node.params)
        };
        let body = match &node.body {
          ArrowFunctionBody::FunctionBody(body) => self.serialize_fn_body(body),
          body => body
            .as_expression()
            .map_or(NodeRef(0), |expr| self.serialize_expr(expr)),
        };
        let return_type = self.maybe_serialize_ts_type_ann(&node.return_type);
        self.ctx.write_arrow_fn_expr(
          &node.span,
          node.r#async,
          false,
          type_param,
          params,
          return_type,
          body,
        )
      }
      Expression::UnaryExpression(node) => {
        let arg = self.serialize_expr(&node.argument);
        self
          .ctx
          .write_unary_expr(&node.span, node.operator.as_str(), arg)
      }
      Expression::UpdateExpression(node) => {
        let arg = self.serialize_simple_assign_target(&node.argument);
        self.ctx.write_update_expr(
          &node.span,
          node.prefix,
          node.operator.as_str(),
          arg,
        )
      }
      Expression::BinaryExpression(node) => {
        let left = self.serialize_expr(&node.left);
        let right = self.serialize_expr(&node.right);
        self
          .ctx
          .write_bin_expr(&node.span, node.operator.as_str(), left, right)
      }
      Expression::PrivateInExpression(node) => {
        let left = self.serialize_private_name(&node.left);
        let right = self.serialize_expr(&node.right);
        self.ctx.write_bin_expr(&node.span, "in", left, right)
      }
      Expression::LogicalExpression(node) => {
        let left = self.serialize_expr(&node.left);
        let right = self.serialize_expr(&node.right);
        self.ctx.write_logical_expr(
          &node.span,
          node.operator.as_str(),
          left,
          right,
        )
      }
      Expression::AssignmentExpression(node) => {
        let left = self.serialize_assign_target(&node.left);
        let right = self.serialize_expr(&node.right);
        self.ctx.write_assignment_expr(
          &node.span,
          node.operator.as_str(),
          left,
          right,
        )
      }
      Expression::ConditionalExpression(node) => {
        let test = self.serialize_expr(&node.test);
        let cons = self.serialize_expr(&node.consequent);
        let alt = self.serialize_expr(&node.alternate);
        self.ctx.write_conditional_expr(&node.span, test, cons, alt)
      }
      Expression::CallExpression(node) => self.serialize_call_expr(node),
      Expression::ImportExpression(node) => {
        let source = self.serialize_expr(&node.source);
        let options = node
          .options
          .as_ref()
          .map(|options| self.serialize_expr(options));
        self.ctx.write_import_expr(&node.span, source, options)
      }
      Expression::NewExpression(node) => {
        let mut callee = self.serialize_expr(&node.callee);
        let args = self.serialize_args(&node.arguments);
        let mut type_args = node
          .type_arguments
          .as_ref()
          .map(|args| self.serialize_ts_param_inst(args));
        // swc parsed `new Foo<T>` without arguments as an instantiation
        // expression callee
        if let Some(args) = &node.type_arguments
          && node.arguments.is_empty()
          && !node.span.source_text(self.src).ends_with(')')
        {
          let span = Span::new(node.callee.span().start, args.span.end);
          callee = self.ctx.write_ts_inst_expr(
            &span,
            callee,
            type_args.take().unwrap(),
          );
        }
        self.ctx.write_new_expr(&node.span, callee, type_args, args)
      }
      Expression::SequenceExpression(node) => {
        let children = node
          .expressions
          .iter()
          .map(|expr| self.serialize_expr(expr))
          .collect::<Vec<_>>();
        self.ctx.write_sequence_expr(&node.span, children)
      }
      Expression::TaggedTemplateExpression(node) => {
        let tag = self.serialize_expr(&node.tag);
        let type_param = node
          .type_arguments
          .as_ref()
          .map(|args| self.serialize_ts_param_inst(args));
        let quasi = self.serialize_tpl(&node.quasi);
        self
          .ctx
          .write_tagged_template_expr(&node.span, tag, type_param, quasi)
      }
      Expression::ClassExpression(node) => self.serialize_class_expr(node),
      Expression::YieldExpression(node) => {
        let arg = node.argument.as_ref().map(|arg| self.serialize_expr(arg));
        self.ctx.write_yield_expr(&node.span, node.delegate, arg)
      }
      Expression::ImportMeta(node) => {
        // swc used the span of the whole meta property for both identifiers
        let meta = self
          .ctx
          .write_identifier(&node.span, "import", false, None, None);
        let prop = self
          .ctx
          .write_identifier(&node.span, "meta", false, None, None);
        self.ctx.write_meta_prop(&node.span, meta, prop)
      }
      Expression::NewTarget(node) => {
        let meta = self
          .ctx
          .write_identifier(&node.span, "new", false, None, None);
        let prop = self
          .ctx
          .write_identifier(&node.span, "target", false, None, None);
        self.ctx.write_meta_prop(&node.span, meta, prop)
      }
      Expression::AwaitExpression(node) => {
        let arg = self.serialize_expr(&node.argument);
        self.ctx.write_await_expr(&node.span, arg)
      }
      Expression::ParenthesizedExpression(node) => {
        // Paren nodes are treated as a syntax only thing in TSEStree
        // and are never materialized to actual AST nodes.
        self.serialize_expr(&node.expression)
      }
      Expression::ChainExpression(node) => {
        self.serialize_chain_expr(node, &node.span)
      }
      Expression::JSXElement(node) => self.serialize_jsx_element(node),
      Expression::JSXFragment(node) => self.serialize_jsx_fragment(node),
      Expression::TSAsExpression(node) => self.serialize_ts_as(node),
      Expression::TSSatisfiesExpression(node) => {
        let expr = self.serialize_expr(&node.expression);
        let type_ann = self.serialize_ts_type(&node.type_annotation);
        self.ctx.write_ts_satisfies_expr(&node.span, expr, type_ann)
      }
      Expression::TSTypeAssertion(node) => {
        let expr = self.serialize_expr(&node.expression);
        let type_ann = self.serialize_ts_type(&node.type_annotation);
        self.ctx.write_ts_type_assertion(&node.span, expr, type_ann)
      }
      Expression::TSNonNullExpression(node) => {
        let expr = self.serialize_expr(&node.expression);
        self.ctx.write_ts_non_null(&node.span, expr)
      }
      Expression::TSInstantiationExpression(node) => {
        let expr = match &node.expression {
          // swc's optional chain covered the type arguments, ex. `a?.b<c>`
          Expression::ChainExpression(chain) => {
            self.serialize_chain_expr(chain, &node.span)
          }
          expr => self.serialize_expr(expr),
        };
        let type_args = self.serialize_ts_param_inst(&node.type_arguments);
        self.ctx.write_ts_inst_expr(&node.span, expr, type_args)
      }
      // Not supported by the parser configuration used by Deno
      Expression::V8IntrinsicExpression(_) => NodeRef(0),
      expr => expr
        .as_member_expression()
        .map_or(NodeRef(0), |member| self.serialize_member_expr(member)),
    }
  }

  /// swc wrapped every member and call expression following an optional
  /// link in its own optional chain, ex. `a?.b.c` is
  /// `ChainExpression(a?.b).c` inside another `ChainExpression`. Elements
  /// in front of the first optional link are serialized as usual.
  fn serialize_chain_expr(
    &mut self,
    node: &ChainExpression,
    span: &Span,
  ) -> NodeRef {
    let link = match &node.expression {
      ChainElement::CallExpression(call) => ChainLink::Call(call),
      ChainElement::TSNonNullExpression(non_null) => {
        ChainLink::NonNull(non_null)
      }
      elem => match elem.as_member_expression() {
        Some(member) => ChainLink::Member(member),
        None => return NodeRef(0),
      },
    };
    self.serialize_chain_link(link, Some(span))
  }

  fn serialize_chain_link(
    &mut self,
    link: ChainLink,
    wrap_span: Option<&Span>,
  ) -> NodeRef {
    if !link.has_optional() {
      return match link {
        ChainLink::Member(member) => self.serialize_member_expr(member),
        ChainLink::Call(call) => self.serialize_call_expr(call),
        ChainLink::NonNull(non_null) => {
          let expr = self.serialize_expr(&non_null.expression);
          self.ctx.write_ts_non_null(&non_null.span, expr)
        }
        ChainLink::Other(expr) => self.serialize_expr(expr),
      };
    }
    let (span, inner) = match link {
      ChainLink::Member(member) => {
        let obj = self
          .serialize_chain_link(ChainLink::from_expr(member.object()), None);
        let (computed, prop) = match member {
          MemberExpression::ComputedMemberExpression(node) => {
            (true, self.serialize_expr(&node.expression))
          }
          MemberExpression::StaticMemberExpression(node) => {
            (false, self.serialize_ident_name(&node.property))
          }
          MemberExpression::PrivateFieldExpression(node) => {
            (false, self.serialize_private_name(&node.field))
          }
        };
        let span = member.span();
        (
          span,
          self.ctx.write_member_expr(&span, true, computed, obj, prop),
        )
      }
      ChainLink::Call(call) => {
        let callee =
          self.serialize_chain_link(ChainLink::from_expr(&call.callee), None);
        let type_args = call
          .type_arguments
          .as_ref()
          .map(|args| self.serialize_ts_param_inst(args));
        let args = self.serialize_args(&call.arguments);
        (
          call.span,
          self
            .ctx
            .write_call_expr(&call.span, true, callee, type_args, args),
        )
      }
      ChainLink::NonNull(non_null) => {
        // not an optional chain element itself
        let expr = self.serialize_chain_link(
          ChainLink::from_expr(&non_null.expression),
          None,
        );
        return self.ctx.write_ts_non_null(&non_null.span, expr);
      }
      ChainLink::Other(expr) => return self.serialize_expr(expr),
    };
    self.ctx.write_chain_expr(wrap_span.unwrap_or(&span), inner)
  }

  fn serialize_object_prop(&mut self, prop: &ObjectPropertyKind) -> NodeRef {
    let prop = match prop {
      ObjectPropertyKind::SpreadProperty(spread) => {
        return self.serialize_spread(spread);
      }
      ObjectPropertyKind::MethodProperty(method) => {
        return self.serialize_object_method_prop(method);
      }
      ObjectPropertyKind::ObjectProperty(prop) => prop,
    };

    let (computed, key, value) = if prop.shorthand {
      let key = self.serialize_prop_key(&prop.key);
      let value = self.serialize_expr(&prop.value);
      (false, key, value)
    } else {
      let computed = prop.key.is_computed();
      let key = self.serialize_prop_key(&prop.key);
      let value = self.serialize_expr(&prop.value);
      (computed, key, value)
    };

    self.ctx.write_property(
      &prop.span,
      prop.shorthand,
      computed,
      false,
      TsEstreePropertyKind::Init,
      key,
      value,
    )
  }

  fn serialize_object_method_prop(
    &mut self,
    prop: &ObjectMethodProperty,
  ) -> NodeRef {
    let key = self.serialize_prop_key(&prop.key);
    let func = &prop.value;
    let (kind, value) = match prop.kind {
      ObjectMethodKind::Get | ObjectMethodKind::Set => {
        // swc synthesized a function expression spanning the whole property
        let (kind, params, return_type) = if prop.kind == ObjectMethodKind::Get
        {
          (
            TsEstreePropertyKind::Get,
            vec![],
            self.maybe_serialize_ts_type_ann(&func.return_type),
          )
        } else {
          (
            TsEstreePropertyKind::Set,
            self.serialize_params(&func.params, None, true),
            None,
          )
        };
        let body = func.body.as_ref().map(|body| self.serialize_fn_body(body));
        let value = self.ctx.write_fn_expr(
          &prop.span,
          false,
          false,
          None,
          None,
          params,
          return_type,
          body,
        );
        (kind, value)
      }
      // swc's function spanned the whole method
      ObjectMethodKind::Method => (
        TsEstreePropertyKind::Init,
        self.serialize_fn_expr_with_span(func, &prop.span),
      ),
    };

    self.ctx.write_property(
      &prop.span,
      false,
      false,
      prop.kind == ObjectMethodKind::Method,
      kind,
      key,
      value,
    )
  }

  // ---------------------------------------------------------------------
  // JSX
  // ---------------------------------------------------------------------

  fn serialize_jsx_element(&mut self, node: &JSXElement) -> NodeRef {
    let open = self.serialize_jsx_opening_element(
      &node.opening_element,
      node.closing_element.is_none(),
    );
    let close = node.closing_element.as_ref().map(|closing| {
      let name = self.serialize_jsx_element_name(&closing.name);
      self.ctx.write_jsx_closing_elem(&closing.span, name)
    });
    let children = self.serialize_jsx_children(&node.children);
    self.ctx.write_jsx_elem(&node.span, open, close, children)
  }

  fn serialize_jsx_fragment(&mut self, node: &JSXFragment) -> NodeRef {
    let opening = self.ctx.write_jsx_opening_frag(&node.opening_fragment.span);
    let closing = self.ctx.write_jsx_closing_frag(&node.closing_fragment.span);
    let children = self.serialize_jsx_children(&node.children);
    self
      .ctx
      .write_jsx_frag(&node.span, opening, closing, children)
  }

  fn serialize_jsx_children(&mut self, children: &[JSXChild]) -> Vec<NodeRef> {
    children
      .iter()
      .map(|child| match child {
        JSXChild::Text(text) => {
          let raw = match &text.raw {
            Some(raw) => raw.as_str(),
            None => text.span.source_text(self.src),
          };
          // swc decoded the entities of the text
          let value = self.decode_jsx_entities(text.value.as_str());
          self.ctx.write_jsx_text(&text.span, raw, &value)
        }
        JSXChild::ExpressionContainer(container) => {
          self.serialize_jsx_container_expr(container)
        }
        JSXChild::Element(el) => self.serialize_jsx_element(el),
        JSXChild::Fragment(frag) => self.serialize_jsx_fragment(frag),
        // swc's parser never produced spread children, so there is no
        // serializer for it
        JSXChild::Spread(_) => NodeRef(0),
      })
      .collect()
  }

  fn decode_jsx_entities<'v>(&self, value: &'v str) -> Cow<'v, str> {
    if !value.contains('&') {
      return Cow::Borrowed(value);
    }
    let mut acc = None;
    decode_entities(value, &mut acc, value.len(), &self.allocator);
    match acc {
      Some(builder) => {
        Cow::Owned(js_str_lossy(builder.into_js_str()).into_owned())
      }
      None => Cow::Borrowed(value),
    }
  }

  fn serialize_jsx_identifier(&mut self, node: &JSXIdentifier) -> NodeRef {
    self
      .ctx
      .write_jsx_identifier(&node.span, node.name.as_str())
  }

  fn serialize_jsx_member_expr(
    &mut self,
    node: &JSXMemberExpression,
  ) -> NodeRef {
    let obj = match &node.object {
      JSXMemberExpressionObject::IdentifierReference(ident) => self
        .ctx
        .write_jsx_identifier(&ident.span, ident.name.as_str()),
      JSXMemberExpressionObject::MemberExpression(member) => {
        self.serialize_jsx_member_expr(member)
      }
      JSXMemberExpressionObject::ThisExpression(this) => {
        self.ctx.write_jsx_identifier(&this.span, "this")
      }
    };
    let prop = self.serialize_jsx_identifier(&node.property);
    self.ctx.write_jsx_member_expr(&node.span, obj, prop)
  }

  fn serialize_jsx_namespaced_name(
    &mut self,
    node: &JSXNamespacedName,
  ) -> NodeRef {
    let ns = self.serialize_jsx_identifier(&node.namespace);
    let name = self.serialize_jsx_identifier(&node.name);
    self.ctx.write_jsx_namespaced_name(&node.span, ns, name)
  }

  fn serialize_jsx_element_name(&mut self, node: &JSXElementName) -> NodeRef {
    match node {
      JSXElementName::Identifier(ident) => self.serialize_jsx_identifier(ident),
      JSXElementName::IdentifierReference(ident) => self
        .ctx
        .write_jsx_identifier(&ident.span, ident.name.as_str()),
      JSXElementName::NamespacedName(ns) => {
        self.serialize_jsx_namespaced_name(ns)
      }
      JSXElementName::MemberExpression(member) => {
        self.serialize_jsx_member_expr(member)
      }
      JSXElementName::ThisExpression(this) => {
        self.ctx.write_jsx_identifier(&this.span, "this")
      }
    }
  }

  fn serialize_jsx_opening_element(
    &mut self,
    node: &JSXOpeningElement,
    self_closing: bool,
  ) -> NodeRef {
    let name = self.serialize_jsx_element_name(&node.name);
    let type_args = node
      .type_arguments
      .as_ref()
      .map(|args| self.serialize_ts_param_inst(args));
    let attrs = node
      .attributes
      .iter()
      .map(|attr| match attr {
        JSXAttributeItem::Attribute(attr) => {
          let name = match &attr.name {
            JSXAttributeName::Identifier(ident) => {
              self.serialize_jsx_identifier(ident)
            }
            JSXAttributeName::NamespacedName(ns) => {
              self.serialize_jsx_namespaced_name(ns)
            }
          };
          let value = attr.value.as_ref().map(|value| match value {
            JSXAttributeValue::StringLiteral(lit) => {
              // swc decoded the entities of attribute strings
              let value = js_str_lossy(lit.value);
              let value = self.decode_jsx_entities(&value).into_owned();
              let raw = lit
                .raw
                .as_ref()
                .map_or(value.as_str(), |raw| raw.as_str())
                .to_string();
              self.ctx.write_str_lit(&lit.span, &value, &raw)
            }
            JSXAttributeValue::ExpressionContainer(container) => {
              self.serialize_jsx_container_expr(container)
            }
            JSXAttributeValue::Element(el) => self.serialize_jsx_element(el),
            JSXAttributeValue::Fragment(frag) => {
              self.serialize_jsx_fragment(frag)
            }
          });
          self.ctx.write_jsx_attr(&attr.span, name, value)
        }
        JSXAttributeItem::SpreadAttribute(spread) => {
          let arg = self.serialize_expr(&spread.argument);
          // swc used the span of the `...` token
          let span = self.dot3_span(spread.span);
          self.ctx.write_jsx_spread_attr(&span, arg)
        }
      })
      .collect::<Vec<_>>();

    self.ctx.write_jsx_opening_elem(
      &node.span,
      self_closing,
      name,
      attrs,
      type_args,
    )
  }

  fn serialize_jsx_container_expr(
    &mut self,
    node: &JSXExpressionContainer,
  ) -> NodeRef {
    let expr = match &node.expression {
      JSXExpression::EmptyExpression(_) => {
        // swc's empty expression was an empty span in front of the `}`
        let pos = node.span.end.saturating_sub(1);
        self.ctx.write_jsx_empty_expr(&Span::new(pos, pos))
      }
      expr => expr
        .as_expression()
        .map_or(NodeRef(0), |expr| self.serialize_expr(expr)),
    };
    self.ctx.write_jsx_expr_container(&node.span, expr)
  }

  // ---------------------------------------------------------------------
  // TypeScript
  // ---------------------------------------------------------------------

  fn serialize_ts_type_name_as_expr(&mut self, name: &TSTypeName) -> NodeRef {
    // swc stored the expression of `implements` and `extends` clauses as
    // expressions, so qualified names are member expressions.
    match name {
      TSTypeName::IdentifierReference(ident) => self.serialize_ident_ref(ident),
      TSTypeName::QualifiedName(name) => {
        let obj = self.serialize_ts_type_name_as_expr(&name.left);
        let prop = self.serialize_ident_name(&name.right);
        self
          .ctx
          .write_member_expr(&name.span, false, false, obj, prop)
      }
      TSTypeName::ThisExpression(this) => self.ctx.write_this_expr(&this.span),
    }
  }

  fn serialize_ts_type_name(&mut self, name: &TSTypeName) -> NodeRef {
    match name {
      TSTypeName::IdentifierReference(ident) => self.serialize_ident_ref(ident),
      TSTypeName::QualifiedName(name) => self.serialize_ts_qualified_name(name),
      TSTypeName::ThisExpression(this) => self
        .ctx
        .write_identifier(&this.span, "this", false, None, None),
    }
  }

  fn serialize_ts_qualified_name(&mut self, name: &TSQualifiedName) -> NodeRef {
    let left = self.serialize_ts_type_name(&name.left);
    let right = self.serialize_ident_name(&name.right);
    self.ctx.write_ts_qualified_name(&name.span, left, right)
  }

  fn serialize_ts_import_type_qualifier(
    &mut self,
    qualifier: &TSImportTypeQualifier,
  ) -> NodeRef {
    match qualifier {
      TSImportTypeQualifier::Identifier(ident) => {
        self.serialize_ident_name(ident)
      }
      TSImportTypeQualifier::QualifiedName(name) => {
        let left = self.serialize_ts_import_type_qualifier(&name.left);
        let right = self.serialize_ident_name(&name.right);
        self.ctx.write_ts_qualified_name(&name.span, left, right)
      }
    }
  }

  fn serialize_ts_param_inst(
    &mut self,
    node: &TSTypeParameterInstantiation,
  ) -> NodeRef {
    let params = node
      .params
      .iter()
      .map(|param| self.serialize_ts_type(param))
      .collect::<Vec<_>>();
    self.ctx.write_ts_type_param_inst(&node.span, params)
  }

  fn maybe_serialize_ts_type_ann(
    &mut self,
    node: &Option<oxc_box::Box<TSTypeAnnotation>>,
  ) -> Option<NodeRef> {
    node
      .as_ref()
      .map(|type_ann| self.serialize_ts_type_ann(type_ann))
  }

  fn serialize_ts_type_ann(&mut self, node: &TSTypeAnnotation) -> NodeRef {
    let v_type = self.serialize_ts_type(&node.type_annotation);
    self.ctx.write_ts_type_ann(&node.span, v_type)
  }

  fn serialize_ts_type_param(&mut self, node: &TSTypeParameter) -> NodeRef {
    self.serialize_ts_type_param_with_span(node, &node.span)
  }

  fn serialize_ts_type_param_with_span(
    &mut self,
    node: &TSTypeParameter,
    span: &Span,
  ) -> NodeRef {
    let name = self.serialize_binding_ident(&node.name, None);
    let constraint = node
      .constraint
      .as_ref()
      .map(|constraint| self.serialize_ts_type(constraint));
    let default = node
      .default
      .as_ref()
      .map(|default| self.serialize_ts_type(default));
    self.ctx.write_ts_type_param(
      span,
      node.r#in,
      node.out,
      node.r#const,
      name,
      constraint,
      default,
    )
  }

  fn maybe_serialize_ts_type_param_decl(
    &mut self,
    node: &Option<oxc_box::Box<TSTypeParameterDeclaration>>,
  ) -> Option<NodeRef> {
    node
      .as_ref()
      .map(|node| self.serialize_ts_type_param_decl(node))
  }

  fn serialize_ts_type_param_decl(
    &mut self,
    node: &TSTypeParameterDeclaration,
  ) -> NodeRef {
    let params = node
      .params
      .iter()
      .map(|param| self.serialize_ts_type_param(param))
      .collect::<Vec<_>>();
    self.ctx.write_ts_type_param_decl(&node.span, params)
  }

  fn serialize_ts_index_sig(&mut self, node: &TSIndexSignature) -> NodeRef {
    let param = &node.parameter;
    let type_ann = self.serialize_ts_type_ann(&param.type_annotation);
    let param = self.ctx.write_identifier(
      &param.span,
      param.name.as_str(),
      false,
      Some(type_ann),
      None,
    );
    let type_ann = self.serialize_ts_type_ann(&node.type_annotation);
    self.ctx.write_ts_index_sig(
      &node.span,
      node.r#static,
      node.readonly,
      vec![param],
      Some(type_ann),
    )
  }

  fn serialize_ts_signature(&mut self, node: &TSSignature) -> NodeRef {
    match node {
      TSSignature::TSCallSignatureDeclaration(sig) => {
        let type_params =
          self.maybe_serialize_ts_type_param_decl(&sig.type_parameters);
        let return_type = self.maybe_serialize_ts_type_ann(&sig.return_type);
        let params =
          self.serialize_params(&sig.params, sig.this_param.as_deref(), false);
        self.ctx.write_ts_call_sig_decl(
          &sig.span,
          type_params,
          params,
          return_type,
        )
      }
      TSSignature::TSConstructSignatureDeclaration(sig) => {
        let type_params =
          self.maybe_serialize_ts_type_param_decl(&sig.type_parameters);
        let params = self.serialize_params(&sig.params, None, false);
        let return_type = self
          .maybe_serialize_ts_type_ann(&sig.return_type)
          .unwrap_or(NodeRef(0));
        self.ctx.write_ts_construct_sig(
          &sig.span,
          type_params,
          params,
          return_type,
        )
      }
      TSSignature::TSPropertySignature(sig) => {
        let key = self.serialize_prop_key(&sig.key);
        let type_ann = self.maybe_serialize_ts_type_ann(&sig.type_annotation);
        self.ctx.write_ts_property_sig(
          &sig.span,
          sig.key.is_computed(),
          sig.optional,
          sig.readonly,
          key,
          type_ann,
        )
      }
      TSSignature::TSMethodSignature(sig) => match sig.kind {
        TSMethodSignatureKind::Get => {
          let key = self.serialize_prop_key(&sig.key);
          let return_type = self.maybe_serialize_ts_type_ann(&sig.return_type);
          self.ctx.write_ts_getter_sig(&sig.span, key, return_type)
        }
        TSMethodSignatureKind::Set => {
          let key = self.serialize_prop_key(&sig.key);
          let param = self
            .serialize_params(&sig.params, sig.this_param.as_deref(), false)
            .into_iter()
            .next()
            .unwrap_or(NodeRef(0));
          self.ctx.write_ts_setter_sig(&sig.span, key, param)
        }
        TSMethodSignatureKind::Method => {
          let key = self.serialize_prop_key(&sig.key);
          let type_params =
            self.maybe_serialize_ts_type_param_decl(&sig.type_parameters);
          let params = self.serialize_params(
            &sig.params,
            sig.this_param.as_deref(),
            false,
          );
          let return_type = self.maybe_serialize_ts_type_ann(&sig.return_type);
          self.ctx.write_ts_method_sig(
            &sig.span,
            sig.key.is_computed(),
            sig.optional,
            key,
            type_params,
            params,
            return_type,
          )
        }
      },
      TSSignature::TSIndexSignature(sig) => self.serialize_ts_index_sig(sig),
    }
  }

  fn serialize_ts_lit_type(&mut self, node: &TSLiteralType) -> NodeRef {
    let lit = match &node.literal {
      TSLiteral::BooleanLiteral(lit) => {
        self.ctx.write_bool_lit(&lit.span, lit.value)
      }
      TSLiteral::NumericLiteral(lit) => self.serialize_num(lit),
      TSLiteral::BigIntLiteral(lit) => self.serialize_bigint(lit),
      TSLiteral::StringLiteral(lit) => self.serialize_str(lit),
      TSLiteral::TemplateLiteral(tpl) => {
        // swc didn't wrap template literal types in a TSLiteralType
        let quasis = self.serialize_tpl_quasis(&tpl.quasis);
        let types = tpl
          .expressions
          .iter()
          .map(|expr| self.serialize_expr(expr))
          .collect::<Vec<_>>();
        return self.ctx.write_ts_tpl_lit(&node.span, quasis, types);
      }
      TSLiteral::UnaryExpression(expr) => self.serialize_neg_lit(expr),
    };
    self.ctx.write_ts_lit_type(&node.span, lit)
  }

  /// swc parsed negative number literal types (`-1`) as a single number
  /// literal.
  fn serialize_neg_lit(&mut self, expr: &UnaryExpression) -> NodeRef {
    match &expr.argument {
      Expression::NumericLiteral(_) | Expression::BigIntLiteral(_)
        if expr.operator == UnaryOperator::UnaryNegation =>
      {
        // swc used the span of the number without the `-`
        let span = expr.argument.span();
        let raw = format!("-{}", span.source_text(self.src));
        let raw = raw.as_str();
        if let Expression::BigIntLiteral(lit) = &expr.argument {
          let value = format!("-{}", lit.value.as_str());
          let bigint_value = raw.strip_suffix('n').unwrap_or(raw);
          self.ctx.write_bigint_lit(&span, &value, raw, bigint_value)
        } else {
          self.ctx.write_num_lit(&span, raw, raw)
        }
      }
      _ => {
        let arg = self.serialize_expr(&expr.argument);
        self
          .ctx
          .write_unary_expr(&expr.span, expr.operator.as_str(), arg)
      }
    }
  }

  fn serialize_ts_type(&mut self, node: &TSType) -> NodeRef {
    match node {
      TSType::TSAnyKeyword(n) => {
        self.ctx.write_ts_keyword(TsKeywordKind::Any, &n.span)
      }
      TSType::TSBigIntKeyword(n) => {
        self.ctx.write_ts_keyword(TsKeywordKind::BigInt, &n.span)
      }
      TSType::TSBooleanKeyword(n) => {
        self.ctx.write_ts_keyword(TsKeywordKind::Boolean, &n.span)
      }
      TSType::TSIntrinsicKeyword(n) => {
        self.ctx.write_ts_keyword(TsKeywordKind::Intrinsic, &n.span)
      }
      TSType::TSNeverKeyword(n) => {
        self.ctx.write_ts_keyword(TsKeywordKind::Never, &n.span)
      }
      TSType::TSNullKeyword(n) => {
        self.ctx.write_ts_keyword(TsKeywordKind::Null, &n.span)
      }
      TSType::TSNumberKeyword(n) => {
        self.ctx.write_ts_keyword(TsKeywordKind::Number, &n.span)
      }
      TSType::TSObjectKeyword(n) => {
        self.ctx.write_ts_keyword(TsKeywordKind::Object, &n.span)
      }
      TSType::TSStringKeyword(n) => {
        self.ctx.write_ts_keyword(TsKeywordKind::String, &n.span)
      }
      TSType::TSSymbolKeyword(n) => {
        self.ctx.write_ts_keyword(TsKeywordKind::Symbol, &n.span)
      }
      TSType::TSUndefinedKeyword(n) => {
        self.ctx.write_ts_keyword(TsKeywordKind::Undefined, &n.span)
      }
      TSType::TSUnknownKeyword(n) => {
        self.ctx.write_ts_keyword(TsKeywordKind::Unknown, &n.span)
      }
      TSType::TSVoidKeyword(n) => {
        self.ctx.write_ts_keyword(TsKeywordKind::Void, &n.span)
      }
      TSType::TSThisType(n) => self.ctx.write_ts_this_type(&n.span),
      TSType::TSFunctionType(node) => {
        let params = self.serialize_params(
          &node.params,
          node.this_param.as_deref(),
          false,
        );
        let type_params =
          self.maybe_serialize_ts_type_param_decl(&node.type_parameters);
        let return_type = self.serialize_ts_type_ann(&node.return_type);
        self.ctx.write_ts_fn_type(
          &node.span,
          type_params,
          params,
          Some(return_type),
        )
      }
      TSType::TSConstructorType(node) => {
        let type_params =
          self.maybe_serialize_ts_type_param_decl(&node.type_parameters);
        let params = self.serialize_params(&node.params, None, false);
        let return_type = self.serialize_ts_type_ann(&node.return_type);
        self.ctx.write_ts_construct_sig(
          &node.span,
          type_params,
          params,
          return_type,
        )
      }
      TSType::TSTypeReference(node) => {
        let name = self.serialize_ts_type_name(&node.type_name);
        let type_args = node
          .type_arguments
          .as_ref()
          .map(|args| self.serialize_ts_param_inst(args));
        self.ctx.write_ts_type_ref(&node.span, name, type_args)
      }
      TSType::TSTypeQuery(node) => {
        let expr_name = match &node.expr_name {
          TSTypeQueryExprName::TSImportType(import) => {
            self.serialize_ts_import_type(import)
          }
          name => name
            .as_ts_type_name()
            .map_or(NodeRef(0), |name| self.serialize_ts_type_name(name)),
        };
        let type_args = node
          .type_arguments
          .as_ref()
          .map(|args| self.serialize_ts_param_inst(args));
        self
          .ctx
          .write_ts_type_query(&node.span, expr_name, type_args)
      }
      TSType::TSTypeLiteral(node) => {
        let members = node
          .members
          .iter()
          .map(|member| self.serialize_ts_signature(member))
          .collect::<Vec<_>>();
        self.ctx.write_ts_type_lit(&node.span, members)
      }
      TSType::TSArrayType(node) => {
        let elem = self.serialize_ts_type(&node.element_type);
        self.ctx.write_ts_array_type(&node.span, elem)
      }
      TSType::TSTupleType(node) => {
        let children = node
          .element_types
          .iter()
          .map(|elem| self.serialize_ts_tuple_elem(elem))
          .collect::<Vec<_>>();
        self.ctx.write_ts_tuple_type(&node.span, children)
      }
      TSType::TSNamedTupleMember(node) => self.serialize_ts_named_tuple(node),
      TSType::TSUnionType(node) => {
        let children = node
          .types
          .iter()
          .map(|item| self.serialize_ts_type(item))
          .collect::<Vec<_>>();
        self.ctx.write_ts_union_type(&node.span, children)
      }
      TSType::TSIntersectionType(node) => {
        let children = node
          .types
          .iter()
          .map(|item| self.serialize_ts_type(item))
          .collect::<Vec<_>>();
        self.ctx.write_ts_intersection_type(&node.span, children)
      }
      TSType::TSConditionalType(node) => {
        let check = self.serialize_ts_type(&node.check_type);
        let extends = self.serialize_ts_type(&node.extends_type);
        let v_true = self.serialize_ts_type(&node.true_type);
        let v_false = self.serialize_ts_type(&node.false_type);
        self.ctx.write_ts_conditional_type(
          &node.span, check, extends, v_true, v_false,
        )
      }
      TSType::TSInferType(node) => {
        // swc's type parameter only covered the name
        let param = self.serialize_ts_type_param_with_span(
          &node.type_parameter,
          &node.type_parameter.name.span,
        );
        self.ctx.write_ts_infer_type(&node.span, param)
      }
      TSType::TSParenthesizedType(node) => {
        // Not materialized in TSEstree
        self.serialize_ts_type(&node.type_annotation)
      }
      TSType::TSTypeOperatorType(node) => {
        let type_ann = self.serialize_ts_type(&node.type_annotation);
        let op = match node.operator {
          TSTypeOperatorOperator::Keyof => "keyof",
          TSTypeOperatorOperator::Unique => "unique",
          TSTypeOperatorOperator::Readonly => "readonly",
        };
        self.ctx.write_ts_type_op(&node.span, op, type_ann)
      }
      TSType::TSIndexedAccessType(node) => {
        let index = self.serialize_ts_type(&node.index_type);
        let obj = self.serialize_ts_type(&node.object_type);
        self
          .ctx
          .write_ts_indexed_access_type(&node.span, index, obj)
      }
      TSType::TSMappedType(node) => {
        let name = node
          .name_type
          .as_ref()
          .map(|name| self.serialize_ts_type(name));
        let type_ann = node
          .type_annotation
          .as_ref()
          .map(|type_ann| self.serialize_ts_type(type_ann));
        let key = self.serialize_binding_ident(&node.key, None);
        let constraint = self.serialize_ts_type(&node.constraint);
        self.ctx.write_ts_mapped_type(
          &node.span,
          plus_minus(node.readonly),
          plus_minus(node.optional),
          name,
          type_ann,
          key,
          constraint,
        )
      }
      TSType::TSLiteralType(node) => self.serialize_ts_lit_type(node),
      TSType::TSTemplateLiteralType(node) => {
        let quasis = self.serialize_tpl_quasis(&node.quasis);
        let types = node
          .types
          .iter()
          .map(|ts_type| self.serialize_ts_type(ts_type))
          .collect::<Vec<_>>();
        self.ctx.write_ts_tpl_lit(&node.span, quasis, types)
      }
      TSType::TSTypePredicate(node) => {
        let param_name = match &node.parameter_name {
          TSTypePredicateName::This(this) => {
            self.ctx.write_ts_this_type(&this.span)
          }
          TSTypePredicateName::Identifier(ident) => {
            self.serialize_ident_name(ident)
          }
        };
        let type_ann = self.maybe_serialize_ts_type_ann(&node.type_annotation);
        self.ctx.write_ts_type_predicate(
          &node.span,
          node.asserts,
          param_name,
          type_ann,
        )
      }
      TSType::TSImportType(node) => self.serialize_ts_import_type(node),
      // JSDoc types are only parsed in JSDoc comments
      TSType::JSDocNullableType(_)
      | TSType::JSDocNonNullableType(_)
      | TSType::JSDocUnknownType(_) => NodeRef(0),
    }
  }

  fn serialize_ts_tuple_elem(&mut self, elem: &TSTupleElement) -> NodeRef {
    match elem {
      TSTupleElement::TSOptionalType(node) => {
        let type_ann = self.serialize_ts_type(&node.type_annotation);
        self.ctx.write_ts_optional_type(&node.span, type_ann)
      }
      TSTupleElement::TSRestType(node) => {
        if let TSType::TSNamedTupleMember(member) = &node.type_annotation {
          // swc stored `...x: T` as a named member with a rest label
          let arg = self.serialize_ident_name(&member.label);
          let label_span =
            Span::new(node.span.start, member.label.span.end + 1);
          let label = self.ctx.write_rest_elem(&label_span, None, arg, None);
          let type_id = self.serialize_ts_tuple_elem(&member.element_type);
          return self.ctx.write_ts_named_tuple_member(
            &node.span,
            label,
            type_id,
            member.optional,
          );
        }
        let type_ann = self.serialize_ts_type(&node.type_annotation);
        self.ctx.write_ts_rest_type(&node.span, type_ann)
      }
      elem => elem
        .as_ts_type()
        .map_or(NodeRef(0), |ts_type| self.serialize_ts_type(ts_type)),
    }
  }

  fn serialize_ts_named_tuple(&mut self, node: &TSNamedTupleMember) -> NodeRef {
    // swc's label covered the `?` of optional members
    let mut label_span = node.label.span;
    if node.optional {
      label_span.end += 1;
    }
    let label = self.ctx.write_identifier(
      &label_span,
      node.label.name.as_str(),
      node.optional,
      None,
      None,
    );
    let type_id = self.serialize_ts_tuple_elem(&node.element_type);
    self.ctx.write_ts_named_tuple_member(
      &node.span,
      label,
      type_id,
      node.optional,
    )
  }

  fn serialize_ts_import_type(&mut self, node: &TSImportType) -> NodeRef {
    let lit = self.serialize_str(&node.source);
    let arg = self.ctx.write_ts_lit_type(&node.source.span, lit);
    let type_arg = node
      .type_arguments
      .as_ref()
      .map(|args| self.serialize_ts_param_inst(args));
    let qualifier = node
      .qualifier
      .as_ref()
      .map(|qualifier| self.serialize_ts_import_type_qualifier(qualifier));
    self
      .ctx
      .write_ts_import_type(&node.span, arg, qualifier, type_arg)
  }
}

mod oxc_box {
  pub use deno_ast::oxc::allocator::Box;
}
