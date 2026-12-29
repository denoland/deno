const output = new Deno.Command(Deno.execPath(), {
  args: ["publish", "--no-check"],
  clearEnv: true,
  env: {
    "GITHUB_ACTIONS": "true",
    "JSR_BIN_PATH": Deno.env.get("JSR_BIN_PATH")!,
  },
  stdout: "inherit",
  stderr: "inherit",
}).outputSync();
Deno.exit(output.code);
