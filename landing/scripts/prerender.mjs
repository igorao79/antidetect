// Writes one static HTML file per route into dist/, from the client build's
// index.html and the server build's renderAll(). Run after both vite builds.
import { mkdir, readFile, rm, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");
const DIST = join(ROOT, "dist");
const SSR_DIR = join(ROOT, "dist-ssr");

const LANG_ATTRIBUTE = '<html lang="en">';
const MARKERS = [LANG_ATTRIBUTE, "<!--app-head-->", "<!--app-html-->"];

async function prerender() {
  const template = await readFile(join(DIST, "index.html"), "utf8");
  for (const marker of MARKERS) {
    if (!template.includes(marker)) {
      throw new Error(`dist/index.html has no ${marker} marker`);
    }
  }

  const { renderAll } = await import(
    pathToFileURL(join(SSR_DIR, "entry-server.js")).href
  );
  const pages = renderAll();
  for (const page of pages) {
    const html = template
      .replace(LANG_ATTRIBUTE, `<html lang="${page.lang}">`)
      .replace("<!--app-head-->", page.head)
      .replace("<!--app-html-->", page.html);
    const out = join(DIST, page.path, "index.html");
    await mkdir(dirname(out), { recursive: true });
    await writeFile(out, html);
  }
  await rm(SSR_DIR, { recursive: true, force: true });
  process.stdout.write(`Pre-rendered ${pages.length} pages into dist/\n`);
}

prerender().catch((error) => {
  process.stderr.write(`Pre-render failed: ${error.stack ?? error}\n`);
  process.exit(1);
});
