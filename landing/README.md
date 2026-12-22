# owlbrowser.org

The public site of Owl: React + TypeScript, built with Vite and pre-rendered to
static HTML (one page per language: `/`, `/ru/`, `/privacy/`, `/terms/`,
`/ru/privacy/`, `/ru/terms/`). It is separate from the app: it has its own
dependencies, is not part of the pnpm workspace, and a push that changes only
`landing/` does not start an app release.

## Build

```bash
cd landing
pnpm install --ignore-workspace
pnpm build      # type-check, client build, server build, pre-render into dist/
pnpm preview    # serves dist/ on http://localhost:4173
```

`pnpm dev` runs the Vite dev server (client rendering only; use `build` +
`preview` to see the pre-rendered pages).

## Where things are

- Copy: `src/i18n/en.ts` and `src/i18n/ru.ts` (TypeScript makes both carry the
  same keys); the Privacy and Terms drafts are `src/i18n/legal-*.ts`.
- Design system (tokens, type, grid, components, motion): `DESIGN.md`.
- Links (Donut Browser) and routes: `src/site.ts`. A plain click on a link to
  one of the site's own pages (`RouteLink`, the EN | RU switch) changes the page
  in place with `history.pushState` and updates `<html lang>`, the title and the
  meta tags (`applyHead` in `src/head.ts`); the pre-rendered HTML of every page
  stays for search engines and direct links.
- Styles: `src/styles/` (`index.css` imports the rest). Fonts (Onest, JetBrains Mono, OFL-1.1) are served
  from `public/assets/fonts`, so the site makes no third-party requests.
- Security headers: `vercel.json` for Vercel and `public/_headers` for
  Cloudflare. Change both; `scripts/headers.test.mjs` fails when they differ.

## Deploy

The output is plain static files in `dist/`. The site is served by Vercel
(www.owlbrowser.org, built from `landing/` on `main-antidetect`); the
Cloudflare options below also work.

- Cloudflare Pages: build command `cd landing && pnpm install --ignore-workspace && pnpm build`,
  output directory `landing/dist`. `_headers` is applied as is.
- Workers static assets: `npx wrangler deploy --assets=landing/dist --name owl-landing --compatibility-date=2026-12-01`
  (or the same in a `wrangler.jsonc`); `_headers` is honoured there too.

Before publishing, fill in the placeholders shown in amber (contact,
company details, the legal texts, which a lawyer should review).
