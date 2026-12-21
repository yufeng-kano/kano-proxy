<script setup lang="ts">
/**
 * Terms of Service and Privacy Notice (docs/public-pages.md § Legal pages). The
 * copy is data in i18n/legal.ts; this page only lays it out.
 */
import { computed } from "vue"
import { SITE } from "@/config/site"
import { OPERATOR } from "@/config/operator"
import PublicLayout from "./PublicLayout.vue"
import { publicCopy } from "../i18n/copy"
import { legalDocs, type Inline, type LegalPageId } from "../i18n/legal"

const props = defineProps<{ page: LegalPageId }>()
const doc = computed(() => legalDocs(OPERATOR, SITE.contactEmail)[props.page])

/** The app's own pages go through the router; /docs/, mail and other sites are plain links. */
function routed(part: Exclude<Inline, string>) {
  return part.href.startsWith("/") && !part.href.startsWith("/docs/")
}
</script>

<template>
  <!-- Keyed by page: the two share this component, so moving between them
       would otherwise keep the frame's scroll position. -->
  <PublicLayout :key="page">
    <article class="legal">
      <h1>{{ doc.title }}</h1>
      <p class="legal-updated">{{ publicCopy.lastUpdated(doc.updated) }}</p>

      <section v-for="section in doc.sections" :key="section.heading">
        <h2>{{ section.heading }}</h2>
        <p v-for="(paragraph, i) in section.paragraphs" :key="i">
          <template v-for="(part, j) in paragraph" :key="j">
            <template v-if="typeof part === 'string'">{{ part }}</template>
            <RouterLink v-else-if="routed(part)" :to="part.href">{{ part.text }}</RouterLink>
            <a v-else :href="part.href">{{ part.text }}</a>
          </template>
        </p>
        <ul v-if="section.items">
          <li v-for="(item, i) in section.items" :key="i">
            <template v-for="(part, j) in item" :key="j">
              <template v-if="typeof part === 'string'">{{ part }}</template>
              <RouterLink v-else-if="routed(part)" :to="part.href">{{ part.text }}</RouterLink>
              <a v-else :href="part.href">{{ part.text }}</a>
            </template>
          </li>
        </ul>
      </section>
    </article>
  </PublicLayout>
</template>

<style scoped>
.legal {
  width: min(100%, 720px);
  margin: 0 auto;
  padding: var(--space-10) var(--space-6) var(--space-12);
  color: var(--text-secondary);
  font-size: var(--text-base);
  line-height: 1.7;
}

.legal h1 {
  margin: 0 0 var(--space-1);
  color: var(--text);
  font-size: var(--text-xl);
  font-weight: var(--weight-semibold);
  letter-spacing: var(--tracking-tighter);
}

.legal-updated {
  margin: 0 0 var(--space-8);
  color: var(--muted);
  font-size: var(--text-sm);
}

.legal h2 {
  margin: var(--space-8) 0 var(--space-2);
  color: var(--text);
  font-size: var(--text-md);
  font-weight: var(--weight-semibold);
  letter-spacing: var(--tracking-tight);
}

.legal p {
  margin: 0 0 var(--space-3);
}

.legal ul {
  margin: 0 0 var(--space-3);
  padding-left: var(--space-5);
}

.legal li {
  margin-bottom: var(--space-2);
}

/* The app's global reset drops underlines; a link in running text needs one. */
.legal a {
  color: var(--text);
  overflow-wrap: anywhere;
  text-decoration: underline;
  text-decoration-color: var(--border-strong);
  text-underline-offset: 3px;
}

.legal a:hover {
  text-decoration-color: currentColor;
}

@media (max-width: 640px) {
  .legal {
    padding: var(--space-8) var(--space-4) var(--space-10);
  }
}
</style>
