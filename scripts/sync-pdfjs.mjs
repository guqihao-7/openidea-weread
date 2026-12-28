#!/usr/bin/env node
/**
 * Syncs the pinned `pdfjs-dist` legacy ES module runtime and CJK/Identity CMaps
 * from `node_modules/pdfjs-dist` into `web/vendor/pdfjs` so the webview can
 * render user-imported WeChat Read PDFs onto <canvas> completely offline under
 * OpenIDEA's strict CSP.
 */
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const pkgDir = path.join(root, "node_modules", "pdfjs-dist");
const outDir = path.join(root, "web", "vendor", "pdfjs");
const cmapsSrc = path.join(pkgDir, "cmaps");
const cmapsOut = path.join(outDir, "cmaps");

if (!fs.existsSync(pkgDir)) {
  console.error("pdfjs-dist not found; run `npm install` first.");
  process.exit(1);
}

fs.rmSync(outDir, { recursive: true, force: true });
fs.mkdirSync(cmapsOut, { recursive: true });

for (const name of ["pdf.min.mjs", "pdf.worker.min.mjs"]) {
  fs.copyFileSync(
    path.join(pkgDir, "legacy", "build", name),
    path.join(outDir, name),
  );
}

// Keep Chinese (GB / CNS) + Identity CMaps (~700 KB uncompressed) so Chinese
// PDFs without embedded ToUnicode tables render crisply without bloating the package.
const cmapKeep = /(?:GB|CNS|Identity|UTF|UCS2)/i;
let cmapCount = 0;
for (const entry of fs.readdirSync(cmapsSrc)) {
  if (!entry.endsWith(".bcmap")) continue;
  if (!cmapKeep.test(entry)) continue;
  fs.copyFileSync(path.join(cmapsSrc, entry), path.join(cmapsOut, entry));
  cmapCount += 1;
}

console.log(`Synced pdfjs-dist runtime + ${cmapCount} CMaps into web/vendor/pdfjs`);
