// Puts the pages together in build/pages (ignored): Trellis's files from vendor/trellis as they are, and the React bundle.
import { build } from "esbuild";
import { cpSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { gzipSync } from "node:zlib";
const web = "vendor/trellis/web", out = "build/pages";
rmSync(out, { recursive: true, force: true });
cpSync("pages/trellis", `${out}/trellis`, { recursive: true });
cpSync("pages/empty", `${out}/empty`, { recursive: true });
mkdirSync(`${out}/react`, { recursive: true });
const scripts = [...readFileSync("pages/trellis/index.html", "utf8").matchAll(/src="([^"]+)"/g)].map((m) => m[1]).filter((n) => n !== "page.js");
for (const f of [...scripts, "style.css", "architecture.css", "fonts/inter-variable.woff2", "fonts/manrope-variable.woff2", "fonts/jetbrains-mono-latin.woff2"]) cpSync(`${web}/${f}`, `${out}/trellis/${f}`);
for (const f of ["index.html", "app.css"]) cpSync(`pages/react/${f}`, `${out}/react/${f}`);
const common = { bundle: true, minify: true, format: "esm", logLevel: "warning" };
await build({ ...common, entryPoints: ["pages/react/app.jsx"], outfile: `${out}/react/app.js`, jsx: "automatic", define: { "process.env.NODE_ENV": '"production"' }, target: "safari17" });
await build({ ...common, entryPoints: ["loaders/gzip.src.js"], outfile: "build/gzip.js" });
const report = {};
for (const page of ["trellis", "react"]) {
  const files = readdirSync(`${out}/${page}`, { recursive: true }).filter((f) => statSync(`${out}/${page}/${f}`).isFile());
  const rows = files.map((f) => ({ file: f, bytes: statSync(`${out}/${page}/${f}`).size, gzip: gzipSync(readFileSync(`${out}/${page}/${f}`)).length })).sort((a, b) => b.bytes - a.bytes);
  report[page] = { files: rows.length, bytes: rows.reduce((s, r) => s + r.bytes, 0), gzip: rows.reduce((s, r) => s + r.gzip, 0), largest: rows.slice(0, 3) };
}
report.gzipLoader = statSync("build/gzip.js").size;
mkdirSync("results", { recursive: true });
writeFileSync("results/sizes.json", JSON.stringify(report, null, 1));
console.log(JSON.stringify(report, null, 1));
