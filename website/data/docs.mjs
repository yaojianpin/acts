/* Docs configuration — consumed by website/build.mjs.
   The markdown books stay in the repository's doc/ directory (single source of
   truth); the build script parses their SUMMARY.md and renders one static
   page per chapter. */

export const docs = {
  defaultLang: "zh",
  books: [
    {
      lang: "zh",
      label: "中文",
      source: "../doc/src",
      summary: "SUMMARY.md",
      outDir: "docs/zh",
      landing: "install",
    },
    {
      lang: "en",
      label: "English",
      source: "../doc/src-en",
      summary: "SUMMARY.md",
      outDir: "docs/en",
      landing: "install",
    },
  ],
};
