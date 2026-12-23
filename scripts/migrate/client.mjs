/** A product's API, called no faster than it allows. The key is never printed. */

const MAX_RETRIES = 5;
const DEFAULT_RETRY_SECONDS = 60;
const TIMEOUT_MS = 60_000;

export class ApiError extends Error {
  constructor(message, status) {
    super(message);
    this.status = status;
  }
}

/** The API's own words for a failure, wherever it puts them. */
function reason(body) {
  const error = body?.error;
  return (
    error?.text ??
    error?.code ??
    body?.msg ??
    body?.message ??
    (typeof error === "string" ? error : "")
  );
}

function explain(status, text) {
  if (status === 401) {
    return "Ключ API не принят. Проверьте ключ или выпустите новый.";
  }
  if (status === 402) {
    return "Тариф закончился или не включает API. Продлите тариф и запустите снова.";
  }
  if (status === 429) return "Сервис просит подождать: слишком много запросов.";
  return `Сервис ответил ошибкой ${status}${text ? `: ${text}` : ""}.`;
}

export function createClient({ product, key, base, sleep }) {
  let lastCall = 0;
  const clean = (text) => String(text).replaceAll(key, "***");

  async function send(url, { method = "GET", body } = {}) {
    const wait = lastCall + product.intervalMs - Date.now();
    if (wait > 0) await sleep(wait);
    lastCall = Date.now();
    try {
      return await fetch(url, {
        method,
        headers: {
          ...product.auth(key),
          ...(body && { "Content-Type": "application/json" }),
        },
        body: body && JSON.stringify(body),
        // A redirect could carry the key to another host.
        redirect: "error",
        signal: AbortSignal.timeout(TIMEOUT_MS),
      });
    } catch (error) {
      throw new ApiError(
        `Нет связи с ${new URL(url).host}: ${clean(error.cause?.message ?? error.message)}`,
      );
    }
  }

  /** `path` is added to the product's address, or to `options.base`. */
  return async function request(path, options = {}) {
    const url = `${options.base ?? base}${path}`;
    for (let attempt = 0; ; attempt++) {
      const response = await send(url, options);
      const body = await response.json().catch(() => null);
      const limited = response.status === 429 || product.isLimited?.(body);
      if (limited && product.retries !== false && attempt < MAX_RETRIES) {
        const seconds =
          Number(response.headers.get("retry-after")) || DEFAULT_RETRY_SECONDS;
        await sleep(seconds * 1000);
        continue;
      }
      if (limited) {
        throw new ApiError(product.limitMessage ?? explain(429), 429);
      }
      if (!response.ok) {
        throw new ApiError(
          explain(response.status, clean(reason(body))),
          response.status,
        );
      }
      if (body === null) {
        throw new ApiError("Сервис прислал не то, что ожидалось (не JSON).");
      }
      return body;
    }
  };
}
