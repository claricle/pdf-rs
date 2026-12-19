// PDF.js operator-list probe for the differential harness.
//
// Usage: node scripts/pdfjs_operators.mjs <corpus-root>
// Env:   PDFJS_MODULE — path to pdfjs-dist/legacy/build/pdf.mjs
//
// Prints one JSON object: { "<relative path>": { ok: true, pages: [
// { "<op name>": count, ... }, ... ] } | { ok: false, error: "..." } }.

import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const modulePath = process.env.PDFJS_MODULE;
if (!modulePath) {
  console.error("PDFJS_MODULE is not set");
  process.exit(2);
}
const { getDocument, OPS } = await import(pathToFileURL(modulePath).href);
const opNames = Object.fromEntries(Object.entries(OPS).map(([name, id]) => [id, name]));

const root = process.argv[2];
const files = [];
function walk(directory) {
  for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
    const full = path.join(directory, entry.name);
    if (entry.isDirectory()) walk(full);
    else if (entry.name.endsWith(".pdf")) files.push(full);
  }
}
walk(root);
files.sort();

const out = {};
for (const file of files) {
  const relative = path.relative(root, file).split(path.sep).join("/");
  try {
    const data = new Uint8Array(fs.readFileSync(file));
    const task = getDocument({ data, verbosity: 0, useSystemFonts: false, disableFontFace: true });
    const document = await task.promise;
    const pages = [];
    for (let number = 1; number <= document.numPages; number++) {
      const page = await document.getPage(number);
      const list = await page.getOperatorList();
      const histogram = {};
      for (const fn of list.fnArray) {
        const name = opNames[fn] ?? String(fn);
        histogram[name] = (histogram[name] ?? 0) + 1;
      }
      pages.push(histogram);
    }
    out[relative] = { ok: true, pages };
    await task.destroy();
  } catch (error) {
    out[relative] = { ok: false, error: String(error) };
  }
}

console.log(JSON.stringify(out));
