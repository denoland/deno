// Copyright 2018-2026 the Deno authors. MIT license.

use std::process::Command;

use test_util as util;
use util::TestContextBuilder;
use util::test;

const MODULE: &str = "export interface Example { value: string }\n";

#[test]
fn doc_color_when_stdout_is_redirected() {
  let context = TestContextBuilder::new().use_temp_cwd().build();
  let temp_dir = context.temp_dir();
  temp_dir.write("example.ts", MODULE);
  for (force_color, no_color, expected) in [
    ("", "", false),
    ("", "1", false),
    ("1", "", true),
    ("1", "1", true),
  ] {
    // The test command builder strips ANSI before returning output.
    let output = Command::new(util::deno_exe_path())
      .current_dir(temp_dir.path())
      .args(["doc", "example.ts"])
      .env("TERM", "xterm-256color")
      .env("FORCE_COLOR", force_color)
      .env("NO_COLOR", no_color)
      .output()
      .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Example"));
    assert_eq!(
      stdout.contains("\x1b["),
      expected,
      "FORCE_COLOR={force_color:?}, NO_COLOR={no_color:?}"
    );
  }
}

#[test]
#[cfg(unix)]
fn doc_color_when_stdout_is_a_terminal() {
  let context = TestContextBuilder::new().use_temp_cwd().build();
  context.temp_dir().write("example.ts", MODULE);
  for (no_color, expected) in [("", true), ("1", false)] {
    context
      .new_command()
      .args("doc example.ts")
      .env("TERM", "xterm-256color")
      .env("FORCE_COLOR", "")
      .env("NO_COLOR", no_color)
      .with_pty(|mut pty| {
        pty.expect("Example");
        assert_eq!(pty.all_output().contains("\x1b["), expected);
      });
  }
}
