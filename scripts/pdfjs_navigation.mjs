// PDF.js navigation probe: annotation list per page, outline tree and
// named destinations of one PDF file.
//
// Usage: node scripts/pdfjs_navigation.mjs <file.pdf>
// Env:   PDFJS_MODULE — path to pdfjs-dist/legacy/build/pdf.mjs
//
// Prints one JSON object: { numPages, annotations: [[...], ...],
// outline: null | [...], destinationNames: [...], pageLabels }.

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

const annotations = [];
for (let number = 1; number <= document.numPages; number++) {
  const page = await document.getPage(number);
  const pageAnnotations = await page.getAnnotations({ intent: "display" });
  annotations.push(
    pageAnnotations.map((annotation) => ({
      subtype: annotation.subtype,
      url: annotation.url ?? null,
      dest: annotation.dest ?? null,
      rect: annotation.rect,
    })),
  );
}

const outline = await document.getOutline();
const destinations = await document.getDestinations();
const pageLabels = await document.getPageLabels();
const destinationNames =
  destinations instanceof Map
    ? Array.from(destinations.keys())
    : Object.keys(destinations);
console.log(
  JSON.stringify({
    numPages: document.numPages,
    annotations,
    outline,
    destinationNames: destinationNames.sort(),
    pageLabels,
  }),
);
await task.destroy();
