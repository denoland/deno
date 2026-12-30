import process from "node:process";

let warningCount = 0;
process.on("warning", (warning) => {
  if (warning.code === "DEP0104") {
    warningCount++;
  }
});

process.env.STRING_VALUE = "value";
process.env.NUMBER_VALUE = 1 as unknown as string;
process.env.BOOLEAN_VALUE = true as unknown as string;
process.env.OBJECT_VALUE = {} as unknown as string;
process.env.ARRAY_VALUE = [] as unknown as string;

await new Promise((resolve) => setTimeout(resolve, 0));

console.log(
  JSON.stringify({
    warningCount,
    values: [
      process.env.STRING_VALUE,
      process.env.NUMBER_VALUE,
      process.env.BOOLEAN_VALUE,
      process.env.OBJECT_VALUE,
      process.env.ARRAY_VALUE,
    ],
  }),
);
