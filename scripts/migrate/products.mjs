/**
 * How each product lists its profiles and gives their cookies. `pages` yields
 * raw profiles, a page at a time; `cookies` answers one profile's cookies.
 */

import { ApiError } from "./client.mjs";

const bearer = (key) => ({ Authorization: `Bearer ${key}` });

// https://docs.octobrowser.net/llms-full.txt
const octo = {
  base: "https://app.octobrowser.net/api/v2/automation",
  // The smallest plan allows 50 requests a minute, shared by the whole team.
  intervalMs: 1300,
  auth: (key) => ({ "X-Octo-Api-Token": key }),
  id: (item) => item.uuid,
  missing:
    "Octo не отдаёт через API: cookie (выгружайте вручную в самом Octo), пароли, расширения, закладки и отпечаток.",
  async *pages(request) {
    let seen = 0;
    for (let page = 0; ; page++) {
      const answer = await request(
        `/profiles?page_len=100&page=${page}&fields=title,description,proxy,tags,folder`,
      );
      const items = answer.data ?? [];
      yield items;
      seen += items.length;
      if (!items.length || seen >= (answer.total_count ?? 0)) return;
    }
  },
};

// https://docs.dolphin-anty-cdn.com/openapi.yaml
const dolphin = {
  base: "https://dolphin-anty-api.com",
  cookieBase: "https://darkwing.dolphin-anty-api.com/api/v1",
  // 500 requests a minute.
  intervalMs: 250,
  auth: bearer,
  id: (item) => item.id,
  missing:
    "Не переносятся: отпечаток, расширения, закладки, Local Storage, папки и пароли аккаунтов. Cookie берутся только у профилей с облачной синхронизацией и без пароля.",
  async *pages(request) {
    let cursor = "";
    do {
      const answer = await request(
        `/browser_profiles/list-cursor?limit=50&with_proxy_credentials=true${cursor && `&cursor=${encodeURIComponent(cursor)}`}`,
      );
      yield answer.data ?? [];
      cursor = answer.next_page_url
        ? (new URL(answer.next_page_url).searchParams.get("cursor") ?? "")
        : "";
    } while (cursor);
  },
  async cookies(request, item, { cookieBase }) {
    const answer = await request("/cookies/export", {
      base: cookieBase,
      method: "POST",
      body: { browserProfileId: item.id },
    });
    return answer.cookies ?? [];
  },
};

/** AdsPower reports failures in the body, with HTTP 200. */
async function adsData(request, path, options) {
  const answer = await request(path, options);
  if (answer.code !== 0) {
    throw new ApiError(`AdsPower: ${answer.msg ?? "ошибка без описания"}`);
  }
  return answer.data ?? {};
}

/** A profile may use a proxy saved in AdsPower's list and carry none itself. */
async function savedProxies(request) {
  const byProfile = new Map();
  for (let page = 1; ; page++) {
    const { list = [] } = await adsData(request, "/api/v2/proxy-list/list", {
      method: "POST",
      body: { page: String(page), limit: "200" },
    });
    for (const proxy of list) {
      for (const number of proxy.related_profile_no ?? []) {
        byProfile.set(String(number), {
          proxy_type: proxy.type,
          proxy_host: proxy.host,
          proxy_port: proxy.port,
          proxy_user: proxy.user,
          proxy_password: proxy.password,
          proxy_url: proxy.proxy_url,
        });
      }
    }
    if (list.length < 200) return byProfile;
  }
}

/**
 * AdsPower's sample marks cookies `session` although they carry `expires`, and
 * Owl takes such a cookie as one without an end.
 */
function keepExpiry(cookies) {
  return cookies.map((cookie) =>
    cookie.session && cookie.expires > 0
      ? { ...cookie, session: false }
      : cookie,
  );
}

// https://documenter.getpostman.com/view/45822952/2sB34hEzQH
const adspower = {
  // The program on this computer, which has to be running.
  base: "http://127.0.0.1:50325",
  // The list and the cookies allow one request a second.
  intervalMs: 1100,
  auth: bearer,
  isLimited: (body) => /too many request/i.test(body?.msg ?? ""),
  id: (item) => item.profile_id,
  missing:
    "Не переносятся: отпечаток, расширения, закладки, вкладки, Local Storage и пароли аккаунтов.",
  async *pages(request) {
    let proxies;
    for (let page = 1; ; page++) {
      const { list = [] } = await adsData(
        request,
        "/api/v2/browser-profile/list",
        { method: "POST", body: { page, limit: 100 } },
      );
      if (!list.length) return;
      const filled = [];
      for (const item of list) {
        if (item.user_proxy_config?.proxy_host) {
          filled.push(item);
          continue;
        }
        proxies ??= await savedProxies(request);
        const saved = proxies.get(String(item.profile_no));
        filled.push(saved ? { ...item, user_proxy_config: saved } : item);
      }
      yield filled;
    }
  },
  async cookies(request, item) {
    const data = await adsData(
      request,
      `/api/v2/browser-profile/cookies?profile_id=${encodeURIComponent(item.profile_id)}`,
    );
    const cookies =
      typeof data.cookies === "string"
        ? JSON.parse(data.cookies || "[]")
        : (data.cookies ?? []);
    return keepExpiry(cookies);
  },
};

// https://docs-download.gologin.com/openapi.json
const gologin = {
  base: "https://api.gologin.com",
  // The smallest paid plan allows 300 a minute; this stays well under it,
  // since one refusal costs the key.
  intervalMs: 500,
  auth: bearer,
  // https://gologin.com/docs/api-reference/limitations/rate-limits
  retries: false,
  limitMessage:
    "GoLogin отказал из-за частоты запросов и отозвал этот ключ. Создайте новый ключ в GoLogin и запустите снова через несколько минут.",
  id: (item) => item.id,
  missing:
    "Не переносятся: отпечаток, расширения, закладки, история, Local Storage и пароли.",
  async *pages(request) {
    let seen = 0;
    for (let page = 1; ; page++) {
      const answer = await request(`/browser/v2?page=${page}`);
      const items = answer.profiles ?? [];
      yield items;
      seen += items.length;
      if (!items.length || seen >= (answer.allProfilesCount ?? 0)) return;
    }
  },
  async cookies(request, item) {
    return request(`/browser/${encodeURIComponent(item.id)}/cookies`);
  },
};

export const PRODUCTS = { octo, dolphin, adspower, gologin };
