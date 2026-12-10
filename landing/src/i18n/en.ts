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
    iphone: "iPhone",
    langLabel: "Language",
  },
  soon: {
    badgeKicker: "Coming soon on the",
    badgeStore: "App Store",
    badgeLabel: "Coming soon on the App Store. Not available yet.",
    short: "Coming soon",
  },
  hero: {
    kicker: "Multi-profile browser for teams",
    title: "Every profile keeps to itself.",
    sub: "Owl gives each profile its own cookies, storage and proxy, and keeps its timezone and language in line with that proxy. For SMM and marketing agencies, QA and testing, e-commerce teams with several stores, and ad verification.",
    explore: "See how it works",
    platforms: "macOS · Apple Silicon and Intel · Windows",
    owlLabel: "Owl, the app icon, watching the pointer",
  },
  exhibit: {
    label: "Example of Owl's profile list",
    hint: "Click a profile to isolate it.",
    tabs: {
      profiles: "Profiles",
      groups: "Groups",
      cookies: "Cookies",
      proxies: "Proxies",
    },
    address: "All profiles",
    running: "running",
    isolated: "isolated",
    groups: { social: "Client · SMM", stores: "Stores", qa: "QA" },
  },
  why: {
    kicker: "Why Owl",
    title: "Built for people who work in many profiles every day",
    rows: {
      environment: {
        title: "A consistent profile environment",
        body: "At every launch a profile's timezone, language and location follow its proxy, so the profile looks the same each time you open it.",
      },
      organize: {
        title: "Groups, tags, notes and templates",
        body: "Sort profiles by client, project or environment, leave notes for colleagues and create new profiles from a saved template.",
      },
      cookies: {
        title: "Cookie import and export",
        body: "Bring cookies into a profile from a file or export them, for example to carry your own session over to another computer.",
      },
      updates: {
        title: "Automatic updates",
        body: "Owl checks for new versions and installs them on restart. Automatic updates can be turned off in Settings.",
      },
    },
  },
  features: {
    isolation: {
      kicker: "Isolation",
      title: "Each profile in its own pane",
      body: "Every profile keeps its own cookies, site storage and open tabs, apart from every other profile on the computer. Open as many as the work needs; nothing leaks between them.",
      paneA: "client-a",
      paneB: "storefront",
      paneC: "qa-staging",
    },
    proxy: {
      kicker: "Proxy",
      title: "A proxy per profile, checked before launch",
      body: "Give each profile its own proxy: HTTP, SOCKS5, SSH or a share link. Owl checks it before every launch, so you know the route works before the window opens.",
      profile: "profile",
      checked: "checked",
      web: "web",
    },
    environment: {
      kicker: "Environment",
      title: "Settings that follow the proxy",
      body: "Timezone, language and the location a site may ask for come from the proxy's region. Set any of them by hand when a task needs it.",
      exit: "Proxy region",
      timezone: "Timezone",
      language: "Language",
      location: "Location",
    },
  },
  team: {
    kicker: "Team server",
    title: "Shared profiles on a server you run",
    body: "Run Owl's team server on your own machine or VPS with docker compose and invite colleagues with a link. Profiles sync through your server, not through a third-party cloud.",
    rows: {
      shared: {
        title: "Shared profiles",
        body: "A shared profile keeps its proxy, settings and tags for everyone on the team.",
      },
      presence: {
        title: "Who has it open",
        body: "Owl shows who is working in a profile, so two people never open it at the same time.",
      },
      deploy: {
        title: "One compose file",
        body: "The server runs from one docker compose file, on hardware you control.",
      },
    },
  },
  automation: {
    kicker: "Automation",
    title: "Scripts for the routine, a synchronizer for the rest",
    api: {
      title: "Local REST API",
      body: "Create, start and stop profiles from any script through a REST API on your own computer.",
    },
    sync: {
      title: "Synchronizer",
      body: "Work in one profile and Owl repeats your clicks, typing and scrolling in the others: handy for checking one flow in several environments.",
      leader: "leader",
      follower: "follower",
    },
  },
  iphone: {
    kicker: "In development",
    title: "Owl for iPhone",
    body: "A companion app for iPhone is on the way: isolated profiles with a proxy per profile, built on WebKit.",
    points: {
      profiles: "Isolated profiles",
      proxy: "A proxy per profile",
      engine: "Built on WebKit",
    },
    screenTitle: "Profiles",
  },
  closing: {
    title: "Quietly watching over your profiles.",
    body: "Owl is not available to the public yet.",
  },
  footer: {
    links: "Legal",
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
    back: "Back to the main page",
  },
};

export const en = { ...strings, privacy: privacyEn, terms: termsEn };

export type Messages = typeof en;
