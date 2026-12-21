<script setup lang="ts">
/**
 * The frame of the signed-out pages (docs/public-pages.md): brand and the way
 * in at the top, the operator and the legal pages at the bottom.
 *
 * The document never scrolls (docs/admin-ui.md § Login page), so this
 * frame is the scroll container, like the sign-in page. The router's own
 * scroll handling is off, so a page that changes in place gives the frame a
 * new key to start again at the top.
 */
import AppButton from "@/components/ui/AppButton.vue"
import { useAuth } from "@/composables/useAuth"
import { SITE } from "@/config/site"
import { publicCopy as copy } from "../i18n/copy"
import { legalTitles } from "../i18n/legal"
import { OPERATOR } from "@/config/operator"

const { isAuthenticated } = useAuth()

/** A string, so the interpolation never adds a thousands separator. */
const year = String(new Date().getFullYear())
</script>

<template>
  <div class="public-page">
    <header class="public-header">
      <div class="public-bar">
        <RouterLink to="/home" class="public-logo" :aria-label="copy.brandHome">
          <span class="public-mark" aria-hidden="true">k</span>
          <span class="public-wordmark">{{ SITE.name }}</span>
        </RouterLink>
        <nav class="public-nav" :aria-label="copy.primaryNav">
          <!-- Plain anchor: /docs/ is the static docs site, outside the router. -->
          <a class="public-link" href="/docs/">{{ copy.docs }}</a>
          <AppButton v-if="isAuthenticated" variant="primary" size="sm" to="/overview">{{ copy.openApp }}</AppButton>
          <AppButton v-else variant="primary" size="sm" to="/login">{{ copy.signIn }}</AppButton>
        </nav>
      </div>
    </header>

    <main class="public-main">
      <slot />
    </main>

    <footer class="public-footer">
      <div class="public-bar">
        <span>{{ copy.copyright(year, OPERATOR.brand) }}</span>
        <nav class="public-footer-links" :aria-label="copy.footerNav">
          <a class="public-link" href="/docs/">{{ copy.docs }}</a>
          <RouterLink class="public-link" to="/terms">{{ legalTitles.terms }}</RouterLink>
          <RouterLink class="public-link" to="/privacy">{{ legalTitles.privacy }}</RouterLink>
          <a v-if="SITE.contactEmail" class="public-link" :href="`mailto:${SITE.contactEmail}`">{{ SITE.contactEmail }}</a>
        </nav>
      </div>
    </footer>
  </div>
</template>

<!-- Global: full-bleed like the sign-in page, so the document background
     matches this frame rather than the app's --bg. -->
<style>
html:has(.public-page),
body:has(.public-page) {
  background: var(--surface);
}
</style>

<style scoped>
/* `100%` of the locked html → body → #app chain, for the reason the sign-in
   page gives: a dvh taller than the body would hide the footer. */
.public-page {
  height: 100%;
  overflow-y: auto;
  display: flex;
  flex-direction: column;
  background: var(--surface);
  color: var(--text);
}

/* One measure for header, footer and every section of the pages. */
.public-bar {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-3) var(--space-6);
  width: min(100%, 1040px);
  margin: 0 auto;
  padding: 0 var(--space-6);
}

.public-header {
  position: sticky;
  top: 0;
  z-index: 1;
  padding: var(--space-3) 0;
  border-bottom: 1px solid var(--border);
  background: var(--surface);
}

.public-logo {
  display: flex;
  align-items: center;
  gap: var(--space-3);
  color: inherit;
  text-decoration: none;
}

.public-mark {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: var(--space-8);
  height: var(--space-8);
  border-radius: var(--radius-sm);
  background: var(--accent);
  color: var(--accent-fg);
  font-size: var(--text-md);
  font-weight: var(--weight-bold);
  letter-spacing: var(--tracking-tighter);
}

.public-wordmark {
  font-size: var(--text-md);
  font-weight: var(--weight-semibold);
  letter-spacing: var(--tracking-tight);
}

.public-nav {
  display: flex;
  align-items: center;
  gap: var(--space-5);
}

.public-link {
  color: var(--muted);
  font-size: var(--text-sm);
  text-decoration: none;
  transition: color var(--duration-fast) var(--ease);
}

.public-link:hover {
  color: var(--text);
}

.public-main {
  flex: 1 0 auto;
}

.public-footer {
  padding: var(--space-6) 0 var(--space-8);
  border-top: 1px solid var(--border);
  /* --muted, not --faint: --faint misses WCAG AA on --surface at this size. */
  color: var(--muted);
  font-size: var(--text-xs);
}

.public-footer-links {
  display: flex;
  flex-wrap: wrap;
  gap: var(--space-1) var(--space-4);
}

.public-footer .public-link {
  font-size: var(--text-xs);
}

@media (max-width: 640px) {
  .public-bar {
    padding: 0 var(--space-4);
  }

  .public-nav {
    gap: var(--space-4);
  }
}
</style>
