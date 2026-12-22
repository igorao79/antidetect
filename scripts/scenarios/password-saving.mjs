// usage: node password-saving.mjs <ws endpoint> <login url> save|fill
// save: types a login into the page's form like a person, submits it, accepts
// Firefox's offer to save it and prints the logins the profile holds.
// fill: opens the page and prints what the form was filled with.
// The chrome-side reads need the parent process (`MOZ_REMOTE_ALLOW_SYSTEM_ACCESS=1`).
const [endpoint, url, mode] = process.argv.slice(2);
let ws;
for (const end = Date.now() + 30000; ; ) {
  try {
    ws = new WebSocket(endpoint);
    await new Promise((resolve, reject) => {
      ws.onopen = resolve;
      ws.onerror = reject;
    });
    break;
  } catch {
    if (Date.now() > end) {
      console.log(JSON.stringify({ error: "no BiDi connection" }));
      process.exit(1);
    }
    await new Promise((r) => setTimeout(r, 250));
  }
}
let id = 0;
const pending = new Map();
const send = (method, params = {}) =>
  new Promise((resolve, reject) => {
    const mid = ++id;
    pending.set(mid, { resolve, reject });
    ws.send(JSON.stringify({ id: mid, method, params }));
  });
ws.onmessage = (ev) => {
  const msg = JSON.parse(ev.data);
  const p = pending.get(msg.id);
  if (!p) return;
  pending.delete(msg.id);
  msg.type === "error"
    ? p.reject(new Error(`${msg.error}: ${msg.message}`))
    : p.resolve(msg.result);
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const evaluate = async (context, expression) => {
  const r = await send("script.evaluate", {
    expression,
    target: { context },
    awaitPromise: true,
  });
  if (r.type === "exception") throw new Error(r.exceptionDetails.text);
  return r.result.value;
};
const typeText = (context, text) =>
  send("input.performActions", {
    context,
    actions: [
      {
        type: "key",
        id: "keyboard",
        actions: [...text].flatMap((value) => [
          { type: "keyDown", value },
          { type: "keyUp", value },
        ]),
      },
    ],
  });

try {
  await send("session.new", { capabilities: {} });
  const page = (await send("browsingContext.getTree", {})).contexts[0].context;
  const chrome = (
    await send("browsingContext.getTree", { "moz:scope": "chrome", maxDepth: 0 })
  ).contexts[0].context;
  await send("browsingContext.navigate", { context: page, url, wait: "complete" });
  await sleep(1500);

  if (mode === "fill") {
    console.log(
      await evaluate(
        page,
        `JSON.stringify({ user: document.querySelector("#user").value, pass: document.querySelector("#pass").value })`,
      ),
    );
  } else {
    // Firefox captures only fields a person typed into.
    await evaluate(page, `document.querySelector("#user").focus()`);
    await typeText(page, "owl.tester");
    await evaluate(page, `document.querySelector("#pass").focus()`);
    await typeText(page, "S3cret-pass");
    await typeText(page, "");
    await sleep(2500);
    console.log(
      await evaluate(
        chrome,
        `(async () => {
          const win = Services.wm.getMostRecentWindow("navigator:browser");
          const offer = win.PopupNotifications.getNotification("password", win.gBrowser.selectedBrowser);
          if (!offer) return JSON.stringify({ offered: false, logins: [] });
          offer.mainAction.callback({});
          await new Promise((r) => setTimeout(r, 1000));
          const logins = await Services.logins.getAllLogins();
          return JSON.stringify({
            offered: true,
            logins: logins.map((l) => ({ origin: l.origin, user: l.username, pass: l.password })),
          });
        })()`,
      ),
    );
  }
  await send("session.end", {});
} catch (e) {
  console.log(JSON.stringify({ error: e.message }));
  process.exitCode = 1;
}
ws.close();
