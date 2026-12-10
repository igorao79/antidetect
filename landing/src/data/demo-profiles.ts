export type GroupKey = "social" | "stores" | "qa";

export interface DemoProfile {
  readonly id: string;
  readonly name: string;
  readonly region: string;
  readonly address: string;
  readonly timezone: string;
  readonly isRunning: boolean;
}

export interface DemoGroup {
  readonly key: GroupKey;
  readonly profiles: readonly DemoProfile[];
}

// Example profiles for the exhibit. Addresses come from the documentation
// ranges (RFC 5737), so they point at nobody.
export const DEMO_GROUPS: readonly DemoGroup[] = [
  {
    key: "social",
    profiles: [
      {
        id: "s1",
        name: "acme-social",
        region: "US",
        address: "203.0.113.10",
        timezone: "America/New_York",
        isRunning: true,
      },
      {
        id: "s2",
        name: "acme-ads-preview",
        region: "US",
        address: "203.0.113.24",
        timezone: "America/Chicago",
        isRunning: false,
      },
      {
        id: "s3",
        name: "north-cafe",
        region: "GB",
        address: "198.51.100.7",
        timezone: "Europe/London",
        isRunning: true,
      },
      {
        id: "s4",
        name: "studio-brand",
        region: "FR",
        address: "192.0.2.41",
        timezone: "Europe/Paris",
        isRunning: false,
      },
    ],
  },
  {
    key: "stores",
    profiles: [
      {
        id: "m1",
        name: "storefront-de",
        region: "DE",
        address: "198.51.100.20",
        timezone: "Europe/Berlin",
        isRunning: true,
      },
      {
        id: "m2",
        name: "storefront-es",
        region: "ES",
        address: "198.51.100.33",
        timezone: "Europe/Madrid",
        isRunning: false,
      },
      {
        id: "m3",
        name: "outlet-nl",
        region: "NL",
        address: "192.0.2.12",
        timezone: "Europe/Amsterdam",
        isRunning: false,
      },
      {
        id: "m4",
        name: "seller-desk",
        region: "PL",
        address: "192.0.2.77",
        timezone: "Europe/Warsaw",
        isRunning: true,
      },
    ],
  },
];
