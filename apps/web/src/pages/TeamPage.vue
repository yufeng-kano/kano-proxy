<script setup lang="ts">
/**
 * Team (docs/teams.md Web): one team per user, so the page is one of three
 * states -- no team, the owner's view, or a member's. Without a team the page
 * is the invitations waiting for this account, with creating one as the
 * header's small action. With a team, the sections are header tabs (Pool,
 * Members, and Usage for the owner) kept in `?tab=`, each owning the header's
 * one action; Refresh and delete (or leave) hang from the page title. Every
 * option is set in a dialog. Cache-first like the core pages: cached state
 * paints immediately and only the Refresh the user pressed reports progress.
 */
import { computed, onMounted, ref, watch } from "vue"
import { useRoute, useRouter } from "vue-router"
import AppButton from "@/components/ui/AppButton.vue"
import PageHeader from "@/components/ui/PageHeader.vue"
import { useAuth } from "@/composables/useAuth"
import { useConfirm } from "@/composables/useConfirm"
import ActionIcon from "@/components/ui/ActionIcon.vue"
import AppCard from "@/components/ui/AppCard.vue"
import Banner from "@/components/ui/Banner.vue"
import EmptyState from "@/components/ui/EmptyState.vue"
import FormField from "@/components/ui/FormField.vue"
import Modal from "@/components/ui/Modal.vue"
import SectionNav, { type SectionItem } from "@/components/ui/SectionNav.vue"
import Segmented from "@/components/ui/Segmented.vue"
import TextInput from "@/components/ui/TextInput.vue"
import { PROVIDER_NAME_KEY, useI18n } from "@/i18n"
import type { ProviderId } from "@/types"
import { teamCopy as copy } from "../i18n/copy"
import type { MenuItem } from "@/components/ui/ActionMenu.vue"
import CapDialog from "../teams/CapDialog.vue"
import InviteDialog from "../teams/InviteDialog.vue"
import MemberLimitsDialog from "../teams/MemberLimitsDialog.vue"
import MemberSharesDialog from "../teams/MemberSharesDialog.vue"
import MembersTable from "../teams/MembersTable.vue"
import ShareDialog from "../teams/ShareDialog.vue"
import SharedTab from "../teams/SharedTab.vue"
import UsageTab from "../teams/UsageTab.vue"
import WhoUsedDialog from "../teams/WhoUsedDialog.vue"
import { USAGE_RANGES, canRemove, dropsWords, personLabel, poolRows, type UsageRange } from "../teams/shares"
import { type ScopeNames } from "../teams/summary"
import { useGeneration } from "../teams/generation"
import { useTeam } from "../teams/state"
import {
  acceptInvitation,
  createTeam as createTeamRequest,
  declineInvitation,
  deleteTeam as deleteTeamRequest,
  removeMember,
  removeShare,
  revokeInvite,
  type TeamInvitation,
  type TeamInvite,
  type TeamMember,
  type ShareAccess,
  type TeamShare,
} from "../teams/client"

const { user } = useAuth()
const { t } = useI18n()
const confirm = useConfirm()
const route = useRoute()
const router = useRouter()
const { data, loading, error, switching, switchFailures, accessing, accessFailures, load, setSharing, setAccess } = useTeam()
/** Nothing this page started for one account may write into the next one's view. */
const { bump, capture } = useGeneration()

const team = computed(() => data.value?.team ?? null)
const members = computed(() => data.value?.members ?? [])
const shares = computed(() => data.value?.shares ?? [])
/** No-team view: what this account has been invited to. */
const invitations = computed(() => data.value?.invitations ?? [])
/** The server lists only unclaimed invitations; an expired one can no longer be used, so only the live ones show. */
const pendingInvites = computed(() => (data.value?.invites ?? []).filter(invite => invite.expiresAt > Date.now()))
const myLimits = computed(() => data.value?.limits ?? [])
const isOwner = computed(() => team.value?.role === "owner")
const isFirstLoad = computed(() => loading.value && !data.value)
const myId = computed(() => user.value?.id ?? null)

/* --- Tabs ----------------------------------------------------------------- */

/** `shared` is the Pool tab: the bare page, and what an old `?tab=shared` link still lands on. */
type Tab = "shared" | "members" | "usage"
const tabs = computed<Tab[]>(() => (isOwner.value ? ["shared", "members", "usage"] : ["shared", "members"]))
/** The query names the tab; anything else, or Usage for a member, is Shared. */
const activeTab = computed<Tab>(() => {
  const asked = route.query.tab
  return typeof asked === "string" && (tabs.value as string[]).includes(asked) ? (asked as Tab) : "shared"
})
const navItems = computed<SectionItem[]>(() =>
  tabs.value.map(id => ({
    id,
    label: copy.tabs[id]!,
    count: id === "shared" ? poolRows(shares.value, myLimits.value).length : id === "members" ? members.value.length : null,
  })),
)
function onSelectTab(id: string) {
  const query = { ...route.query }
  if (id === "shared") delete query.tab
  else query.tab = id
  void router.replace({ query })
}

const range = ref<UsageRange>("week")
const rangeModel = computed<string | number>({ get: () => range.value, set: value => { range.value = value as UsageRange } })
const rangeOptions = USAGE_RANGES.map(value => ({ value, label: copy.range[value]! }))

const actionError = ref("")
/** Which control is mid-request, so only the pressed button reports progress. */
const busy = ref("")
const refreshing = ref(false)

const creating = ref(false)
const newTeamName = ref("")

const inviting = ref(false)
const sharing = ref(false)
const limitsFor = ref<TeamMember | null>(null)
/** The owner's Member shares dialog: whose shares it lists. */
const sharesOfMember = ref<TeamMember | null>(null)
const capFor = ref<TeamShare | null>(null)
const whoUsedFor = ref<TeamShare | null>(null)

const dateFormat = new Intl.DateTimeFormat("en-US", { dateStyle: "medium" })

const shareByAccount = computed(() => new Map(shares.value.map(share => [share.accountId, share])))

const names = computed<ScopeNames>(() => ({
  provider: provider => (Object.hasOwn(PROVIDER_NAME_KEY, provider) ? t(PROVIDER_NAME_KEY[provider as ProviderId]) : provider),
  account: accountId => shareByAccount.value.get(accountId)?.label ?? accountId,
  pool: sharer => (sharer === myId.value ? copy.yours : copy.whose(personLabel(sharer, members.value))),
}))

/** `run` is handed the freshness check so it can drop its own post-await writes. */
async function act(key: string, run: (fresh: () => boolean) => Promise<void>) {
  const fresh = capture()
  busy.value = key
  actionError.value = ""
  try {
    await run(fresh)
  } catch (e) {
    if (fresh()) actionError.value = e instanceof Error ? e.message : copy.actionFailed
  } finally {
    if (fresh()) busy.value = ""
  }
}

/** The team's own items in the header's title menu, after the shared Refresh. */
const teamMenuItems = computed<MenuItem[]>(() =>
  !team.value
    ? []
    : isOwner.value
      ? [{ key: "delete", label: copy.deleteTeam, tone: "danger" }]
      : [{ key: "leave", label: copy.leave, tone: "danger" }],
)
const teamBusy = computed(() => refreshing.value || busy.value === "delete-team" || busy.value === "leave")

function onTeamAction(key: string) {
  if (key === "delete") void onDeleteTeam()
  else if (key === "leave") void onLeave()
}

const usageTab = ref<InstanceType<typeof UsageTab> | null>(null)

async function onRefresh() {
  const fresh = capture()
  refreshing.value = true
  try {
    await load(true)
    if (fresh()) usageTab.value?.load()
  } finally {
    if (fresh()) refreshing.value = false
  }
}

/* Every mutation answers with only the part it changed, so the whole team is
   re-read afterwards and the cache never holds a patched half state. */

function onCreateTeam() {
  const name = newTeamName.value.trim()
  if (!name || busy.value === "create") return
  void act("create", async fresh => {
    await createTeamRequest(name)
    if (!fresh()) return
    newTeamName.value = ""
    creating.value = false
    await load(true)
  })
}

const onAcceptInvitation = (invitation: TeamInvitation) => void act(`accept:${invitation.id}`, async fresh => {
  await acceptInvitation(invitation.id)
  if (fresh()) await load(true)
})

const onDeclineInvitation = (invitation: TeamInvitation) => void act(`decline:${invitation.id}`, async fresh => {
  await declineInvitation(invitation.id)
  if (fresh()) await load(true)
})

async function onDeleteTeam() {
  const confirmed = await confirm({
    title: copy.deleteTitle,
    message: copy.deleteConfirm,
    confirmLabel: copy.deleteAction,
  })
  if (!confirmed) return
  void act("delete-team", async fresh => {
    await deleteTeamRequest()
    if (fresh()) await load(true)
  })
}

async function onLeave() {
  if (!myId.value) return
  const userId = myId.value
  const confirmed = await confirm({
    title: copy.leaveTitle,
    message: copy.leaveConfirm,
    confirmLabel: copy.leaveAction,
  })
  if (!confirmed) return
  void act("leave", async fresh => {
    await removeMember(userId)
    if (fresh()) await load(true)
  })
}

async function onRemoveMember(member: TeamMember) {
  const confirmed = await confirm({
    title: copy.removeMemberTitle(member.name || member.email),
    message: copy.removeMemberConfirm,
    confirmLabel: copy.remove,
  })
  if (!confirmed) return
  void act(`member:${member.userId}`, async fresh => {
    await removeMember(member.userId)
    if (fresh()) await load(true)
  })
}

async function onRevokeInvite(invite: TeamInvite) {
  const confirmed = await confirm({
    title: copy.revokeInviteTitle(invite.email),
    message: copy.revokeInviteConfirm,
    confirmLabel: copy.revoke,
  })
  if (!confirmed) return
  void act(`invite:${invite.id}`, async fresh => {
    await revokeInvite(invite.id)
    if (fresh()) await load(true)
  })
}

/** The sharer removes their own, the owner anyone's. The confirmation states only what goes with it. */
async function onRemoveShare(share: TeamShare) {
  if (!canRemove(share, isOwner.value)) return
  const confirmed = await confirm({
    title: copy.removeShareTitle(share.label),
    message: copy.leavesNow(dropsWords(share)),
    confirmLabel: copy.remove,
  })
  if (!confirmed) return
  void act(`share:${share.accountId}`, async fresh => {
    await removeShare(share.accountId)
    if (fresh()) await load(true)
  })
}

/**
 * The sharing switch writes outside `act`: each row's write is its own and
 * leaves the page's other actions usable. Only a share removed meanwhile
 * reaches the banner, since its row is gone on the next read.
 */
async function onSwitch(share: TeamShare, on: boolean) {
  const fresh = capture()
  const gone = await setSharing(share.accountId, share.label, on)
  if (gone && fresh()) actionError.value = gone
}

/** The sharer's Restricted / Public control: the switch's write rules, its own in-flight state. */
async function onAccess(share: TeamShare, access: ShareAccess) {
  const fresh = capture()
  const gone = await setAccess(share.accountId, share.label, access)
  if (gone && fresh()) actionError.value = gone
}

/*
 * The editors save full lists, so what they open on becomes what the PUT
 * writes: the cache may paint the page, but only a fresh read may seed an
 * editor. The dialog opens after that read answered, for this account.
 */

function onOpenLimits(member: TeamMember) {
  void act(`limits:${member.userId}`, async fresh => {
    await load(true)
    if (!fresh() || error.value) return
    // The read replaced every member object; the dialog takes the server's.
    limitsFor.value = members.value.find(row => row.userId === member.userId) ?? null
  })
}

function onOpenShares() {
  void act("shares", async fresh => {
    await load(true)
    if (fresh() && !error.value) sharing.value = true
  })
}

function onOpenCap(share: TeamShare) {
  void act(`cap:${share.accountId}`, async fresh => {
    await load(true)
    if (!fresh() || error.value) return
    const current = shareByAccount.value.get(share.accountId)
    // Only the sharer writes caps; a share withdrawn meanwhile has none to edit.
    capFor.value = current?.mine ? current : null
  })
}

/**
 * Members tab, Edit, Shares: the viewer's own row opens the Share dialog; the
 * owner on someone else's row gets that member's shares to take out. The
 * Member shares dialog only lists and removes, each removal confirmed and
 * re-read, so it can open on the page's current state.
 */
function onMemberShares(member: TeamMember) {
  if (member.userId === myId.value) onOpenShares()
  else if (isOwner.value) sharesOfMember.value = member
}

/** A limit needs a share to point at: the picker hands the owner over here. */
function onShareFromLimits() {
  limitsFor.value = null
  onOpenShares()
}

/** A dialog that wrote something re-reads the team behind itself. */
function onSaved() {
  void load(true)
}

onMounted(() => { void load() })
watch(myId, () => {
  // Synchronous so the generation moves the instant the account does, before
  // any other watcher on the same change can start a read for the new user.
  // Every in-flight continuation is now stale, so the flags they would have
  // cleared are cleared here too.
  bump()
  // The identity watcher in main.ts already reset the team state; the reads,
  // dialogs and typed input this page owns are reset here.
  inviting.value = false
  sharing.value = false
  limitsFor.value = null
  sharesOfMember.value = null
  capFor.value = null
  whoUsedFor.value = null
  creating.value = false
  newTeamName.value = ""
  actionError.value = ""
  busy.value = ""
  refreshing.value = false
}, { flush: "sync" })
</script>

<template>
  <div class="page">
    <PageHeader
      :title="team?.name || copy.title"
      :menu="teamMenuItems"
      :refreshing="teamBusy"
      @refresh="onRefresh"
      @select="onTeamAction"
    >
      <template #actions>
        <template v-if="!team">
          <AppButton @click="creating = true">
            <template #icon><ActionIcon name="plus" /></template>
            {{ copy.newTeam }}
          </AppButton>
        </template>
        <!-- Each tab owns the header's one action. -->
        <AppButton v-else-if="activeTab === 'shared'" :loading="busy === 'shares'" @click="onOpenShares">
          <template #icon><ActionIcon name="plus" /></template>
          {{ copy.share }}
        </AppButton>
        <AppButton v-else-if="activeTab === 'members' && isOwner" @click="inviting = true">
          <template #icon><ActionIcon name="plus" /></template>
          {{ copy.inviteAction }}
        </AppButton>
        <Segmented v-else-if="activeTab === 'usage'" v-model="rangeModel" :options="rangeOptions" :label="copy.rangeLabel" />
      </template>
      <template v-if="team" #nav>
        <SectionNav :items="navItems" :active="activeTab" :label="copy.sections" @select="onSelectTab" />
      </template>
    </PageHeader>

    <Banner v-if="error || actionError" tone="error" class="page-alert">
      {{ actionError || error }}
      <template #actions>
        <AppButton v-if="error" size="sm" variant="ghost" :loading="refreshing" @click="onRefresh">{{ copy.retry }}</AppButton>
        <AppButton v-else size="sm" variant="ghost" @click="actionError = ''">{{ copy.dismiss }}</AppButton>
      </template>
    </Banner>

    <div v-if="isFirstLoad" class="panel">
      <span class="sr-only" role="status">{{ copy.loading }}</span>
      <div class="skeletons" aria-hidden="true">
        <span v-for="i in 4" :key="i" class="skeleton" />
      </div>
    </div>

    <!-- No team: the invitations waiting to be claimed. -->
    <div v-else-if="!team" class="panel">
      <AppCard v-if="invitations.length" :title="copy.invitations" flush>
        <ul class="invitations">
          <li v-for="invitation in invitations" :key="invitation.id" class="invitation">
            <div class="invitation-main">
              <p class="invitation-team">{{ invitation.teamName }}</p>
              <p class="invitation-from">{{ copy.invitedBy(invitation.ownerLabel) }} · {{ dateFormat.format(invitation.createdAt) }}</p>
            </div>
            <div class="invitation-actions">
              <AppButton
                variant="primary"
                size="sm"
                :label="copy.acceptInvitation(invitation.teamName)"
                :loading="busy === `accept:${invitation.id}`"
                @click="onAcceptInvitation(invitation)"
              >{{ copy.accept }}</AppButton>
              <AppButton
                size="sm"
                variant="ghost"
                :label="copy.declineInvitation(invitation.teamName)"
                :loading="busy === `decline:${invitation.id}`"
                @click="onDeclineInvitation(invitation)"
              >{{ copy.decline }}</AppButton>
            </div>
          </li>
        </ul>
      </AppCard>
      <EmptyState v-else :title="copy.noInvitationsTitle" />
    </div>

    <div v-else :id="`panel-${activeTab}`" class="panel" role="tabpanel" :aria-label="copy.tabs[activeTab]">
      <SharedTab
        v-if="activeTab === 'shared'"
        :team-name="team.name"
        :shares="shares"
        :members="members"
        :limits="myLimits"
        :is-owner="isOwner"
        :names="names"
        :busy="busy"
        :switching="switching"
        :switch-failures="switchFailures"
        :accessing="accessing"
        :access-failures="accessFailures"
        @share="onOpenShares"
        @cap="onOpenCap"
        @who-used="whoUsedFor = $event"
        @remove="onRemoveShare"
        @switch="onSwitch"
        @access="onAccess"
      />
      <MembersTable
        v-else-if="activeTab === 'members'"
        class="fill"
        :members="members"
        :invites="pendingInvites"
        :shares="shares"
        :is-owner="isOwner"
        :names="names"
        :my-id="myId"
        :busy="busy"
        @limits="onOpenLimits"
        @shares="onMemberShares"
        @remove="onRemoveMember"
        @revoke="onRevokeInvite"
      />
      <UsageTab
        v-else
        :key="myId ?? ''"
        ref="usageTab"
        :capture="capture"
        :range="range"
        :shares="shares"
        :members="members"
        :my-id="myId"
        :names="names"
        @who-used="whoUsedFor = $event"
      />
    </div>

    <Modal v-if="creating" :title="copy.newTeam" size="sm" @close="creating = false">
      <FormField v-slot="field" :label="copy.teamName">
        <TextInput :id="field.id" v-model="newTeamName" :described-by="field.describedBy" :disabled="busy === 'create'" @enter="onCreateTeam" />
      </FormField>
      <template #footer>
        <AppButton variant="ghost" :disabled="busy === 'create'" @click="creating = false">{{ copy.cancel }}</AppButton>
        <AppButton variant="primary" :disabled="!newTeamName.trim()" :loading="busy === 'create'" @click="onCreateTeam">{{ copy.create }}</AppButton>
      </template>
    </Modal>

    <InviteDialog v-if="inviting" :capture="capture" @close="inviting = false" @saved="onSaved" />
    <ShareDialog v-if="sharing && team" :capture="capture" :team-name="team.name" :shares="shares" @close="sharing = false" @saved="onSaved" />
    <CapDialog v-if="capFor" :capture="capture" :share="capFor" @close="capFor = null" @saved="onSaved" />
    <WhoUsedDialog v-if="whoUsedFor" :capture="capture" :share="whoUsedFor" :members="members" :my-id="myId" :range="range" @close="whoUsedFor = null" />
    <MemberSharesDialog
      v-if="sharesOfMember && isOwner"
      :member="sharesOfMember"
      :shares="shares"
      :names="names"
      :busy="busy"
      @close="sharesOfMember = null"
      @remove="onRemoveShare"
    />
    <MemberLimitsDialog
      v-if="limitsFor && myId"
      :capture="capture"
      :member="limitsFor"
      :viewer-id="myId"
      :shares="shares"
      :names="names"
      @close="limitsFor = null"
      @saved="onSaved"
      @share="onShareFromLimits"
    />
  </div>
</template>

<style scoped>
/*
 * The page fills the content region exactly, which is what gives the members
 * card a bounded box to scroll its rows inside of instead of growing the page
 * (docs/admin-ui.md, anti-scroll rules). Every value is AppShell's own,
 * inherited rather than restated.
 */
.page {
  display: flex;
  flex-direction: column;
  height: calc(
    100dvh - var(--page-chrome, 0px) - var(--page-top, var(--space-6)) -
      var(--page-bottom, var(--space-12))
  );
}

.page-alert {
  flex-shrink: 0;
  margin-bottom: var(--space-4);
}

.panel {
  display: flex;
  flex-direction: column;
  gap: var(--space-4);
  flex: 1;
  min-height: 0;
}

/* A tab's table is the page: it fills the panel and scrolls inside its card. */
.fill {
  flex: 1;
  min-height: 0;
}

/* --- No team: the invitations --------------------------------------------- */

.invitations {
  display: flex;
  flex-direction: column;
  margin: 0;
  padding: 0 var(--space-5);
  list-style: none;
  min-height: 0;
  overflow-y: auto;
  overscroll-behavior: contain;
}

.invitation {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-4);
  padding: var(--space-4) 0;
}

.invitation + .invitation {
  border-top: 1px solid var(--border);
}

.invitation-main {
  min-width: 0;
}

.invitation-team {
  margin: 0;
  font-size: var(--text-sm);
  font-weight: var(--weight-medium);
  color: var(--text);
  overflow-wrap: anywhere;
}

.invitation-from {
  margin: 2px 0 0;
  font-size: var(--text-sm);
  color: var(--muted);
  overflow-wrap: anywhere;
}

.invitation-actions {
  display: flex;
  flex-shrink: 0;
  align-items: center;
  gap: var(--space-2);
}

/* --- Skeletons ----------------------------------------------------------- */

.skeletons {
  display: flex;
  flex-direction: column;
  gap: var(--space-3);
}

.skeleton {
  display: block;
  height: var(--space-8);
  border-radius: var(--radius-xs);
  background: var(--surface-2);
}
</style>
