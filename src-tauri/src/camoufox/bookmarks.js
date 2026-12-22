// Import through Places, with a dedicated folder id. An unrelated folder with
// the same name must never be changed.
try {
  const owlImportBookmarks = async (win) => {
    const file = Services.dirsvc.get("ProfD", Ci.nsIFile);
    file.append("owl-bookmarks.json");
    if (!file.exists()) return;
    const { items, digest } = await win.IOUtils.readJSON(file.path);
    if (
      !Array.isArray(items) ||
      !items.every(
        (item) =>
          typeof item.title === "string" && /^https?:\/\//i.test(item.url),
      )
    )
      return;
    const bm = win.PlacesUtils.bookmarks;
    const guid = "owl_managed_";
    const pref = "owl.bookmarkDigest";
    const old = await bm.fetch(guid);
    if (old && Services.prefs.getStringPref(pref, "") === digest) return;
    if (old) {
      if (old.type !== bm.TYPE_FOLDER || old.parentGuid !== bm.toolbarGuid)
        return;
      await bm.remove(guid);
    }
    Services.prefs.clearUserPref(pref);
    if (!items.length) return;
    const root = { guid, title: "Owl", type: bm.TYPE_FOLDER, children: [] };
    const folders = new Map();
    for (const item of items) {
      if (item.folder && !folders.has(item.folder)) {
        const folder = {
          title: item.folder,
          type: bm.TYPE_FOLDER,
          children: [],
        };
        root.children.push(folder);
        folders.set(item.folder, folder);
      }
      const parent = folders.get(item.folder) || root;
      parent.children.push({
        title: item.title,
        url: item.url,
        type: bm.TYPE_BOOKMARK,
      });
    }
    await bm.insertTree({ guid: bm.toolbarGuid, children: [root] });
    Services.prefs.setStringPref(pref, digest);
  };
  // A new database restores Firefox's defaults on first run. Wait for that
  // transaction as well as for the browser window before writing our folder.
  const once = (topic) =>
    new Promise((resolve) => {
      const ready = (subject) => {
        Services.obs.removeObserver(ready, topic);
        resolve(subject);
      };
      Services.obs.addObserver(ready, topic);
    });
  Promise.all([
    once("browser-delayed-startup-finished"),
    once("places-browser-init-complete"),
  ])
    .then(([win]) => owlImportBookmarks(win))
    .catch((e) => Components.utils.reportError(e));
} catch (e) {
  Components.utils.reportError(e);
}
