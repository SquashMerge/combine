// The loaders in Node, to have the pages' data without the engine: node dev-forms.mjs <answer.json>...
import { readFileSync, writeFileSync } from "node:fs";
for (const path of process.argv.slice(2)) for (const form of ["full", "fields", "rows"]) {
  const load = (await import(`./loaders/${form}.js`)).default;
  const [value] = await load({ cli: { run: async () => JSON.parse(readFileSync(path, "utf8")) } });
  const text = JSON.stringify(value);
  writeFileSync(path.replace(/json$/, `${form}.page.json`), text);
  console.log(path.split("/").slice(-2).join("/"), form, text.length);
}
