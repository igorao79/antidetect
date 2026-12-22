// Runs in the browser's parent process from camoufox.cfg (see quit.rs).
// Owl stops a profile by asking for a quit at the address its automation
// already listens on, so the browser writes its session, cookies and storage
// before it exits. The request must carry a header no web page can send there
// without permission, which is never given.
try {
  Services.obs.addObserver((_subject, _topic, listening) => {
    if (!listening) {
      return;
    }
    const { RemoteAgent } = ChromeUtils.importESModule(
      "chrome://remote/content/components/RemoteAgent.sys.mjs",
    );
    RemoteAgent.server?.registerPathHandler(
      "/owl/quit",
      (request, response) => {
        if (request.method !== "POST" || !request.hasHeader("X-Owl-Quit")) {
          response.setStatusLine(request.httpVersion, 403, "Forbidden");
          return;
        }
        response.setStatusLine(request.httpVersion, 202, "Accepted");
        Services.tm.dispatchToMainThread(() =>
          Services.startup.quit(Ci.nsIAppStartup.eForceQuit),
        );
      },
    );
  }, "remote-listening");
} catch (e) {
  Components.utils.reportError(`Owl quit hook: ${e}`);
}
