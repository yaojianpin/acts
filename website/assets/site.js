/* Acts site interactivity: theme system, code tabs, copy buttons, mobile nav,
   reveal-on-scroll. No dependencies. */
(function () {
  "use strict";

  var THEMES = [
    { id: "tokyo-night", name: "Tokyo Night", mode: "dark", dot: "#1a1b26", ring: "#7aa2f7" },
    { id: "catppuccin-mocha", name: "Catppuccin Mocha", mode: "dark", dot: "#181825", ring: "#89b4fa" },
    { id: "gruvbox-dark", name: "Gruvbox Dark", mode: "dark", dot: "#1d2021", ring: "#d79921" },
    { id: "ayu-light", name: "Ayu Light", mode: "light", dot: "#fcfcfc", ring: "#55b4d3" },
    { id: "flexoki-light", name: "Flexoki Light", mode: "light", dot: "#fffcf0", ring: "#3aa99f" }
  ];
  var STORE_KEY = "acts-theme";
  var themeBtnName = document.querySelector(".theme-btn__name");

  function systemDark() {
    return window.matchMedia("(prefers-color-scheme: dark)").matches;
  }

  function storedTheme() {
    var id = null;
    try {
      id = localStorage.getItem(STORE_KEY);
    } catch (e) {
      /* storage unavailable */
    }
    return THEMES.find(function (t) {
      return t.id === id;
    }) || null;
  }

  function applyTheme(theme) {
    document.documentElement.dataset.theme = theme.id;
    if (themeBtnName) themeBtnName.textContent = theme.name;
    var item = document.querySelector('.theme-menu__item[data-theme="' + theme.id + '"]');
    if (item) {
      document.querySelectorAll(".theme-menu__item").forEach(function (el) {
        el.classList.toggle("is-active", el === item);
      });
    }
  }

  /* initial theme: stored choice, else follow system (dark default) */
  var initial = storedTheme();
  if (!initial) {
    var mql = window.matchMedia("(prefers-color-scheme: dark)");
    initial = mql.matches ? THEMES[0] : THEMES.find(function (t) { return t.id === "ayu-light"; });
    mql.addEventListener("change", function (ev) {
      if (!storedTheme()) {
        applyTheme(ev.matches ? THEMES[0] : THEMES.find(function (t) { return t.id === "ayu-light"; }));
      }
    });
  }
  applyTheme(initial);

  /* theme dropdown */
  var themeWrap = document.querySelector(".theme");
  var menu = document.querySelector(".theme-menu");
  if (themeWrap && menu) {
    var list = menu.querySelector(".theme-menu__list");
    THEMES.forEach(function (t) {
      var b = document.createElement("button");
      b.type = "button";
      b.className = "theme-menu__item";
      b.dataset.theme = t.id;
      b.innerHTML =
        '<span class="theme-menu__dot" style="background:' + t.dot +
        ';box-shadow:inset 0 0 0 2px ' + t.ring + '"></span>' + t.name +
        '<span class="theme-menu__mode">' + t.mode + "</span>";
      b.addEventListener("click", function () {
        try {
          localStorage.setItem(STORE_KEY, t.id);
        } catch (e) {
          /* ignore */
        }
        applyTheme(t);
        themeWrap.classList.remove("is-open");
        themeBtn.setAttribute("aria-expanded", "false");
      });
      list.appendChild(b);
    });

    var themeBtn = document.querySelector(".theme-btn");
    themeBtn.setAttribute("aria-expanded", "false");
    themeBtn.addEventListener("click", function (ev) {
      ev.stopPropagation();
      var open = themeWrap.classList.toggle("is-open");
      themeBtn.setAttribute("aria-expanded", String(open));
    });
    document.addEventListener("click", function (ev) {
      if (!themeWrap.contains(ev.target)) {
        themeWrap.classList.remove("is-open");
        themeBtn.setAttribute("aria-expanded", "false");
      }
    });
    document.addEventListener("keydown", function (ev) {
      if (ev.key === "Escape") {
        themeWrap.classList.remove("is-open");
        themeBtn.setAttribute("aria-expanded", "false");
      }
    });
  }

  /* code windows: tab switching */
  document.querySelectorAll("[data-tabs]").forEach(function (win) {
    var tabs = win.querySelectorAll(".code-tab");
    var panes = win.querySelectorAll(".code-pane");
    tabs.forEach(function (tab) {
      tab.addEventListener("click", function () {
        tabs.forEach(function (t) {
          var on = t === tab;
          t.classList.toggle("is-active", on);
          t.setAttribute("aria-selected", String(on));
        });
        panes.forEach(function (p) {
          p.classList.toggle("is-active", p.dataset.pane === tab.dataset.tab);
        });
      });
    });
  });

  /* copy buttons */
  var COPY_SVG =
    '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><rect x="9" y="9" width="13" height="13" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/></svg>';
  var CHECK_SVG =
    '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M20 6 9 17l-5-5"/></svg>';

  document.querySelectorAll("[data-copy]").forEach(function (btn) {
    btn.innerHTML = COPY_SVG;
    btn.addEventListener("click", function () {
      var scope = btn.closest("[data-copy-scope]") || document;
      var pane = scope.querySelector(".code-pane.is-active pre, .copy-target");
      var text = pane ? pane.innerText : "";
      function done() {
        btn.innerHTML = CHECK_SVG;
        btn.classList.add("is-copied");
        setTimeout(function () {
          btn.innerHTML = COPY_SVG;
          btn.classList.remove("is-copied");
        }, 1400);
      }
      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(text).then(done, function () {
          fallbackCopy(text);
          done();
        });
      } else {
        fallbackCopy(text);
        done();
      }
    });
  });

  function fallbackCopy(text) {
    var ta = document.createElement("textarea");
    ta.value = text;
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    try {
      document.execCommand("copy");
    } catch (e) {
      /* ignore */
    }
    document.body.removeChild(ta);
  }

  /* mobile nav */
  var menuBtn = document.querySelector(".menu-btn");
  if (menuBtn) {
    menuBtn.addEventListener("click", function () {
      var open = document.body.classList.toggle("nav-open");
      menuBtn.setAttribute("aria-expanded", String(open));
    });
    document.querySelectorAll(".nav-panel .nav-link").forEach(function (a) {
      a.addEventListener("click", function () {
        document.body.classList.remove("nav-open");
        menuBtn.setAttribute("aria-expanded", "false");
      });
    });
  }

  /* reveal on scroll */
  var revealEls = document.querySelectorAll(".reveal");
  if ("IntersectionObserver" in window && revealEls.length) {
    var io = new IntersectionObserver(
      function (entries) {
        entries.forEach(function (entry) {
          if (entry.isIntersecting) {
            entry.target.classList.add("in");
            io.unobserve(entry.target);
          }
        });
      },
      { rootMargin: "0px 0px -8% 0px", threshold: 0.05 }
    );
    revealEls.forEach(function (el) {
      io.observe(el);
    });
  } else {
    revealEls.forEach(function (el) {
      el.classList.add("in");
    });
  }

  /* docs: sidebar toggle (mobile) */
  var docsBtn = document.querySelector(".docs-menu-btn");
  if (docsBtn) {
    docsBtn.addEventListener("click", function () {
      var open = document.body.classList.toggle("docs-open");
      docsBtn.setAttribute("aria-expanded", String(open));
    });
    document.addEventListener("click", function (ev) {
      if (
        document.body.classList.contains("docs-open") &&
        !ev.target.closest(".docs-sidebar") &&
        !ev.target.closest(".docs-menu-btn")
      ) {
        document.body.classList.remove("docs-open");
        docsBtn.setAttribute("aria-expanded", "false");
      }
    });
  }

  /* docs: TOC scrollspy */
  var tocLinks = document.querySelectorAll(".docs-toc a");
  if (tocLinks.length && "IntersectionObserver" in window) {
    var byId = new Map();
    tocLinks.forEach(function (a) {
      byId.set(decodeURIComponent(a.getAttribute("href").slice(1)), a);
    });
    var spy = new IntersectionObserver(
      function (entries) {
        entries.forEach(function (en) {
          if (en.isIntersecting && byId.has(en.target.id)) {
            tocLinks.forEach(function (a) {
              a.classList.remove("is-active");
            });
            byId.get(en.target.id).classList.add("is-active");
          }
        });
      },
      { rootMargin: "-72px 0px -68% 0px", threshold: 0 }
    );
    document.querySelectorAll(".md h2[id], .md h3[id]").forEach(function (h) {
      spy.observe(h);
    });
  }
})();
