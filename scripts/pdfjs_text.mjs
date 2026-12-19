// PDF.js text probe: the extracted text of each page.
//
// Usage: node scripts/pdfjs_text.mjs <file.pdf>
// Env:   PDFJS_MODULE — path to pdfjs-dist/legacy/build/pdf.mjs
//
// Prints { texts: [ "...", ... ] }.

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
const texts = [];
for (let number = 1; number <= document.numPages; number++) {
  const page = await document.getPage(number);
  const content = await page.getTextContent();
  texts.push(content.items.map((item) => item.str).join(""));
}
console.log(JSON.stringify({ texts }));
await task.destroy();
