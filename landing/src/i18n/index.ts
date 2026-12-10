import { en, type Messages } from "./en";
import { ru } from "./ru";

export type Lang = "en" | "ru";

export const MESSAGES: Record<Lang, Messages> = { en, ru };

export type { Messages };
