import { privacyEn, termsEn } from "./legal-en";

const strings = {
  meta: {
    title: "Owl: a multi-profile browser for teams",
    description:
      "Owl is a desktop browser for teams that work in many isolated profiles: a proxy per profile, a consistent profile environment and a team server you host yourself. For macOS and Windows.",
  },
  nav: {
    label: "Main navigation",
    skip: "Skip to content",
    home: "Owl, home page",
    features: "Features",
    team: "Team",
    automation: "Automation",
    download: "Download",
    otherLang: "ru",
    otherShort: "RU",
    otherLabel: "Русская версия",
  },
  hero: {
    title: "A desktop browser for teams",
    sub: "Isolated profiles, each with its own proxy, cookies and settings. For SMM and marketing agencies, QA and testing, e-commerce teams with several stores, and ad verification.",
    macos: "Download for macOS",
    windows: "Download for Windows",
    platforms: "macOS (Apple Silicon and Intel) and Windows",
  },
  mock: {
    label: "Preview of Owl's profile list",
    search: "Search",
    searchLabel: "Filter the example profiles",
    running: "running",
    empty: "Select a profile to open it in its own window.",
  },
  features: {
    title: "Isolated profiles",
    sub: "A separate environment for every client and task.",
    proxy: {
      title: "A proxy per profile",
      body: "Give each profile its own proxy: HTTP, SOCKS5, SSH or a share link. Owl checks the proxy before every launch, so you know the route works before the window opens.",
    },
    storage: {
      title: "Own cookies and storage",
      body: "Every profile keeps its own cookies, site storage and open tabs, apart from every other profile on the computer.",
    },
    organize: {
      title: "Tags, notes and templates",
      body: "Label profiles by client, project or environment, leave notes for colleagues, and create new profiles from a saved template.",
    },
    cookies: {
      title: "Cookie import and export",
      body: "Import cookies into a profile from a file or export them, for example to carry your own session over to another computer.",
    },
  },
  env: {
    title: "Consistent profile environment",
    sub: "Settings that follow the proxy at every launch.",
    timezone: {
      title: "Timezone",
      body: "Follows the proxy's location, or set it yourself.",
    },
    language: {
      title: "Language",
      body: "The language of the proxy's country, or one you choose.",
    },
    location: {
      title: "Location",
      body: "The location a site may ask for matches the proxy's region.",
      panel: "From the proxy",
    },
    groups: {
      title: "Groups",
      body: "Gather profiles by client or project and work with a whole group at once.",
      panel: "Add to group",
    },
  },
  team: {
    title: "Team profiles",
    sub: "Shared profiles on a server you run.",
    shareButton: "Share",
    inviteButton: "Invite link",
    share: {
      title: "Share a profile",
      body: "Invite colleagues with a link. A shared profile keeps its proxy, settings and tags, and shows who has it open, so two people never work in it at the same time.",
    },
    server: {
      title: "Self-hosted server",
      body: "Run Owl's team server on your own machine or VPS with docker compose. Shared profiles sync through your server, not through a third-party cloud.",
    },
  },
  auto: {
    title: "Automation",
    sub: "Control profiles from your own scripts.",
    api: {
      title: "REST API",
      body: "Create, start and stop profiles from any script through a local REST API on your computer.",
    },
    sync: {
      title: "Synchronizer",
      body: "Work in one profile and Owl repeats your clicks, typing and scrolling in the others: handy for checking one flow in several environments.",
    },
    updates: {
      title: "Always up to date",
      body: "Owl checks for new versions and installs them on restart. Automatic updates can be turned off in Settings.",
    },
  },
  soon: {
    kicker: "Coming soon",
    title: "Owl for iPhone",
    caption: "In development",
    profiles: "Isolated profiles",
    proxy: "A proxy per profile",
    engine: "Built on WebKit",
  },
  footer: {
    links: "Links",
    download: "Download",
    source: "Source code",
    privacy: "Privacy Policy",
    terms: "Terms of Use",
    contact: "Contact",
    contactPlaceholder: "[Contact details: to be added]",
    basedOn: "Based on",
    license: ", open source under AGPL-3.0",
    acceptableUse:
      "Use Owl in line with the law and the terms of the sites you visit.",
    noTracking: "This site uses no analytics and no cookies.",
  },
  legal: {
    draft: "Template: to be reviewed by a lawyer before publication.",
  },
};

export const en = { ...strings, privacy: privacyEn, terms: termsEn };

export type Messages = typeof en;
