// Copyright 2018-2026 the Deno authors. MIT license.

use deno_ast::MediaType;
use deno_ast::TokenOrComment;
use deno_ast::oxc::parser::Kind;
use deno_core::op2;
use deno_core::v8;
use deno_error::JsErrorBox;

#[op2]
pub fn op_node_get_first_expression<'s>(
  scope: &mut v8::PinScope<'s, '_>,
  arg: v8::Local<v8::Value>,
) -> Result<v8::Local<'s, v8::Value>, JsErrorBox> {
  if !arg.is_object() {
    return Err(JsErrorBox::type_error("Argument must be an object"));
  }

  let msg = v8::Exception::create_message(scope, arg);

  let source_line: String;
  if let Some(inner_source_line) = msg.get_source_line(scope) {
    source_line = inner_source_line.to_rust_string_lossy(scope);
  } else {
    return Ok(v8::undefined(scope).into());
  }

  let start_column = msg.get_start_column();
  let result = get_first_expression(&source_line, start_column);

  Ok(v8::String::new(scope, result).unwrap().into())
}

type Token = Kind;

/// Tokens that represent member access operators: `.`, `[`, `]`.
/// Optional chaining `?.` is lexed as a single `?.` token by oxc, but a
/// `?` + `.` token sequence is also handled below.
fn is_member_access_token(token: &Token) -> bool {
  matches!(token, Kind::Dot | Kind::LBrack | Kind::RBrack)
}

fn is_member_name_token(token: &Token) -> bool {
  token.is_identifier_name()
    || matches!(token, Kind::Str)
    || (token.is_number()
      && !matches!(
        token,
        Kind::DecimalBigInt
          | Kind::BinaryBigInt
          | Kind::OctalBigInt
          | Kind::HexBigInt
      ))
}

fn is_ident_word(token: &Token) -> bool {
  token.is_identifier()
}

fn token_text<'a>(
  code: &'a str,
  range: &std::ops::Range<usize>,
) -> Option<&'a str> {
  if range.start <= range.end
    && range.end <= code.len()
    && code.is_char_boundary(range.start)
    && code.is_char_boundary(range.end)
  {
    Some(&code[range.start..range.end])
  } else {
    None
  }
}

fn is_question_token(code: &str, range: &std::ops::Range<usize>) -> bool {
  token_text(code, range) == Some("?")
}

fn utf16_to_utf8_offset(code: &str, offset_utf16: usize) -> Option<usize> {
  let mut current_utf16 = 0;

  for (offset_utf8, c) in code.char_indices() {
    if current_utf16 == offset_utf16 {
      return Some(offset_utf8);
    }

    current_utf16 += c.len_utf16();
    if current_utf16 > offset_utf16 {
      return None;
    }
  }

  (current_utf16 == offset_utf16).then_some(code.len())
}

/// Get the first expression in a code string at the start_column.
///
/// This mirrors Node.js's implementation
/// https://github.com/nodejs/node/blob/70f6b58ac655234435a99d72b857dd7b316d34bf/lib/internal/errors/error_source.js#L61-L142
fn get_first_expression(code: &str, original_start_col_index: usize) -> &str {
  let Some(start_index) = utf16_to_utf8_offset(code, original_start_col_index)
  else {
    return code;
  };

  let items = deno_ast::lex(code, MediaType::JavaScript);
  let mut tokens: Vec<(Token, std::ops::Range<usize>)> = items
    .into_iter()
    .filter_map(|item| match item.inner {
      TokenOrComment::Token(token) => Some((token.kind(), item.range)),
      TokenOrComment::Comment { .. } => None,
    })
    .collect();
  if tokens.is_empty() {
    // `deno_ast::lex` returns no tokens for code with a syntax error, which
    // a single line of a multi-line call usually is (ex. `  assert.ok(`).
    tokens = lex_line_tolerant(code);
  }

  let mut last_token = None;
  let mut second_last_token = None;
  let mut first_member_access_name_token = None; // start position
  let mut terminating_col = None;
  let mut paren_lvl = 0;

  for (token, range) in &tokens {
    // Peek before the startColumn.
    if range.start < start_index {
      // There is a semicolon. This is a statement before the startColumn,
      // so reset the memo.
      if matches!(token, Kind::Semicolon) {
        first_member_access_name_token = None;
        second_last_token = last_token;
        last_token = Some((token, range));
        continue;
      }

      // Try to memo the member access expressions before the startColumn,
      // so that the returned source code contains more info:
      //   assert.ok(value)
      //          ^ startColumn
      // The member expression can also be like
      //   assert['ok'](value) or assert?.ok(value)
      //               ^ startColumn      ^ startColumn
      let prev_is_question = last_token
        .map(|(_, last_range)| is_question_token(code, last_range))
        .unwrap_or(false);

      let is_optional_chain_dot =
        matches!(token, Kind::Dot) && prev_is_question;

      let is_member_access = is_member_access_token(token)
        || is_optional_chain_dot
        || matches!(token, Kind::QuestionDot);

      let member_access_base_token = if is_optional_chain_dot {
        second_last_token
      } else {
        last_token
      };

      if is_member_access
        && first_member_access_name_token.is_none()
        && let Some((last_tok, last_range)) = member_access_base_token
        && is_ident_word(last_tok)
      {
        first_member_access_name_token = Some(last_range.start);
      } else if !is_member_access
        && !is_member_name_token(token)
        && !is_question_token(code, range)
      {
        // Reset the memo if it is not a simple member access.
        // For example: assert[(() => 'ok')()](value)
        //                                    ^ startColumn
        first_member_access_name_token = None;
      }

      second_last_token = last_token;
      last_token = Some((token, range));
      continue;
    }

    // Now after the startColumn, this must be an expression.
    if matches!(token, Kind::LParen) {
      paren_lvl += 1;
      continue;
    }

    if matches!(token, Kind::RParen) {
      paren_lvl -= 1;
      if paren_lvl == 0 {
        // A matched closing parenthesis found after the startColumn,
        // terminate here. Include the token.
        //   (assert.ok(false), assert.ok(true))
        //           ^ startColumn
        terminating_col = Some(range.start + 1);
        break;
      }
      continue;
    }

    if matches!(token, Kind::Semicolon) {
      // A semicolon found after the startColumn, terminate here.
      //   assert.ok(false); assert.ok(true));
      //          ^ startColumn
      terminating_col = Some(range.start);
      break;
    }
    // If no semicolon found after the startColumn. The string after the
    // startColumn must be the expression.
    //   assert.ok(false)
    //          ^ startColumn
  }

  let start = first_member_access_name_token.unwrap_or(start_index);
  let end = terminating_col.unwrap_or(code.len());
  code.get(start..end).unwrap_or(code)
}

/// A minimal tokenizer for a single line of code that might not parse on its
/// own. It only distinguishes the tokens `get_first_expression` looks at.
fn lex_line_tolerant(code: &str) -> Vec<(Token, std::ops::Range<usize>)> {
  let bytes = code.as_bytes();
  let mut tokens = Vec::new();
  let mut i = 0;
  while i < bytes.len() {
    let start = i;
    let c = code[i..].chars().next().unwrap();
    let kind = match c {
      c if c.is_whitespace() => {
        i += c.len_utf8();
        continue;
      }
      '/' if bytes.get(i + 1) == Some(&b'/') => break,
      '/' if bytes.get(i + 1) == Some(&b'*') => {
        i = code[i + 2..]
          .find("*/")
          .map(|p| i + 2 + p + 2)
          .unwrap_or(code.len());
        continue;
      }
      '"' | '\'' | '`' => {
        let quote = c as u8;
        i += 1;
        while i < bytes.len() && bytes[i] != quote {
          i += if bytes[i] == b'\\' { 2 } else { 1 };
        }
        i = (i + 1).min(bytes.len());
        if quote == b'`' {
          Kind::NoSubstitutionTemplate
        } else {
          Kind::Str
        }
      }
      c if c.is_ascii_digit() => {
        while i < bytes.len()
          && (bytes[i].is_ascii_alphanumeric()
            || bytes[i] == b'.'
            || bytes[i] == b'_')
        {
          i += 1;
        }
        Kind::Decimal
      }
      c if c == '$' || c == '_' || c.is_alphabetic() => {
        while let Some(c) = code[i..].chars().next()
          && (c == '$' || c == '_' || c.is_alphanumeric())
        {
          i += c.len_utf8();
        }
        Kind::Ident
      }
      '?'
        if bytes.get(i + 1) == Some(&b'.')
          && !bytes.get(i + 2).is_some_and(|b| b.is_ascii_digit()) =>
      {
        i += 2;
        Kind::QuestionDot
      }
      _ => {
        i += c.len_utf8();
        match c {
          '.' => Kind::Dot,
          '[' => Kind::LBrack,
          ']' => Kind::RBrack,
          '(' => Kind::LParen,
          ')' => Kind::RParen,
          ';' => Kind::Semicolon,
          '?' => Kind::Question,
          _ => Kind::Undetermined,
        }
      }
    };
    tokens.push((kind, start..i));
  }
  tokens
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn test_utf16_to_utf8_offset() {
    let text = "a😀汉b";
    assert_eq!(utf16_to_utf8_offset(text, 0), Some(0));
    assert_eq!(utf16_to_utf8_offset(text, 1), Some(1));
    assert_eq!(utf16_to_utf8_offset(text, 2), None);
    assert_eq!(utf16_to_utf8_offset(text, 3), Some(5));
    assert_eq!(utf16_to_utf8_offset(text, 4), Some(8));
    assert_eq!(utf16_to_utf8_offset(text, 5), Some(9));
    assert_eq!(utf16_to_utf8_offset(text, 6), None);
  }

  #[test]
  fn test_get_first_expression_with_incomplete_line() {
    assert_eq!(get_first_expression("  strict.ok(", 9), "strict.ok(");
    assert_eq!(
      get_first_expression("  assert.ok(null),", 9),
      "assert.ok(null)"
    );
    assert_eq!(
      get_first_expression("  assert?.ok(x, {", 10),
      "assert?.ok(x, {"
    );
  }

  #[test]
  fn test_get_first_expression_with_multibyte_identifier() {
    assert_eq!(get_first_expression("汉汉.ok(false);", 3), "汉汉.ok(false)");
  }

  #[test]
  fn test_get_first_expression_with_invalid_utf16_offset() {
    let code = "😀; assert.ok(false);";
    assert_eq!(get_first_expression(code, 1), code);
  }
}
