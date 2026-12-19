const child = new Deno.Command("./main", {
  env: { TMPDIR: `${Deno.cwd()}/host` },
  stdout: "inherit",
  stderr: "inherit",
}).spawn();
Deno.exit((await child.status).code);
