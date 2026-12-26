import pkg from "npm:@denotest/add@1.0.0/package.json" with { type: "json" };
console.log(pkg.name, pkg.version);
