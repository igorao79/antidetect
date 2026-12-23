# Antidetect (internal fork of Donut Browser)

This repository is the company's internal fork of [Donut Browser](https://github.com/zhom/donutbrowser)
(AGPL-3.0), branded "Owl" (it was "Antidetect" before) and used only inside the company. The goal is feature parity
with Octo Browser. Upstream is kept as the `upstream` remote and `fork-base` tags the commit the
fork started from; merge upstream regularly. The published history starts from one commit that
holds Donut Browser as it was at `fork-base` (upstream's own history is left out); before merging
upstream, give that commit its real parent locally so Git sees the shared ancestry:
`git fetch upstream --tags && git replace --graft $(git rev-list --max-parents=0 HEAD) fork-base`.
Files of upstream's that the fork does not use (CI and release workflows, Linux and Windows
packaging, Nix, community docs, changelog, template images) are removed. Upstream was last
merged at v0.37.1 (December 2026, 181 commits, its `6eb8310d`; the one before was v0.35.5,
`d2b2f828`); upstream moved the frontend from Next.js to Vite there. Upstream's Rust rewrite of
`donut-sync` was left out (see the Owl server below), and upstream files the fork deleted stay
deleted on every merge. A merge commit keeps only the fork's parent, so pushing it does not
publish upstream's history; graft the upstream parent back locally
(`git replace --graft <merge> <fork parent> <upstream commit>`) for the next merge, and write
the merged upstream commit and its version to `.github/upstream-merged`. Every Monday
`upstream-review.yml` (`scripts/upstream-review.mjs`) sends the week's unmerged upstream
commits from that commit on to DeepSeek and its review, with what it recommends for Owl, to
the team's Telegram group (secrets listed in the workflow).

Fork-specific rules:

- Paid-plan gates on local features (API/MCP automation, any fingerprint OS) are removed in
  `cloud_auth.rs` and `src/lib/entitlements.ts`. Features that need Donut's cloud stay off.
- Engines: Camoufox (anti-detect Firefox, free, restored from upstream `23dab4c8e4`) is the
  engine, pinned like Fury (`PINNED` in `api_client/camoufox.rs`: tag, SHA-256 per platform and
  the names its files go by; the project became daijro/camoucat with beta.45 and renamed the app,
  the executable and `camoufox.cfg`, so both sets are in `KNOWN_NAMES`, and a move there is a
  change of `PINNED` and a run of the scenarios); Wayfern stays available for a paid subscription
  and is only downloaded on demand. Only Camoufox is fetched at startup. The product is to stay
  free, so CloakBrowser (Chromium, with a paid Pro tier) was removed in October 2026, with its
  camera video, licence and Chromium language override. Its profiles stay listed so their data can
  be exported; a launch answers `ENGINE_REMOVED`, and the downloaded build is cleaned up once no
  profile uses it.
- Fury (December 2026, `fury/`, `browser_runner/fury.rs`, `api_client/fury.rs`, `profile/fury.rs`)
  is a second, free engine: an anti-detect Chromium,
  github.com/furyteamtop/fury-antidetect-browser, AGPL-3.0-or-later. Its core is pinned to the
  release of the `fury-shared` and `fury-platform` git dependencies (v0.10.7, Chromium 159;
  `FURY_VERSION` and the archives' SHA-256 in `api_client/fury.rs`; bump them together, after
  comparing the config every persona gives under the old and the new crate: a bump must leave
  stored profiles on the same machine), built only for Apple silicon and Windows x64, so the
  engine is offered only there (`get_supported_browsers`). It is downloaded on demand, never at
  startup; the create dialog waits for it before creating. A profile stores `fury_config`: a seed
  and a persona drawn at creation from Fury's catalogue for this computer's OS (the core gives
  away any other OS) and kept for life, so a profile is the same machine at every launch and two
  profiles differ (canvas, audio, screen, cores); a clone draws new ones and keeps the language.
  At every launch `fury-shared` builds the core config from the seed and the exit (timezone and
  coordinates of the address measured through the local SOCKS5 worker; the language as for
  Camoufox: unset is this computer's, `proxy` follows the exit's country, a tag stays), and
  `fury-platform` hands it to the core in an inherited file (`--fury-fp-fd=3`), never in argv. A
  stop asks for `Browser.close` over DevTools so cookies are written, then kills after 8 s.
  Cookies, extensions and the Octo API treat it as Chromium. Its cookies have no `os_crypt_key`:
  on macOS the core seals them with the mock keychain's password, which `cookie_manager.rs` uses
  to open them (not on Windows yet, where reading them fails), and its schema migration stores
  sealed values as TEXT. A value that cannot be opened fails the read, export or copy
  (`COOKIE_DECRYPT_FAILED`) instead of coming out empty; one that opens to something other than
  text is left out and counted in the log. Existing profiles are not moved to it. The core
  resolves no names itself (`fury/lookups.rs`), keeps its cache in the profile
  (`--disk-cache-dir`; `fury/old_cache.rs` removes the older ones) and announces its IPv4 exit in
  WebRTC. `fury::live_test` (ignored; `OWL_FURY_CORE=<Fury.app>`) launches a real core headless
  and checks that. The Mac archive carries AppleDouble entries (`._*`, a Mac tar's extended
  attributes); unpacked as files inside `Fury.app` they broke its seal and macOS called it
  damaged, so tar extraction skips them (`extraction::is_apple_double`) and a core unpacked by
  0.34.2 is cleaned before launch (`fury::browser::remove_apple_double`). Once macOS has shown
  "damaged" for a path, launches from it wait until that dialog is answered. A Fury profile always
  follows its exit, so the exit/fingerprint gate skips it as it does Camoufox.
- `octo_compat_api.rs` serves an Octo Browser compatible API on `127.0.0.1:58888` (loopback only;
  open to programs on this computer by default, or behind a token, or off: `local_api_access.rs`;
  never open to a web page): profile start/stop/active, one-time profiles
  (`/api/profiles/one_time/start`, deleted when their browser stops) plus Octo's automation calls
  against local data: profiles (list with `search`, `search_tags`, `page`/`page_len`; read;
  create; `PATCH` of title, description, tags and proxy; delete; `import_cookies`, and `GET
  .../cookies` as an extension), proxies (list, create, `PATCH`, delete) and `GET /tags`. Request
  bodies are read in `octo_compat_api/request.rs`: a field that changes what a profile is or how
  it goes online and has no effect here is refused by name (`FIELD_NOT_SUPPORTED`) and nothing is
  done; fields that only mean something in Octo's cloud are in the `IGNORED_*` lists and named in
  the answer. A proxy sent as data becomes a stored one (`inline_proxy.rs`); one made for a
  one-time profile never syncs and goes when no profile uses it. A delete goes to the trash unless
  `skip_trash_bin` is true.
- Cookie Robot (`cookie_robot.rs`, `cookie-robot-dialog.tsx`, "Warm up cookies" in the selection
  bar's menu) is the local counterpart of Donut's cloud Cookie Bot: it launches each selected
  profile, walks a site list over CDP or WebDriver BiDi with pauses and scrolling, and closes it.
  One run at a time; also `GET/POST/DELETE /api/v2/automation/cookie_robot` on the local API.
- Profile templates are upstream's (`profile_templates.rs`: the create dialog's template
  picker, "save as template" from a profile, bulk creation from one, synced like the other
  config entities) with Camoufox added: a template carries `browser` and `camoufox_config`
  (never the fingerprint, which holds the seeds), and `bulk_create_profiles` makes Camoufox
  profiles from it. A template without `browser` is a Wayfern one. The fork's own templates
  (a bare list of the dialog's JSON in the same `data/profile_templates.json`) are rewritten
  into upstream's form the first time the store is opened (`read_fork_templates`). A template
  saved for an engine the app does not offer keeps the dialog's current engine. Upstream's
  hourly allowance counts the fingerprints Donut makes for Wayfern, so neither the create
  dialog nor a batch applies it to Camoufox.
- The synchronizer takes Camoufox profiles as well as Wayfern ones, as leader and follower,
  mixed or not (`synchronizer_bidi.rs`). Camoufox speaks WebDriver BiDi only: its leader is
  watched by a preload script in a sandbox the page's own scripts cannot see, handing the
  user's trusted mouse, key and wheel events to a `script.message` channel; the browser runs it
  again in every new document, so navigations re-arm it. Top-level `navigationStarted` becomes
  upstream's `navigated` event; a follower is sent there only when it was `typed` (no input
  just before it), the rest come with the replayed click. Upstream's anchored clicks (the
  element under the pointer, found again in each follower's layout) and its page barrier are
  DevTools-only: a Camoufox leader sends plain coordinates, and a Camoufox follower replays
  them as they come. Followers are replayed with `input.performActions` and
  `browsingContext.navigate` into the tab in front, and placed with
  `browser.setClientWindowState`. Pause and holding a follower out work as on Wayfern; the
  three window layouts go through the same call but have not been tried end to end. Input
  inside frames is not mirrored. Firefox takes one BiDi
  session per browser and keeps it after its connection drops, so while a profile is in a
  session nothing else can automate it, and every Camoufox stop ends the synchronizer's
  session first (`synchronizer_bidi::release`) so the quit stays a clean one. Also on the
  local API as `POST/DELETE /api/v2/automation/synchronizer`, where `headless` runs a session
  without windows; debug builds add `POST /api/v2/automation/synchronizer/bidi`, which sends
  a BiDi command through the held session (how `s12_synchronizer.py` drives and reads it).
- A persistent Camoufox profile reopens its session at launch: tabs, their session storage and
  session cookies (`SESSION_RESTORE_PREFS` in `camoufox/user_prefs.rs`, written to `user.js` at
  every launch). camoufox.cfg starts on a blank page and drops the session. A stop asks the
  browser to quit through Owl's own hook (`camoufox/quit.js`, `quit.rs`): camoufox.cfg answers
  `POST /owl/quit` with the `X-Owl-Quit` header on the port the browser listens on, also while an
  automation client holds Firefox's one BiDi session. It then writes its session, cookies and
  storage; SIGTERM and a kill follow when it does not answer. Camoufox is not launched with
  `--remote-allow-system-access`; a scenario that reads the browser itself sets
  `MOZ_REMOTE_ALLOW_SYSTEM_ACCESS=1`. BiDi's own `browser.close` is not a quit: it closes the tabs
  one by one, the session records each closure, and on macOS the browser stays running without
  windows until the kill, so only the last tab or none came back. After a clean quit Firefox
  reopens tabs and session cookies but drops session storage, which only a crashed session brings
  back, so each launch moves `sessionstore.jsonlz4` to `sessionstore-backups/recovery.jsonlz4`
  (`resume_as_recovery`) and the session resumes as after a crash, without the restore prompt.
  Ephemeral profiles keep their no-history prefs. `s16_session_restore.py` checks it; session
  storage comes back a moment after the restored page loads, and a value set from outside over
  BiDi is not recorded at all. Only the tab in front loads at launch, the rest when they come to
  the front (`restore_on_demand`, over camoufox.cfg's `false`): a session of 58 tabs loading
  through one proxy got 429s from the provider, and a page with no answer to a failed request (the
  bare `web.telegram.org/`) stayed blank. `restore_tabs_lazily` stays off, or BiDi sees only the
  loaded tabs.
- Saved logins: camoufox.cfg switches Firefox's password manager off (Librewolf's form prefs), so
  a site's login had to be typed again after every logout. A persistent profile's `user.js` turns
  it back on at every launch (`PASSWORD_PREFS` in `camoufox/user_prefs.rs`:
  `signon.rememberSignons`, `signon.autofillForms`, `signon.formlessCapture.enabled`), so Firefox
  offers "Save login" and fills the form next time; ephemeral profiles keep it off. Firefox 159
  keeps logins in `logins.db` (earlier `logins.json`), sealed with `key4.db`; both sync and copy
  with the profile folder, and clear-on-close removes them. `s20_password_saving.py` checks it on
  the downloaded build, headless and without the app.
- A macOS Camoufox launch runs from a per-profile clone of `Camoufox.app`, not the shared
  build (`camoufox/profile_app.rs`): macOS gives one Dock tile per bundle, so the clone gets
  the profile name, a generated `.icns` and a per-profile `CFBundleIdentifier` that stays
  stable across renames and recolours; LaunchServices is told to re-read the rebuilt bundle so
  the Dock icon/name still changes. The clone is ad-hoc signed, and macOS keys an ad-hoc app's
  camera and microphone grants to its code hash, so a rebuilt clone (rename, recolour, a new
  build or hook) asks for them again. The build hooks are applied to the source before cloning.
  The clone is an APFS clonefile in the app cache
  (a full copy only when the filesystem cannot clone), rebuilt when the source build, the
  hooked resources it copied (`camoufox.cfg`, `policies.json`, `owl.js`, the fonts marker) or
  the profile name/colour change, and removed with the profile; a startup sweep removes clones
  of deleted profiles, of builds that are gone and of an earlier `FORMAT_VERSION`, since an APFS
  clone keeps the old build's blocks. Signing the code inside a clone writes it anew (205 MB of
  Camoufox, 243 MB of Fury per profile), and the result is the same for every profile, so only
  the first clone of a build is signed with `--deep`: the next ones are clones of a signed clone
  and are signed on the outside alone (0.7 MB and 0.1 MB of their own, the same code hashes). A
  clone that is ready does not wait for one being made. On other platforms the executable stays the shared build; this bundle-name/icon
  layer and the existing title/badge/colour layer are macOS-only. A Fury launch runs from
  such a clone too (`com.owl.fury.<id>`, same cache, `browser_runner/fury.rs`); Fury's core is
  Developer ID signed with hardened runtime and library validation, so clones are re-signed
  keeping only the entitlements: with the flags kept, the ad-hoc executable refused the core's
  own libraries.
- A profile launches only through a proxy or VPN: one with no route is refused
  (`PROFILE_ROUTE_REQUIRED`), and no setting allows it. Upstream's "Block launches without a proxy
  or VPN" switch is therefore always on (`launch_gate::route_required`), with what it does to live
  sessions (below); its rows, the "Ask before a launch" one and the tip about it are hidden by
  `ROUTE_OPTIONAL` in `src/lib/cloud-only-pages.ts`, and the two settings fields are kept unread
  for merges. Only a debug build run with `OWL_ALLOW_DIRECT_LAUNCH=1` launches direct (the E2E
  harness and `scripts/scenarios` need it; a test of the refusal passes `0`). Each launch asks its
  route once (`browser_runner/launch_route.rs`): a profile placed by its exit proves the route by
  measuring the exit through its own local proxy, and the proxy or VPN itself is asked only when
  that takes over 2 s or fails; a route no probe can judge passes. The local proxy follows the
  profile's bypass rules, and one that covers a lookup host (`ip_utils::lookup_is_bypassed`) would
  give this computer's own address, so such a launch measures through a throwaway worker of the
  same upstream without them, never through the local proxy (`launch_route::launch_exit`; always
  asked by name, so an IP range never covers it). The checks the interface makes
  before a launch use stored answers and no network. A launch that follows its exit is refused
  with `EXIT_LOCATION_UNKNOWN` when the exit cannot be measured or placed and the proxy has no
  valid earlier check (`engine_common::located_exit`). A profile's launch hook is called through
  the profile's local proxy; only a hook on this computer is called directly, without redirects. A
  profile whose `proxy_id` or `vpn_id` names one that is no longer stored never launches direct:
  every launch path refuses with `PROFILE_PROXY_MISSING` / `PROFILE_VPN_MISSING`
  (`browser_runner.rs`), and deleting a proxy or VPN that profiles use is refused with
  `ENTITY_IN_USE` everywhere, as the Network page already did. Stored proxies are validated in
  `normalize_proxy_settings`: a host is an IP address or a name (no scheme, path, port or spaces;
  `src/lib/proxy-host.ts` mirrors it in the form), port 1-65535 and a known type
  (`PROXY_HOST_INVALID`, `PROXY_PORT_INVALID`, `PROXY_TYPE_UNSUPPORTED`), so JSON and TXT imports
  skip such entries.
- Proxy expiry (`StoredProxy.expires_at`, unix seconds, synced; `src/lib/proxy-expiry.ts`,
  `proxy-expiry.tsx`, `proxy-expiry-calendar.tsx`): optional in the proxy form, valid through
  the end of that local day. The field takes a date typed in the locale's order (the year may be
  left out), `YYYY-MM-DD` or a number of days, a pick from the app's own calendar (the
  WebView's native date picker is not used), or a 7/14/30/60/90-day preset;
  `create_stored_proxy` `expiresAt`, `update_stored_proxy`
  `expiresAt` or `clearExpiresAt`, REST `expires_at` (0 clears). The Network page has an
  "Expires" column; a profile whose proxy has expired or has 3 days or fewer left shows a
  calendar marker in the table's proxy cell. A date that has passed removes the proxy
  (`proxy_expiry.rs`, swept every 10 s): every profile using it is detached first (`proxy_id`
  cleared, so its cell shows the unset dash and another proxy can be assigned), then the proxy
  goes to the entity trash like a delete from the Network page. A proxy restored from the trash
  comes back without a past date, or the next sweep would remove it again at once.
- A proxy going down (`proxy-health-changed` `down`; `src/lib/proxy-outages.ts`,
  `use-proxy-outages.ts`, `proxy-outage-banner.tsx`): a non-modal banner at the top of the main
  window lists the profiles with the reason and "Open details" / "Stop", until they recover, stop
  or are deleted; a `cleared` for a profile still running (the kill switch cut its worker) keeps
  the row. The cut session then waits for its proxy (`proxy_reconnect.rs`, row says it reconnects
  by itself): after 15 s, 30 s, then every minute a throwaway worker on another port measures the
  exit, and once the proxy answers the session's worker is started again on the port the browser
  points at (`--port`, same upstream, credentials and DNS; `ProxyManager::reconnect_session`
  re-checks under the worker lifecycle lock that the browser runs and no stop, relaunch or proxy
  change came in between, and claims the worker for the browser so its supervisor keeps it). Until
  then the app holds the port and closes every connection (`local_ports.rs`), so the browser has
  no route and no other program can take the port; a rotating upstream may still give the
  restarted worker another exit than the probe saw. The probed exit is compared with the place the
  fingerprint was launched for: the same country with the same UTC offset counts as the same place
  (`America/Monterrey` for `America/Mexico_City`), and any exit does for a profile with automatic
  location off. An exit elsewhere, or one GeoIP cannot place, reconnects all the same (a generator
  proxy of "any country" comes back from a random country after every drop, and leaving those
  sessions offline was worse than the mismatch): the log says `Session reconnected elsewhere ...
  from= to=`, `reconnected_elsewhere` names both places, and a warning section of the banner says
  where the exit is now and offers "Restart" (stop and launch, so the fingerprint follows the new
  exit) until the profile stops or goes down again. A launch with no recorded place (Wayfern) or a
  cut of an upstream other than the recorded start's stays cut. A worker that ends before its
  browser leaves a claim (`port-<n>.claim` beside the worker records), and no worker is given a
  claimed port. After a restart of the app `proxy_manager/adoption.rs` takes over the running
  sessions and resumes the wait of the cut ones. Camoufox's `user.js` sets
  `network.proxy.failover_direct` false. One native notification per outage, grouped when several
  profiles go down within 3 s, and only while the window is not in front (`notifySystem`).
  `degraded` stays a calm dot in the traffic cell.
- Proxy conveniences (fork): every proxy picker (profile details' `proxy-picker.tsx`, the create
  dialog, the table cell, bulk "Assign proxy") lists the current proxy first, the rest by name
  (`src/lib/proxy-choices.ts`), can check a proxy in place
  (`proxy-choice-label.tsx`) and starts with "Add proxy", which opens the proxy form and assigns
  what it creates. "Copy proxy" (`src/lib/proxy-uri.ts`, `scheme://user:pass@host:port`) is on
  the Network page's row menu, the profile row menu and profile details, which also shows where
  the profile will appear from by its proxy's last check (`profile-exit-preview.tsx`). On the
  Network page: Expires sorts soonest first, a summary counts proxies ending within 7 days, a
  selection extends expiry by 7/30/90 days (`proxy-expiry-tools.tsx`), and a proxy row offers
  "Replace in profiles" (`replace_proxy_in_profiles`, `proxy_replace.rs`) and "Assign to
  profiles"; a delete refused with `ENTITY_IN_USE` offers the replace. A failed check or launch
  says what the failure means and what to try (`src/lib/proxy-check-diagnosis.ts`,
  `route-diagnosis-note.tsx`, `route-failure-toast.ts`).
  The proxy form's "Quick fill" field (and a paste into its other fields) spreads one proxy
  line over the form: `user:pass@host:port`, `host:port:user:pass`, a URL or a share link,
  through `parse_txt_proxies`; a line without a scheme keeps the type the form has.
- Proxy generator (`proxy_generator/`, `proxy-generator-dialog.tsx` with its key step, fields
  and country picker, `src/lib/proxy-generator{,-form}.ts`): the team's own `proxygenerator`
  service (bot @proxyhubbbbot, signed API at `https://telemanager.online/proxygen/api/v1`, its
  contract in that repository's `docs/api.md`) as a source of stored proxies. "Generate" on the
  Network page and "Generate proxy" in every proxy picker (create dialog, table cell, bulk
  assign, profile details, Quick profile; a picker gets one proxy and assigns it) ask once for
  the key pair the bot's `/keys` gives (`pgk_…` and its secret, both needed: the secret signs);
  it is sealed with the vault key in `proxy-generator/credentials`, device only. Requests are
  signed as scheme v2: hex HMAC-SHA256 over the canonical JSON of `{v: 2, method, path, query,
  body}` (keys sorted at every level, `_timestamp` in ms in a GET's query or the body, path
  without the `/proxygen` prefix); the unit test holds a signature the service's own
  `signPayload` made. A generated proxy is an ordinary stored proxy (SOCKS5 or HTTP, the port
  takes both) with the generator's name (batches `name_1…`), note, `expires_at` and
  `generator_id`. Erasing it for good releases its port there (`release_later`: a permanent
  delete, "Delete forever", emptying or expiry of the trash, "Delete at once"); moving it to the
  trash does not, since a restore must still work. A failed release is logged and announced
  (`proxy-generator-release-failed`, a toast). Debug builds take `OWL_PROXYGEN_URL`, which the
  E2E stand-in in `e2e/tests/proxy-generator.test.mjs` uses. Every stored proxy has a `note`
  (synced; proxy form, a grey line under the name on Network, row search).
- Profile table conveniences (fork): pinned profiles stay on top (per device, `localStorage`
  `owl.pinnedProfiles`, `src/lib/pinned-profiles.ts`) with a Pinned filter; "Check proxies" checks
  the selection's proxies without launching (`src/lib/bulk-proxy-check.ts`); a profile can be
  locked against bulk actions (`bulk_locked`, synced metadata, `update_profile_bulk_locked`): bulk
  launch, stop, delete and assignments skip it and say how many; a shared profile open on another
  member's machine shows who holds it (`lock-holder-chip.tsx`), and the server owner or the holder
  can release a stale lock from its details (`release_team_lock`, `force` on the locks DELETE,
  `lock-held-banner.tsx`). Clone takes a copy count (`clone_profile_copies`,
  `profile/clone_copies.rs`) and makes a new device (`newDevice`: new fingerprint and seeds, no
  data, proxy or VPN) or an exact copy, cookies and logins included; `clone_profile` always makes
  an exact copy. "Quick profile" beside New creates and launches a temporary Camoufox profile (a
  small dialog picks its proxy first, remembering the last one in `owl.quickProfileProxy`; it
  cannot start without one) and asks on stop whether to keep it (`profile/quick.rs`: temporary and
  not ephemeral, unlike the local API's one-time profiles; `quick-profile-prompt.tsx`).
- Disk and backups in Settings (`local_backups.rs`, `local-storage-settings.tsx`) measures profile
  data and clears only listed cache directories on stopped, unprotected profiles. Local copies in
  `data/local-backups` include the stored profile and metadata, leaving password-protected data
  sealed. Restoring verifies the digest before publishing a new, independent profile. The
  automatic option keeps three copies, taken at most daily by the backend after a profile stops
  while Owl is open (`local_backups::after_stop`). Manual copies stay until explicitly removed.
  `use-profile-maintenance.ts` checks the profile traffic counters for a local monthly warning
  threshold.
- `profile/startup.rs` resolves interactive startup for Camoufox and Fury. A profile or template
  can request the last session, a blank tab or a list of sites. A profile without a stored mode
  reopens its session, also when it has start URLs; setting start URLs stores the `pages` mode. A
  link joins the session. Automation never touches the tabs. Fury goes on with the last session at
  every launch (`SessionRestoreInfobar:continue_session`), or cookies that end with it would be
  lost, so a launch without the tabs drops their list first (`forget_open_tabs`). Camoufox keeps
  such cookies only with the session, so `session_files::hand_over` stores them in
  `cookies.sqlite` for 30 days before a launch without the tabs (not those of a container or a
  site's partition, which a `UnifiedCookie` cannot tell). A profile gets the shared bookmarks,
  its group's and its own
  (`managed_bookmarks`), in that order. Bulk bookmark actions save a per-profile list for the next
  launch. Camoufox imports it through Places (`camoufox/bookmarks.js`), Fury writes the managed
  folder in Default/Bookmarks. Mod+Shift+P/E/X/B open Quick profile, bulk edit, CSV export and
  bookmarks respectively.
- Profile tasks (`profile_tasks.rs`, `profile-tasks-section.tsx`, device only, not synced):
  to-dos with an optional due time in a profile's details, a system notification when one
  falls due while the app runs (`use-profile-task-reminders.ts`); purging a profile drops its
  tasks. The selection bar's More menu exports the selected or shown profiles to CSV (UTF-8 with
  BOM, `profiles_export.rs`, `profiles-export-dialog.tsx`).
- An AMO-signed `.xpi` without `browser_specific_settings.gecko.id` in its manifest still gets
  its id from the signing certificate's subject CN (`META-INF/mozilla.rsa`), so Camoufox can
  sideload it instead of refusing the package.
- File drops (`dropped_files.rs`): on macOS Tauri's native handler takes file drops, so the
  webview's HTML5 drop gets no file and only `tauri://drag-drop` carries the path. The window
  event records the dropped paths and `read_dropped_text_file` reads only those (60 s, 8 MB,
  UTF-8); the webview has no fs scope of its own beyond the paths the dialogs pick.
- Cookie import into Camoufox (`cookie_manager.rs`). Camoufox 156/158 keep cookies in Firefox's
  schema 17: `expiry` in milliseconds (older schemas: seconds), no `rawSameSite`,
  `isPartitionedAttributeSet` and `updateTime` added. Owl wrote seconds, so Firefox read every
  imported cookie as January 1970 and dropped it, and the table Owl made for a profile not yet
  launched lacked the new columns, so Firefox recreated it empty at first launch. The writer
  now takes the unit from the stored rows (or the schema version for an empty table), fills
  only the columns the table has, makes new tables in schema 17's columns at version 0 (which
  Firefox checks and adopts), and never alters a table Firefox made (a column added behind its
  migration makes it recreate the database). Pasted cookies without SameSite are stored as
  none (0). Firefox itself stores those as 256, read as -1 (`same_site_from_firefox`): clamped,
  it made them strict in the profile they were copied to. Checked by launching Camoufox and
  reading the cookie back over BiDi.
- Session cookies (`camoufox/session_cookies.rs`). Firefox keeps cookies without an expiry, where
  many logins live, only in the session file (`sessionstore.jsonlz4` after a clean quit,
  `sessionstore-backups/recovery.jsonlz4` while running; mozlz4: `mozLz40\0`, u32 size, one LZ4
  block), never in `cookies.sqlite`. Reading, export, copy and the Cookie section's count merge
  them with the database's from the newer of the two files, so a transferred login keeps its
  session cookie; imports write them with the 30-day lifetime session cookies already get. A
  profile that never ran shows no cookies instead of an unavailable store. Replacing a site's
  cookies takes its session cookies out of the session files too (`remove_hosts`, the browser
  stopped), or the resumed session would bring the old login back beside the new one; only the
  `cookies` field is parsed, the tabs go back as the text they were. The Cookie section's
  "Copy" makes that profile the source and offers the others as targets
  (`fixedSourceProfileId` in `cookie-copy-dialog.tsx`); the row menu's "copy cookies to
  profile" keeps it the target. "Select all" there takes every target, and on the cookie list
  every domain the search shows.
- Firefox's remote agent, which every Camoufox launch starts (`--remote-debugging-port`), applies
  its test suite's prefs (`RecommendedPreferences` in the build's `omni.ja`) wherever a pref has
  no user value. `apz.content_response_timeout` 60000 made the wheel wait up to a minute for a
  busy page (one just back from the background), so scrolling sometimes did nothing after
  returning to the browser; `SCROLL_PREFS` in `camoufox/user_prefs.rs` writes Firefox's own
  scrolling values to `user.js` at every launch. `PAGE_LIMIT_PREFS` restores Firefox's own values
  of the limits a page can observe (pop-up blocker, navigation rate); the comment there names the
  agent prefs that stay and why.
- Own Owl server (`donut-sync/`, `workspace.rs`, `workspace-page.tsx`,
  `workspace-share-dialog.tsx`, the Integrations page's Server tab). Anyone runs one with
  `docker compose up` in `donut-sync/` (one container, objects on its own disk in the
  `owl-data` volume, `STORAGE=disk`; S3 stays possible) and invites people; the first start
  logs the owner's `owl://join?server=..&code=..` link (`node dist/cli owner-link` prints a new
  one while there is no owner). Members join by link with a name and get a personal token,
  kept as the self-hosted sync token, so the existing sync engine does the syncing.
  Server side: `node:sqlite` members/invites/profile authors in `owl.db`, member tokens and
  invite codes stored as SHA-256, `POST /v1/join`, `/v1/me`, `/v1/members`, `/v1/invites`,
  disk transfers at `/v1/blob/<key>` signed by the server, and profile locks at
  `/v1/profile-locks` in the Donut cloud's lock protocol, in memory with a 120 s TTL and
  announced on the subscribe stream as `lock` events. It also serves upstream's device leases
  (`/v1/locks/{acquire,renew,release,status}`, `workspace/leases.*`, the protocol of upstream's
  Rust server): one device at a time runs a synced profile, and the app pulls the newest copy
  before a launch only once it holds the lease, so without them a launch could open an older
  cookie jar. They are stored in `owl.db`: a session whose lease vanished in a restart would
  count as taken over and lose its changes. `team_lock.rs` sends its calls through
  `workspace::lock_request`, so a joined server's locks work like the cloud's. A profile shared
  there carries `shared_by` (member id and name) in its synced metadata; only that member or
  the owner turns its sharing off or deletes it (`workspace::may_unshare`, and the server
  refuses another member's `delete-prefix` of `profiles/<id>/`). Shared profiles appear on
  other members' machines as soon as the server announces them; Firefox lock files and
  `user.js` are not synced. Password encryption is not used for it yet.
  A profile's author is the first member who stored something under `profiles/<id>/`; only the
  author or the owner writes its metadata's `shared_by`, its tombstone, or deletes it
  (`sync/request-checks.ts`). On disk, changes are announced from the writes themselves
  (`sync/change-feed.ts`; S3 is still listed every few seconds), a write takes turns per key and
  is refused with 507 when under 200 MB are free (`/readyz` then answers 503). Restore points
  (`sync/restore-points.ts`, upstream's `/v1/objects/snapshots/*`) are hard links on disk, the
  newest three `auto` and `manual` ones of each member, and `before`, which a restore makes
  (below).
  `node dist/cli backup | restore | new-database` in the container
  (README): a server refuses to start with a new members database beside stored profiles.
  `package-lock.json` and the base image's digest pin what `docker compose up --build` installs.
- The Owl server has an API for scripts (`workspace_api.rs`, `workspace-api-panel.tsx`,
  the keys section of the Server tab, shown to the owner; the API tab's server card jumps
  there): the owner creates keys (`owlk_…`, `POST /v1/api-keys`,
  only the SHA-256 on the server, the key itself sealed in the creating app under
  `workspace-api-keys/` so it can be copied again and checked). A key acts as the owner for
  members, invites, `GET /v1/profiles` (the shared profiles read from their synced
  `metadata.json`, with `shared_by` and who has each open) and `GET /v1/profile-locks`; the
  auth guard refuses it for `/v1/objects*` (synced data), `/v1/api-keys`, `/v1/locks` and
  taking a lock, comparing the path lower-cased, since routes match in any case.
- An app syncs with one Owl server at a time and keeps every server it joined
  (`workspace_servers.rs`, `workspace-server-list.tsx`, "Add server" on the Server tab):
  `workspaces.json` lists them, each member token sealed in its own file under
  `workspace-tokens/`. Joining another server, or switching, parks what the server being left
  syncs: profiles, proxies, groups, VPNs, extensions and extension groups with sync on get it
  turned off locally (no `updated_at` bump, nothing sent) and are listed in that server's entry;
  switching back turns it on again, so nothing of one server reaches another. Leaving a server
  ends the membership there (`DELETE /v1/me`), forgets it and leaves its entities as local copies
  with sync off. A switch or a leave waits while a shared profile is open
  (`WORKSPACE_PROFILES_RUNNING`). A profile of the server in use may name a proxy, VPN, group,
  extension or extension group of another joined server: one listed in that server's entry, or
  put there by this computer (`sync/shared_here.rs`). It is never shared for that
  (`companions::is_withheld`, asked first by every record's sync and by the
  `enable_*_sync_if_needed` helpers in `engine.rs`); the profile syncs without it, and other
  members' launches answer `PROFILE_PROXY_MISSING`. The computer that sends such a profile says so
  once (`companions-withheld`, `use-withheld-companion-notices.ts`). The notice's "Share here"
  turns on the record's own sync (`set_*_sync_enabled`), which takes it off the other server's
  list (`take_from_others`) and settles every open notice that names it; the fork's tables hide
  those switches, so it is the only way there. A record the server in use has as well (shared on
  both, or a member of both) is looked up there first (`updates_withheld`, a `stat` of the record
  and its tombstone): a newer copy comes down with the local switch left off, the local one never
  goes up over it, and there is no notice. There is one local copy for both servers, so what came
  from one goes to the other after a switch when it is the newer one.
- What a sync may not lose (fork; the rules of the Sync section below still hold). A download is
  staged beside the profile, every file checked against the manifest's hash and size, and put in
  place at once (`sync/incoming.rs`), so a transfer cut in the middle leaves the profile as it
  was; one cut while its files were being moved in is finished at the next start and before a
  launch, which answers `PROFILE_STILL_SYNCING` when it cannot be. A profile changed on both sides
  since its last sync keeps this computer's copy in use and the other one is kept first
  (`sync/conflict_copy.rs`): as a restore point, or, on a server without them (an older Owl
  server), in this computer's local backups. A copy that cannot be kept is not overwritten
  (`SYNC_OTHER_COPY_NOT_KEPT`). A record read before a transfer is never written back after it
  (`sync/records.rs`), and fields a version does not know stay in the record (`unknown_fields.rs`;
  every struct that syncs carries `extra`, flattened). An edit stamps `updated_at` with
  `proxy_manager::edit_stamp(previous)`, never with `now_secs()`: later than the edit before it,
  whatever the clocks say. A delete on the server takes a local record with it unless that record
  was edited after the last sync and later than the delete; one shared anew (`last_sync` empty) is
  not touched by an old delete (`tombstone_outranks_local`). A failed sync is tried again by
  itself after 15 s, 1, 3, 10 and 30 minutes (`sync/retries.rs`), a delete the server missed is
  owed and sent later, to the server it was made on (`sync/owed_deletes.rs`,
  `sync/pending_deletes.rs`), and quitting waits up to 60 s for the uploads of profiles that just
  stopped. A server put back from a backup does not take profiles back: a published copy this
  device already went past (`.donut-sync/seen`) gives way to its own.
- Stopping a profile's sharing on an Owl server also takes its proxy, VPN, group and extensions
  off the server (`sync/withdraw.rs`), unless another shared profile uses them. Only for a profile
  this member shared, and only records this computer put there first (`sync/shared_here.rs`,
  `shared_from_here.json`): one shared by a version before that list, or by a colleague, stays.
  An expired proxy that syncs is looked up on the server before it is removed
  (`proxy_expiry.rs`), since a colleague may have extended it. Templates and statuses belong to
  the server in use as well: a switch marks them `local_only` until the return, and a switch cut
  short is parked again at the next start (`workspace_servers::finish_interrupted_switch`).
- The Server tab also installs an Owl server on a VPS (`workspace_deploy.rs`,
  `workspace-deploy-form.tsx`): the app logs in over SSH (password, or a key file; root, or sudo
  with or without the password), uploads the server's sources it carries (`build_owl_server.rs`
  packs `donut-sync/` into `OUT_DIR/owl-server.tar` at build time) and runs `workspace_deploy.sh`
  as root. The script needs Debian or Ubuntu, installs Docker (get.docker.com, the distribution's
  packages when that refuses a release), writes `/opt/owl-server/donut-sync/.env` (keeping
  settings it does not manage), opens ufw, starts the compose file with the `https` profile and
  prints the owner link. When nginx already holds ports 80/443 (a VPS with a site on it), Caddy
  stays off: the script adds its own nginx site for the domain (`owl-server.conf`, kept only if
  `nginx -t` accepts it) and runs `certbot --nginx` for it, leaving the other sites alone; any
  other program on those ports is refused before anything is installed
  (`WORKSPACE_DEPLOY_PORTS_BUSY`). What it installed (Docker, certbot, the nginx site, the
  certificate) is listed in `/opt/owl-server/installed`. Without a domain the server is named
  `<ip-with-dashes>.sslip.io`, so a certificate comes with no DNS setup; a private address is
  refused. The app then waits for HTTPS and joins as the owner. Running it again updates the
  server and keeps its data (`WORKSPACE_DEPLOY_HAS_OWNER` once it has an owner). The first SSH
  connection shows the host key's SHA-256 and sends the password only after a yes; keys are
  remembered (`workspace_host_keys.rs`), and a changed one is refused until it is confirmed. The
  E2E test of a real install runs only with `OWL_DEPLOY_SSH`/`OWL_DEPLOY_KEY` pointing at a
  disposable machine (a Lima VM), over plain HTTP, which only debug builds allow.
- Donut's cloud is switched off in the interface by one flag, `DONUT_CLOUD` in
  `src/lib/cloud-only-pages.ts`, with the lists beside it: the Account page (signing in, sync
  setup), the cloud Cookie Bot and the Agent console are out of the rail, the shortcuts and
  the command palette; Settings has no Donut licence and no sync encryption section; the
  welcome has no licence step; the trial-expired and paid-welcome dialogs never open; no table
  shows a sync column, filter or bulk sync button, and a profile's details have no sync
  section; tips that lead to those pages are not listed. Upstream's feedback (rail menu,
  About's "Report a bug", its shortcut and tip) sends the report and logs to
  api.donutbrowser.com, so it is left out too. Upstream's code and tests stay for merges (the
  E2E tests of those surfaces are skipped with `CLOUD_ONLY`).
- Wayfern takes its fingerprints and launch token from a Donut account, so it is offered only
  where a build is already installed (`donut_cloud.rs::wayfern_offered`, applied in
  `get_supported_browsers`; the create dialog asks that command). With none installed the
  app no longer asks donutbrowser.com for the Wayfern version at every start. Signed out,
  nothing else in the backend calls Donut's servers. Wayfern does not work in the fork, so it
  is switched off by one flag on each side, `WAYFERN` in `donut_cloud.rs` (no
  `wayfern_offered`, even with a build installed) and in `src/lib/cloud-only-pages.ts`: the
  import page keeps only Owl archives (Chromium profiles become Wayfern ones), About has no
  Wayfern line, the Chromium-import tip is not offered, and the onboarding tour names
  Camoufox. The ui suite's tests that create through the dialog, and the motion suite's
  Chromium import, are skipped with `WAYFERN_ONLY`; upstream's Wayfern code and tests stay
  for merges.
- Owl updates itself from the fork's GitHub releases (`RELEASES_REPO` in `app_auto_updater.rs`,
  the only source: upstream also asks donutbrowser.com, which lists Donut's builds; upstream's
  updater, which checks at start and every hour, downloads the .dmg, verifies it against the
  release's `SHA256SUMS.txt` and offers a restart). On macOS `app_bundle.rs` lays the new app
  beside the current one, checks its signature (whole, and by the running app's Developer Team for
  the same bundle id) and swaps them, putting the current one back on a failure;
  `download_and_prepare_app_update` takes a version only. Only a build made with `STABLE_RELEASE`
  (version `v<x.y.z>`) takes updates; a plain `pnpm tauri build` calls itself `dev-<x.y.z>` and
  never updates. Every push to `main-antidetect` that changes the app (not only `*.md`,
  `.github/`, `e2e/`, `scripts/scenarios/`, `landing/`) ships a release: `release-macos.yml` asks
  `scripts/next-version.mjs`, which, when the version in `src-tauri/tauri.conf.json` is already
  released, writes the next patch number to `package.json`, `src-tauri/Cargo.toml`,
  `src-tauri/Cargo.lock` and `tauri.conf.json`; the workflow commits that to the branch as "Owl
  <version>" and builds it. A version raised by hand (a minor one) ships as it is. Pull before
  working on the branch again, the bump commit is only on GitHub (`gh workflow run
  release-macos.yml` starts a release by hand). A release carries the Windows installer
  `Owl_<v>_x64-setup.exe` (a `windows-latest` job builds it natively, as upstream does, unsigned;
  a failure there does not hold back the macOS images, and `publish` attaches and checksums it
  only when it is in `release-out/`) and two disk images, `Owl_<v>_aarch64.dmg` and
  `Owl_<v>_x64.dmg` for Intel Macs (cross-compiled as `x86_64-apple-darwin`; the updater picks its
  own architecture's): two macOS runners run `scripts/release-macos.sh compile <target>` side by
  side and hand over unsigned images; a build runs the code of every dependency, so these jobs get
  no secret. Two `sign` jobs, which install nothing, sign, notarize and repack them
  (`release-macos.sh sign <target>`), and a last job runs `release-macos.sh publish`, which writes
  `SHA256SUMS.txt` and publishes only when both are signed and the `checks` jobs passed (lint,
  types, JS and server tests on Linux; clippy and `cargo test --lib` on a Mac; `-f
  skip_checks=true` publishes without them). The signing jobs use the `release` environment, so
  its secrets and required reviewers can be set on GitHub. (`tauri build --target` hands the
  triple to the sidecar build as `TAURI_ENV_TARGET_TRIPLE`; the release sidecar build in
  `copy-proxy-binary.mjs` sets `MACOSX_DEPLOYMENT_TARGET` from `minimumSystemVersion` as `tauri
  build` does: without it every crate with C code got other fingerprints and the app build
  compiled the whole crate graph a second time, about 15 minutes), with the signing certificate
  and the API key from the repository's Actions secrets (listed in the workflow). The script also
  runs on this Mac (`build <target>` does both halves). Publishing is public (the repository is
  public): ask before pushing app changes to `main-antidetect` or starting the workflow. Settings
  → Advanced turns the automatic install off (`disable_auto_updates`), and About checks for
  updates when it opens and has its own button (upstream's, through
  `check_for_app_updates_manual`). A known update also has a button in the rail
  (`rail-update-button.tsx`) that stays after its toast is put off: it starts the download, shows
  progress and restarts. The download reports `app-update-progress` every 250 ms (percentage,
  MB/s, seconds left; `DownloadProgress` in `app_auto_updater.rs`, the fork's addition: upstream's
  silent download left the bar at 0% until ready), then `verifying` and `installing`; the rail
  button and About draw it as a bar. The tray's "Check for updates" brings the window forward and
  reports the result in a toast (`checkForAppUpdatesNow`). A release is signed with the Developer
  ID certificate in the keychain and notarized (`sign_target`: the sidecars and the app with the
  hardened runtime and `entitlements.plist`, then the .dmg; both stapled), so macOS opens it
  without a warning and keeps camera and microphone grants across updates; the identity and the
  App Store Connect API key come from `~/.config/owl/release.env`, outside the repository, and the
  script refuses to publish without them. Local builds stay ad-hoc signed (`signingIdentity` `-`
  in `tauri.conf.json`).
- A Windows installer can also be built on this Mac (`scripts/build-windows.sh`), when the
  release's Windows job cannot run: the fork cross-compiles `x86_64-pc-windows-msvc` with
  cargo-xwin (clang-cl, lld-link from Homebrew's `llvm@22`/`lld@22`) and bundles NSIS with
  Homebrew's `makensis`, giving `Owl_<v>_x64-setup.exe`, unsigned (SmartScreen warns); with
  `STABLE_RELEASE=1` and copied into `release-out/`, `release-macos.sh publish` attaches it. The target directory and the
  Windows SDK live on an APFS sparse image on the external disk (`OWL_WIN_IMAGE`; exFAT has no
  symlinks), the installer is copied to `OWL_WIN_OUT`. Host-keyed code broke such a build and
  is handled: `build.rs` delay-loads WinFsp by target (the `winfsp` build dependency is
  host-only), keeps the manifest path a Unix one and leaves out the test-binary manifest that
  lld-link refuses beside `/MANIFEST:NO`; `download-xray.mjs` unpacks with unzip off Windows;
  `copy-proxy-binary.mjs` follows `CARGO_TARGET_DIR`; `camoufox/bundled_fonts.rs` is macOS-only.
  makensis 3.13 crashes (`std::bad_alloc`) under the C locale, so the script sets UTF-8.
  Nothing of the fork
  has been run on Windows yet; the macOS-only layers (Dock clone, fonts) do not apply there.
- The camera and microphone prompt at launch is offered once (`src/lib/permission-prompt.ts`);
  Settings requests them afterwards. An ad-hoc signed build is a new app to macOS after every
  rebuild, so a grant given to an earlier build does not carry over.
- Navigation (`src/lib/folded-pages.ts`): the rail has Profiles, Network, Extensions and
  Integrations. Groups are the profiles page's second tab (`profiles-groups-tabs.tsx`, the same
  switch as Network's Proxies | VPN) and the Owl server is Integrations' Server tab
  (`WorkspaceContent`); their pages keep their ids, so shortcuts, the palette, tips and
  `owl://join` links still reach them, and the rail marks the page they live under.
- Closing a profile's last window ends the profile (`camoufox/last_window.rs`,
  `last_window.js`). On macOS a browser outlives its last window, and Firefox keeps a last
  window for restoring only on other systems, so the close button lost the tabs while the
  browser kept running and Owl still showed the profile as started. A hook in the build's
  camoufox.cfg (Firefox autoconfig, unsandboxed by `general.config.sandbox_enabled` in
  `defaults/pref/owl.js`) turns the close button and closing the last tab into the same quit
  Owl's stop asks for; both files are brought up to date before every launch.
- Bundled fonts on macOS (`camoufox/bundled_fonts.rs`). Camoufox carries the fonts of every OS
  it poses as in `Resources/fonts` (`gfx.bundled-fonts.activate`), among them other versions of
  fonts this Mac has (SF, Helvetica, Arial, Georgia: 476 files on macOS 26). A profile posing as
  another OS (`navigator.platform` not a Mac one) shaped text with the bundled file while
  WebRender drew the installed font's glyphs, so tabs, the address bar and fallback text such
  as Cyrillic showed other characters. Those files are deleted once per build and macOS version
  (846 MB; earlier versions moved them to `Resources/fonts-shadowed`, where `.owl-checked` holds
  the build). `.owl-removed.json` there lists what was deleted, with its SHA-256 and the
  release's zip: when a macOS update takes a font away, the next start fetches the bundled one
  alone out of that zip by range requests (`camoufox/font_archive.rs`). Of a build whose zip Owl
  does not know (not the pinned one), the Mac's own fonts are still only moved aside. Iosevka (54
  files, 513 MB) is stored with APFS's transparent compression (`ditto --hfsCompression`, 184 MB,
  the bytes read are the same, and clones share them), so Camoufox takes 1.25 GB instead of 2.4;
  with all fonts compressed it would be 1.0, but every start took 1 to 2 s more of the processor.
  All of this runs after an install and at startup (`engine_upkeep.rs`), and every launch
  checks. No other bundled font may go, not even one that no fingerprint names:
  without Iosevka 719 ordinary symbols took 8.5 s to measure on a Windows
  persona instead of 0.35 s, and 15 of them were drawn differently; with only the fonts such a
  persona names, 10 s and 19. Firefox reads the fonts in the background after the start (5 to
  17 s here, longer on a busy Mac), and until then such a symbol is a box with its code, so
  compare fonts only after that.
  Fonts the Mac lacks (Calibri, Segoe UI) stay bundled. `drawWindow` renders correctly either
  way, so only a screenshot of the window shows it. The check also reads the hidden
  `FontServices.framework/Resources/Reserved` (PingFang on macOS 26). Fonts only the bundle has
  (Noto Sans SC/JP, Microsoft YaHei, Yu Gothic) broke in the same way, Chinese and Japanese
  above all, because WebRender's GPU process does not have the bundled fonts the parent
  activates; on macOS every launch writes `layers.gpu-process.enabled` false to `user.js`, so
  the parent draws.
- One Widevine for all profiles (`protected_video.rs`, macOS). Neither engine comes with
  Google's module for protected video; each profile downloaded its own, some 20 MB through its
  proxy, a Quick profile at every start. After a stop the module a browser downloaded is kept in
  the app cache (`protected-video/<engine>`, an APFS clone), and a profile without one gets it
  before its next launch: `WidevineCdm/<version>` for Fury, `gmp-widevinecdm/<version>` and the
  three `media.gmp-widevinecdm.*` prefs in `prefs.js` for Camoufox. Both engines still look for a
  newer version. A profile's folder may come from another member of a server, so only the module's
  own files are taken, and only when the library is signed by Google as `libwidevinecdm` (team
  `EQHXZ8M8AV`) and carries the version of its folder, all checked on the copy; none is kept from
  a password-protected profile. The browsers' modules are left out of sync.
  `a_new_profile_plays_protected_video_with_the_module_of_another` in both `live_test.rs` checks
  it offline (`OWL_WIDEVINE=<a WidevineCdm folder>`, Chrome has one).
- Address-bar search (`camoufox/search.rs`). The Camoufox build has no search engines: its
  configuration carries one inert engine, "None", at `http://127.0.0.1/`, and its
  `distribution/policies.json` makes it the default, so a search typed in the address bar
  went to 127.0.0.1. Every launch rewrites the policy's `SearchEngines` (Google, the default,
  Bing, DuckDuckGo, Yandex, Wikipedia; "None" hidden). Firefox applies the policy's default
  once per change, so a person may pick another engine, and older profiles switch too.
  `s18_search_engine.py` checks it.
- Interface language (`interface_language.rs`, `interface-language-field.tsx`, the
  `interface_language` setting of a Camoufox profile, also on the local API's profile
  creation). Camoufox keeps no language of its menus apart from what a page reads, so by
  default the interface follows the profile's language. It takes menus, `Intl`, date formats
  and form messages from `intl.locale.requested`, handed over as `CAMOU_PREFS_1`; its
  translations are inside the build. A profile may ask for another interface language (the
  app's): `navigator.languages` stay the profile's, and form messages and `Intl` turn to that
  language.
  The profile's own language (what sites see) is `CamoufoxConfig.language` (the "Language
  sites see" field, `profile-language-field.tsx`): unset (or `system`) is the language of the
  computer the profile launches on, read with `sys-locale` at every launch, the default for
  every profile, those made before the field included; `proxy` follows the exit country; a
  tag such as `ru-RU` stays whatever the proxy. `apply_profile_language`
  puts it in place of the exit's `locale:*` at every launch, after the exit place is recorded
  for `proxy_reconnect`, while the timezone and coordinates still follow the exit.
- SSH is a proxy type (`ssh://user:password@host:port`, password or keyboard-interactive
  login). `ssh_upstream.rs` runs inside the local proxy worker: one session per upstream, one
  `direct-tcpip` channel per browser connection, TCP only. Host keys are not pinned.
- `engine_version.rs` decides which engine a profile opens with. A profile moves up and never down
  (`check_move`, `on_installed_engine`), its files are checked against the engine before a launch
  (`check_profile_files`), and a version becomes a path only through `install_dir`. Every unpacker
  counts against an `UnpackBudget` (`unpack_budget.rs`).
- What a page can reach on this computer. Camoufox sends loopback addresses to the local proxy
  worker too (`network.proxy.allow_hijacking_localhost`, also in `CAMOU_PREFS_1`), and with an
  upstream the worker refuses `localhost`, loopback, link-local and unspecified addresses unless a
  bypass rule names them (`local_destinations.rs`); private ranges stay reachable.
  `OWL_ALLOW_LOCAL_TARGETS=1` lifts this for TCP in debug builds, for tests whose sites run on
  this computer.
- Plain `http://` bodies are streamed both ways (`plain_http.rs`). Block and allow lists are one
  sorted table file per list, memory-mapped by every worker (`domain_index.rs`). In allow-list
  mode a list that cannot be read stops the launch (`DNS_ALLOWLIST_UNREADABLE`).
- Xray-core is v26.11.9. It refuses VLESS and Trojan without TLS or REALITY to a server outside
  the local network, so such links are refused when parsed. A proxy of type `https` is a plaintext
  hop, `httpstls` is TLS to the proxy; checks and launches agree on this (`reqwest_upstream_url`).
- Text with proxies is read by `proxy_text.rs`. A line that reads in two ways is reported as
  ambiguous, and a login is never changed to make a line fit. An IP address with a port before
  the `@` is the host unless another follows it; otherwise a line with a scheme is read as a URL,
  login first. A word that is no proxy type before `://` is refused, never taken for a login.
- Both local APIs are served through `local_api_guard.rs`: it raises the open-file limit, closes
  requests that are never finished, caps connections and refuses requests a web site sends. An
  edit through the REST or Octo API goes through `profile/edit.rs`: every value is checked first,
  then one save, so a new editable field belongs there. Batch calls leave `bulk_locked` profiles
  alone and report how many (`profile/bulk_lock.rs`); a call that names one profile still works on
  it. Bulk edit writes the switches to the config of the profile's own engine (`profile/patch.rs`;
  `src/lib/bulk-edit-fields.ts` mirrors which engine has which). Camoufox's switches for images,
  WebRTC and WebGL are launch prefs (`DeviceSwitches` in `camoufox/user_prefs.rs`), and the drawn
  device keeps its graphics card either way.
- Files that hold a list, settings or a secret are written only through
  `app_dirs::write_owner_only` (a temp file beside the target, owner-only, flushed, renamed) and
  read through `app_dirs::read_json`, which sets a damaged file aside as `<name>.damaged-<time>`
  instead of reading it as empty. `startup_report.rs` (`startup-notice.tsx`) shows once what the
  last run left behind: a crash, damaged files, profiles with unreadable settings (repairable from
  a local copy) and Quick profiles still waiting for an answer.
- A change of a profile's password seals every file with the new key beside its old copy and drops
  the old ones only once the new salt is saved (`rekey_profile_dir`), so one of the two passwords
  opens the profile wherever the app stops in between. Setting or removing one replaces the whole
  folder (`profile/sealed_swap.rs`): the old folder waits beside it until the record is saved, and
  a start finishes or takes back what was cut short. Each of the three is an edit (`updated_at`),
  since another device needs the salt along with the files. A record from the server never lifts a
  password by itself: a device whose files arrived unsealed says so (`PROFILE_NOT_SEALED`) and
  lets the person remove it there. A key held from before a change made elsewhere is dropped,
  never used to seal: sealing deletes every file the key does not name
  (`reencrypt_changed_files`), and a decrypted copy older than the sealed files is thrown away
  unless it has changes. When a pull brings sealed files over readable ones, everything the sealed
  copy does not list goes, key files and caches included (`pull_seals`, `files_outside`). A
  profile whose files are sealed while its record knows no password does not launch
  (`refuse_unknown_seal`). A copy with no record of its last sync is never merged with the
  server's when only one of them is sealed: the newer is taken whole (`without_mixing`).
  The record alone cannot be trusted with the salt: it syncs apart from the files, and a rename on
  a device that was offline brings an earlier salt back. So the salt also lies beside the sealed
  files (`.donut-pw-salt`, `profile/seal_salt.rs`), synced and copied with them, this computer
  remembers the last four in `.donut-sync/earlier-salts`, and a password is tried with each
  (`key_for`). The file is left out of what counts as a change (`files_digest`). When both copies
  changed and only the server's got another password (`resealed_elsewhere`), the server's is taken
  and this one goes to the local copies; a record that lost the password of its files gets it back
  after the sync (`adopt_seal`), on this computer only: sent on, it could undo a removal under way
  elsewhere. Wrong passwords are counted per computer and never synced. With
  encrypted sync a password keeps the record's salt, since the sync key is made from it.
- "Show window" raises Camoufox and Fury by process (`profile_window.rs`); Wayfern raises its own
  over DevTools.
- The macOS RAM disk of ephemeral profiles is mounted in an owner-only folder of the app cache
  (`ephemeral_dirs/macos_ram_disk.rs`), since a volume in `/Volumes` ignores file ownership. A
  proxy worker is signalled only when its command line names it
  (`proxy_storage::is_proxy_worker`): a PID alone may belong to another program after a restart.
  The GeoIP database is looked up at GitHub at most once in 10 minutes and used only when its
  SHA-256 matches the release's `digest`. The Cloudflare page is offered only where its script
  exists (`cloudflare_available`).
- Profiles from a table (`profile_table/`: `reader`, `delimited`, `xlsx`, `checks`, `names`,
  `plan`, `preview`, `create`): `read_profile_table` turns a pasted text or a picked or dropped
  file (CSV, TSV, TXT, XLSX through `calamine`, JSON as text; UTF-8, UTF-16, windows-1251; 16
  MB, 1000 rows) into rows of text, the dialog maps columns to `TableRow`s, and `plan()` alone
  decides what they make: `preview_profile_table` shows the plan, `create_profiles_from_table`
  carries it out, so both give a row the same name, proxy and group. The checks are the app's
  own (`profile::edit`, `cookie_paste`, `proxy_text`), called and not copied. Identical proxies
  are stored once, none is tried, and a row that fails takes back the profile, proxy and group
  made only for it. A proxy cell may also be the exact name of a stored proxy, as in Owl's CSV
  export. `Shop;user:pass@host:80` also reads as one proxy, so `delimited.rs` decides whether the
  delimiter divides cells or belongs to the logins: it divides when a cell before it is a proxy
  with a login or a proxy type, or when what stands before the proxies differs from line to
  line. Cookies, a 2FA key or a rotation link that cannot be written are warnings. The log gets
  counts and codes only. The run shares `BulkRun` with template batches, and Fury's choices
  reach a profile through `FuryConfig::with_choices_of` in both.
- Profiles from a table (`src/components/profiles-from-table/`, `src/lib/profile-table/`;
  backend `profile_table/`): New's menu, the palette, Mod+Shift+I or the empty list open a
  dialog that takes pasted cells or a CSV, TSV, TXT, XLSX or JSON file, shows what each column
  was taken for (`columns.ts`, names in `aliases.ts`, exports of Octo, Dolphin, AdsPower and
  GoLogin among them; what neighbours decide, such as whose login it is, in `header-fields.ts`),
  then every row with its problems, and only then makes the profiles. The frontend sends all
  rows with the shared settings (a `TemplateSettings`) to `preview_profile_table` after every
  change and to `create_profiles_from_table`; rows with an error are not made. Issue codes are
  translated under `profileTable.issues`, with the preview row's final name as `{{name}}`. An
  account login goes to the note, an account password is left out, since notes sync in the
  clear. The dialog stays mounted once opened: closing it keeps the text and a creation under
  way. A paste of 200,000 characters or more is opened like a file, without a text area.
- Moving in from other products (`scripts/migrate/`, `src/lib/profile-table/{aliases,json}.ts`):
  `export.mjs <octo|dolphin|adspower|gologin> --out file.json` reads the owner's profiles
  through the product's API (key from `ANTIDETECT_API_KEY`) into `{ "owl_profiles": 1,
  "profiles": [...] }`, mode 0600, at each product's pace; it converts with the same `json.ts`
  the table import uses for raw API answers. GoLogin revokes a key on 429, so it is never
  retried. Column names per product are in `aliases.ts` with the page each list comes from.
- Cookie files for many profiles (`cookie_files.rs`, `cookie_files/{matching,reading}.rs`,
  `cookie-files-dialog.tsx`, `use-cookie-file-import.ts`, `src/lib/cookie-files.ts`; "Import
  cookies from files" in the selection bar's menu, the menu beside New and the command palette):
  one file per profile, up to 500 files, 8 MB each and 64 MB in all. `match_cookie_files` writes
  nothing and finds each file's profile: an Owl profile id in the name, then the name without
  what exporters add (`dolphin-anty-cookies-<Name>-<Id>`, Owl's `<Name>_cookies`, `(1)`, a
  timestamp; case, spaces and `_` for refused characters do not matter), then a unique common
  start, which is only similar and not imported until the person accepts it (each row, or all at
  once). A name is looked up at every length, from the full one to what is left without the
  additions, in any spelling; when that leads to different profiles the person decides
  (`Shop_cookies.json`, Owl's own export of `Shop`, with a profile `Shop cookies` beside it, or
  `Shop (2).txt`, a browser's second download, with a profile `Shop (2)`). Two profiles of one
  name or two files for one profile are left to the person as well. A JSON object of
  `name -> cookies` is split when a key names a profile, or when there are several and none
  looks like a host; an object keyed by site is one file. `import_cookie_files` writes through
  `CookieManager::import_paste_after`, one file after another in the order shown, clears a site
  of a profile once per run in replace mode (so a second file for the profile keeps what the
  first wrote), one import at a time (`COOKIE_FILES_BUSY`), skips a profile protected from bulk
  actions, reports every file and emits `cookie-files-progress`; `cancel_import_cookie_files`
  stops before the next file and answers whether there was a run to stop. The dialog sends no
  row it shows as blocked (running, sealed, open at another member by the lock list the app
  already holds). Replacing cookies in a Firefox store is one transaction, as in a Chromium one.
  The parser (`cookie_paste.rs`) also reads Cookie Quick Manager's "Host raw"/"Name raw"
  objects, which Octo documents, and AdsPower's whole API answer, and keeps a readable expiry
  beside `session: true`, which AdsPower puts on every cookie.
- Last exit (`profile/last_exit.rs`, `browser_runner/exit_record.rs`, `last-exit.tsx`,
  `use-exit-change-notices.ts`): `profile_exits.json` keeps, per device and never synced, each
  profile's last exit and the one before (IP, country, time zone, time, proxy or VPN id, a
  digest of what the proxy dials, password included, keyed with the install's vault key), and
  the route of its latest launch (`session`): an exit belongs to the proxy the browser was
  launched through, whatever the profile names by then.
  Purged with the profile, never logged. Camoufox and Fury record the exit their launch measured
  itself. When it measured none (automatic location off, an exit from a gate or the proxy's last
  check) or the provider accepted an IP change (20 s later), it is measured in the background
  through a throwaway worker without bypass rules
  (`proxy_reconnect::exit_of_session`), never the session's own, whose failures would count
  against its route; once per proxy, with one more try after 30 s. A country other than the last
  known one through the same proxy or VPN sets `changed_from` and sends
  `profile-last-exit-changed` with `warn`: one toast (`exit-change`) that later profiles join, a
  mark on the row until it is dismissed or a launch comes out in the same country as the one
  before. A reconnect is recorded silently, its banner tells it. No warning for generator
  proxies whose login (`__cr.`) names no country or several, nor with
  `exit_change_warning_disabled`. The "Last exit" column is opt-in (`OPT_IN_COLUMNS`).
- The Owl server keeps a journal (`donut-sync/src/workspace/activity.*`, table `activity`, 90
  days and at most 100 000 rows; `workspace_activity.rs`, `workspace-activity.tsx`,
  `src/lib/workspace-activity.ts`; the Activity section of the Server tab, owner only). The
  server records what it sees: members, invites, keys, profiles opened and closed (from the
  profile locks, with the time held, only for a profile on the server; opened again within a
  minute is one entry; released with `?started=0` it is a launch that failed), shared, no longer
  shared, restore points. Above the row limit whoever wrote most loses the oldest first, and
  each member has hourly limits (shared profiles count with the reported edits). Edits it cannot
  see come from the apps: `team_activity::record`
  also hands them to `workspace_activity`, which posts them to `POST /v1/activity` (members
  only, 50 a call, actor from the token, fixed actions, field names and never values). Only call
  `record` for what syncs to the server in use (`config_entities::report_edit` for templates and
  statuses). What waits belongs to one server and is dropped on a switch or a leave; other
  losses are counted and sent as `journal.missing`. Work the app does by itself runs inside
  `workspace_activity::by_itself(reason, ..)` and is not written as the member's act (an expired
  proxy). A 404 (older server) turns reporting off until the next join, switch or start. `GET
  /v1/activity` answers in the shape of Donut's cloud, so `team-activity-log.tsx` shows both,
  given an `ActivitySource`. Never recorded: sites, cookies, passwords, proxy addresses, notes. A
  proxy or VPN whose name holds a host, an address or a port goes in without a name
  (`holds_address` in the app, `ADDRESS_LIKE` on the server: change both).
  An API key has a `scope`: `full`, or `read`, which may only GET `/v1/me`, `/v1/members`,
  `/v1/profiles` and `/v1/profile-locks` (`READ_KEY_ROUTES` in `auth.guard.ts`: a new route is
  closed to it until listed). An older server answers a key without `scope`; asked for a read
  key it makes a full one, which the app revokes at once (`WORKSPACE_SERVER_OUTDATED`). Its hash
  is stored with a `read:` prefix, so a server rolled back to an older version does not know it.
- Earlier versions of a shared profile (`sync/restore_points.rs`, `restore-points.tsx`, the row
  menu's "Earlier versions"; server side `donut-sync/src/sync/restore-points*.ts`). A restore
  runs under `team_lock::while_restoring` (lock purpose `restore`, not in the journal): this
  computer's copy is synced up, and `restore-files` keeps what the server has as a `before`
  point (held 7 days, the first and the ten newest; none when a point already has the same
  files) and swaps the files in one turn. No launch of the profile starts there meanwhile
  (`PROFILE_BEING_RESTORED`). The server refuses it with 409 while another member's lock or
  another device's lease is on the profile, takes the live manifest away first and writes it
  back last, makes readers and writers of that profile wait, and finishes a restore it was
  stopped in at its next start or the next request for that profile, or puts the `before` files
  back under the manifest it took away, whose bytes are in its note (`snapshots/restoring/`): a
  `before` that is an older version with the same files has no marker of the last restore. If
  neither works the profile answers 503 `RESTORE_UNFINISHED` until it is taken off the server. A
  version with a missing or changed file is refused first (`SNAPSHOT_DAMAGED`). The app sends
  `restore-files` once, never again after a broken connection: the second answer would not say
  that the first `before` was incomplete. The daily `auto` copy, made after an upload, is one a
  day for the profile and not for each computer; an incomplete one does not count
  (`newest_auto`). A sync tells the server which restore it began from (`lastRestore`,
  `sync/begun.rs`); after a newer one its links, uploads and manifest get 409
  `PROFILE_RESTORED`, and it starts over. On S3 only the app's second look at the manifest
  protects that. The manifest carries `restoredAt` from then on: a device whose
  `.donut-sync/restored` differs puts its own copy into local backups, a decrypted leftover
  included (`password::give_up_copy`; while the profile is locked that sync waits,
  `PROFILE_LOCKED`, and nothing is written out), and takes the server's, whatever it changed.
  The password state follows the version (`password::adopt_open`, `adopt_seal`); a version
  encrypted with another password is refused with `RESTORE_POINT_OTHER_KEY` before anything
  changes, and a restore whose end is unknown answers `RESTORE_POINT_UNFINISHED` and queues a
  sync, once this computer's copy is put away; if it cannot be, `RESTORE_POINT_COPY_NOT_KEPT`,
  and `.donut-sync/owed` makes the next sync try first. Any member restores; deleting, and going
  back to a version without a password or with an earlier one, are for the sharer or the owner,
  and members cannot write under `snapshots/` themselves.
- A trash entry notes the server its item synced with (`server` in `entity_trash.rs` and
  `profile/trash.rs`). Restored under another server it stays off and waits in that server's
  entry in `workspaces.json` (`restored`); `workspace_servers::resume_waiting` turns its sync
  on, tombstone first, once that server is in use, which is looked at again right before. It
  waits no longer once it was shared with another server (`claim`, on a switch or a leave). A
  syncing profile uploads a private proxy, VPN or group whatever its own switch says, so a restored
  one goes back only when all it uses syncs there already, or did when it was deleted
  (`companions` in its trash manifest, `sync/companions.rs`) and is parked for no other server;
  otherwise it stays local and `restored-left-out` says so in a toast. An entry without a server
  note (from an older version) goes back by itself unless another Owl server than the one in use is
  joined (`is_home`). One whose server the app has left stays local too. The toasts name what
  puts it on the server again (`syncStayedOffKey`), never a sync switch: the fork shows none.
- "Save traffic" and "Do not load pictures" (`save_traffic`, `block_images` in `CamoufoxConfig`
  and `FuryConfig`; `traffic-saver-fields.tsx`; bulk edit, templates, clones, and flat fields of
  the same names on the REST API's profiles). Camoufox (`SAVER_PREFS` in
  `camoufox/user_prefs.rs`): "Block Audio and Video", and media read 30 s ahead. A site can
  notice that videos wait, a click anywhere on the page lets it start them, and silent looping
  clips stand still. The autoplay pref is written when the switch goes on and taken back when it
  goes off, not at every launch, so the person's own choice in Firefox's settings stays
  (`owl.<pref>` in `prefs.js` remembers which it was). `media.preload.auto` stays out: at 2
  Firefox 159 fetches the whole of an `<audio preload="auto">`. Fury (`fury/traffic.rs`):
  Chromium has no setting against muted autoplay, `preload` or `<link rel=prefetch>`, so the
  switch only cuts what the browser downloads for itself: the address bar's on-device model
  (`SAVER_DISABLED_FEATURES` in `fury/process.rs`) and component updates. Those wait only while
  the profile has a version of Widevine and certificate lists less than 14 days old by the date
  inside `PKIMetadata/<version>/ct_config.pb`, which a clone carries along; the folders alone
  prove nothing, Chromium makes them at its first start. Never use `--disable-component-update`:
  Widevine would not load. `what_the_traffic_switches_save` in both `live_test.rs` (ignored;
  `OWL_TRAFFIC_MEDIA`, and `OWL_FURY_CORE` or `OWL_CAMOUFOX_APP`) measures it through the
  counting proxy of `traffic_bench.rs`.
- Chromium settings Owl makes for a Fury profile go through `fury/settings.rs`: written into
  `Local State` and `Default/Preferences` before every launch, noted under `owl_settings`, and
  taken back only while they are still Owl's. When they cannot be written the launch is refused
  (`PROFILE_SETTINGS_NOT_WRITTEN`, as for Camoufox's `user.js`). `fury/lookups.rs` keeps the core
  from asking this computer's resolver (names a page gives WebRTC as STUN or TURN servers):
  "Use secure DNS" in strict mode with a provider on a port Chromium never connects to.
  `--host-resolver-rules` does the same but shows Chromium's "unsupported command-line flag" bar,
  so it is passed only on Windows computers in a domain or with Chromium policies, where Chromium
  ignores the setting. `--component-updater=disable-background-downloads` keeps component
  downloads on the browser's own network stack, and so on its proxy. Check a new switch against
  `kBadFlags` in Chromium's `bad_flags_prompt.cc`.
- Put fork code in its own modules and keep edits to upstream files small, so upstream merges stay
  easy. Fork modules:
  `browser_runner/{launch_network,launch_route,engine_common,camoufox,fury}.rs`,
  `api_client/{camoufox,fury}.rs`, `camoufox/`, `camoufox_manager.rs`, `fury/`,
  `interface_language.rs`, `donut_cloud.rs`, `unknown_fields.rs`, `profile_window.rs`,
  `startup_report.rs`, `engine_version.rs`, `app_bundle.rs`, `unpack_budget.rs`,
  `local_api_guard.rs`, `local_api_access.rs`, `local_ports.rs`, `local_destinations.rs`,
  `plain_http.rs`, `domain_index.rs`, `proxy_text.rs`, `workspace_host_keys.rs`,
  `proxy_manager/adoption.rs`, `ephemeral_dirs/macos_ram_disk.rs`,
  `vpn_extension_detect/firefox_scan.rs`, `octo_compat_api/`,
  `sync/{incoming,conflict_copy,records,retries,owed_deletes,shared_here,withdraw,companions}.rs`,
  `profile/{after_exit,camoufox,fury}.rs`, `ssh_upstream.rs`, `cookie_robot.rs`,
  `dropped_files.rs`, `octo_compat_api.rs`, `synchronizer_bidi.rs`, `profile_tasks.rs`,
  `profiles_export.rs`, `proxy_expiry.rs`, `proxy_replace.rs`, `proxy_reconnect.rs`,
  `profile/{quick,clone_copies,edit,bulk_lock,sealed_swap,seal_salt}.rs`, `proxy_generator/`,
  `workspace.rs`, `workspace_deploy.rs` (with `workspace_deploy.sh` and `build_owl_server.rs`),
  `workspace_servers.rs`, `workspace_api.rs`, `workspace_activity.rs`, `profile_table/`,
  `cookie_files.rs` with `cookie_files/`, `profile/{last_exit,unfinished}.rs`,
  `browser_runner/exit_record.rs`, `protected_video.rs`, `engine_upkeep.rs`, `traffic_bench.rs`
  (tests), and on the frontend `camoufox-config-dialog.tsx`,
  `shared-camoufox-config-form.tsx`, `cookie-robot-dialog.tsx`, `interface-language-field.tsx`,
  `workspace-page.tsx`, `workspace-share-dialog.tsx`, `workspace-deploy-form.tsx`,
  `workspace-server-list.tsx`, `workspace-api-panel.tsx`, `workspace-activity.tsx`,
  `profiles-from-table/`, `cookie-files-dialog.tsx`, `last-exit.tsx`, `traffic-saver-fields.tsx`,
  `fury-config-form.tsx`, `profile-info/engine-settings-section.tsx`, `proxy-generator-*.tsx`; on the server
  `donut-sync/src/storage/`, `donut-sync/src/workspace/` and `donut-sync/src/cli.ts`.
- Keep the AGPL license and upstream copyright notices.
- Commit only when the user asks.

What testing established about the engines (`scripts/scenarios/` reruns these checks against a
running dev app):

- Camoufox 156 surfaces, measured on the binary with two profiles that differ only in their
  seeds and offsets (`s13_fingerprint_surfaces.py` reruns it through the app): `toDataURL`,
  `toBlob` and the WebGL image carry stock Firefox's per-session randomization
  (`EfficientCanvasRandomization` of baseline fingerprinting protection), so profiles are not
  linkable by them but a profile's value changes at every launch. `getImageData`, WebGL
  `readPixels` and text metrics are this machine's, the same in every profile: `canvas:seed`,
  `canvas:aaOffset` and `fonts:spacing_seed` do not reach them in this build (the canvas
  anti-aliasing patch is not in the open-source build), with GPU canvas on or off. The audio
  fingerprint follows `audio:seed`: each profile's own and stable. Switching the randomization
  off (`privacy.baselineFingerprintingProtection` false, or `-EfficientCanvasRandomization` in
  the overrides) makes `toDataURL` stable but the machine's own, shared by every profile, so
  the app leaves it on; a canvas that is a profile's own and stable needs a patch to the
  engine.
- Launch the dev app without `HTTP(S)_PROXY` in its environment: the app's own lookups honour
  those variables while a profile's traffic does not, so geolocation ends up for the wrong exit.
- Location follows the exit at every launch: the exit address is measured
  through the launch's local proxy and sets timezone, language, coordinates and the WebRTC
  address (unless the profile turned automatic location off). A new Camoufox fingerprint is
  located through a proxy check, never by handing the proxy to reqwest, which looks up this
  machine's own address for every type it cannot dial (SSH, Shadowsocks, share links).
  So upstream's exit/fingerprint gate has nothing to compare on such a profile and skips it
  (`profile_location_follows_exit`, in `launch_gate.rs`): it reads Wayfern's config only, and
  announced "nothing verified" at every Camoufox launch through a proxy. A profile with
  automatic location off still gets that notice.
- A profile speaks the main language of its exit country: the most spoken of its official
  languages (`LocaleSelector::main_locale`, through `geolocation::get_geolocation`), the same
  for every profile and engine. Upstream's earlier draw across CLDR speaker shares counted
  second languages and dialects (a German exit came out `de` 37% of the time, `en` 26%, `bar`
  7%); upstream adopted the main-language rule itself, so the fork carries no code of its own
  for it.
- A launch whose location follows the exit waits for the GeoIP database (a fresh install is
  still downloading it) and fails with `LOCATION_DATABASE_UNAVAILABLE` after 150 s. Without the
  database the browser came up with this machine's own timezone and a default language.
- Before the interface language was set at launch, a page could read a language the profile
  did not speak: Camoufox reported `Intl` as `en-US` under any `navigator.language`.
  `s14_interface_language.py` holds the fix; the earlier scenarios only compared
  `navigator.languages` and the timezone.
- The REST API (`api_server.rs`) asked for the Wayfern terms on every install and answered
  403 before it looked at the key, so on an install without Wayfern (every fork install) the
  API on port 10108 refused everything and "Check connection" read "key not accepted". The
  terms now gate the API only where Wayfern is installed, the rule the interface already
  used. The E2E harness seeds accepted terms, which is why no suite saw it.
- The first emoji a Camoufox session draws on a canvas uses a fallback glyph while Firefox
  loads the emoji font; that one reading differs from every later one. Shapes and Latin text
  are stable from the start, so this is font loading and not canvas noise.
- The native E2E suites run on this fork: smoke, entities, integrations and ui pass without
  credentials. Their expectations follow the fork (rebranded strings, no paid gates, Wayfern
  picked in the create dialog because it is the engine the harness registers), and the fork's
  own surfaces have tests there (Cookie Robot, SSH proxy form, profile series, command
  contracts). The inspector test needs a window 1440 px wide, so it cannot pass on a 1280x832
  display, and the ui suite needs the display on (`caffeinate -d -u`): with it asleep no frames
  are drawn and tests time out. `browser` needs `WAYFERN_TEST_TOKEN` and `network` needs Docker.
  `sync` starts the fork's NestJS server over an rclone S3, without Docker, and covers its
  restore points.
- After a browser exits, `profile/after_exit.rs` drops an ephemeral profile's data, applies
  clear-on-close and deletes a temporary profile, on a stop and when the user closes the
  window. Wayfern has the same steps inline in `browser_runner.rs`.
- A debug build with full settings takes 11 GB and more per flavour. `CARGO_INCREMENTAL=0
  CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0` brings it to about 3.5 GB; with the
  frontend built (`pnpm build`), `src-tauri/target/debug/donutbrowser` runs without `tauri dev`.

---

# Project Guidelines

> NOTE: CLAUDE.md is a symlink to AGENTS.md. Editing either file updates both.
> After significant changes (new modules, renamed files, new directories), re-evaluate the Repository Structure below and update it if needed.

## Repository Structure

```
donutbrowser/
├── src/                              # React frontend, built with Vite (index.html, vite.config.ts)
│   ├── main.tsx                      # Entry: providers, error boundaries, root render
│   ├── app/                          # The app shell (page.tsx)
│   ├── components/                   # 50+ React components (dialogs, tables, UI)
│   │   ├── table-controls.tsx         # Shared filters, sort rules, column controls, and row selection
│   │   ├── managed-data-table.tsx     # Shared management table and keyboard navigation
│   │   ├── entity-page.tsx            # Proxy/VPN/group/extension page parts: page and row actions, kind badges, sync and check cells
│   │   ├── entity-empty-state.tsx     # Empty states of those pages, with their scenes
│   │   ├── profile-search-input.tsx   # Profile search with ghost-text completion and suggestions
│   │   ├── profile-table/            # Profile table parts: launch control, traffic cell and snapshots, row menu, column fit, Agent column and its activity store
│   │   ├── settings/                 # Settings page parts: rows, choice cards, theme previews, sounds, autosave
│   │   ├── feature-clip.tsx          # Recordings of the app (public/clips) for tips and onboarding
│   │   ├── agent-chat/               # Agent page: chats, composer, sidebar, templates gallery (catalog in lib/agent-templates.ts)
│   │   └── tips/                     # Feature tips: icons and the day's coach mark
│   ├── hooks/                        # Event-driven React hooks, table preferences, filtering, and keyboard controls
│   ├── i18n/locales/                 # Translations (de, en, es, fr, ja, ko, pt, ru, tr, vi, zh); English is bundled, the rest load on demand
│   ├── generated/                    # Build-generated third-party license inventory
│   ├── lib/                          # Utilities (themes, toast, browser-utils, ui-sounds, schedules, team-activity, coach-mark placement, profile-list-store, agent-templates)
│   └── types.ts                      # Shared TypeScript interfaces
├── src-tauri/                        # Rust backend (Tauri)
│   ├── src/
│   │   ├── lib.rs                    # Tauri command registration (100+ commands)
│   │   ├── browser_runner.rs         # Profile launch/kill orchestration
│   │   ├── browser.rs               # Browser trait & launch logic
│   │   ├── profile/                  # Profile CRUD (manager.rs, types.rs), bulk-edit patch (patch.rs), trash
│   │   ├── proxy_manager.rs         # Proxy lifecycle, connection testing, per-proxy check history
│   │   ├── proxy_udp.rs             # SOCKS5 UDP ASSOCIATE probe (yes/no/unknown UDP verdict)
│   │   ├── proxy_server.rs          # Local proxy binary (donut-proxy)
│   │   ├── ssh_upstream.rs          # SSH proxies: shared session, direct-tcpip channels (fork)
│   │   ├── bypass_rules.rs          # Per-profile proxy bypass rules: parse, validate, match (domain, IP, range, regex)
│   │   ├── profile_dns.rs           # Per-profile DNS server: DoH/DoT/TCP resolver the worker runs through the profile's own route
│   │   ├── proxy_storage.rs         # Proxy config persistence (JSON files)
│   │   ├── proxy_generator/         # The team's proxy generator: signed client, sealed key, generate/release (fork)
│   │   ├── proxy_reconnect.rs       # Reconnects a session the kill switch cut once its proxy answers from the same place (fork)
│   │   ├── api_server.rs            # REST API (utoipa + axum)
│   │   ├── mcp_server.rs            # MCP tool engine, served over the remote bridge
│   │   ├── mcp_toolsets.rs          # Optional MCP toolsets: which tools a client lists (core + opt-in sets)
│   │   ├── mcp_views.rs             # Compact MCP views: profile summaries, downloads, filters, paging, size caps
│   │   ├── cdp_target.rs            # CDP sockets to a local page or a cloud relay; agent commands to a page (a cloud session's: its pinned tab) share one pooled socket, since closing the socket that acted last makes Wayfern blur and hide the page
│   │   ├── navigation_watch.rs      # Whether a CDP action navigated, so a click waits only for a load that comes
│   │   ├── page_dialog.rs           # Native dialogs on agent-driven pages: a Page-enabled socket per local page, one relay socket per cloud session that pins the page its tools drive, DIALOG_OPEN fail fast, answers
│   │   ├── network_capture.rs       # MCP network capture: one browser-level socket per profile, in memory, credentials redacted
│   │   ├── agent_uploads.rs         # Files an agent sends to file_upload, kept until the browser stops
│   │   ├── mcp_remote.rs            # Remote MCP bridge: outbound websocket to Donut cloud (Enterprise remote control)
│   │   ├── mcp_integrations.rs      # 20-client MCP installer: remote endpoint with bearer, format-preserving JSONC/TOML edits
│   │   ├── automation_rate_limiter.rs # Shared REST/MCP automation quota
│   │   ├── agent_console.rs         # The person's side of connected MCP agents: activity, questions, notes, take-over, pause
│   │   ├── agent_tasks/             # Agent tasks and routines (hidden unless the `agent` entitlement): Wayfern engine over CDP, multi-profile batches, agent token, cloud runs (reports.rs: in order, retried), schedule.rs: claims due routine fires while the app is open
│   │   ├── recipes.rs               # Thin client for cloud recipes; storage and replay stay in the cloud
│   │   ├── agent_schedules.rs       # Thin client for scheduled recipes (paid plans; the cloud checks the plan)
│   │   ├── cloud_api.rs             # Signed-in JSON calls to Donut cloud, with token refresh and error codes
│   │   ├── feedback.rs              # Feedback to the Donut team from the dialog and the send_feedback MCP tool, optional redacted logs
│   │   ├── sync/                    # Cloud sync (engine, encryption, manifest, scheduler, lease: one device at a time per profile)
│   │   ├── vpn/                     # WireGuard and AmneziaWG tunnels (amnezia.rs: the obfuscation that gets past DPI)
│   │   ├── ramfs/                   # Windows RAM volume for ephemeral profiles: in-memory file system on WinFsp, hosted by donut-proxy
│   │   ├── xray/                    # Xray share links (VLESS, VMess, Trojan, Hysteria2): parse, export, client config
│   │   ├── xray_worker_runner.rs    # Xray-core sidecar lifecycle
│   │   ├── xray_worker_storage.rs   # Private Xray worker state and runtime files
│   │   ├── wayfern_manager.rs       # Wayfern (Chromium) browser management
│   │   ├── fury/                    # Fury (anti-detect Chromium): core layout, config from its persona catalogue, launch and stop (fork)
│   │   ├── downloader.rs           # Browser binary downloader
│   │   ├── extraction.rs           # Archive extraction (zip, tar, dmg, msi)
│   │   ├── portable_update.rs      # Portable Windows ZIP self-update: staged in .update/, files swapped at restart
│   │   ├── settings_manager.rs     # App settings persistence (atomic writes), tips + paid-welcome state
│   │   ├── system_proxy.rs         # The OS proxy Donut's own requests use; named in the error when it is unreachable
│   │   ├── vault.rs                # Per-install key that seals local secrets; opens legacy build-password seals once
│   │   ├── cookie_manager.rs       # Cookie import/export
│   │   ├── cookie_robot.rs         # Local Cookie Robot: warms profiles on a site list (fork)
│   │   ├── profile_templates.rs    # Named sets of the create dialog's choices (fork)
│   │   ├── interface_language.rs   # Language of a profile browser's own menus, per engine (fork)
│   │   ├── donut_cloud.rs          # What the backend still treats as available without Donut's cloud (fork)
│   │   ├── local_storage.rs        # Local Storage LevelDB read/write, Playwright storageState import/export
│   │   ├── site_storage.rs         # Oversized per-site storage: measure, notice after an early exit, move aside, delete backup
│   │   ├── profile_importer.rs     # Bulk profile import (Chromium-family detection, ZIP, batch)
│   │   ├── profile_templates.rs    # Synced profile templates and bulk create from a template
│   │   ├── profile_statuses.rs     # Synced profile statuses (name + color) set on profiles
│   │   ├── totp.rs                 # RFC 6238 codes; profile_totp.rs keeps sealed per-profile keys (device only)
│   │   ├── fingerprint_consistency.rs # Launch-time proxy exit vs fingerprint timezone/language check
│   │   ├── dns_blocklist.rs         # Hagezi DNS blocklists + user custom lists/allowlist
│   │   ├── traffic_stats.rs         # Per-profile traffic stats + secure history erase
│   │   ├── extension_manager.rs    # Browser extension management
│   │   ├── extension_fetch.rs      # Web Store link/id and direct .crx/.zip import, CRX3 unwrapping
│   │   ├── group_manager.rs        # Profile group management
│   │   ├── synchronizer.rs         # Real-time profile synchronizer (pause/resume, hold a follower out, window layouts)
│   │   ├── synchronizer_bidi.rs    # The synchronizer on Camoufox, over WebDriver BiDi (fork)
│   │   ├── workspace.rs            # Own Owl server: join by invite, members, invites, locks routing (fork)
│   │   ├── workspace_deploy.rs     # Install an Owl server on a VPS over SSH and join it as owner (fork)
│   │   ├── workspace_servers.rs    # Joined Owl servers: list, switch, park what the inactive ones sync (fork)
│   │   ├── workspace_api.rs        # Owl server API keys for scripts, kept sealed, and their check (fork)
│   │   ├── legacy_autostart.rs     # Removes the autostart entry the removed tray daemon (0.14-0.17) left behind
│   │   ├── team_roles.rs           # Launcher seat: refuses team-data commands and MCP tools, read-only sync
│   │   ├── team_activity.rs        # Team activity log: batched reports of member edits, owner/admin viewer
│   │   └── cloud_auth.rs           # Cloud authentication
│   ├── tests/                      # Integration tests
│   └── Cargo.toml                  # Rust dependencies
├── donut-sync/                     # NestJS sync server = the Owl server (docker compose up); upstream rewrote its own in Rust, the fork keeps this one
│   └── src/                        # Controllers, services, auth, S3 or disk storage, members/invites/locks
├── e2e/                            # Isolated native UI/sync/Wayfern E2E system
│   ├── app/                        # Test-only Tauri harness that injects the private driver
│   ├── lib/                        # WebDriver, CDP, fixtures, app-session helpers
│   └── tests/                      # Smoke, UI/motion, entity, network, integration, sync, browser suites
├── landing/                        # owlbrowser.org: React + Vite, pre-rendered static site, own deps (not in the workspace)
├── sdk/                            # Standalone Python + Node clients for the local REST API
│   ├── api-paths.json              # Snapshot of every published operation; drift check for both SDKs
│   ├── python/                     # `donutbrowser` (stdlib only, pytest)
│   └── node/                       # `@donutbrowser/sdk` (ESM TypeScript, node --test)
└── patches/                        # pnpm compatibility patches for secured dependencies
```

## Testing and Quality

- After making changes, run `pnpm format && pnpm lint && pnpm test` at the root of the project
- Always run this command before finishing a task to ensure the application isn't broken
- `pnpm lint` includes spellcheck via [typos](https://github.com/crate-ci/typos). False positives can be allowlisted in `_typos.toml`
- The full `pnpm test` output dumps every test name (≈400+ lines) which burns context for no signal. Filter:
  `pnpm test 2>&1 | grep -E "test result|panicked|FAILED"`. Four "test result: ok" lines means everything passed.

### Native app E2E tests are mandatory for affected behavior

**No E2E suite runs in CI. You are the only thing that runs them.** The `app-e2e` and
`sync-e2e` workflows were removed because they need real credentials, Docker, and a desktop
session that hosted runners could not supply reliably; a permanently red check is worse than
no check. Nothing downstream will catch an E2E regression for you, so skipping the affected
suite means shipping it unverified. Report explicitly which suites you ran and which you did not.

The native suites use the published `tauri-wd` driver (pinned in `e2e/app/Cargo.toml`, installed
into the ignored `e2e/.driver` root) and launch an `e2e`-feature build.
Every session gets its own temporary Donut data/cache/log root, home directory,
WebView store, ports, and sync bucket. Never point a suite at production or development data.
A run never pops a window on the desktop or steals focus. On macOS and Windows every suite runs the
Donut window headless (`DONUT_E2E_HEADLESS=1`, forwarded as the tauri-wd `headless` capability). On
Linux `e2e/run.mjs` starts its own Xvfb display and shows the window there, because GTK never sizes
a window it never shows and WebKitGTK then lays the page out at 0x0; Linux runs need Xvfb
installed. `DONUT_E2E_HEADED=1` shows the window on the current display when a failure needs
watching.

`e2e/app/Cargo.lock` is generated, gitignored, and never edited by hand. `e2e/run.mjs` seeds it
from `src-tauri/Cargo.lock` whenever that file is newer, so the harness always links the exact
dependency versions Donut ships and a version bump or a Dependabot upgrade needs no second edit.

After a behavior change, run the smallest affected subset below in addition to the standard
format/lint/unit-test command. A code change is not verified until its affected native
suite passes:

| Changed area | Required command |
| --- | --- |
| Startup, settings, persistence, window state, shortcuts, navigation | `pnpm e2e:smoke` |
| React components, dialogs, themes/appearance, responsive layout, accessibility, onboarding | `pnpm e2e:ui` |
| Profile/import/group/proxy/VPN/extension CRUD, DNS, cookies, passwords, traffic | `pnpm e2e:entities` |
| Profile/group/proxy/VPN/extension UI, proxy routing, VPN routing, or their browser-launch integration | `pnpm e2e:network` |
| REST API/OpenAPI, MCP, cloud/update contracts, team locks, real-time synchronizer | `pnpm e2e:integrations` |
| Sync client/server, manifests, timestamps, deletion, encryption, password rollover | `pnpm e2e:sync` |
| Wayfern download/terms/fingerprint, browser runner, CDP, automation endpoints, process cleanup | `pnpm e2e:browser` |
| `donut-sync/` server code (controllers, services, auth, S3 or disk storage) | `pnpm --filter donut-sync test:e2e` against the compose S3 server |
| E2E harness, WebDriver plugin/driver, app isolation hooks, or changes spanning multiple rows | Run every affected row; use `pnpm e2e` for cross-cutting changes |

`e2e:browser` requires `WAYFERN_TEST_TOKEN` in the environment or local `.env`. `e2e:network`
and the full suite additionally require Docker plus `RESIDENTIAL_PROXY_URL_ONE_HTTP` and
`RESIDENTIAL_PROXY_URL_ONE_SOCKS`. Other individual suites must run without credentials. Use
`--no-build` only when the frontend, Rust app, sidecar, and WebDriver binaries are already current.
Keep failed artifacts and inspect the per-session app/driver logs and screenshot before changing
assertions.

`DONUT_E2E_FILES=a.test.mjs,b.test.mjs` runs those files from `e2e/tests` instead of the suite's
(with any `--suite`, for its build and services). Exploratory click-through scripts live there as
`explore-*.test.mjs`, which git ignores; rerun them after a fix round.

The `donut-sync` row is the one suite the root `pnpm test` does not cover (`test:sync-e2e` runs
the Rust sync harness only). It needs the S3 server in `donut-sync/docker-compose.test.yml`
(`rclone serve s3` on port 8987; MinIO no longer publishes community images or binaries).
`test/test-env.ts` supplies the matching keys:

```bash
docker compose -f donut-sync/docker-compose.test.yml up -d --wait
pnpm --filter donut-sync test:e2e
docker compose -f donut-sync/docker-compose.test.yml down -v
```

When adding a Tauri command, assign it exactly once in `e2e/coverage-map.mjs` and add executable
evidence to the owning suite. `e2e:smoke` fails if command registration and the coverage map drift.

## Logs (when debugging a running app)

Three log surfaces, in order of usefulness:

- Owl GUI: `~/Library/Logs/com.company.antidetect/Antidetect.log` on macOS (newest = active session; older `Antidetect_<date>.log` are rotated). The GUI, Tauri, `browser_runner`, `proxy_manager`, and `sync` all log here, and uncaught frontend errors arrive with the `webview` target. Search for `profile=<uuid>` to follow a launch: `Proxy worker started`, then `Browser launched` (or `Browser launch failed` / `Browser launch blocked`), then `Browser stopped` or `Browser exited`. Dev builds write to `AntidetectDev.log` instead.
- donut-proxy worker: `$TMPDIR/donut-proxy-<config_id>.log`. One file per worker process (each
  profile launch spawns a fresh one); same line shape as the app log, with UTC timestamps. Its
  first line is `Worker started kind=proxy|vpn id= pid= listen=
  upstream=<scheme://host:port|direct> ...` (never credentials) and, when it stops on its own, its
  last is `Worker exiting ... reason=`; a worker the app kills writes no last line, so read the
  app's `Proxy worker stopped id=<id>` instead. Map a worker to its launch via `Proxy worker
  started id=<id> ... profile=<uuid>` and `Proxy worker stopped id=<id> ... reason=...`
  (`browser_exited(<browser pid>)`, `orphan_at_startup`, ...) in Antidetect.log. Upstream rejects
  (status lines like `HTTP/1.1 402 user reached limit`) and tunnel errors are at WARN as `CONNECT
  tunnel failed err="..." suppressed_30s=N`, at most once per 30s per message, with the
  destination host replaced by `<target>`. Destinations (accepted CONNECT requests, per-request
  detail) are at DEBUG or TRACE on purpose, so the log is not a list of visited sites; set
  `RUST_LOG=donutbrowser_lib::proxy_server=debug` (or `=trace`) in the app's environment to see
  them; it overrides the INFO default. The worker writes its traffic stats file at most once every
  five minutes, and again when it gets SIGTERM.

Linux/Windows swap `~/Library/Logs/com.company.antidetect/` for the platform-appropriate location (see `app_dirs::app_name()`), but the `$TMPDIR` worker logs are always under the system temp dir.

### Writing log lines

Agents read these files; people rarely do. Every line must tell an agent something it cannot get elsewhere, at the lowest byte cost.

- Line shape: `[2026-10-08 17:53:49.362][sync::scheduler][INFO] Profile synced profile=<uuid> files=12 bytes=4096 elapsed_ms=812`. The target drops the `donutbrowser_lib::` prefix (`app` is `lib.rs`). Start with what happened, then the facts as `key=value`. Quote values that can hold spaces: `err="..."`.
- Each session opens with `Donut started version=... os=... pid=...`, and closes with `Donut exiting browsers=[...] proxy_workers=[...] ...`, which lists what outlives the app as `id@pid` (`process_report.rs`). The same fields follow `Found from an earlier run` at startup.
- Name entities by id: `profile=<uuid>`, `proxy=<id>`, `vpn=<id>`, `group=<id>`, `pid=`. Never log profile names, emails, visited URLs, or credentials: people attach these files to public issues.
- Levels: `error` = an operation the person asked for failed, or data is at risk. `warn` = degraded or unexpected, but work continues. `info` = a state change worth knowing later (start, launch, spawn, exit, kill, sync result, install), once per change. `debug` = per-poll, per-request, per-file and steady-state detail ("already in sync", "using cache", "nothing to do"). The file keeps `info` and above.
- A loop or retry never logs each tick or attempt. A failure that can repeat goes through `log_streak`: `Streak` (one line when it starts, one reminder an hour, one line with the count when it recovers; a failure within a minute of a recovery continues the streak as a flap), `KeyedStreak` when the failure belongs to one entity (one streak per `profile=`/`key=`, so one entity's success never hides another's failure), or `Throttle` for events that are normal one at a time but noisy in bulk, such as refused requests (one line per key per window, with `suppressed=N`).
- No banners and no `Starting X...` line before a result line: put `elapsed_ms` on the result line.
- Log an error chain once (`err=...`); do not wrap it in the same context again (`Failed to X: Failed to X: ...`).
- Processes: log every spawn with `pid` and what it serves, and every exit or kill with `pid` and the exit status. Child process output (browser stdout, worker stderr) is `debug` unless it explains a failure.

## Code Quality

- Don't leave comments that don't add value
- Don't duplicate code unless there's a very good reason; keep the same logic in one place
- Anytime you make changes that affect copy or add new text, it has to be reflected in all translation files

## Translations (mandatory)

- Never write user-facing strings as raw English literals in JSX, toast messages, dialog titles/descriptions, button labels, placeholders, table headers, tooltips, or empty-state text. Always go through `t("namespace.key")` from `useTranslation()`.
- This applies to every component under `src/`, including new ones. If a component doesn't already import `useTranslation`, add it.
- Adding a new string means adding the key to EVERY locale file in `src/i18n/locales/` (currently de, en, es, fr, ja, ko, pt, ru, tr, vi, zh), not just `en.json`. The English version alone is incomplete work. Don't trust this list: enumerate `src/i18n/locales/*.json` and update every file you find, because a newly added locale is exactly what a hardcoded list silently skips.
- Reuse existing keys (`common.buttons.*`, `common.labels.*`, `createProfile.*`, etc.) before creating new namespaces. Check `en.json` first.
- Strings excluded from this rule: `console.log/warn/error`, dev-only debug labels, internal IDs, CSS class names, type names. If unsure whether a string renders to the user, assume it does and translate it.
- Never use `t(key, "fallback")` with a default-value second argument. The 2-arg form is forbidden: every key must exist in every locale file before the call site lands. Fallbacks mask missing translations, so a key missing from `ru.json` silently renders the English fallback to Russian users and the bug never surfaces in CI or review. Only call `t("namespace.key")`. If a translation is missing for any locale, that's a bug to fix at the JSON, not a hole to paper over at the call site.
- Empty-string values in non-English locales are also forbidden: a locale either has the right translation or it has the same content as English, never `""`. If a particular language doesn't need a particular phrase (e.g. a suffix that doesn't grammatically apply), refactor the JSX to use a single interpolated key (`t("foo.bar", { name })` with `"...{{name}}..."` in each locale) instead of splitting prefix/suffix.
- When adding or removing keys across the locales, use a one-shot Python script in the scratchpad dir that globs `src/i18n/locales/*.json`, mutates each, and writes it back. Sequential `Edit` calls drift (typos, ordering differences) and burn tokens; a single script keeps the locales in lockstep and is easy to throw away. Finish by diffing every locale's flattened key set against `en.json`: zero missing and zero extra, for all of them.

## Backend error codes (mandatory)

User-facing errors returned from a Tauri command MUST be JSON `{ "code": "FOO_BAR", "params": { ... } }` strings, never raw English (`format!("Failed to ...")`). The frontend resolves the code via `translateBackendError(t, err)` from `src/lib/backend-errors.ts`. Adding a new code requires four parallel edits:

1. Emit the JSON from Rust:
   ```rust
   return Err(serde_json::json!({ "code": "FOO_BAR" }).to_string());
   // or with params:
   return Err(serde_json::json!({ "code": "FOO_BAR", "params": { "n": "5" } }).to_string());
   ```
2. Add `"FOO_BAR"` to the `BackendErrorCode` union in `src/lib/backend-errors.ts`.
3. Add a `case "FOO_BAR":` in the switch that returns `t("backendErrors.fooBar", ...)`.
4. Add `backendErrors.fooBar` to every locale file in `src/i18n/locales/`.

Raw error strings reach the user untranslated; that's the bug pattern this rule blocks.

A command whose failure comes from further down maps it with `crate::coded_failure("FOO_FAILED", e)`: the translated sentence names what failed, the lower-level text is its `{{detail}}`, and a coded error from below wins. Convert at the command, not in the manager: `manager_error_response` in the REST API sets its status from the manager's message text. On the frontend, show an error with `translateBackendError(t, err)`, never `String(err)` or `err.message`, which would print a code as JSON.

## REST API (`src-tauri/src/api_server.rs`): endpoints must stay in the OpenAPI spec

The served `/openapi.json` comes from the hand-maintained `ApiDoc` derive (`#[derive(OpenApi)]` with `paths(...)`, `components(schemas(...))`, `tags(...)`), NOT from the router. The `OpenApiRouter`-generated spec is discarded (`let (v1_routes, _) = ...`), so a handler registered on the router but missing from `ApiDoc` silently disappears from the spec (this happened to the extension and VPN-export endpoints once).

Any endpoint modification, meaning adding, removing, or changing a route, request/response schema, or status code, must be reflected in the OpenAPI spec in the same change:

1. Keep the handler's `#[utoipa::path]` annotation accurate (path, request body, every reachable response status).
2. Add/remove the handler in `ApiDoc`'s `paths(...)` list and any new schema types in `components(schemas(...))`.
3. Extend the `openapi_*` regression tests in `api_server.rs::tests` (they assert spec coverage and that optional fields stay optional).
4. `#[schema(value_type = Object)]` on an `Option<T>` field erases the optionality and wrongly marks it required. Use `value_type = Option<Object>` (or drop the attribute for natively supported types).

### Error status conventions (known errors)

Handlers route manager errors through `manager_error_response`, which maps message content onto a consistent status and passes the text through as the response body:

- `401`: missing/invalid bearer token (auth middleware; empty body).
- `402`: the five automation endpoints (`run`, `open-url`, `kill`, `batch/run`, `batch/stop`) without a paid plan, and expired-proxy (`PROXY_PAYMENT_REQUIRED`) checks.
- `404`: entity not found (`... not found` / `*_NOT_FOUND`).
- `400`: validation, duplicates, empty names, invalid/unsupported/unavailable input.
- `409`: conflicts, meaning browser version already being downloaded, profile locked by another team member (run), browser running during cookie import.
- `429`: authenticated automation request quota exceeded (`Retry-After` header included).
- `500`: internal failures (IO, network, poisoned locks).

Error bodies are plain-text diagnostics; some are the JSON `{"code": ...}` strings shared with the Tauri commands (e.g. `NAME_CANNOT_BE_EMPTY`, `GROUP_ALREADY_EXISTS`). The translated-error rule above applies to Tauri commands, not to REST bodies.

## Sub-page Dialog mode

A `<Dialog>` becomes a first-class app sub-page (no modal overlay, no center positioning) when `subPage` is passed. Pages like Account, Settings, Proxy Management, and Extension Management use this. The pattern for a sub-page with tabs:

```tsx
<Dialog open={isOpen} onOpenChange={onClose} subPage={subPage}>
  <DialogContent className="max-w-2xl flex flex-col">
    <Tabs defaultValue="account">
      <TabsList
        className={cn(
          "w-full",
          subPage &&
            "!bg-transparent !p-0 !h-auto !rounded-none justify-start gap-4",
        )}
      >
        <TabsTrigger
          value="account"
          className={cn(
            "flex-1",
            subPage &&
              "!flex-none !rounded-none !bg-transparent !shadow-none data-[state=active]:!bg-transparent data-[state=active]:!text-foreground data-[state=active]:!shadow-none text-muted-foreground hover:text-foreground !px-1 !py-1 text-xs",
          )}
        >
          Account
        </TabsTrigger>
        ...
      </TabsList>
      <TabsContent value="account" className="mt-4">...</TabsContent>
    </Tabs>
  </DialogContent>
</Dialog>
```

Reference implementations: `src/components/account-page.tsx`, `src/components/proxy-management-dialog.tsx`. Reuse the exact class strings; the overrides are tuned to match the rest of the sub-page chrome.

### Cross-component tab control

When a tabbed sub-page dialog needs to be opened to a specific tab by an external trigger (e.g. a keyboard shortcut that toggles `proxies` ↔ `vpns`), expose an `initialTab` prop and key the `Tabs` component off it. The `key` change forces a remount so the new tab is selected even though the internal `activeTab` state is otherwise sticky:

```tsx
<AnimatedTabs key={initialTab} defaultValue={initialTab} ...>
```

Reference implementations: `proxy-management-dialog.tsx`, `extension-management-dialog.tsx`, `integrations-dialog.tsx`. The owning page in `src/app/page.tsx` keeps one piece of `useState` per dialog (`proxyManagementInitialTab`, `extensionManagementInitialTab`, `integrationsInitialTab`) and flips it on repeated shortcut presses.

## Feature tips and the paid welcome

Tips are short feature walkthroughs: a short recording of the app with the
feature in use, a title, two or three lines of copy, and a button into the
feature. The catalog is
`src/lib/tips.ts` (ids, sections, deep-link actions, the anchors a tip points
at, the plan capability a tip needs, the `inUse` relevance check); the
recordings are `public/clips/<id>-<light|dark>.webp` with a `-still.webp`
frame (agent tips name theirs in `clip`: `agent-<name>`, which the website
shows too), shown by `src/components/feature-clip.tsx`; icons are
in `src/components/tips/tip-icon.tsx`; the catalog dialog is `src/components/tips-dialog.tsx`; the
day's tip on the Profiles page is `src/components/tips/tip-coach-mark.tsx`; the
flow (what to show when) is `src/hooks/use-tips.ts`. State (`tips_auto_show`,
`tips_seen`, `tips_used`, `tips_inline`, `tips_last_auto_shown_at`,
`tips_next_auto_show_at`, `paid_welcome_seen_for`, `cloud_plan_memory`) is in
`AppSettings`, behind the `get_tips_state`, `show_inline_tip`,
`release_inline_tip`, `mark_tip_seen`, `note_tip_feature_used`,
`set_tips_auto_show` and `observe_cloud_plan` commands.

- Tips never open a dialog by themselves. The catalog opens from the rail,
  the shortcut, the command palette, the coach mark's menu and the paid
  welcome.
- The day's tip is a coach mark (`src/components/ui/coach-mark.tsx`) on the
  feature itself: a ring drawn around it, a beacon on its corner, and a card
  beside it with an arrow. Each tip lists `anchors`, best first: the feature
  when it is on the Profiles page (a column header, the search box, the New
  button, a row's info button), then the rail item that leads to it (the
  Settings button for DNS settings, More for the trash). The first anchor on
  screen wins; the last one is always on screen (`pnpm test:tips` checks it).
  When the feature lives on another page, the card's button deep-links to it;
  when it is on the page, the card has only "Got it".
- An anchor is any element with `data-tip-anchor="<id>"`, spread with
  `tipAnchor(id, side)` from `src/lib/coach-mark.ts`; the ids are the typed
  `COACH_ANCHORS` list. `data-tip-side` names the side the card prefers (the
  rail uses `right`). The coach mark follows its anchor through scrolling,
  resizing and re-renders, flips to stay on screen, hides while a modal
  surface is open, never takes the focus, describes the anchor with its text
  (`aria-describedby`), and closes with Escape. An anchor counts only while
  most of it shows: not scrolled out of any container, under a `.scroll-fade`
  sticky header or fade band, or covered. The followed element keeps the mark
  while it shows; then the nearest element of the same id, the next anchor,
  or nothing (the mark hides until one comes back). Events schedule one
  measure per frame (`frame.read`). The card stays inside the anchor's scroll
  container when it fits there. It takes a side no toast covers when one has
  room, and its layer is above the toasts (`TOAST_LAYER`), so a toast never
  hides its buttons. Placement and choice are the pure
  `placeCoachMark` and `pickAnchor` (tests in `src/lib/coach-mark.test.mjs`).
- One new tip a day, only on the Profiles page with at least one profile,
  after a settled launch (onboarding done, terms accepted, never in the
  first-run session), once the page has been quiet a few seconds with nothing
  modal open. The backend pins it (`tips_inline`), so a restart shows the same
  tip until it is dismissed ("Got it", Escape), acted on (its button, or a
  click on the feature it points at) or read in the catalog (`mark_tip_seen`).
  Closing it sets `tips_next_auto_show_at` to the next local day, at least 12
  hours later (`next_inline_tip_at`). `tips_auto_show` is the "Show tips on
  the Profiles page" switch; off removes the mark unread and counts as the
  day's tip. `save_app_settings` keeps the stored tips fields
  (`keep_tips_state`): only the tips commands write them. The E2E harness seeds
  `tips_auto_show: false`; a test that wants the day's tip passes
  `settings: { tips_auto_show: true }` or calls `set_tips_auto_show`.
- "Show me" in the catalog closes it and points the same coach mark at the
  feature (`showOnPage`). The tip is read already, so closing it records
  nothing and the day's tip, if one is pinned, waits behind it.
- The pick is random among the unseen tips whose feature is not in use
  (`pickInlineTip`). Each tip's `inUse` reads a `FeatureUsage` snapshot:
  profile fields, groups, VPNs, extension groups, team, Cookie Bot
  enrolments and the sync server come from data `page.tsx` has loaded; API,
  remote control, fingerprint gate, launch guard, proxy check history,
  templates, default browser, trash, agent runs and sent feedback are read
  by `use-tips.ts` through existing commands, and only for the tips still in
  the running. Features that leave no trace (command palette, field search,
  shortcuts page, import page, 2FA tool, synchronizer) are noted as they are
  used (`note_tip_feature_used`, `tips_used`). An unknown fact never hides a
  tip. A mark whose feature comes into use leaves by itself; backend facts
  are read again when the window or the Profiles page comes back, at most
  once a minute. A launcher seat is not offered tips marked `editsTeamData`.
  A pinned tip the seat is no longer offered (its plan is gone) is released
  unread once the account has loaded (`pinnedTipFate`, `release_inline_tip`),
  and the next tip still waits for the day after it appeared.
- Plan tips carry `requires`; they are listed only when the signed-in plan
  grants the capability. The paid welcome opens once per account when the
  backend sees it turn paid (free -> paid, or a paid account first seen right
  after signing in); `paid_welcome_due` in `settings_manager.rs` is the rule.
- Adding a tip: append to `TIPS` with a `section`, `anchors` and an `inUse`
  check, script its clip in `scripts/clips/clips.mjs` and record it, map an
  icon, add `tips.items.<id>.{label,title,body,action}` to every locale, and
  run `pnpm test:tips`, which checks every locale carries every tip and
  section and every tip points somewhere.
- `pnpm clips [ids] [--theme=dark|light]` records the clips again after a UI
  change: a static build of the working tree (in the system temp folder, never
  the checkout's `dist`) runs in Chrome with a mocked backend and invented
  demo data (`scripts/clips/demo-data.js`; the agent's chats, runs, routines
  and page pictures in `scripts/clips/agent-demo.js`, on for `agentPlan`),
  slowed down so every frame is
  captured, then encoded as near-lossless animated WebP (`img2webp`). Each
  clip holds one frame (no camera moves: a pan rewrites every pixel of every
  frame) and loops cleanly: it ends where it started, or crossfades back.
  Animated WebP plays in WKWebView, WebKitGTK without GStreamer codecs, and
  WebView2. Keep a clip near 250 KB.
- A clip never shows the app smaller than life: the recorder refuses a take
  whose zoom (the 800 px frame over the app pixels it holds) is under 1.
  `pnpm clips --measure` prints the zoom of each clip and records nothing. A
  page made for a wide window is recorded in a narrow one and framed on its
  content (`agentPage` in `clips.mjs`), never shrunk to fit.
- Clips are decorative and never hide the copy. Under reduced motion only the
  still shows. The coach mark plays its clip for a few loops and then rests
  on the still, so the main page does not animate all day; a return to the
  page shows the mark at rest (`settled`).

## Onboarding

A new install sees `src/components/welcome-dialog.tsx`: intro (a recording
of profiles launching, hidden on windows 540 px tall or less), licensing, and
on macOS, while a permission is missing, the microphone and camera request,
with `StepDots` (`ui/step-dots.tsx`) for progress. The primary button has the
focus. Steps move, they never fade in: text and controls are opaque from the
first frame. Finishing or skipping completes onboarding.

Wayfern downloads in the background from startup; the download toasts
(`use-browser-download.ts`) show its progress and offer Retry on a failure.
With no profile yet, the welcome hands over to the create dialog, whose name
starts as the next free "Profile N". Create pressed before the browser is on
disk waits for the download and the Wayfern terms, then creates
(`create-profile-wait.ts`). Once the first profile exists,
`src/components/onboarding-tour.tsx` shows one coach mark with `spotlight` on
its Launch button (`row-launch`). The dim takes no clicks. "Got it", Escape or
a launch closes it.

An account with the agent that has no chat or run on this device gets the
agent's first task (`src/components/agent-first-task.tsx`), once the page
is quiet and nothing modal is open: one coach mark on a profile's Agent cell
(`agent-intro`) offers the "Proxy and fingerprint match" template, then shows
the live window while it works, the answer, and an offer to save it as a
routine. Every step can be skipped; skipping or starting it is remembered on
this device (`localStorage` `donut.agentFirstTask`). It follows the "Show
tips on the Profiles page" switch, and the day's tip waits behind it.

## Timelines (`OperationFlow`)

`src/components/ui/operation-flow.tsx` draws any measured operation as a row
of stations: settled stations wear a check, the current one is a ring (a
cross when `failed`), later ones wait as dots, wires fill as stations settle,
and `busy` sends a pulse along the wire into the station being worked on.
Pass `active` as the station the operation is AT, and `failed` when it
stopped there: a proxy check that cannot connect is `active={1}` (the proxy),
not the device. Reaching the last station with nothing failed settles the row.

## Keyboard shortcuts

All app-wide shortcuts live in `src/lib/shortcuts.ts`:

- `SHORTCUTS[]`: one entry per shortcut (id, label translation key, group, key, modifier flags). The label key must exist in every locale.
- `shortcutKeys(s)` returns the platform-correct keys (⌘ ⇧ K on mac, Ctrl Shift K elsewhere) that `Kbd`/`KbdGroup` (`src/components/ui/kbd.tsx`) draw as keycaps in the shortcuts page and the command palette. `formatShortcut(s)` is the same as plain strings.
- `matchesShortcut(s, event)` matches a real `KeyboardEvent` and rejects the wrong-platform modifier so Ctrl+K on macOS never fires a `mod: true` shortcut.
- `matchesGroupDigit(event)` returns 1-9 if Mod+digit was pressed. Group switching is dynamic (driven by `orderedGroupTargets` in `page.tsx`) and isn't in the `SHORTCUTS` table.

Dispatch: the global `keydown` listener and the `runShortcut` callback both live in `src/app/page.tsx`. To add a new static shortcut:

1. Append to `SHORTCUTS` in `src/lib/shortcuts.ts`. Add the `ShortcutId` variant.
2. Add a `case "yourId":` in `runShortcut` in `page.tsx`.
3. Add the icon mapping in `src/components/command-palette.tsx::ICONS`.
4. Add `shortcuts.yourId` (label) and `commandPalette.keywords.yourId` (search synonyms) to every locale file in `src/i18n/locales/`.

The command palette (Mod+K) is built on the shadcn `Command` primitive. `paletteScore` in `src/lib/palette-search.ts` is its filter: every query word must appear in the label or the keywords, in any order. It keeps recent commands in `localStorage` (`donut.commandPalette.recent`), opens nested pages (launch, stop, profile info, groups) that Backspace or Escape leave, and runs any shortcut pressed inside it. `CommandGlide` (`ui/command.tsx`) draws the selection that glides between items.

## Singletons

- If there is a global singleton of a struct, only use it inside a method while properly initializing it, unless explicitly specified otherwise

## UI Theming

The fork has its own look, Owl Graphite: blue-black graphite surfaces, one violet
(`--primary`) for everything that acts, mint (`--success`) for what is running. It lives in the
`.dark` block of `src/styles/globals.css` (the light counterpart is `:root`) and, with the same
values, as the first entry of `THEMES`, so `pnpm test:themes` holds it to the same contrast
rules as every preset. The faces are Onest and JetBrains Mono, both bundled with Cyrillic from
`@fontsource-variable` in `src/styles/owl-fonts.css` (imported by `src/main.tsx` in place of
upstream's Geist `fonts.css`); anything marked `tabular-nums` is set in the monospace face. The
navigation (`rail-nav.tsx`) is an icon rail below 1024px and a sidebar that names every
destination above it, and the window opens at 1200x760.

- Never use hardcoded Tailwind color classes (e.g., `text-red-500`, `bg-green-600`, `border-yellow-400`). All colors must use theme-controlled CSS variables defined in `src/lib/themes.ts`
- Available semantic color classes:
  - `background`, `foreground`: page/container background and text
  - `card`, `card-foreground`: card surfaces
  - `popover`, `popover-foreground`: dropdown/popover surfaces
  - `primary`, `primary-foreground`: primary actions
  - `secondary`, `secondary-foreground`: secondary actions
  - `muted`, `muted-foreground`: muted/disabled elements
  - `accent`, `accent-foreground`: accent highlights
  - `destructive`, `destructive-foreground`: errors, danger, delete actions
  - `success`, `success-foreground`: success states, valid indicators
  - `warning`, `warning-foreground`: warnings, caution messages
  - `border`: borders
  - `chart-1` through `chart-5`: data visualization
- Use these as Tailwind classes: `bg-success`, `text-destructive`, `border-warning`, etc.
- For lighter variants use opacity: `bg-destructive/10`, `bg-success/10`, `border-warning/50`
- Quiet, borderless fills (soft buttons, fields, chips, hover and selected rows) are tints of the theme's own `foreground` (`bg-foreground/5`) or `primary` (`bg-primary/10`), never `muted`, `accent` or `secondary`: several custom themes make those loud (Tokyo Night's accent is purple, its secondary cyan). Reach for the `soft`/`subtle` Button, `soft` Badge, `soft`/`bare` Input and `soft` SelectTrigger variants, or wrap a form section in `SoftFields` (`ui/field-variant.tsx`).
- Scrollbars: macOS with "Show scroll bars: Always" made WKWebView draw light native bars, since
  WebKit ignores `scrollbar-color` and lets `scrollbar-width`/`scrollbar-color` switch off the
  `::-webkit-scrollbar` styles. `globals.css` resets both for WebKit only
  (`@supports (font: -apple-system-body)`) and draws a thin `foreground`-tinted thumb on a
  transparent track; `color-scheme` follows the theme's mode.
- Data tables use `.data-table` (globals.css) with `DATA_TABLE_CLASSES` and `SortableColumnHeader` from `table-controls.tsx`: no row rules, one tinted header strip, rounded row highlight. Secondary row controls take `row-reveal` to appear on row hover or focus.

## App data directory naming

`src-tauri/src/app_dirs.rs::app_name()` returns `"AntidetectDev"` when `cfg!(debug_assertions)` is true, `"Antidetect"` otherwise. So release builds (anything built via `tauri build` / `cargo build --release`) write to:

- macOS: `~/Library/Application Support/Antidetect/`
- Linux: `~/.local/share/Antidetect/`
- Windows: `%LOCALAPPDATA%\Antidetect\`

Debug builds (`cargo build`, `pnpm tauri dev`) write to the `AntidetectDev` sibling at the same root, and a `dev-{version}` `BUILD_VERSION` is injected via `build.rs`. Logs and screenshots referencing `AntidetectDev` therefore mean a local dev build is in play, not a release; useful when a bug report seems to disagree with what production users see.

## Sync (cloud / self-hosted)

Sync mirrors local state to S3-compatible storage (Donut cloud, or a self-hosted
`donut-sync` server). Two distinct mechanisms live in `src-tauri/src/sync/`:

- Profile browser files (the Chromium/Firefox profile directory): a
  content-hash manifest (`manifest.rs` `generate_manifest`/`compute_diff`) does a
  per-file hash+size diff, so only changed files transfer. `sync_profile` in
  `engine.rs`.
- Single-JSON config entities (stored proxies, VPNs, groups, extensions,
  extension groups, and profile *metadata*): one small JSON blob each, synced
  whole via `sync_X`/`upload_X`/`download_X` in `engine.rs`.

### Conflict resolution: one rule everywhere, `updated_at` last-write-wins

Every config entity carries `updated_at: Option<u64>` (unix seconds;
`extension_manager` uses a non-Optional `u64`). It is the single source of
truth for which side wins and is bumped to `now()` ONLY on a meaningful user
edit (in the manager/storage mutators: `update_stored_proxy`, `update_settings`,
`update_config_name`, `update_group`, the `update_profile_*` metadata mutators,
etc.), NEVER by sync bookkeeping. Use `crate::proxy_manager::now_secs()`.

`last_sync` is display/bookkeeping only ("last synced at"). It is written on
every upload/download and must NOT decide sync direction. (The
edit-reverts-after-restart bug was caused by using `last_sync` as if it were an
edit timestamp: an edit didn't bump it, so the stale remote always re-downloaded.)

A sync waits on the network for seconds or minutes after it reads a profile.
It never saves the copy it read: it changes the stored copy with
`ProfileManager::update_stored`, and only while that copy's `updated_at` is
the one it compared. An edit saved during a sync (a proxy set right after a
browser stopped) stays, and its own queued sync uploads it.

Reconcile (`engine.rs::remote_updated_at` + each `sync_X`):
1. `stat` (HEAD) the remote object. Its `updated_at` is read from S3 object
   metadata (`x-amz-meta-updated-at`), with no body download when nothing changed.
2. Compare local `updated_at` vs remote: local newer → upload; remote newer →
   download; equal → no transfer. Legacy objects with no timestamp resolve to 0,
   so any real edit wins.
3. Fallback for older self-hosted servers that don't return metadata: GET the
   small JSON body and read its embedded `updated_at`. Correctness is preserved
   everywhere; the HEAD path is just a class-B-op optimization.

Uploads go through `engine.rs::upload_config_json`, which writes `updated_at`
into BOTH the JSON body and the S3 object metadata, so after a download both
sides agree on `updated_at` (no ping-pong). Adding a new synced config field?
Add `updated_at` to its struct (`#[serde(default)]`), bump it in every real edit
path, and route its reconcile through `remote_updated_at` + `upload_config_json`.

### Server (`donut-sync/`) metadata passthrough

`presignUpload` signs request `metadata` into the PUT as `x-amz-meta-*` and
echoes back what it signed (the Rust client must send exactly those headers on
the PUT or S3 rejects it, hence the echo). `stat` returns `response.Metadata`.
Older servers omit `metadata` → client falls back to the body-GET path. DTOs:
`donut-sync/src/sync/dto/sync.dto.ts`; logic: `sync.service.ts`. (Upstream rewrote
its server in Rust; the fork keeps the NestJS one, which the Owl server is built on.)

The server's HTTP API (routes, JSON shapes, error bodies, status codes, the SSE
framing) is a public contract: self-hosters pull the latest image, and older
apps keep talking to it. Change it only on purpose, together with the clients.

## Team roles and the activity log

- A `launcher` seat opens the team's profiles and keeps what a session changes, never the team's
  settings. Donut's sync server enforces it (`LAUNCHER_WRITABLE` in upstream's Rust `donut-sync`: only a profile's
  `files/` and `manifest.json`); the app mirrors it so an edit never appears and then reverts.
- `team_roles.rs` lists every Tauri command and MCP tool that changes team data (profiles,
  proxies, groups, VPNs, extensions, templates, statuses). A new command or tool of that kind goes
  in the list; the tests check every name is registered. On a launcher seat the sync engine takes
  the team's copy of every setting and skips its own uploads and deletes of them.
- `team_activity::record` notes a person's edit of a synced entity, next to the `updated_at` bump.
  Only a team seat with team collaboration reports; names leave the app only when E2E encryption
  is off. Launches, stops and membership are written by the cloud itself, not reported.

## License

AGPL-3.0, inherited from upstream. This fork is used internally; keep the license file and
upstream notices intact.
