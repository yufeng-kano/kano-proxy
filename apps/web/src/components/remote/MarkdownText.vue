<script setup lang="ts">
/**
 * One piece of transcript Markdown (docs/remote-control.md § Web UI). Its own
 * component so the parse is cached per text: a new line or a keystroke in the
 * composer re-renders the page, never the whole transcript's Markdown.
 */
import { computed } from "vue"
import { renderMarkdown } from "@/services/remoteControl"

const props = defineProps<{ text: string }>()

/** Escaped before any tag is added, so it is safe for `v-html`. */
const html = computed(() => renderMarkdown(props.text))
</script>

<template>
  <div class="markdown" v-html="html" />
</template>

<style scoped>
.markdown {
  min-width: 0;
  overflow-wrap: anywhere;
}

.markdown :deep(*) {
  margin-block: 0;
}

.markdown :deep(* + *) {
  margin-top: var(--space-3);
}

.markdown :deep(:is(strong, code, a, br, li, thead, tbody, tr, th, td)) {
  margin-top: 0;
}

.markdown :deep(h3),
.markdown :deep(h4) {
  font-weight: var(--weight-semibold);
  line-height: 1.4;
}

.markdown :deep(h3) {
  font-size: var(--text-md);
}

.markdown :deep(h4) {
  font-size: inherit;
}

.markdown :deep(* + h3),
.markdown :deep(* + h4) {
  margin-top: var(--space-5);
}

.markdown :deep(strong) {
  font-weight: var(--weight-semibold);
}

.markdown :deep(a) {
  text-decoration: underline;
  text-decoration-color: var(--faint);
  text-underline-offset: 3px;
}

.markdown :deep(a:hover) {
  text-decoration-color: currentcolor;
}

.markdown :deep(ul),
.markdown :deep(ol) {
  padding-left: var(--space-6);
}

.markdown :deep(li + li),
.markdown :deep(li > :is(ul, ol)) {
  margin-top: var(--space-1);
}

.markdown :deep(li::marker) {
  color: var(--muted);
}

.markdown :deep(code) {
  padding: 1px var(--space-1);
  border-radius: var(--radius-xs);
  background: var(--code-bg);
  font-family: var(--mono);
  font-size: 0.9em;
}

.markdown :deep(pre) {
  padding: var(--space-3) var(--space-4);
  overflow-x: auto;
  border-radius: var(--radius);
  background: var(--code-bg);
  font-size: var(--text-sm);
  line-height: 1.55;
  overflow-wrap: normal;
}

.markdown :deep(pre code) {
  padding: 0;
  background: transparent;
  font-size: inherit;
}

.markdown :deep(blockquote) {
  margin-inline: 0;
  padding-left: var(--space-4);
  border-left: 2px solid var(--border-strong);
  color: var(--text-secondary);
}

.markdown :deep(hr) {
  height: 1px;
  border: 0;
  background: var(--border);
}

.markdown :deep(.table-scroll) {
  overflow-x: auto;
}

.markdown :deep(table) {
  width: 100%;
  border-collapse: collapse;
  overflow-wrap: normal;
}

.markdown :deep(th),
.markdown :deep(td) {
  padding: var(--space-2) var(--space-4) var(--space-2) 0;
  border-bottom: 1px solid var(--border);
  text-align: left;
  vertical-align: top;
}

.markdown :deep(th) {
  font-weight: var(--weight-semibold);
}

.markdown :deep(tbody tr:last-child td) {
  border-bottom: 0;
}
</style>
