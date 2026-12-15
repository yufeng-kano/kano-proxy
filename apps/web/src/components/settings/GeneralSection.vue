<script setup lang="ts">
/** Settings › General (docs/admin-ui.md § Settings dialog). */
import { computed } from "vue"
import { useI18n } from "@/i18n"
import { paceSettings, setPace, type PaceDays } from "@/services/pace"
import { resetPrefs } from "@/services/prefs"
import { setTheme, themeChoice, type ThemeChoice } from "@/services/theme"
import AppButton from "@/components/ui/AppButton.vue"
import Segmented from "@/components/ui/Segmented.vue"
import SettingsGroup from "./SettingsGroup.vue"
import SettingsRow from "./SettingsRow.vue"

const { t } = useI18n()

const themeOptions = computed(() => [
  { value: "system", label: t("settings.theme.system") },
  { value: "light", label: t("settings.theme.light") },
  { value: "dark", label: t("settings.theme.dark") },
])

const paceDayOptions = computed(() => [
  { value: "all", label: t("settings.pace.days.all") },
  { value: "weekdays", label: t("settings.pace.days.weekdays") },
])

// Each window's own reset time, then whole hours on a 24-hour clock, the same in every locale.
const dayStartOptions = computed(() => [
  { value: "reset", label: t("settings.pace.dayStart.reset") },
  ...Array.from({ length: 24 }, (_, hour) => ({ value: String(hour), label: `${String(hour).padStart(2, "0")}:00` })),
])

// A `<select>` speaks strings; the setting keeps an hour as a number.
function onDayStart(value: string) {
  setPace({ dayStart: value === "reset" ? "reset" : Number(value) })
}

/**
 * Every page read its preferences when it mounted, so forgetting them only
 * shows after a reload. The URL keeps `?settings=general`, so the dialog
 * comes back open where the button was.
 */
function onReset() {
  resetPrefs()
  window.location.reload()
}
</script>

<template>
  <SettingsGroup :heading="t('settings.appearance')">
    <SettingsRow :label="t('settings.theme')">
      <Segmented
        :model-value="themeChoice"
        :options="themeOptions"
        :label="t('settings.theme')"
        size="sm"
        @update:model-value="setTheme($event as ThemeChoice)"
      />
    </SettingsRow>
  </SettingsGroup>

  <SettingsGroup :heading="t('settings.pace')">
    <SettingsRow :label="t('settings.pace.show')">
      <input
        type="checkbox"
        class="check"
        :checked="paceSettings.show"
        :aria-label="t('settings.pace.show')"
        @change="setPace({ show: ($event.target as HTMLInputElement).checked })"
      />
    </SettingsRow>
    <SettingsRow :label="t('settings.pace.days')">
      <Segmented
        :model-value="paceSettings.days"
        :options="paceDayOptions"
        :label="t('settings.pace.days')"
        size="sm"
        @update:model-value="setPace({ days: $event as PaceDays })"
      />
    </SettingsRow>
    <SettingsRow :label="t('settings.pace.dayStart')">
      <select
        class="select"
        :value="String(paceSettings.dayStart)"
        :aria-label="t('settings.pace.dayStart')"
        @change="onDayStart(($event.target as HTMLSelectElement).value)"
      >
        <option v-for="option in dayStartOptions" :key="option.value" :value="option.value">{{ option.label }}</option>
      </select>
    </SettingsRow>
  </SettingsGroup>

  <SettingsGroup :heading="t('settings.thisBrowser')">
    <SettingsRow :label="t('settings.resetViews')">
      <AppButton size="sm" @click="onReset">{{ t("settings.reset") }}</AppButton>
    </SettingsRow>
  </SettingsGroup>
</template>

<style scoped>
.check {
  width: 16px;
  height: 16px;
  margin: 0;
  accent-color: var(--accent);
}
</style>
