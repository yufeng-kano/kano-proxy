<script setup lang="ts">
/**
 * Nav glyphs, inlined.
 *
 * A 16px stroked set on a 16px grid, drawn to one spec (1.4 stroke, round
 * caps and joins) so they read as one family. Inline rather than an icon
 * dependency: a handful of glyphs does not justify a package, and a remote
 * sprite would be a render-blocking request for chrome that must paint
 * immediately.
 *
 * Always decorative — every nav item ships a text label beside it.
 */
defineProps<{
  name: "overview" | "logs" | "providers" | "models" | "groups" | "remote-control" | "access" | "docs" | "changelog" | "settings" | "account"
}>()
</script>

<template>
  <svg
    viewBox="0 0 16 16"
    fill="none"
    stroke="currentColor"
    stroke-width="1.4"
    stroke-linecap="round"
    stroke-linejoin="round"
    aria-hidden="true"
    focusable="false"
  >
    <!-- Settings: a gear, hub and eight short teeth -->
    <template v-if="name === 'settings'">
      <circle cx="8" cy="8" r="2.2" />
      <path d="M8 1.8v1.6M8 12.6v1.6M14.2 8h-1.6M3.4 8H1.8M12.4 3.6l-1.1 1.1M4.7 11.3l-1.1 1.1M12.4 12.4l-1.1-1.1M4.7 4.7L3.6 3.6" />
    </template>

    <!-- Account: head and shoulders -->
    <template v-else-if="name === 'account'">
      <circle cx="8" cy="5.5" r="2.5" />
      <path d="M3 13.5c.6-2.4 2.6-3.8 5-3.8s4.4 1.4 5 3.8" />
    </template>

    <!-- Overview: bar chart -->
    <template v-else-if="name === 'overview'">
      <path d="M2 13.5h12" />
      <path d="M4.25 13.5V8M8 13.5V3.5M11.75 13.5V6.25" />
    </template>

    <!-- Logs: a list of entries, each a marker beside its line -->
    <template v-else-if="name === 'logs'">
      <path d="M2.75 4h1.5M2.75 8h1.5M2.75 12h1.5" />
      <path d="M6.75 4h6.5M6.75 8h6.5M6.75 12h4" />
    </template>

    <!-- Providers: stacked layers -->
    <template v-else-if="name === 'providers'">
      <path d="M8 2L14 5.25 8 8.5 2 5.25 8 2Z" />
      <path d="M2 10.75L8 14l6-3.25" />
      <path d="M2 8L8 11.25 14 8" />
    </template>

    <!-- Models: node graph -->
    <template v-else-if="name === 'models'">
      <circle cx="4" cy="4" r="2" />
      <circle cx="12" cy="8" r="2" />
      <circle cx="4" cy="12" r="2" />
      <path d="M5.75 5L10.25 7M5.75 11L10.25 9" />
    </template>

    <!-- Groups: one name on the left fanning out to the models it stands for -->
    <template v-else-if="name === 'groups'">
      <rect x="1.25" y="5.75" width="4.5" height="4.5" rx="1.5" />
      <path d="M5.75 8H8" />
      <path d="M8 8V5.5A1.5 1.5 0 019.5 4H14" />
      <path d="M8 8h6" />
      <path d="M8 8v2.5A1.5 1.5 0 009.5 12H14" />
    </template>

    <!-- Remote Control: a screen with a wireless signal -->
    <template v-else-if="name === 'remote-control'">
      <rect x="1.5" y="2.25" width="13" height="8.5" rx="1.5" />
      <path d="M5.5 13.5h5M8 10.75v2.75" />
      <path d="M6.25 7.1a2.5 2.5 0 013.5 0M4.9 5.7a4.4 4.4 0 016.2 0" />
    </template>

    <!-- Access: a key, the credential the page is about -->
    <template v-else-if="name === 'access'">
      <circle cx="5.25" cy="10.75" r="2.75" />
      <path d="M7.25 8.75L13 3M11 5l1.5 1.5M9.5 6.5L11 8" />
    </template>

    <!-- Docs: open book -->
    <template v-else-if="name === 'docs'">
      <path d="M8 4.25C6.6 3.2 4.9 2.75 2.5 2.75v9.5c2.4 0 4.1.45 5.5 1.5 1.4-1.05 3.1-1.5 5.5-1.5v-9.5c-2.4 0-4.1.45-5.5 1.5Z" />
      <path d="M8 4.25v9.5" />
    </template>

    <!-- Changelog: document with lines -->
    <template v-else>
      <path d="M9 2H4.5A1.5 1.5 0 003 3.5v9A1.5 1.5 0 004.5 14h7a1.5 1.5 0 001.5-1.5V6L9 2Z" />
      <path d="M9 2v3.5A.5.5 0 009.5 6H13" />
      <path d="M5.75 9.25h4.5M5.75 11.5h3" />
    </template>
  </svg>
</template>
