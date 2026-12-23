/**
 * Loads the app's converters (`src/lib/profile-table/json.ts`) into plain Node,
 * which needs to be told that `./aliases` there means `./aliases.ts`.
 */

import { registerHooks } from "node:module";

registerHooks({
  resolve(specifier, context, nextResolve) {
    try {
      return nextResolve(specifier, context);
    } catch (error) {
      if (!specifier.startsWith(".")) throw error;
      return nextResolve(`${specifier}.ts`, context);
    }
  },
});

export const converters = await import("../../src/lib/profile-table/json.ts");
