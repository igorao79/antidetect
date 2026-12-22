import { createServer } from "node:http";

/** The sync server behind a switch: `away` drops every connection. */
export async function serverThatCanGo(serverUrl) {
  let away = false;
  const relay = createServer(async (request, response) => {
    if (away) {
      request.socket.destroy();
      return;
    }
    try {
      const chunks = [];
      for await (const chunk of request) chunks.push(chunk);
      const body = Buffer.concat(chunks);
      const upstream = await fetch(`${serverUrl}${request.url}`, {
        method: request.method,
        headers: {
          authorization: request.headers.authorization ?? "",
          "content-type": "application/json",
        },
        ...(body.length ? { body } : {}),
        signal: AbortSignal.timeout(10_000),
      });
      response.writeHead(upstream.status, {
        "content-type": "application/json",
      });
      response.end(await upstream.text());
    } catch {
      if (!response.headersSent) response.writeHead(502);
      response.end();
    }
  });
  await new Promise((resolve) => relay.listen(0, "127.0.0.1", resolve));
  return {
    url: `http://127.0.0.1:${relay.address().port}`,
    setAway(value) {
      away = value;
      if (value) relay.closeAllConnections();
    },
    async close() {
      relay.closeAllConnections();
      await new Promise((resolve) => relay.close(resolve));
    },
  };
}
