export type Inline =
  | string
  | { readonly text: string; readonly href: string }
  | { readonly placeholder: string };

export type LegalBlock =
  | { readonly kind: "p"; readonly content: readonly Inline[] }
  | { readonly kind: "ul"; readonly items: readonly (readonly Inline[])[] };

export interface LegalSection {
  readonly heading: string;
  readonly blocks: readonly LegalBlock[];
}

export interface LegalDoc {
  readonly title: string;
  readonly updated: string;
  readonly sections: readonly LegalSection[];
}

export const p = (...content: Inline[]): LegalBlock => ({ kind: "p", content });
export const ul = (...items: Inline[][]): LegalBlock => ({ kind: "ul", items });
export const todo = (placeholder: string): Inline => ({ placeholder });
export const link = (text: string, href: string): Inline => ({ text, href });
