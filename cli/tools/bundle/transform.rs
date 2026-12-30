// Copyright 2018-2026 the Deno authors. MIT license.

use deno_ast::oxc::allocator::Allocator;
use deno_ast::oxc::ast::ast::Expression;
use deno_ast::oxc::ast::ast::Program;
use deno_ast::oxc::ast::builder::AstBuilder;
use deno_ast::oxc::ast_visit::VisitMut;
use deno_ast::oxc::ast_visit::walk_mut;

pub struct BundleImportMetaMainTransform<'a> {
  is_entrypoint: bool,
  ast_builder: AstBuilder<'a>,
}

impl<'a> BundleImportMetaMainTransform<'a> {
  pub fn new(
    allocator: &'a Allocator,
    program: &Program<'a>,
    is_entrypoint: bool,
  ) -> Self {
    Self {
      is_entrypoint,
      ast_builder: AstBuilder::from_program(allocator, program),
    }
  }
}

impl<'a> VisitMut<'a> for BundleImportMetaMainTransform<'a> {
  fn visit_expression(&mut self, node: &mut Expression<'a>) {
    // if entrypoint to bundle:
    //   import.meta.main => import.meta.main
    // else:
    //   import.meta.main => false
    if let Expression::StaticMemberExpression(member) = node
      && matches!(member.object, Expression::ImportMeta(_))
      && member.property.name == "main"
    {
      if self.is_entrypoint {
        return;
      } else {
        let span = member.span;
        *node = Expression::new_boolean_literal(span, false, &self.ast_builder);
        return;
      }
    }
    walk_mut::walk_expression(self, node);
  }
}
