export interface DemoProfile {
  readonly name: string;
  readonly proxy: string;
  readonly timezone: string;
  readonly tag: "SMM" | "Ads" | "QA";
  readonly isChecked?: boolean;
}

// Example rows of the hero's profile list. The addresses are from the
// documentation ranges (RFC 5737), so they point at nobody.
export const DEMO_PROFILES: readonly DemoProfile[] = [
  {
    name: "acme-social",
    proxy: "203.0.113.10:3128 · US",
    timezone: "America/New_York",
    tag: "SMM",
  },
  {
    name: "ad-preview-us",
    proxy: "203.0.113.10:3128 · US",
    timezone: "America/Chicago",
    tag: "Ads",
  },
  {
    name: "storefront-qa",
    proxy: "198.51.100.20:8080 · DE",
    timezone: "Europe/Berlin",
    tag: "QA",
    isChecked: true,
  },
  {
    name: "brand-monitor",
    proxy: "192.0.2.9:1080 · GB",
    timezone: "Europe/London",
    tag: "SMM",
  },
  {
    name: "campaign-stage",
    proxy: "203.0.113.10:3128 · US",
    timezone: "America/Denver",
    tag: "Ads",
    isChecked: true,
  },
  {
    name: "checkout-eu",
    proxy: "198.51.100.20:8080 · FR",
    timezone: "Europe/Paris",
    tag: "QA",
  },
  {
    name: "creator-studio",
    proxy: "192.0.2.9:1080 · NL",
    timezone: "Europe/Amsterdam",
    tag: "SMM",
  },
  {
    name: "creative-assets",
    proxy: "203.0.113.10:3128 · US",
    timezone: "America/Los_Angeles",
    tag: "Ads",
  },
];
