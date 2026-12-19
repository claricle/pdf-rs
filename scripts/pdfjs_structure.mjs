// PDF.js structure-tree probe: the serialized structure tree of each
// page (`page.getStructTree()`).
//
// Usage: node scripts/pdfjs_structure.mjs <file.pdf>
// Env:   PDFJS_MODULE — path to pdfjs-dist/legacy/build/pdf.mjs
//
// Prints { pages: [ tree | null, ... ] }.

import fs from "node:fs";
import { pathToFileURL } from "node:url";

const modulePath = process.env.PDFJS_MODULE;
if (!modulePath) {
  console.error("PDFJS_MODULE is not set");
  process.exit(2);
}
const { getDocument } = await import(pathToFileURL(modulePath).href);

const data = new Uint8Array(fs.readFileSync(process.argv[2]));
const task = getDocument({ data, verbosity: 0, useSystemFonts: false, disableFontFace: true });
const document = await task.promise;
const pages = [];
for (let number = 1; number <= document.numPages; number++) {
  const page = await document.getPage(number);
  pages.push(await page.getStructTree());
}
console.log(JSON.stringify({ pages }));
await task.destroy();
