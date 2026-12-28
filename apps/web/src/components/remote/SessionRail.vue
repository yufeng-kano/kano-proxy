<script setup lang="ts">
/** The live Remote Control sessions, searchable by title and folder. */
import { computed, ref } from "vue"
import RemoteIcon from "@/components/remote/RemoteIcon.vue"
import SessionStatus from "@/components/remote/SessionStatus.vue"
import EmptyState from "@/components/ui/EmptyState.vue"
import PageHeader from "@/components/ui/PageHeader.vue"
import { useI18n } from "@/i18n"
import type { RemoteSession } from "@/types"

const props = defineProps<{ sessions: RemoteSession[]; selectedId: string | null; loading: boolean }>()
const emit = defineEmits<{ refresh: []; pick: [string] }>()

const { t, format } = useI18n()

const search = ref("")
const listEl = ref<HTMLElement | null>(null)

const visibleSessions = computed(() => {
  const query = search.value.trim().toLowerCase()
  return props.sessions.filter((item) => `${item.title}\n${item.cwd}`.toLowerCase().includes(query))
})

defineExpose({
  focusCurrent: () => listEl.value?.querySelector<HTMLElement>("[aria-current]")?.focus(),
})
</script>

<template>
  <aside :aria-label="t('remote.sessions')">
    <PageHeader :title="t('nav.remoteControl')" :refreshing="loading" @refresh="emit('refresh')" />
    <label v-if="sessions.length > 0" class="search">
      <RemoteIcon><circle cx="7" cy="7" r="4.5" /><path d="M10.5 10.5L14 14" /></RemoteIcon>
      <input v-model="search" type="search" :placeholder="t('remote.search')" :aria-label="t('remote.search')" />
    </label>
    <EmptyState v-if="!loading && visibleSessions.length === 0" :title="sessions.length ? t('remote.noMatch') : t('remote.empty')" compact />
    <ul ref="listEl" class="session-list">
      <li v-for="session in visibleSessions" :key="session.id">
        <button
          type="button"
          class="session"
          :aria-current="session.id === selectedId ? 'true' : undefined"
          :title="session.cwd"
          @click="emit('pick', session.id)"
        >
          <span class="session-row">
            <span class="session-title">{{ session.title }}</span>
            <SessionStatus :status="session.status" />
          </span>
          <span class="session-time">{{ format.timestamp(new Date(session.updated_at).toISOString()) }}</span>
        </button>
      </li>
    </ul>
  </aside>
</template>

<style scoped>
aside {
  display: flex;
  flex-direction: column;
  min-width: 0;
  min-height: 0;
  border-right: 1px solid var(--border);
  background: var(--surface-2);
}

/* The shared header, seated in the rail: no wash, no rule, no gutter to cancel. */
aside > .page-header {
  position: static;
  margin: 0;
  padding: var(--space-3) var(--space-4) 0;
  border-bottom: 0;
  background: transparent;
  backdrop-filter: none;
  -webkit-backdrop-filter: none;
}

.search {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  height: 34px;
  margin: 0 var(--space-2) var(--space-2);
  padding: 0 var(--space-2);
  border-radius: var(--radius-control);
  color: var(--muted);
}

.search:hover,
.search:focus-within {
  background: var(--hover);
}

.search:focus-within {
  outline: 2px solid var(--ring-border);
}

.search input {
  flex: 1;
  min-width: 0;
  padding: 0;
  border: 0;
  background: transparent;
  color: var(--text);
  font-size: var(--text-sm);
  outline: none;
  appearance: none;
}

.search input::placeholder {
  color: var(--faint);
  opacity: 1;
}

.session-list {
  display: flex;
  flex-direction: column;
  gap: 2px;
  flex: 1;
  min-height: 0;
  margin: 0;
  padding: 0 var(--space-2) calc(var(--space-2) + env(safe-area-inset-bottom, 0px));
  overflow-y: auto;
  overscroll-behavior: contain;
  list-style: none;
}

.session {
  display: block;
  width: 100%;
  padding: 6px var(--space-2);
  border: 0;
  border-radius: var(--radius-control);
  background: transparent;
  color: var(--text-secondary);
  text-align: left;
  cursor: pointer;
  transition: background var(--duration-fast) var(--ease);
}

.session:hover {
  background: color-mix(in srgb, var(--hover) 60%, transparent);
}

.session[aria-current] {
  background: var(--hover);
  color: var(--text);
}

.session-row {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-2);
}

.session-title {
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: var(--text-sm);
}

.session[aria-current] .session-title {
  font-weight: var(--weight-medium);
}

.session-time {
  color: var(--muted);
  font-size: var(--text-xs);
  font-variant-numeric: tabular-nums;
}

@media (max-width: 860px) {
  aside {
    border-right: 0;
  }
}

@media (pointer: coarse) {
  .search {
    height: 40px;
  }

  /* 16px so iOS Safari does not zoom the page on focus. */
  .search input {
    font-size: var(--text-md);
  }
}
</style>
