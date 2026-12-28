const content = Deno.readTextFileSync("./docs/index.html");

if (content.includes("..")) {
  throw new Error();
}

for (
  const [page, symbol, specifier] of [
    ["./docs/~/MyClass.html", "MyClass", "./a.ts"],
    ["./docs/b.ts/~/MyClass2.html", "MyClass2", "./b.ts"],
  ]
) {
  const html = Deno.readTextFileSync(page);
  if (!html.includes(`import { ${symbol} } from &quot;${specifier}&quot;;`)) {
    throw new Error(`Usage for ${symbol} should import from ${specifier}`);
  }
}
