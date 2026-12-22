// Import through Places, into a folder with a guid of its own. An unrelated
// folder with the same name is never changed, and neither is what a person
// keeps in this one: only the bookmarks written here before are replaced.
try {
  const owlImportBookmarks = async (win) => {
    const { IOUtils, PlacesUtils } = win;
    const inProfile = (name) => {
      const file = Services.dirsvc.get("ProfD", Ci.nsIFile);
      file.append(name);
      return file.path;
    };
    const source = inProfile("owl-bookmarks.json");
    if (!(await IOUtils.exists(source))) return;
    const { items, digest } = await IOUtils.readJSON(source);
    if (
      !Array.isArray(items) ||
      !items.every(
        (item) =>
          typeof item.title === "string" && /^https?:\/\//i.test(item.url),
      )
    )
      return;
    const bm = PlacesUtils.bookmarks;
    const guid = "owl_managed_";
    // What the last import wrote: its digest and the guids it created.
    const recordPath = inProfile("owl-bookmarks-written.json");
    const record = await IOUtils.readJSON(recordPath).catch(() => null);
    const old = await bm.fetch(guid);
    if (old && record?.digest === digest) return;
    if (
      old &&
      (old.type !== bm.TYPE_FOLDER || old.parentGuid !== bm.toolbarGuid)
    )
      return;
    if (!old && !items.length) return;

    const readTree = async () =>
      (await PlacesUtils.promiseBookmarksTree(guid))?.children ?? [];
    const isFolder = (node) =>
      node.type === PlacesUtils.TYPE_X_MOZ_PLACE_CONTAINER;
    if (old) {
      const ours = new Set(record?.guids ?? []);
      const top = await readTree();
      const nodes = top.concat(...top.map((node) => node.children ?? []));
      for (const node of nodes)
        if (!isFolder(node) && ours.has(node.guid)) await bm.remove(node.guid);
      for (const node of top)
        if (isFolder(node) && ours.has(node.guid))
          await bm
            .remove(node.guid, { preventRemovalOfNonEmptyFolders: true })
            .catch(() => {});
    } else {
      await bm.insert({
        guid,
        parentGuid: bm.toolbarGuid,
        title: "Owl",
        type: bm.TYPE_FOLDER,
      });
    }

    // Folders and addresses still there are the person's: folders are shared,
    // and an address is not added beside its own copy.
    const left = await readTree();
    const parents = new Map([
      ["", { guid, node: { children: left }, add: [] }],
    ]);
    for (const node of left)
      if (isFolder(node) && !parents.has(node.title))
        parents.set(node.title, { guid: node.guid, node, add: [] });
    const newFolders = new Map();
    for (const item of items) {
      const name = item.folder || "";
      const bookmark = {
        title: item.title,
        url: item.url,
        type: bm.TYPE_BOOKMARK,
      };
      const parent = parents.get(name);
      if (parent) {
        const url = new URL(item.url).href;
        if (!(parent.node.children ?? []).some((node) => node.uri === url))
          parent.add.push(bookmark);
        continue;
      }
      if (!newFolders.has(name)) {
        const folder = { title: name, type: bm.TYPE_FOLDER, children: [] };
        newFolders.set(name, folder);
        parents.get("").add.push(folder);
      }
      newFolders.get(name).children.push(bookmark);
    }
    const guids = [];
    for (const { guid: parentGuid, add } of parents.values()) {
      if (!add.length) continue;
      const written = await bm.insertTree({ guid: parentGuid, children: add });
      guids.push(...written.map((node) => node.guid));
    }
    // Folders that stay from the last import are still ours to remove later.
    for (const node of left)
      if (isFolder(node) && record?.guids?.includes(node.guid))
        guids.push(node.guid);
    if (!items.length)
      await bm
        .remove(guid, { preventRemovalOfNonEmptyFolders: true })
        .catch(() => {});
    await IOUtils.writeJSON(
      recordPath,
      { digest, guids },
      { tmpPath: `${recordPath}.tmp` },
    );
    Services.prefs.clearUserPref("owl.bookmarkDigest");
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
