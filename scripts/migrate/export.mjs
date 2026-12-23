/**
 * Takes the profiles out of Octo, Dolphin, AdsPower or GoLogin with the owner's
 * API key and writes a file Owl's table import reads. See README.md.
 *
 *   node scripts/migrate/export.mjs <product> --out <file.json>
 *
 * The key is read from ANTIDETECT_API_KEY; README.md sets it without leaving it
 * in the terminal's history.
 */

import { readFile, rename, rm, writeFile } from "node:fs/promises";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";
import { ApiError, createClient } from "./client.mjs";
import { refusalFor } from "./destination.mjs";
import { converters } from "./load.mjs";
import { PRODUCTS } from "./products.mjs";

const USAGE = `Использование: node scripts/migrate/export.mjs <${Object.keys(PRODUCTS).join("|")}> --out <файл.json>
Ключ API берётся из переменной окружения ANTIDETECT_API_KEY.
Внутрь репозитория git файл пишется только с флагом --allow-in-repo.`;

const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Profiles of an earlier run that stopped half way, by the product's id. */
async function readUnfinished(path, source) {
  let content;
  try {
    content = await readFile(path, "utf8");
  } catch (error) {
    if (error.code === "ENOENT") return new Map();
    throw error;
  }
  let file = null;
  try {
    file = JSON.parse(content);
  } catch {
    // Reported below: a file that is not ours is never overwritten.
  }
  if (file?.source !== source || file.incomplete !== true) {
    throw new ApiError(
      `Файл ${path} уже есть. Укажите другое имя, чтобы не затереть его.`,
    );
  }
  return new Map(file.profiles.map((profile) => [profile.sourceId, profile]));
}

/** Holds cookies and proxy passwords, so only its owner may read it. */
async function save(path, source, profiles, incomplete) {
  const file = {
    owl_profiles: 1,
    source,
    incomplete,
    profiles: [...profiles.values()],
  };
  const draft = `${path}.part`;
  await rm(draft, { force: true });
  await writeFile(draft, JSON.stringify(file, null, 2), {
    mode: 0o600,
    flag: "wx",
  });
  await rename(draft, path);
}

/** One profile's cookies, or why there are none. Throws when the run cannot go on. */
async function cookiesOf(product, request, item, options, tally) {
  if (!product.cookies || tally.cookiesClosed) return undefined;
  try {
    return await product.cookies(request, item, options);
  } catch (error) {
    // The profiles were listed, so the key works: the plan lacks cookies.
    if (error.status === 402) {
      tally.cookiesClosed = true;
      return undefined;
    }
    if (error.status === 401 || error.status === 429) throw error;
    if (error.status === undefined && !error.message.startsWith("AdsPower:")) {
      throw error;
    }
    tally.withoutCookies += 1;
    return undefined;
  }
}

/** Exit code. `options` lets the tests stand in for the real services. */
export async function run(argv, env, options = {}) {
  const log = options.log ?? console.log;
  let name;
  let out;
  let allowInRepo;
  try {
    const parsed = parseArgs({
      args: argv,
      options: {
        out: { type: "string" },
        "allow-in-repo": { type: "boolean" },
      },
      allowPositionals: true,
    });
    [name] = parsed.positionals;
    out = parsed.values.out;
    allowInRepo = parsed.values["allow-in-repo"];
  } catch {
    // An unknown flag gets the usage text below.
  }
  const product = Object.hasOwn(PRODUCTS, name ?? "") ? PRODUCTS[name] : null;
  if (!product || !out) {
    log(USAGE);
    return 2;
  }
  const key = env.ANTIDETECT_API_KEY?.trim();
  if (!key) {
    log(
      "Не задан ключ: переменная окружения ANTIDETECT_API_KEY пуста. См. README.md.",
    );
    return 2;
  }
  const refusal = await refusalFor(out, { allowInRepo });
  if (refusal) {
    log(refusal);
    return 2;
  }
  const bases = {
    base: options.base ?? product.base,
    cookieBase: options.base ?? product.cookieBase,
  };
  const request = createClient({
    product,
    key,
    base: bases.base,
    sleep: options.sleep ?? pause,
  });
  const tally = { cookiesClosed: false, withoutCookies: 0 };

  let profiles;
  try {
    profiles = await readUnfinished(out, name);
    const earlier = new Set(profiles.keys());
    for await (const page of product.pages(request)) {
      for (const item of page) {
        const id = String(product.id(item));
        if (earlier.has(id)) continue;
        const cookies = await cookiesOf(product, request, item, bases, tally);
        profiles.set(id, {
          sourceId: id,
          ...converters.owlProfile(name, { ...item, cookies }),
        });
      }
      if (profiles.size) await save(out, name, profiles, true);
      log(`Прочитано профилей: ${profiles.size}`);
    }
    await save(out, name, profiles, false);
  } catch (error) {
    log(String(error.message).replaceAll(key, "***"));
    if (profiles?.size) {
      await save(out, name, profiles, true);
      log(
        `Прочитано ${profiles.size} профилей, они сохранены в ${out}. Устраните причину и запустите ту же команду ещё раз: выгрузка продолжится.`,
      );
    }
    return 1;
  }

  log(`Готово: ${profiles.size} профилей в ${out}.`);
  if (tally.cookiesClosed) {
    log("Cookie не выгружены: ваш тариф не отдаёт их через API.");
  }
  if (tally.withoutCookies) {
    log(`Без cookie остались профили: ${tally.withoutCookies}.`);
  }
  log(product.missing);
  log("В файле пароли прокси и cookie. Удалите его после загрузки в Owl.");
  return 0;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
  process.exitCode = await run(process.argv.slice(2), process.env);
}
