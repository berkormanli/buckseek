// Buckseek Static Site — Progressive-enhancement JS (zero dependencies)

// Conditional polyfill loading only when native support is missing
if (!Object.hasOwn(HTMLElement.prototype, "popover")) {
  import("https://unpkg.com/@oddbird/popover-polyfill@latest/dist/popover.min.js").catch(() => {});
}

if (!Object.hasOwn(HTMLElement.prototype, "focusGroup")) {
  import("https://unpkg.com/@microsoft/focusgroup-polyfill@latest/dist/focusgroup-polyfill.min.js")
    .then((mod) => mod.polyfill?.())
    .catch(() => {});
}

// ── 1. Two-state dark mode toggle (matches Modern Web Guidance) ──
(() => {
  const meta = document.querySelector('meta[name="color-scheme"]');
  const btn = document.getElementById("theme-toggle");
  if (!meta) return;

  const mq = window.matchMedia("(prefers-color-scheme: dark)");

  const getStored = () => {
    try {
      return localStorage.getItem("color-scheme");
    } catch {
      return null;
    }
  };

  const setStored = (val) => {
    try {
      if (val === null) localStorage.removeItem("color-scheme");
      else localStorage.setItem("color-scheme", val);
    } catch {
      // Ignore storage errors (e.g. blocked site data)
    }
  };

  const apply = (val) => {
    meta.content = val ?? "light dark";
  };

  const currentRendered = () => {
    const stored = getStored();
    if (stored === "light" || stored === "dark") return stored;
    return mq.matches ? "dark" : "light";
  };

  if (btn) {
    btn.addEventListener("click", () => {
      const target = currentRendered() === "dark" ? "light" : "dark";
      const system = mq.matches ? "dark" : "light";
      if (target === system) {
        setStored(null);
        apply(null);
      } else {
        setStored(target);
        apply(target);
      }
    });
  }

  // Keep open tabs synchronized; never retroactively clear stored value on OS change
  window.addEventListener("storage", (e) => {
    if (e.key === "color-scheme") {
      apply(e.newValue);
    }
  });
})();

// ── 2. Responsive single-<nav> popover navbar (ResizeObserver, setAttribute/removeAttribute) ──
(() => {
  const header = document.querySelector(".site-header");
  const inner = header?.querySelector(".header-inner");
  const menu = document.getElementById("site-menu");
  if (!header || !inner || !menu) return;

  let lastWide = null;
  let lastWidth = 0;

  const updateLayout = (force = false) => {
    const currentWidth = header.getBoundingClientRect().width;
    if (!force && lastWide === false && currentWidth <= lastWidth) {
      lastWidth = currentWidth;
      return;
    }
    lastWidth = currentWidth;

    const wasOpen = menu.matches?.(":popover-open") ?? false;
    header.classList.add("is-measuring");
    header.classList.add("is-wide");
    const fits = inner.scrollWidth <= inner.clientWidth;

    if (fits) {
      header.classList.add("is-wide");
      menu.removeAttribute("popover");
      lastWide = true;
    } else {
      header.classList.remove("is-wide");
      menu.setAttribute("popover", "auto");
      lastWide = false;
      if (wasOpen && typeof menu.showPopover === "function") {
        try {
          menu.showPopover();
        } catch {
          // Ignore if already open
        }
      }
    }

    requestAnimationFrame(() => header.classList.remove("is-measuring"));
  };

  const ro = new ResizeObserver(() => updateLayout(false));
  ro.observe(header);
  ro.observe(menu);
  updateLayout(true);
})();

// ── 3. Interactive Architecture / Data-Flow Visualizer (index.html) ──
(() => {
  const container = document.getElementById("arch-flow");
  if (!container) return;

  const MODES = {
    cold: {
      title: "Cold Hybrid Search (BM25F + IVF-SQ8)",
      budget: "2 RTT · 3–5 Range GETs (budget ≤ 6) · ~80–250 ms",
      steps: [
        {
          phase: "RTT 1 · Bootstrap",
          title: "Directory & Centroids",
          body: "Fetch segment tail range (dir_offset..EOF) holding the FST term map, byte-range tables, filter index, and inline IVF centroids.",
          code: "GET segments/base/*.bidx  Range: bytes=dir_offset-",
        },
        {
          phase: "RTT 2 · Parallel Batch",
          title: "Coalesced Range GETs",
          body: "Select top nprobe clusters + FST prefix/Levenshtein posting blocks + RoaringBitmap filter ranges. Gaps ≤ 16 KiB merge into one request and verify CRC-32C.",
          code: "GET clusters + postings + bitmaps  (1 parallel batch)",
        },
        {
          phase: "RTT 3 · Hydrate",
          title: "BM25F + RRF & Snippets",
          body: "Score multi-field BM25F + asymmetric SQ8 in RAM, apply tombstones and RRF (k=60), Range GET winning Doc Store blocks, and emit <mark> snippets.",
          code: "GET doc_store[block_idx]  →  topK SearchHit[]",
        },
      ],
    },
    warm: {
      title: "Warm Cached Search (Isolate / Local LRU)",
      budget: "0–1 RTT · 0–2 Range GETs · single-digit ms on Workers",
      steps: [
        {
          phase: "Local Hit · 0 RTT",
          title: "Hot Directory & Centroids",
          body: "Segment directories and IVF centroids stay resident in the bounded LRU cache (128 MiB native / 24 MiB on Cloudflare Workers).",
          code: "LRU HIT  fst_dict + centroids + manifest",
        },
        {
          phase: "Edge Hit · 0 RTT",
          title: "Cached Cluster & Postings",
          body: "Frequently probed vector clusters and posting blocks resolve directly from memory (or Cloudflare caches.default) with zero bucket egress.",
          code: "LRU HIT  cluster[c] + posting[term]",
        },
        {
          phase: "Conditional Sync",
          title: "ETag Refresh",
          body: "Call refresh() to check manifests/head.json with If-None-Match. Returns false on 304 Not Modified without reloading segments.",
          code: "GET manifests/head.json  If-None-Match: <etag>",
        },
      ],
    },
    upsert: {
      title: "Incremental Upsert (Zero-Coordinator CAS)",
      budget: "Immutable delta write · Optimistic If-Match commit",
      steps: [
        {
          phase: "Step 1 · Build",
          title: "Batch & Write Delta Segment",
          body: "Optionally buffer docs via queueUpsert(), then pack them into an immutable .bidx v2 file under segments/delta/. Docs < 2,000 use the flat fast path.",
          code: "PUT segments/delta/<16hex>.bidx  (CRC-32C sealed)",
        },
        {
          phase: "Step 2 · Tombstone",
          title: "Mark Overwrites",
          body: "If any incoming IDs exist in older segments, append their internal doc IDs to a new RoaringBitmap tombstone object.",
          code: "PUT tombstones/<gen_8hex>.tomb",
        },
        {
          phase: "Step 3 · CAS Commit",
          title: "Atomic Swap & Async Trigger",
          body: "Advance manifests/head.json via If-Match. If deltas exceed compactionThreshold, schedule background compaction without blocking (compactionScheduled: true).",
          code: "PUT manifests/head.json  If-Match: <prev_etag>",
        },
      ],
    },
    compact: {
      title: "Compaction, Retraining & Garbage Collection",
      budget: "Merges base + deltas − tombstones · Reclaims 100% deleted space",
      steps: [
        {
          phase: "Step 1 · Merge",
          title: "Drop Tombstoned Docs",
          body: "Read base_segments + delta_segments and skip every internal doc ID marked in the current RoaringBitmap tombstone set.",
          code: "base + deltas − tombstones  →  live_docs[]",
        },
        {
          phase: "Step 2 · Rebuild",
          title: "Retrain IVF & Write Base",
          body: "Retrain K-Means++ centroids when doc count grew > 2× (or no codebook exists yet), then write a single compacted .bidx base segment.",
          code: "PUT segments/base/<16hex>.bidx + codebooks/*.cbook",
        },
        {
          phase: "Step 3 · Swap & GC",
          title: "Promote & Delete Old Keys",
          body: "Runs asynchronously on native runtimes (await via waitForCompaction() if needed). CAS-swaps head.json to the new base segment and deletes superseded deltas.",
          code: "DELETE old delta/*.bidx & tombstones/*.tomb",
        },
      ],
    },
  };

  const buttons = Array.from(container.querySelectorAll(".flow-btn"));
  const titleEl = document.getElementById("flow-title");
  const budgetEl = document.getElementById("flow-budget");
  const stepsEl = document.getElementById("flow-steps");

  const render = (key) => {
    const mode = MODES[key];
    if (!mode || !titleEl || !budgetEl || !stepsEl) return;
    buttons.forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.mode === key)));
    titleEl.textContent = mode.title;
    budgetEl.textContent = mode.budget;
    stepsEl.replaceChildren(
      ...mode.steps.map((s) => {
        const card = document.createElement("div");
        card.className = "flow-step";
        card.innerHTML = `<div class="flow-step-num"></div><h4></h4><p></p><code></code>`;
        card.querySelector(".flow-step-num").textContent = s.phase;
        card.querySelector("h4").textContent = s.title;
        card.querySelector("p").textContent = s.body;
        card.querySelector("code").textContent = s.code;
        return card;
      })
    );
  };

  buttons.forEach((btn) => {
    btn.addEventListener("click", () => render(btn.dataset.mode));
  });
  render("cold");
})();

// ── 4. Accessible Tabs (focusgroup="tablist nomemory" + hidden="until-found" + beforematch) ──
(() => {
  document.querySelectorAll(".tabs").forEach((tabsRoot) => {
    const tabs = Array.from(tabsRoot.querySelectorAll('[role="tab"]'));
    const panels = Array.from(tabsRoot.querySelectorAll('[role="tabpanel"]'));
    if (!tabs.length || !panels.length) return;

    const selectTab = (selected, moveFocus = false) => {
      tabs.forEach((tab, idx) => {
        const isActive = tab === selected;
        tab.setAttribute("aria-selected", String(isActive));
        tab.toggleAttribute("focusgroupstart", isActive);
        if (isActive && moveFocus) tab.focus();
        const panel = panels[idx];
        if (panel) {
          if (isActive) {
            panel.removeAttribute("hidden");
            panel.setAttribute("tabindex", "0");
          } else {
            panel.setAttribute("hidden", "until-found");
            panel.removeAttribute("tabindex");
          }
        }
      });
      selected.scrollIntoView?.({ block: "nearest", inline: "nearest", container: "nearest" });
    };

    tabs.forEach((tab) => {
      tab.addEventListener("click", () => selectTab(tab));
      tab.addEventListener("focus", () => selectTab(tab));
    });

    // Keep tab selection synced when find-in-page reveals a hidden="until-found" panel
    panels.forEach((panel, idx) => {
      panel.addEventListener("beforematch", () => {
        if (tabs[idx]) selectTab(tabs[idx]);
      });
    });

    // Fallback when browser lacks hidden="until-found"
    if (!("onbeforematch" in HTMLElement.prototype)) {
      panels.forEach((panel, idx) => {
        if (tabs[idx]?.getAttribute("aria-selected") !== "true") {
          panel.setAttribute("hidden", "");
        }
      });
    }
  });
})();

// ── 5. Copy buttons for code blocks ──
(() => {
  document.querySelectorAll("[data-copy]").forEach((btn) => {
    btn.addEventListener("click", async () => {
      const panel = btn.closest(".code-panel");
      const code = panel?.querySelector("pre code")?.textContent ?? "";
      if (!code) return;
      try {
        await navigator.clipboard.writeText(code);
        const orig = btn.textContent;
        btn.textContent = "Copied";
        setTimeout(() => {
          btn.textContent = orig;
        }, 1600);
      } catch {
        btn.textContent = "Select text";
      }
    });
  });
})();

// ── 6. Docs Scrollspy (scroll-target-group + IntersectionObserver fallback) ──
(() => {
  const toc = document.querySelector(".docs-toc");
  if (!toc) return;
  const links = Array.from(toc.querySelectorAll('a[href^="#"]'));
  const sections = links
    .map((l) => document.getElementById(l.getAttribute("href").slice(1)))
    .filter(Boolean);

  if (CSS.supports("scroll-target-group: auto")) {
    const syncAriaCurrent = () => {
      const currentLink = toc.querySelector("a:target-current");
      links.forEach((link) => {
        link.setAttribute("aria-current", link === currentLink ? "true" : "false");
      });
    };
    syncAriaCurrent();
    document.addEventListener("scrollend", syncAriaCurrent);
  } else {
    const observer = new IntersectionObserver(
      (entries) => {
        entries.forEach((entry) => {
          if (entry.isIntersecting) {
            const id = entry.target.getAttribute("id");
            links.forEach((link) => {
              const isActive = link.getAttribute("href") === `#${id}`;
              link.classList.toggle("target-current", isActive);
              link.setAttribute("aria-current", String(isActive));
            });
          }
        });
      },
      { rootMargin: "-25% 0px -65% 0px", threshold: 0 }
    );
    sections.forEach((section) => observer.observe(section));
  }
})();

// ── 7. Scroll progress indicator fallback when animation-timeline: scroll() unsupported ──
(() => {
  const bar = document.querySelector(".scroll-progress");
  if (!bar) return;
  if (
    !CSS.supports("animation-timeline", "scroll()") &&
    window.matchMedia("(prefers-reduced-motion: no-preference)").matches
  ) {
    const update = () => {
      const max = document.documentElement.scrollHeight - window.innerHeight;
      const pct = max > 0 ? Math.min(1, Math.max(0, window.scrollY / max)) : 0;
      bar.style.transform = `scaleX(${pct})`;
    };
    window.addEventListener("scroll", update, { passive: true });
    update();
  }
})();
