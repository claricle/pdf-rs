// PDF.js page-count probe for the differential harness.
//
// Usage: node scripts/pdfjs_pages.mjs <corpus-root>
// Env:   PDFJS_MODULE — path to pdfjs-dist/legacy/build/pdf.mjs
//
// Prints one JSON object: { "<relative path>": { ok: true, pages: N } |
// { ok: false, error: "..." } }.

import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const modulePath = process.env.PDFJS_MODULE;
if (!modulePath) {
  console.error("PDFJS_MODULE is not set");
  process.exit(2);
}
const { getDocument } = await import(pathToFileURL(modulePath).href);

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
    out[relative] = { ok: true, pages: document.numPages };
    await task.destroy();
  } catch (error) {
    out[relative] = { ok: false, error: String(error) };
  }
}

console.log(JSON.stringify(out));
