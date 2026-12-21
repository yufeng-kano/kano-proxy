<script setup lang="ts">
/**
 * The authorize page a first-party app sends the browser to
 * (docs/app-connect.md § Flow). Bare and session-gated like the core's CLI
 * authorize view, and kept out of the restored last route: its URL means
 * nothing without the one-shot query. Every error state stays on this page;
 * only a request the server confirmed can leave it, through Approve or Cancel.
 */
import { onMounted, ref } from "vue"
import { useRoute } from "vue-router"
import AppButton from "@/components/ui/AppButton.vue"
import { useAuth } from "@/composables/useAuth"
import AppCard from "@/components/ui/AppCard.vue"
import Banner from "@/components/ui/Banner.vue"
import Spinner from "@/components/ui/Spinner.vue"
import { SITE } from "@/config/site"
import { connectCopy as copy } from "../i18n/copy"
import { approveConnect, cancelConnect, checkConnect, type ConnectCheck } from "../connect/client"

const route = useRoute()
const { user } = useAuth()

const check = ref<ConnectCheck | null>(null)
const busy = ref(false)
const error = ref<string | null>(null)

onMounted(async () => {
  check.value = await checkConnect(route.query)
})

async function approve() {
  if (check.value?.status !== "ready") return
  busy.value = true
  error.value = null
  try {
    await approveConnect(check.value.request)
    // Stay busy: the browser is leaving for the app.
  } catch {
    error.value = copy.approveFailed
    busy.value = false
  }
}

function cancel() {
  if (check.value?.status !== "ready") return
  busy.value = true
  cancelConnect(check.value.request)
}
</script>

<template>
  <div class="page">
    <AppCard class="panel">
      <div class="brand">
        <span class="brand-mark" aria-hidden="true">k</span>
        <span class="brand-name">{{ SITE.name }}</span>
      </div>

      <h1 class="title">{{ copy.title }}</h1>

      <Banner v-if="error" tone="error">
        {{ error }}
        <template #actions>
          <AppButton size="sm" variant="ghost" @click="error = null">{{ copy.dismiss }}</AppButton>
        </template>
      </Banner>

      <div v-if="!check" class="state" role="status">
        <Spinner />
        <span class="sr-only">{{ copy.checking }}</span>
      </div>

      <div v-else-if="check.status === 'ready'" class="state">
        <p class="question">{{ copy.question(check.app.name) }}</p>
        <p v-if="user" class="account">{{ copy.signedInAs(user.name ? `${user.name} (${user.email})` : user.email) }}</p>
        <p class="hint">{{ copy.hint(check.app.name) }}</p>
        <div class="actions">
          <AppButton variant="ghost" :disabled="busy" @click="cancel">{{ copy.cancel }}</AppButton>
          <AppButton variant="primary" :loading="busy" @click="approve">{{ copy.approve }}</AppButton>
        </div>
      </div>

      <div v-else class="state">
        <p class="question">{{ copy[check.status] }}</p>
        <AppButton variant="ghost" to="/overview">{{ copy.openDashboard }}</AppButton>
      </div>
    </AppCard>
  </div>
</template>

<style scoped>
/* The bare surface, as on the core's CLI authorize view: no shell, one
   centered card on a full-height ground. */
.page {
  display: grid;
  place-items: center;
  min-height: 100dvh;
  padding: var(--space-4);
  background: var(--bg);
}

.panel {
  width: 100%;
  max-width: 440px;
}

.brand {
  display: flex;
  align-items: center;
  gap: var(--space-2);
  margin-bottom: var(--space-5);
  font-weight: var(--weight-semibold);
  letter-spacing: var(--tracking-tight);
}

.brand-mark {
  display: inline-grid;
  place-items: center;
  width: 24px;
  height: 24px;
  border-radius: var(--radius-sm);
  background: var(--accent);
  color: var(--accent-fg);
  font-size: var(--text-xs);
  font-weight: var(--weight-bold);
}

.brand-name {
  font-size: var(--text-sm);
}

.title {
  margin: 0 0 var(--space-4);
  font-size: var(--text-lg);
  font-weight: var(--weight-semibold);
  letter-spacing: var(--tracking-tight);
}

.state {
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: var(--space-4);
}

.question {
  margin: 0;
  font-size: var(--text-md);
  font-weight: var(--weight-medium);
}

.account {
  margin: 0;
  font-size: var(--text-sm);
}

.hint {
  margin: 0;
  color: var(--muted);
  font-size: var(--text-xs);
}

.actions {
  display: flex;
  gap: var(--space-2);
}
</style>
