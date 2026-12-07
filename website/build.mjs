#!/usr/bin/env node
/* Acts website build script.
 *
 * Reads site data from website/data/*.mjs and the markdown books from
 * doc/src (中文) and doc/src-en (English), then regenerates the whole static
 * site: index.html, examples.html and one page per docs chapter under
 * docs/<lang>/. Run from anywhere: `node website/build.mjs`.
 *
 * No dependencies: plain Node (>= 18), fs + a small markdown renderer.
 */
import { readFile, writeFile, mkdir, rm } from "node:fs/promises";
import { existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import path from "node:path";

import { meta, nav, hero, features, quickstart, layers, quote, footer } from "./data/site.mjs";
import { examplesPage } from "./data/examples.mjs";
import { downloadsPage } from "./data/downloads.mjs";
import { docs } from "./data/docs.mjs";

const SITE_DIR = path.dirname(fileURLToPath(import.meta.url));
const REPO_DIR = path.resolve(SITE_DIR, "..");
const DOCS_OUT = path.join(SITE_DIR, "docs");

/* ------------------------------------------------------------------ utils */

const esc = (s) =>
  String(s).replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");

const slugify = (text) =>
  text
    .trim()
    .toLowerCase()
    .replace(/`/g, "")
    .replace(/[^\p{L}\p{N}\s-]/gu, "")
    .replace(/\s+/g, "-");

const mdSlug = (relPath) => relPath.replace(/\.md$/i, "").split("/").join("-");

const posix = (p) => p.split(path.sep).join("/");

/* ---------------------------------------------------------- highlighting */

const RUST_KW =
  /\b(?:as|async|await|break|const|continue|crate|dyn|else|enum|extern|fn|for|if|impl|in|let|loop|match|mod|move|mut|pub|ref|return|self|static|struct|super|trait|type|unsafe|use|where|while|yield)\b/;

function wrap(cls, m) {
  return `<span class="${cls}">${m}</span>`;
}

function highlight(code, lang) {
  const src = esc(code.replace(/\r\n/g, "\n").replace(/\n$/, ""));
  switch (lang) {
    case "rust":
      return src.replace(
        /(\/\/[^\n]*)|(r#+"[\s\S]*?"#)|("(?:\\.|[^"\\\n])*")|(#!?\[[^\]\n]*\])|([A-Za-z_][A-Za-z0-9_]*!)|(r#)|\b(\d[\d_]*(?:\.[\d_]+)?)\b|([A-Za-z_][A-Za-z0-9_]*)/g,
        (m, com, raw, str, attr, mac, rhash, num, word) => {
          if (com) return wrap("c-com", m);
          if (raw) return wrap("c-str", m);
          if (str) return wrap("c-str", m);
          if (attr) return wrap("c-kw", m);
          if (mac) return wrap("c-fn", m);
          if (rhash) return m;
          if (num) return wrap("c-num", m);
          if (word) {
            if (RUST_KW.test(word)) return wrap("c-kw", m);
            if (/^(?:None|Some|Ok|Err|true|false)$/.test(word)) return wrap("c-num", m);
            if (/^[A-Z]/.test(word)) return wrap("c-type", m);
            return m;
          }
          return m;
        },
      );
    case "yaml":
    case "yml":
      return src.replace(
        /("(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*')|(\$\{\{[^}\n]*\}\})|(#[^\n]*)|(^[ \t]*(?:- )?[A-Za-z_][\w.\-/]*)(?=[ \t]*:(?:\s|$))|\b(true|false|null)\b|\b(\d[\d_]*)\b/gm,
        (m, str, expr, com, key, bool, num) => {
          if (str) return wrap("c-str", m);
          if (expr) return wrap("c-var", m);
          if (com) return wrap("c-com", m);
          if (key) return wrap("c-key", m);
          if (bool) return wrap("c-num", m);
          if (num) return wrap("c-num", m);
          return m;
        },
      );
    case "toml":
      return src.replace(
        /(#[^\n]*)|(^\[[^\]\n]+\])|("(?:\\.|[^"\\\n])*")|(^[ \t]*[A-Za-z_][\w.\-]*)(?=[ \t]*=)|\b(true|false)\b|\b(\d[\d_.]*)\b/gm,
        (m, com, sect, str, key, bool, num) => {
          if (com) return wrap("c-com", m);
          if (sect) return wrap("c-kw", m);
          if (str) return wrap("c-str", m);
          if (key) return wrap("c-key", m);
          if (bool) return wrap("c-num", m);
          if (num) return wrap("c-num", m);
          return m;
        },
      );
    case "bash":
    case "sh":
      return src.replace(
        /(#[^\n]*)|("(?:\\.|[^"\\\n])*"|'[^'\n]*')|(\$\{\{[^}\n]*\}\}|\$\w+)|\b(\d+)\b/g,
        (m, com, str, v, num) => {
          if (com) return wrap("c-com", m);
          if (str) return wrap("c-str", m);
          if (v) return wrap("c-var", m);
          if (num) return wrap("c-num", m);
          return m;
        },
      );
    case "javascript":
    case "js":
      return src.replace(
        /(\/\/[^\n]*)|("(?:\\.|[^"\\\n])*"|'[^'\n]*'|`[^`]*`)|\b(?:const|let|var|function|return|if|else|for|while|new|class|extends|import|export|from|await|async|this|typeof|of|in)\b|\b(\d+)\b/g,
        (m, com, str, num) => {
          if (com) return wrap("c-com", m);
          if (str) return wrap("c-str", m);
          if (num) return wrap("c-num", m);
          return wrap("c-kw", m);
        },
      );
    default:
      return src;
  }
}

function codeBlockHtml(lang, code, { labeled = true } = {}) {
  const langLabel = esc(lang || "text");
  return `<div class="md-code" data-copy-scope>
  <div class="md-code__bar"><span class="md-code__lang">${labeled ? langLabel : ""}</span><button type="button" class="code-copy" data-copy aria-label="Copy code"></button></div>
  <pre class="copy-target"><code>${highlight(code, (lang || "").toLowerCase())}</code></pre>
</div>`;
}

/* ------------------------------------------------------ markdown rendering */

/** Inline markdown → HTML. `resolveHref` maps relative .md targets to pages. */
function renderInline(text, resolveHref) {
  const codes = [];
  let s = esc(text).replace(/`([^`]+)`/g, (_, c) => {
    codes.push(`<code class="inline">${c}</code>`);
    return `\x00${codes.length - 1}\x00`;
  });
  s = s.replace(/!\[([^\]]*)\]\(([^)\s]+)\)/g, (_, alt, src) => `<img src="${src}" alt="${alt}">`);
  s = s.replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, (_, label, href) => {
    const url = resolveHref(href);
    const external = /^https?:\/\//.test(url);
    return `<a href="${esc(url)}"${external ? ' target="_blank" rel="noopener"' : ""}>${label}</a>`;
  });
  s = s.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>");
  s = s.replace(/(^|[\s(])\*([^*\n]+)\*/g, "$1<em>$2</em>");
  return s.replace(/\x00(\d+)\x00/g, (_, i) => codes[Number(i)]);
}

/** Block markdown → { html, toc }. */
function renderMarkdown(src, resolveHref) {
  const lines = src.replace(/\r\n/g, "\n").split("\n");
  const out = [];
  const toc = [];
  let i = 0;

  const isTableSep = (l) => /^\s*\|?\s*:?-{3,}[-\s:|]*\|?\s*$/.test(l) && l.includes("-");

  while (i < lines.length) {
    const line = lines[i];

    if (/^\s*```/.test(line)) {
      const lang = line.trim().replace(/^```/, "").trim();
      i++;
      const buf = [];
      while (i < lines.length && !/^\s*```/.test(lines[i])) buf.push(lines[i++]);
      i++; // closing fence
      out.push(codeBlockHtml(lang, buf.join("\n")));
      continue;
    }

    const h = line.match(/^(#{1,6})\s+(.*)$/);
    if (h) {
      const level = h[1].length;
      const text = h[2].replace(/`/g, "");
      const id = slugify(text);
      if (level >= 2 && level <= 3) toc.push({ level, id, text: esc(text) });
      out.push(`<h${level} id="${id}">${renderInline(h[2], resolveHref)}</h${level}>`);
      i++;
      continue;
    }

    if (/^\s*(?:-{3,}|\*{3,})\s*$/.test(line) && !isTableSep(lines[i + 1] || "")) {
      out.push("<hr>");
      i++;
      continue;
    }

    if (line.includes("|") && isTableSep(lines[i + 1] || "")) {
      const splitRow = (l) =>
        l
          .trim()
          .replace(/^\|/, "")
          .replace(/\|$/, "")
          .split("|")
          .map((c) => c.trim());
      const head = splitRow(line);
      i += 2;
      const rows = [];
      while (i < lines.length && lines[i].includes("|") && lines[i].trim() !== "") {
        rows.push(splitRow(lines[i]));
        i++;
      }
      const cell = (c) => `<td>${renderInline(c, resolveHref)}</td>`;
      out.push(
        `<table><thead><tr>${head.map((c) => `<th>${renderInline(c, resolveHref)}</th>`).join("")}</tr></thead><tbody>${rows
          .map((r) => `<tr>${r.map(cell).join("")}</tr>`)
          .join("")}</tbody></table>`,
      );
      continue;
    }

    if (/^\s*> /.test(line) || /^\s*>\s*$/.test(line)) {
      const buf = [];
      while (i < lines.length && (/^\s*> /.test(lines[i]) || /^\s*>\s*$/.test(lines[i]))) {
        buf.push(lines[i].replace(/^\s*>\s?/, ""));
        i++;
      }
      out.push(`<blockquote>${renderInline(buf.join(" ").trim(), resolveHref)}</blockquote>`);
      continue;
    }

    if (/^(\s*)([-*]|\d+\.)\s+/.test(line)) {
      const items = [];
      while (i < lines.length) {
        const m = lines[i].match(/^(\s*)([-*]|\d+\.)\s+(.*)$/);
        if (m) {
          items.push({ indent: m[1].length, ordered: /\d/.test(m[2]), text: m[3] });
          i++;
        } else if (/^\s{2,}\S/.test(lines[i]) && items.length && !/^\s*```/.test(lines[i])) {
          items[items.length - 1].text += " " + lines[i].trim();
          i++;
        } else break;
      }
      const renderList = (start, end, indent) => {
        const ordered = items[start].ordered;
        const html = [];
        let j = start;
        while (j < end) {
          const it = items[j];
          let subEnd = j + 1;
          while (subEnd < end && items[subEnd].indent > indent) subEnd++;
          const nested = subEnd > j + 1 ? renderList(j + 1, subEnd, items[j + 1].indent) : "";
          html.push(`<li>${renderInline(it.text, resolveHref)}${nested}</li>`);
          j = subEnd;
        }
        return `<${ordered ? "ol" : "ul"}>${html.join("")}</${ordered ? "ol" : "ul"}>`;
      };
      out.push(renderList(0, items.length, items[0].indent));
      continue;
    }

    if (line.trim() === "") {
      i++;
      continue;
    }

    const buf = [line];
    i++;
    while (
      i < lines.length &&
      lines[i].trim() !== "" &&
      !/^\s*```/.test(lines[i]) &&
      !/^(#{1,6})\s/.test(lines[i]) &&
      !/^(\s*)([-*]|\d+\.)\s+/.test(lines[i]) &&
      !(lines[i].includes("|") && isTableSep(lines[i + 1] || ""))
    ) {
      buf.push(lines[i]);
      i++;
    }
    out.push(`<p>${renderInline(buf.join(" "), resolveHref)}</p>`);
  }

  return { html: out.join("\n"), toc };
}

/* --------------------------------------------------------- SUMMARY parsing */

function parseSummary(text) {
  const entries = [];
  for (const line of text.split("\n")) {
    const m = line.match(/^(\s*)-\s*\[([^\]]+)\]\(([^)]+)\)/);
    if (!m) continue;
    const level = Math.floor(m[1].replace("\t", "    ").length / 4);
    const file = posix(path.normalize(m[3].replace(/^\.\//, "")).replace(/\\/g, "/"));
    entries.push({ title: m[2].trim(), file, slug: mdSlug(file), level });
  }
  return entries;
}

/* ---------------------------------------------------------------- layout */

const logoSvg = (prefix = "") =>
  `<img class="logo" src="${prefix ? prefix + "/" : ""}assets/logo.svg" alt="Acts logo" width="24" height="22">`;

const THEME_PALETTE_ICONS = {
  dark: `<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M21 12.8A9 9 0 1 1 11.2 3a7 7 0 0 0 9.8 9.8Z"/></svg>`,
};

function navHtml(activeKey, prefix) {
  const links = nav.links
    .map((l) => {
      const href = l.external ? l.href : `${prefix ? prefix + "/" : ""}${l.href}`;
      return `<a class="nav-link${l.key === activeKey ? " is-active" : ""}" href="${href}"${l.external ? ' target="_blank" rel="noopener"' : ""}>${l.label}${l.external ? ' <span class="ext">↗</span>' : ""}</a>`;
    })
    .join("\n        ");
  return `<nav class="site-nav" aria-label="Primary">
    <div class="container site-nav__inner">
      <a href="${prefix ? prefix + "/" : ""}index.html" class="site-nav__brand">
        ${logoSvg(prefix)}
        <span>Acts</span>
      </a>
      <div class="site-nav__links">
        ${links}
      </div>
      <div class="site-nav__actions">
        <div class="theme">
          <button type="button" class="theme-btn" aria-haspopup="true">
            ${THEME_PALETTE_ICONS.dark}
            <span class="theme-btn__name">Theme</span>
          </button>
          <div class="theme-menu" role="menu">
            <div class="theme-menu__label">Color theme</div>
            <div class="theme-menu__list"></div>
          </div>
        </div>
        <button type="button" class="menu-btn" aria-label="Menu" aria-expanded="false">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" aria-hidden="true"><path d="M4 6h16M4 12h16M4 18h16"/></svg>
        </button>
      </div>
    </div>
    <div class="container nav-panel">
      ${nav.links.map((l) => {
        const href = l.external ? l.href : `${prefix ? prefix + "/" : ""}${l.href}`;
        return `<a class="nav-link${l.key === activeKey ? " is-active" : ""}" href="${href}"${l.external ? ' target="_blank" rel="noopener"' : ""}>${l.label}${l.external ? " ↗" : ""}</a>`;
      }).join("\n      ")}
    </div>
  </nav>`;
}

function footerHtml(prefix) {
  const withPrefix = (href) => (href.startsWith("http") || href.startsWith("#") ? href : `${prefix ? prefix + "/" : ""}${href}`);
  return `<footer class="footer">
    <div class="container">
      <div class="footer__grid">
        <div class="footer__brand">
          <a href="${prefix ? prefix + "/" : ""}index.html" class="site-nav__brand">${logoSvg(prefix)}<span>Acts</span></a>
          <p>${footer.tagline}</p>
        </div>
        ${footer.columns
          .map(
            (col) => `<div>
          <h4>${col.title}</h4>
          <ul>
            ${col.links.map((l) => `<li><a href="${withPrefix(l.href)}"${l.external ? ' target="_blank" rel="noopener"' : ""}>${l.label}</a></li>`).join("\n            ")}
          </ul>
        </div>`,
          )
          .join("\n        ")}
      </div>
      <div class="footer__bottom">
        <span>${footer.bottom.left}</span>
        <span>${footer.bottom.right}</span>
      </div>
    </div>
  </footer>`;
}

function layout({ title, description, activeKey, prefix = "", body, scripts = [] }) {
  const stylesheet = `${prefix ? prefix + "/" : ""}assets/site.css`;
  const extra = prefix === "" ? "" : `\n  <link rel="stylesheet" href="${prefix}/assets/docs.css">`;
  return `<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8">
  <meta name="viewport" content="width=device-width, initial-scale=1.0">
  <title>${esc(title)}</title>
  <meta name="description" content="${esc(description || meta.description)}">
  <link rel="icon" type="image/svg+xml" href="${prefix ? prefix + "/" : ""}assets/logo.svg">
  <link rel="stylesheet" href="${stylesheet}">${extra}
  <script>
    /* apply theme before paint to avoid FOUC */
    (function () {
      var t = null;
      try { t = localStorage.getItem('acts-theme'); } catch (e) {}
      document.documentElement.dataset.theme =
        t || (window.matchMedia('(prefers-color-scheme: light)').matches ? 'ayu-light' : 'tokyo-night');
    })();
  </script>
</head>
<body>

  ${navHtml(activeKey, prefix)}

  ${body}

  ${footerHtml(prefix)}

  <script src="${prefix ? prefix + "/" : ""}assets/site.js"></script>
  ${scripts.map((s) => `<script src="${prefix ? prefix + "/" : ""}assets/${s}"></script>`).join("\n  ")}
</body>
</html>
`;
}

/* ----------------------------------------------------------- code windows */

function codeWindow(tabs, extraClass = "") {
  const tabBtns = tabs
    .map(
      (t, i) =>
        `<button type="button" class="code-tab${i === 0 ? " is-active" : ""}" role="tab" aria-selected="${i === 0}" data-tab="${t.id}">${esc(t.label)}</button>`,
    )
    .join("\n            ");
  const panes = tabs
    .map(
      (t, i) =>
        `<pre class="code-pane${i === 0 ? " is-active" : ""}" data-pane="${t.id}"><code>${highlight(t.code, t.lang)}</code></pre>`,
    )
    .join("\n        ");
  return `<div class="code-window${extraClass ? " " + extraClass : ""}" data-tabs data-copy-scope>
        <div class="code-window__bar">
          <span class="code-window__dots" aria-hidden="true"><i></i><i></i><i></i></span>
          <div class="code-window__tabs" role="tablist">
            ${tabBtns}
          </div>
          <button type="button" class="code-copy" data-copy aria-label="Copy code"></button>
        </div>
        ${panes}
      </div>`;
}

/* ----------------------------------------------------------------- pages */

function crateCard(c, { withInstall = false } = {}) {
  return `<article class="card reveal">
      <h3>${esc(c.name)}</h3>
      <div class="card__meta"><span class="pill">${esc(c.tag)}</span> <span class="pill">v${esc(c.version)}</span></div>
      <p>${c.desc}</p>
      ${withInstall ? installRow(c.install) : ""}
      ${c.script ? `<div class="install-note">${esc(c.scriptLabel || "or the install script")}</div>${installRow(c.script)}` : ""}
      <div class="dl-links">
        ${c.links.map((l) => `<a href="${l.href}" target="_blank" rel="noopener">${esc(l.label)} ↗</a>`).join("\n        ")}
      </div>
    </article>`;
}

function installRow(code) {
  return `<div class="install-row" data-copy-scope>
        <span>${esc(code)}</span>
        <button type="button" class="code-copy" data-copy aria-label="Copy command"></button>
      </div>`;
}

function renderDownloads() {
  const d = downloadsPage;
  const body = `<header class="page-head">
    <div class="container">
      <span class="eyebrow">${esc(d.eyebrow)}</span>
      <h1>${esc(d.title)}</h1>
      <p class="lead">${d.lead}</p>
    </div>
  </header>

  <main class="container">
    <div class="section-head reveal">
      <span class="eyebrow">${esc(d.installSection.eyebrow)}</span>
      <h2>${esc(d.installSection.title)}</h2>
      <p class="lead">${esc(d.installSection.lead)}</p>
    </div>
    <div class="grid-cards">
      ${d.installSection.crates.map((c) => crateCard(c, { withInstall: true })).join("\n      ")}
    </div>

    <div class="section-head dl-section reveal">
      <span class="eyebrow">${esc(d.featuresSection.eyebrow)}</span>
      <h2>${esc(d.featuresSection.title)}</h2>
      <p class="lead">${esc(d.featuresSection.lead)}</p>
    </div>
    <div class="grid-cards">
      ${d.featuresSection.features
        .map(
          (f) => `<article class="card reveal">
        <h3>${esc(f.name)}</h3>
        <p>${f.desc}</p>
        ${installRow(f.install)}
      </article>`,
        )
        .join("\n      ")}
    </div>

    <div class="section-head dl-section reveal">
      <span class="eyebrow">${esc(d.sourceSection.eyebrow)}</span>
      <h2>${esc(d.sourceSection.title)}</h2>
      <p class="lead">${esc(d.sourceSection.lead)}</p>
    </div>
    <div class="reveal">
      ${d.sourceSection.steps.map((s) => installRow(s)).join("\n      ")}
    </div>

    <div class="dl-section reveal">
      <div class="pills">
        ${d.requirements.map((r) => `<span class="pill">${esc(r)}</span>`).join("")}
      </div>
    </div>
  </main>`;

  return layout({
    title: "Download — Acts workflow engine",
    description: "Install the Acts workflow engine: the embedded Rust library, the workflow server and the CLI client from crates.io, plus storage backends and optional feature flags.",
    activeKey: "download",
    body,
  });
}

function renderIndex() {
  const body = `<header class="hero">
    <div class="container hero__grid">
      <div class="hero__copy">
        <span class="badge"><span class="dot"></span>${esc(hero.badge)}</span>
        <h1>${esc(hero.title).replace(/\[([^\]]+)\]/g, '<span class="accent">$1</span>')}</h1>
        <p class="hero__lead">${esc(hero.lead)}</p>
        <div class="hero__cta">
          ${hero.ctas.map((c) => `<a class="btn btn--${c.primary ? "primary" : "ghost"}" href="${c.href}">${c.label}</a>`).join("\n          ")}
        </div>
        <div class="stats" role="list">
          ${hero.stats
            .map(
              (s) => `<div class="stat" role="listitem"><div class="stat__value">${esc(s.value)}</div><div class="stat__label">${esc(s.label)}</div></div>`,
            )
            .join("\n          ")}
        </div>
      </div>

      ${codeWindow(hero.codeTabs)}
    </div>
  </header>

  <main>
    <section class="section section--bordered" id="features">
      <div class="container">
        <div class="section-head reveal">
          <span class="eyebrow">${esc(features.eyebrow)}</span>
          <h2>${features.title}</h2>
          <p class="lead">${features.lead}</p>
        </div>
        <div class="grid-cards">
          ${features.cards
            .map(
              (c) => `<article class="card reveal">
            <h3>${esc(c.title)}</h3>
            <p>${c.text}</p>
            <div class="pills">${c.pills.map((p) => `<span class="pill">${esc(p)}</span>`).join("")}</div>
          </article>`,
            )
            .join("\n          ")}
        </div>
      </div>
    </section>

    <section class="section section--bordered" id="quickstart">
      <div class="container">
        <div class="section-head reveal">
          <span class="eyebrow">${esc(quickstart.eyebrow)}</span>
          <h2>${quickstart.title}</h2>
          <p class="lead">${quickstart.lead}</p>
        </div>
        <div class="quickstart">
          <div class="reveal">
            <ol class="steps">
              ${quickstart.steps.map((s) => `<li><p>${s}</p></li>`).join("\n              ")}
            </ol>
            <div class="install-row" data-copy-scope>
              <span>${esc(quickstart.install)}</span>
              <button type="button" class="code-copy" data-copy aria-label="Copy install command"></button>
            </div>
            <p style="margin:.9rem 0 0;font-size:.82rem;color:var(--muted-foreground)">${esc(quickstart.note)}</p>
          </div>
          ${codeWindow([quickstart.eventsCode], "reveal")}
        </div>
      </div>
    </section>

    <section class="section section--bordered">
      <div class="container">
        <div class="section-head reveal">
          <span class="eyebrow">${esc(layers.eyebrow)}</span>
          <h2>${esc(layers.title)}</h2>
          <p class="lead">${esc(layers.lead)}</p>
        </div>
        <div class="layers">
          ${layers.cards
            .map(
              (c) => `<article class="layer reveal">
            <span class="layer__crate">${esc(c.crate)}</span>
            <h3>${esc(c.title)}</h3>
            <p>${c.text}</p>
            <div class="layer__code"><pre><code>${highlight(c.code, c.codeLang)}</code></pre></div>
            <ul>
              ${c.bullets
                .map(
                  (b) => `<li><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M20 6 9 17l-5-5"/></svg>${b}</li>`,
                )
                .join("\n              ")}
            </ul>
            <a class="btn btn--ghost" href="${c.cta.href}"${c.cta.external ? ' target="_blank" rel="noopener"' : ""}>${c.cta.label}</a>
          </article>`,
            )
            .join("\n          ")}
        </div>
      </div>
    </section>

    <section class="section section--bordered">
      <div class="container">
        <figure class="quote reveal">
          <blockquote>${quote.html}</blockquote>
          <figcaption>${quote.attr}</figcaption>
        </figure>
      </div>
    </section>
  </main>`;

  return layout({ title: meta.title, description: meta.description, activeKey: "home", body });
}

function renderExamples() {
  const body = `<header class="page-head">
    <div class="container">
      <span class="eyebrow">${esc(examplesPage.eyebrow)}</span>
      <h1>${esc(examplesPage.title)}</h1>
      <p class="lead">${examplesPage.lead}</p>
    </div>
  </header>

  <main class="container">
    <div class="grid-examples">
      ${examplesPage.cards
        .map(
          (c) => `<article class="example reveal">
        <div class="example__head">
          <div class="example__title"><h2>${esc(c.title)}</h2><code>${esc(c.path)}</code></div>
          <p>${c.desc}</p>
          <div class="pills">${c.tags.map((t) => `<span class="pill">${esc(t)}</span>`).join("")}</div>
        </div>
        <div class="example__code"><pre><code>${highlight(c.code, c.lang)}</code></pre></div>
      </article>`,
        )
        .join("\n      ")}
    </div>
  </main>`;

  return layout({
    title: "Examples — Acts workflow engine",
    description: "Workflow patterns for the Acts engine: approvals, branches, loops, timers, subflows, error handling, triggers, messages, HTTP, shell, JavaScript and custom packages.",
    activeKey: "examples",
    body,
  });
}

/* ------------------------------------------------------------- docs pages */

function docsSidebar(entries, currentSlug, prefix, lang) {
  const groups = [];
  entries.forEach((e, idx) => {
    if (e.level === 0) groups.push({ head: e, items: [] });
    else if (groups.length) groups[groups.length - 1].items.push(e);
  });
  const link = (e, head = false) =>
    `<a class="docs-link${head ? " docs-link--head" : ""}${e.slug === currentSlug ? " is-active" : ""}" href="${e.slug}.html">${esc(e.title)}</a>`;
  return `<aside class="docs-sidebar">
        <nav aria-label="Docs">
          ${groups
            .map(
              (g) => `<div class="docs-group">
            ${link(g.head, true)}
            ${g.items.map((e) => link(e)).join("\n            ")}
          </div>`,
            )
            .join("\n          ")}
        </nav>
      </aside>`;
}

function docsTocHtml(toc) {
  if (!toc.length) return "";
  return `<aside class="docs-toc">
        <div class="docs-toc__label">On this page</div>
        <ul>
          ${toc.map((t) => `<li class="docs-toc__l${t.level}"><a href="#${t.id}">${t.text}</a></li>`).join("\n          ")}
        </ul>
      </aside>`;
}

function renderDocsSite(langMap) {
  const written = [];

  for (const book of docs.books) {
    const { lang, outDir } = book;
    const book_ = langMap[lang];
    const prefix = "../..";
    const other = docs.books.find((b) => b.lang !== lang);
    const otherBook = langMap[other.lang];

    book_.entries.forEach((entry, idx) => {
      const page = book_.pages.get(entry.slug);
      const prev = book_.entries[idx - 1];
      const next = book_.entries[idx + 1];
      const sameInOther = otherBook.slugs.has(entry.slug) ? entry.slug : otherBook.landing;
      const langSwitch = `<div class="docs-lang">
            <a class="docs-lang__item is-active" href="${entry.slug}.html">${esc(book.label)}</a>
            <a class="docs-lang__item" href="../${other.lang}/${sameInOther}.html">${esc(other.label)}</a>
          </div>`;

      const pager = `<nav class="docs-pager" aria-label="Pagination">
        ${prev ? `<a class="docs-pager__link docs-pager__link--prev" href="${prev.slug}.html"><span>Previous</span><strong>${esc(prev.title)}</strong></a>` : "<span></span>"}
        ${next ? `<a class="docs-pager__link docs-pager__link--next" href="${next.slug}.html"><span>Next</span><strong>${esc(next.title)}</strong></a>` : "<span></span>"}
      </nav>`;

      const menuLabel = lang === "zh" ? "目录" : "Contents";
      const body = `<div class="docs-toolbar container">
      <button type="button" class="docs-menu-btn" aria-expanded="false">${menuLabel}</button>
      ${langSwitch}
    </div>
    <div class="container docs-wrap">
      ${docsSidebar(book_.entries, entry.slug, prefix, lang)}
      <article class="docs-content md">
        ${page.html}
        ${pager}
      </article>
      ${docsTocHtml(page.toc)}
    </div>`;

      const html = layout({
        title: `${entry.title} · Acts docs`,
        activeKey: "docs",
        prefix,
        body,
      });
      written.push({ file: path.join(SITE_DIR, outDir, `${entry.slug}.html`), html });
    });

    // per-language landing = first entry
    const first = book_.entries[0];
    written.push({
      file: path.join(SITE_DIR, outDir, "index.html"),
      html: `<!DOCTYPE html>
<html lang="en"><head><meta charset="UTF-8"><meta http-equiv="refresh" content="0; url=${first.slug}.html"><link rel="canonical" href="${first.slug}.html"></head><body><a href="${first.slug}.html">${esc(first.title)}</a></body></html>
`,
    });
  }

  // top-level docs redirect to the default language
  const def = docs.defaultLang;
  const defBook = langMap[def];
  written.push({
    file: path.join(DOCS_OUT, "index.html"),
    html: `<!DOCTYPE html>
<html lang="en"><head><meta charset="UTF-8"><meta http-equiv="refresh" content="0; url=${def}/${defBook.landing}.html"></head><body><a href="${def}/${defBook.landing}.html">Acts docs</a></body></html>
`,
  });

  return written;
}

/* ------------------------------------------------------------------ main */

async function loadBook(book) {
  const srcDir = path.resolve(SITE_DIR, book.source);
  if (!existsSync(srcDir)) throw new Error(`book source not found: ${srcDir}`);
  const entries = parseSummary(await readFile(path.join(srcDir, book.summary), "utf8"));

  const pages = new Map();
  for (const entry of entries) {
    const md = await readFile(path.join(srcDir, entry.file), "utf8");
    const rendered = renderMarkdown(md, (href) => {
      if (/^(https?:|mailto:|#)/.test(href)) return href;
      if (!/\.md$/i.test(href)) return href;
      const abs = path.posix.normalize(posix(path.posix.join(path.posix.dirname(entry.file), href)));
      return `${mdSlug(abs)}.html`;
    });
    pages.set(entry.slug, rendered);
  }

  return {
    lang: book.lang,
    entries,
    pages,
    slugs: new Set(entries.map((e) => e.slug)),
    landing: book.landing,
  };
}

async function main() {
  const langMap = {};
  for (const book of docs.books) langMap[book.lang] = await loadBook(book);

  await rm(DOCS_OUT, { recursive: true, force: true });
  await mkdir(DOCS_OUT, { recursive: true });

  const outputs = [
    { file: path.join(SITE_DIR, "index.html"), html: renderIndex() },
    { file: path.join(SITE_DIR, "examples.html"), html: renderExamples() },
    { file: path.join(SITE_DIR, "download.html"), html: renderDownloads() },
    ...renderDocsSite(langMap),
  ];

  for (const o of outputs) {
    await mkdir(path.dirname(o.file), { recursive: true });
    await writeFile(o.file, o.html, "utf8");
  }

  const docPages = outputs.length - 3;
  console.log(`acts website: wrote ${outputs.length} files (${docPages} docs pages) -> ${posix(path.relative(REPO_DIR, DOCS_OUT))}`);
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
