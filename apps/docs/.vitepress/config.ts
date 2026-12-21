import { defineDocsConfig } from "./site"

/** The documentation site, built from pages/ (docs/docs-site.md). */
export default {
  ...defineDocsConfig(),
  // Content lives under pages/ so the app root holds only the app's own files.
  srcDir: "pages",
}
