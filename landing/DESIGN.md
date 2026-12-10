# Owl site design system: "Night watch"

The site for owlbrowser.org. The direction came from a Juice study (December 2026) and was
reworked by hand: an owl that keeps watch at night over many separate profiles. Everything on
the page is quiet, dark and precise; the only things that move are the ones that explain the
product (the owl watching, profiles separating, a route being checked, input being mirrored).

The rules below are what the code in `src/styles/` implements. Change them here first.

## Principles

1. **One light source.** Violet (`--violet`) marks what acts or what Owl itself does. Mint
   (`--mint`) means "running" or "checked", nothing else. Amber (`--amber`) exists only in the
   owl's eyes. No gradients on surfaces, no glows behind sections, no blobs.
2. **Ruled, not boxed.** Lists are separated by hairlines that draw themselves in, not by a
   grid of identical cards. Cards appear only where the product itself has cards (profiles,
   windows, a phone).
3. **Left-aligned, asymmetric.** Text starts on the left edge of the grid. Sections pair a
   narrow column of text with a wide exhibit, alternating sides. Nothing is centred except the
   phone in its frame.
4. **Mono for the machine, sans for people.** JetBrains Mono, uppercase and tracked, labels
   what software would print (kickers, addresses, timezones, code). Onest carries the voice.
5. **Show the real thing.** Every illustration is a simplified piece of Owl's own interface or
   behaviour. No stock art, no people, no invented numbers, ratings or logos.

## Tokens (`src/styles/tokens.css`)

### Colour

| Token              | Value                     | Use                                        |
| ------------------ | ------------------------- | ------------------------------------------ |
| `--bg`             | `#0a0c11`                 | page                                       |
| `--bg-sunk`        | `#07090d`                 | wells: code, address bar, phone screen     |
| `--surface`        | `#10131a`                 | windows, panels                            |
| `--surface-raised` | `#161a23`                 | cards inside a surface                     |
| `--line`           | `#1c212c`                 | hairlines, card borders                    |
| `--line-strong`    | `#2a3140`                 | hover borders, rules that drew in          |
| `--ink`            | `#e9edf5`                 | headings, primary text                     |
| `--ink-muted`      | `#8b95a8`                 | body text (6.4:1 on `--bg`)                |
| `--ink-faint`      | `#737d90`                 | mono meta at 11px and up (4.7:1 on `--bg`) |
| `--violet`         | `#8f7fff`                 | links, focus, selection, the route         |
| `--violet-soft`    | `rgb(143 127 255 / 0.14)` | selected fills                             |
| `--mint`           | `#2fd69c`                 | running, checked                           |
| `--amber`          | `#f5a524`                 | owl irises only                            |

Text on violet is `--bg`. Focus is a 2px `--violet` outline, 3px offset, everywhere.

### Type

Onest Variable (weights 400 to 600) and JetBrains Mono Variable, self-hosted with Latin and
Cyrillic subsets. Sizes are fluid between 375px and 1440px.

| Role             | Size                                      | Line | Tracking          | Weight |
| ---------------- | ----------------------------------------- | ---- | ----------------- | ------ |
| `display` (hero) | `clamp(2.75rem, 1.6rem + 4.9vw, 5.75rem)` | 0.98 | -0.04em           | 500    |
| `h2` (section)   | `clamp(2rem, 1.45rem + 2.3vw, 3.25rem)`   | 1.04 | -0.03em           | 500    |
| `h3` (feature)   | `clamp(1.5rem, 1.25rem + 1vw, 2.125rem)`  | 1.12 | -0.02em           | 500    |
| `h4` (row title) | `1.125rem`                                | 1.35 | -0.005em          | 500    |
| `lead`           | `clamp(1.0625rem, 1rem + 0.3vw, 1.25rem)` | 1.55 | 0                 | 400    |
| `body`           | `1rem`                                    | 1.6  | 0                 | 400    |
| `small`          | `0.875rem`                                | 1.55 | 0                 | 400    |
| `label` (mono)   | `0.6875rem`                               | 1.3  | 0.09em, uppercase | 400    |
| `code` (mono)    | `0.8125rem`                               | 1.7  | 0                 | 400    |

Measure: body text stops at 34em, leads at 30em. Headings use `text-wrap: balance`,
paragraphs `text-wrap: pretty`.

### Space, grid, radius

- Spacing steps (4px base): 4, 8, 12, 16, 24, 32, 48, 64, 96, 144 (`--s-1` … `--s-10`).
- Content column: 1280px max, side margin `clamp(20px, 5vw, 88px)`, 12 columns, 24px gutter
  (`.grid-12`). Section rhythm: `--s-9` on phones, `--s-10` from 900px.
- Splits used by sections: 5/7 and 7/5 (text and exhibit), 4/8 (sticky heading and rows).
  Below 900px every split stacks, text first.
- Radius: 6px controls, 10px small cards, 14px windows, 22px panels and the phone's
  inner screen, 999px pills.
- Elevation: one shadow, `--shadow-window` (`0 30px 80px -20px rgb(0 0 0 / 0.7)`), for
  windows and the phone. Nothing else floats.

## Components

- **Header**: wordmark (the icon at 28px and "owl"), three mono section links, the language
  switch, the store badge (compact). Sticky; gains a hairline and a translucent fill once the
  page scrolls.
- **Language switch** (`LangSwitch`): a two-item segment, EN | RU. Each item is a real link to
  the other language's pre-rendered page; a plain click swaps the language in place through
  `history.pushState` (no page load), keeps the scroll position, and updates `<html lang>`,
  the title and the meta tags. Back and forward follow.
- **Store badge** (`StoreBadge`): the App Store-like black rounded rectangle with a grey
  hairline and two lines of text ("Coming soon on the" / "App Store"), plus a small amber
  "soon" dot. It is a disabled `<button>` with `aria-disabled`, never a link, and carries no
  Apple artwork. `compact` is one line for the header.
- **Kicker**: mono label with a 16px violet rule in front of it.
- **Watching owl** (`WatchingOwl`): the app icon drawn in SVG, pupils follow the pointer
  (at most 7% of the eye's radius), the eyes blink every 7 seconds. Static under reduced
  motion and on touch devices until the first touch.
- **Night sky** (`NightSky`): ~70 stars from a seeded generator (same on server and client), a
  quarter of them twinkle slowly. Lives only behind the hero.
- **Exhibit window** (`ProfileExhibit`): a simplified Owl window with tabs, an address bar and
  profile cards in groups. Pressing a card isolates it: it lifts with a violet border and an
  "isolated" tag, the rest step back.
- **Ruled list** (`RuledList`): numbered rows (01, 02 …) with a title and a body; the top rule
  of each row draws from left to right as it scrolls in, 70ms apart.
- **Feature row** (`FeatureRow`): kicker, h3 and body beside an art panel; sides alternate.
  The art panel opens with a clip from the bottom.
- **Pane stack** (isolation art): three profile panes stacked; they separate when the row is
  revealed and separate further on hover.
- **Route line** (proxy art): profile → check → web, a dashed violet path that flows, the
  check node turning mint once the line reaches it.
- **Environment table**: the proxy region on top, then timezone, language and location rows
  that tick in one after another.
- **Presence list** (team art): shared profiles with initials of whoever has each open.
- **Mirror windows** (synchronizer art): a leader window and two followers; one pointer path
  is replayed in all three, the followers a beat later.
- **Phone** (iPhone section): a CSS-drawn phone showing Owl's profile list for iPhone.

## Motion (`src/styles/motion.css`, `src/hooks/`)

- Easing: `--ease-out: cubic-bezier(0.22, 1, 0.36, 1)` for everything that arrives;
  `--ease-in-out: cubic-bezier(0.65, 0, 0.35, 1)` for loops.
- Durations: `--t-micro` 150ms (hover, press), `--t-state` 260ms (selection, isolation),
  `--t-reveal` 700ms (scroll reveals), loops 3 to 8 s.
- Scroll reveals: an element with `data-reveal` (`rise`, `clip`, `rule`) starts hidden only
  when `html.js` is set, so the page reads fully without script. One IntersectionObserver
  (threshold 0.15) marks it `is-visible` once. Stagger with `--i` (index) × 70ms.
- Press: buttons and cards scale to 0.98 on `:active`. Hover never moves layout.
- Loops (twinkle, route flow, mirror pointer, blink) run only while visible
  (`animation-play-state` follows `is-visible`) and stop entirely under
  `prefers-reduced-motion: reduce`, where reveals become a plain 200ms fade and the owl's
  eyes stay centred.

## Content rules

Owl is a privacy and multi-profile browser for teams. Say "isolated profiles", "consistent
profile environment", "privacy". Never describe evading detection, bans or platform rules,
never name platforms, never use competitors' marks, never show numbers, testimonials, logos or
prices. Nothing is downloadable yet: no download buttons or links, no promise of a date.
