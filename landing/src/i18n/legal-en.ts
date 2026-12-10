import { type LegalDoc, link, p, todo, ul } from "./types";

const CLOUDFLARE_PRIVACY = "https://www.cloudflare.com/privacypolicy/";
const DONUT = "https://github.com/zhom/donutbrowser";

export const privacyEn: LegalDoc = {
  title: "Privacy Policy",
  updated: "Draft of 10 December 2026",
  sections: [
    {
      heading: "Who we are",
      blocks: [
        p(
          todo(
            "[Name and details of the company that operates owlbrowser.org]",
          ),
        ),
      ],
    },
    {
      heading: "This website",
      blocks: [
        p(
          "owlbrowser.org is a set of static pages. It uses no analytics, no advertising or tracking scripts and no cookies, and it loads its fonts and images from this site only.",
        ),
        p(
          "The site is hosted by Cloudflare. To deliver and protect the pages, Cloudflare processes technical data such as IP addresses and request details. See ",
          link("Cloudflare's privacy policy", CLOUDFLARE_PRIVACY),
          ". ",
          todo("[Confirm the hosting settings and log retention]"),
        ),
      ],
    },
    {
      heading: "The Owl app",
      blocks: [
        p(
          "Owl keeps your profiles, cookies, proxies and settings on your own computer. It does not send them to us.",
        ),
        p("To work, the app connects to the internet to:"),
        ul(
          ["check for updates and download them from GitHub;"],
          ["download its browser engine and a location database;"],
          [
            "check a proxy you set up and find out the region it connects from.",
          ],
        ),
        p(
          "If your team uses an Owl team server, the profiles you share are stored on that server, which your team runs and controls.",
        ),
      ],
    },
    {
      heading: "Your rights",
      blocks: [
        p(
          todo(
            "[Rights under the laws that apply to the operator and its users, and how to use them]",
          ),
        ),
      ],
    },
    {
      heading: "Contact",
      blocks: [p(todo("[Contact details for privacy questions]"))],
    },
  ],
};

export const termsEn: LegalDoc = {
  title: "Terms of Use",
  updated: "Draft of 10 December 2026",
  sections: [
    {
      heading: "The software",
      blocks: [
        p(
          "Owl is based on ",
          link("Donut Browser", DONUT),
          " and is distributed under the GNU Affero General Public License, version 3 (AGPL-3.0). The license, not this page, sets your rights to use, change and share the code. The source code is published on GitHub.",
        ),
      ],
    },
    {
      heading: "No warranty",
      blocks: [
        p(
          "As the AGPL-3.0 states, Owl is provided “as is”, without warranty of any kind, to the extent the law allows.",
        ),
      ],
    },
    {
      heading: "Acceptable use",
      blocks: [
        p(
          "You are responsible for how you use Owl. Use it in line with the laws that apply to you and the terms of the websites and services you visit. Do not use Owl for fraud, unauthorized access to accounts or systems, spam, or anything that harms other people or breaks their rights.",
        ),
      ],
    },
    {
      heading: "Proxies and third-party services",
      blocks: [
        p(
          "Proxies, servers and other services you connect to Owl are provided by third parties under their own terms. Make sure you have the right to use them.",
        ),
      ],
    },
    {
      heading: "Changes",
      blocks: [
        p(
          "These terms may change. The date at the top shows the current version.",
        ),
      ],
    },
    {
      heading: "Contact",
      blocks: [p(todo("[Company name and contact details]"))],
    },
  ],
};
