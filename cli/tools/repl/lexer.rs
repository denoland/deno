// Copyright 2018-2026 the Deno authors. MIT license.

//! A small, syntax-error tolerant JavaScript/TypeScript tokenizer used by the
//! REPL for input validation and syntax highlighting.
//!
//! This used to be done with swc's standalone lexer via `deno_ast::lex`. The
//! oxc based `deno_ast::lex` is implemented with the full parser and returns
//! no tokens at all when the input has a syntax error (which is the common
//! case for incomplete REPL input such as `function foo() {`), so the REPL
//! uses this tokenizer instead. Like swc's standalone lexer, it has no parser
//! context, so regular expression literals are reported as division operators.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keyword {
  /// Keywords after which an expression is expected (ex. `return`).
  BeforeExpr,
  /// Keywords that are a value themselves (ex. `this`).
  NotBeforeExpr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Word {
  True,
  False,
  Null,
  Keyword(Keyword),
  Ident,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LexError {
  UnterminatedTpl,
  Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Token {
  Word(Word),
  Str,
  /// A chunk of template literal text.
  Template,
  BackQuote,
  DollarLBrace,
  Num,
  BigInt,
  LParen,
  RParen,
  LBracket,
  RBracket,
  LBrace,
  RBrace,
  Dot,
  Div,
  DivAssign,
  /// `++` or `--`
  Update,
  /// Any other punctuator.
  Punct,
  Error(LexError),
}

impl Token {
  /// Whether a `/` following this token would start a regex literal.
  pub fn before_expr(&self) -> bool {
    match self {
      Token::Word(Word::Keyword(Keyword::BeforeExpr)) => true,
      Token::Word(_)
      | Token::Str
      | Token::Template
      | Token::Num
      | Token::BigInt
      | Token::RParen
      | Token::RBracket
      | Token::RBrace
      | Token::Dot
      | Token::BackQuote => false,
      Token::DollarLBrace
      | Token::LParen
      | Token::LBracket
      | Token::LBrace
      | Token::Div
      | Token::DivAssign
      | Token::Update
      | Token::Punct
      | Token::Error(_) => true,
    }
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenOrComment {
  Token(Token),
  Comment,
}

#[derive(Debug, Clone)]
pub struct LexedItem {
  pub range: std::ops::Range<usize>,
  pub inner: TokenOrComment,
}

const PUNCTUATORS: &[&str] = &[
  ">>>=", "...", "===", "!==", "**=", "<<=", ">>=", ">>>", "&&=", "||=", "??=",
  "=>", "==", "!=", "<=", ">=", "&&", "||", "??", "**", "<<", ">>", "+=", "-=",
  "*=", "%=", "&=", "|=", "^=", "=", "<", ">", "+", "-", "*", "%", "&", "|",
  "^", "!", "~", "?", ":", ";", ",", "@", "#",
];

fn keyword_kind(word: &str) -> Option<Word> {
  Some(match word {
    "true" => Word::True,
    "false" => Word::False,
    "null" => Word::Null,
    "this" | "super" => Word::Keyword(Keyword::NotBeforeExpr),
    "await" | "break" | "case" | "catch" | "class" | "const" | "continue"
    | "debugger" | "default" | "delete" | "do" | "else" | "export"
    | "extends" | "finally" | "for" | "function" | "if" | "import" | "in"
    | "instanceof" | "let" | "new" | "return" | "switch" | "throw" | "try"
    | "typeof" | "var" | "void" | "while" | "with" | "yield" => {
      Word::Keyword(Keyword::BeforeExpr)
    }
    _ => return None,
  })
}

fn is_ident_start(c: char) -> bool {
  c == '$' || c == '_' || c == '\\' || c.is_alphabetic()
}

fn is_ident_part(c: char) -> bool {
  is_ident_start(c) || c.is_alphanumeric() || c == '\u{200c}' || c == '\u{200d}'
}

struct Lexer<'a> {
  text: &'a str,
  pos: usize,
  items: Vec<LexedItem>,
  /// Stack of open braces where `true` means the brace was a template
  /// substitution (`${`).
  brace_stack: Vec<bool>,
}

impl Lexer<'_> {
  fn peek(&self) -> Option<char> {
    self.text[self.pos..].chars().next()
  }

  fn peek_at(&self, offset: usize) -> Option<char> {
    self.text[self.pos..].chars().nth(offset)
  }

  fn bump(&mut self) -> Option<char> {
    let c = self.peek()?;
    self.pos += c.len_utf8();
    Some(c)
  }

  fn push(&mut self, start: usize, inner: TokenOrComment) {
    self.items.push(LexedItem {
      range: start..self.pos,
      inner,
    });
  }

  fn push_token(&mut self, start: usize, token: Token) {
    self.push(start, TokenOrComment::Token(token));
  }

  fn lex(mut self) -> Vec<LexedItem> {
    // hashbang
    if self.text.starts_with("#!") {
      while let Some(c) = self.peek() {
        if c == '\n' {
          break;
        }
        self.bump();
      }
      self.push(0, TokenOrComment::Comment);
    }
    while let Some(c) = self.peek() {
      let start = self.pos;
      if c.is_whitespace() || c == '\u{feff}' {
        self.bump();
        continue;
      }
      match c {
        '/' if self.peek_at(1) == Some('/') => {
          while let Some(c) = self.peek() {
            if c == '\n' || c == '\r' || c == '\u{2028}' || c == '\u{2029}' {
              break;
            }
            self.bump();
          }
          self.push(start, TokenOrComment::Comment);
        }
        '/' if self.peek_at(1) == Some('*') => {
          self.pos += 2;
          match self.text[self.pos..].find("*/") {
            Some(index) => {
              self.pos += index + 2;
              self.push(start, TokenOrComment::Comment);
            }
            None => {
              self.pos = self.text.len();
              self.push_token(start, Token::Error(LexError::Other));
            }
          }
        }
        '/' => {
          self.bump();
          if self.peek() == Some('=') {
            self.bump();
            self.push_token(start, Token::DivAssign);
          } else {
            self.push_token(start, Token::Div);
          }
        }
        '\'' | '"' => self.lex_string(c),
        '`' => {
          self.bump();
          self.push_token(start, Token::BackQuote);
          self.lex_template_chunk();
        }
        '0'..='9' => self.lex_number(),
        '.' if matches!(self.peek_at(1), Some('0'..='9')) => self.lex_number(),
        '.' if self.text[self.pos..].starts_with("...") => {
          self.pos += 3;
          self.push_token(start, Token::Punct);
        }
        '.' => {
          self.bump();
          self.push_token(start, Token::Dot);
        }
        '?'
          if self.peek_at(1) == Some('.')
            && !matches!(self.peek_at(2), Some('0'..='9')) =>
        {
          // optional chaining is reported as `?` followed by `.` like swc
          self.bump();
          self.push_token(start, Token::Punct);
          let start = self.pos;
          self.bump();
          self.push_token(start, Token::Dot);
        }
        '(' => {
          self.bump();
          self.push_token(start, Token::LParen);
        }
        ')' => {
          self.bump();
          self.push_token(start, Token::RParen);
        }
        '[' => {
          self.bump();
          self.push_token(start, Token::LBracket);
        }
        ']' => {
          self.bump();
          self.push_token(start, Token::RBracket);
        }
        '{' => {
          self.bump();
          self.brace_stack.push(false);
          self.push_token(start, Token::LBrace);
        }
        '}' => {
          self.bump();
          let is_template = self.brace_stack.pop().unwrap_or(false);
          self.push_token(start, Token::RBrace);
          if is_template {
            self.lex_template_chunk();
          }
        }
        '+' | '-' if self.peek_at(1) == Some(c) => {
          self.pos += 2;
          self.push_token(start, Token::Update);
        }
        c if is_ident_start(c) => {
          while let Some(c) = self.peek() {
            if !is_ident_part(c) {
              break;
            }
            self.bump();
          }
          let word = &self.text[start..self.pos];
          let word = keyword_kind(word).unwrap_or(Word::Ident);
          self.push_token(start, Token::Word(word));
        }
        _ => {
          let rest = &self.text[self.pos..];
          match PUNCTUATORS.iter().find(|p| rest.starts_with(**p)) {
            Some(p) => {
              self.pos += p.len();
              self.push_token(start, Token::Punct);
            }
            None => {
              self.bump();
              self.push_token(start, Token::Error(LexError::Other));
            }
          }
        }
      }
    }
    self.items
  }

  fn lex_string(&mut self, quote: char) {
    let start = self.pos;
    self.bump();
    loop {
      match self.bump() {
        Some('\\') => {
          self.bump();
        }
        Some(c) if c == quote => {
          self.push_token(start, Token::Str);
          return;
        }
        Some('\n') | Some('\r') | None => {
          self.push_token(start, Token::Error(LexError::Other));
          return;
        }
        Some(_) => {}
      }
    }
  }

  /// Lexes template text up to and including the closing backtick or the
  /// next `${`.
  fn lex_template_chunk(&mut self) {
    let start = self.pos;
    loop {
      match self.peek() {
        Some('\\') => {
          self.bump();
          self.bump();
        }
        Some('`') => {
          if self.pos > start {
            self.push_token(start, Token::Template);
          }
          let start = self.pos;
          self.bump();
          self.push_token(start, Token::BackQuote);
          return;
        }
        Some('$') if self.peek_at(1) == Some('{') => {
          if self.pos > start {
            self.push_token(start, Token::Template);
          }
          let start = self.pos;
          self.pos += 2;
          self.brace_stack.push(true);
          self.push_token(start, Token::DollarLBrace);
          return;
        }
        Some(_) => {
          self.bump();
        }
        None => {
          self.push_token(start, Token::Error(LexError::UnterminatedTpl));
          return;
        }
      }
    }
  }

  fn lex_number(&mut self) {
    let start = self.pos;
    let rest = &self.text[self.pos..];
    if rest.len() > 1
      && rest.starts_with('0')
      && matches!(rest.as_bytes()[1], b'x' | b'X' | b'o' | b'O' | b'b' | b'B')
    {
      self.pos += 2;
      while let Some(c) = self.peek() {
        if !(c.is_ascii_alphanumeric() || c == '_') {
          break;
        }
        self.bump();
      }
    } else {
      self.eat_digits();
      if self.peek() == Some('.') {
        self.bump();
        self.eat_digits();
      }
      if matches!(self.peek(), Some('e' | 'E')) {
        let after = self.peek_at(1);
        let after2 = self.peek_at(2);
        if matches!(after, Some('0'..='9'))
          || (matches!(after, Some('+' | '-'))
            && matches!(after2, Some('0'..='9')))
        {
          self.bump();
          if matches!(self.peek(), Some('+' | '-')) {
            self.bump();
          }
          self.eat_digits();
        }
      }
    }
    if self.peek() == Some('n') {
      self.bump();
      self.push_token(start, Token::BigInt);
    } else {
      self.push_token(start, Token::Num);
    }
  }

  fn eat_digits(&mut self) {
    while let Some(c) = self.peek() {
      if !(c.is_ascii_digit() || c == '_') {
        break;
      }
      self.bump();
    }
  }
}

/// Tokenizes the provided text into a collection of tokens and comments.
pub fn lex(text: &str) -> Vec<LexedItem> {
  Lexer {
    text,
    pos: 0,
    items: Vec::new(),
    brace_stack: Vec::new(),
  }
  .lex()
}

#[cfg(test)]
mod test {
  use super::*;

  fn tokens(text: &str) -> Vec<Token> {
    lex(text)
      .into_iter()
      .filter_map(|item| match item.inner {
        TokenOrComment::Token(token) => Some(token),
        TokenOrComment::Comment => None,
      })
      .collect()
  }

  #[test]
  fn lexes_templates() {
    assert_eq!(
      tokens("`a${b}c`"),
      vec![
        Token::BackQuote,
        Token::Template,
        Token::DollarLBrace,
        Token::Word(Word::Ident),
        Token::RBrace,
        Token::Template,
        Token::BackQuote,
      ]
    );
    assert_eq!(
      tokens("`a"),
      vec![Token::BackQuote, Token::Error(LexError::UnterminatedTpl)]
    );
  }

  #[test]
  fn lexes_incomplete_input() {
    assert_eq!(
      tokens("foo("),
      vec![Token::Word(Word::Ident), Token::LParen]
    );
    assert_eq!(tokens("5."), vec![Token::Num]);
    assert_eq!(
      tokens("a.b"),
      vec![
        Token::Word(Word::Ident),
        Token::Dot,
        Token::Word(Word::Ident)
      ]
    );
  }
}
