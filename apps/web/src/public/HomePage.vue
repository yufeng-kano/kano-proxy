<script setup lang="ts">
/**
 * The home page (docs/public-pages.md § Home page): what Kano Proxy is, what it
 * does today and how to start, all readable without signing in.
 */
import AppButton from "@/components/ui/AppButton.vue"
import { useAuth } from "@/composables/useAuth"
import { PROVIDER_BLURB_KEY, PROVIDER_NAME_KEY, useI18n } from "@/i18n"
import { PROVIDERS } from "@/types"
import PublicLayout from "./PublicLayout.vue"
import { homeCopy as copy, publicCopy } from "../i18n/copy"

const { t } = useI18n()
const { isAuthenticated } = useAuth()
</script>

<template>
  <PublicLayout>
    <section class="home-hero">
      <h1>{{ t("login.pitch.title") }}</h1>
      <p class="home-lede">{{ t("login.pitch.body") }}</p>
      <div class="home-actions">
        <AppButton variant="primary" to="/overview">{{ isAuthenticated ? publicCopy.openApp : copy.getStarted }}</AppButton>
        <!-- Plain anchor: /docs/ is the static docs site, outside the router. -->
        <a class="home-more" href="/docs/">{{ copy.readDocs }}</a>
      </div>
    </section>

    <section class="home-section" aria-labelledby="home-providers">
      <h2 id="home-providers">{{ copy.providersTitle }}</h2>
      <ul class="home-providers">
        <li v-for="p in PROVIDERS" :key="p.id">
          <span class="home-provider-name">{{ t(PROVIDER_NAME_KEY[p.id]) }}</span>
          <span class="home-muted">{{ t(PROVIDER_BLURB_KEY[p.id]) }}</span>
        </li>
      </ul>
      <p class="home-muted">{{ copy.providersMore }}</p>
    </section>

    <section class="home-section" aria-labelledby="home-features">
      <h2 id="home-features">{{ copy.featuresTitle }}</h2>
      <ul class="home-grid">
        <li v-for="feature in copy.features" :key="feature.title" class="home-feature">
          <h3>{{ feature.title }}</h3>
          <p class="home-muted">{{ feature.body }}</p>
          <a class="home-more" :href="feature.href">{{ feature.link }}</a>
        </li>
      </ul>
    </section>

    <section class="home-section" aria-labelledby="home-steps">
      <h2 id="home-steps">{{ copy.stepsTitle }}</h2>
      <ol class="home-grid home-steps">
        <li v-for="(step, i) in copy.steps" :key="step.title" class="home-step">
          <span class="home-step-number tabular" aria-hidden="true">{{ i + 1 }}</span>
          <h3>{{ step.title }}</h3>
          <p class="home-muted">{{ step.body }}</p>
        </li>
      </ol>
      <a class="home-more" href="/docs/guide/getting-started">{{ copy.stepsLink }}</a>
    </section>
  </PublicLayout>
</template>

<style scoped>
.home-hero,
.home-section {
  width: min(100%, 1040px);
  margin: 0 auto;
  padding: 0 var(--space-6);
}

.home-hero {
  padding-top: var(--space-12);
  padding-bottom: var(--space-12);
}

.home-hero h1 {
  max-width: 20ch;
  margin: 0 0 var(--space-4);
  font-size: var(--text-2xl);
  line-height: 1.18;
  font-weight: var(--weight-semibold);
  letter-spacing: var(--tracking-tighter);
  text-wrap: balance;
}

.home-lede {
  max-width: 56ch;
  margin: 0 0 var(--space-6);
  color: var(--text-secondary);
  font-size: var(--text-md);
  line-height: 1.6;
}

.home-actions {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: var(--space-3) var(--space-5);
}

.home-actions .home-more {
  margin-top: 0;
}

.home-section {
  padding-bottom: var(--space-12);
}

.home-section h2 {
  margin: 0 0 var(--space-4);
  padding-top: var(--space-8);
  border-top: 1px solid var(--border);
  font-size: var(--text-lg);
  font-weight: var(--weight-semibold);
  letter-spacing: var(--tracking-tight);
}

.home-section h3 {
  margin: 0 0 var(--space-1);
  font-size: var(--text-base);
  font-weight: var(--weight-semibold);
}

.home-muted {
  margin: 0;
  color: var(--muted);
  font-size: var(--text-sm);
  line-height: 1.6;
}

.home-providers {
  display: grid;
  grid-template-columns: repeat(4, minmax(0, 1fr));
  gap: var(--space-4);
  margin: 0 0 var(--space-4);
  padding: 0;
  list-style: none;
}

.home-providers li {
  display: grid;
  gap: var(--space-1);
}

.home-provider-name {
  font-size: var(--text-base);
  font-weight: var(--weight-medium);
}

.home-grid {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: var(--space-4);
  margin: 0;
  padding: 0;
  list-style: none;
}

.home-feature,
.home-step {
  display: flex;
  flex-direction: column;
  padding: var(--space-5);
  border: 1px solid var(--border);
  border-radius: var(--radius-lg);
}

.home-feature .home-muted {
  flex: 1;
}

.home-more {
  display: inline-block;
  margin-top: var(--space-3);
  color: var(--text);
  font-size: var(--text-sm);
  font-weight: var(--weight-medium);
}

/* The app's global reset drops underlines; links in running text need one to
   read as links without relying on colour. */
.home-more {
  text-decoration: underline;
  text-decoration-color: var(--border-strong);
  text-underline-offset: 3px;
}

.home-more:hover {
  text-decoration-color: currentColor;
}

.home-steps {
  margin-bottom: var(--space-2);
}

.home-step-number {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: var(--space-6);
  height: var(--space-6);
  margin-bottom: var(--space-3);
  border-radius: var(--radius-full);
  background: var(--surface-2);
  border: 1px solid var(--border);
  font-size: var(--text-xs);
  font-weight: var(--weight-semibold);
}

@media (max-width: 880px) {
  .home-grid {
    grid-template-columns: minmax(0, 1fr);
  }

  .home-providers {
    grid-template-columns: repeat(2, minmax(0, 1fr));
  }
}

@media (max-width: 640px) {
  .home-hero,
  .home-section {
    padding-left: var(--space-4);
    padding-right: var(--space-4);
  }

  .home-hero {
    padding-top: var(--space-8);
    padding-bottom: var(--space-8);
  }
}
</style>
