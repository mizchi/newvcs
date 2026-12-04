import { bindings, defineConfig, exports } from "cf/config";
import * as entrypoint from "./src/index.ts" with { type: "cf-worker" };

const name = "newvcs";

export default defineConfig({
  worker: {
    name,
    entrypoint,
    compatibilityDate: "2026-11-16",
    exports: { Repo: exports.durableObject({ storage: "sqlite" }) },
    env: {
      REPO: bindings.durableObject({ worker: name, exportName: "Repo" }),
      // File contents: immutable, named by their hash, written by anyone at any time.
      OBJECTS: bindings.r2({ name: "newvcs-objects" }),
      // The server's own key: whoever bears it may do anything, and makes the keys of repositories.
      // Without it the server takes nothing. Locally it comes from `.dev.vars`.
      NV_ADMIN: bindings.secret(),
    },
  },
});
