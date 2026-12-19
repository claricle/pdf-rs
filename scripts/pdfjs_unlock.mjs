// PDF.js encrypted-document probe: tries to open <file.pdf> with the
// given password.
//
// Usage: node scripts/pdfjs_unlock.mjs <file.pdf> <password>
// Env:   PDFJS_MODULE — path to pdfjs-dist/legacy/build/pdf.mjs
//
// Prints { ok: true, pages: N } or { ok: false, error: "..." }.

import fs from "node:fs";
import { pathToFileURL } from "node:url";

const modulePath = process.env.PDFJS_MODULE;
if (!modulePath) {
  console.error("PDFJS_MODULE is not set");
  process.exit(2);
}
const { getDocument } = await import(pathToFileURL(modulePath).href);

const data = new Uint8Array(fs.readFileSync(process.argv[2]));
try {
  const task = getDocument({ data, verbosity: 0, password: process.argv[3] });
  const document = await task.promise;
  console.log(JSON.stringify({ ok: true, pages: document.numPages }));
  await task.destroy();
} catch (error) {
  console.log(JSON.stringify({ ok: false, error: String(error) }));
}
