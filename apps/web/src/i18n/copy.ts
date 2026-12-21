/**
 * Copy for Teams, App connect and the public pages, as plain English objects.
 * Unlike the core catalog in ./en.ts these have no message keys: only English
 * ships (docs/i18n.md), and moving them into the catalog is a later change.
 */

/** Joins a few phrases into one, "a and b" / "a, b and c". */
const teamList = new Intl.ListFormat("en-US", { style: "long", type: "conjunction" })

/** The Team page (docs/teams.md § Web). English only, like the rest of this file. */
export const teamCopy = {
  list: (items: string[]) => teamList.format(items),
  title: "Team",
  loading: "Loading…",
  loadFailed: "Could not load your team. Try again.",
  actionFailed: "That did not go through. Try again.",
  retry: "Retry",
  dismiss: "Dismiss",
  cancel: "Cancel",
  save: "Save",
  back: "Back",

  /* --- No team yet: the invitations waiting for this account --------------- */

  newTeam: "New team",
  teamName: "Team name",
  create: "Create team",
  invitedBy: (who: string) => `Invited by ${who}`,
  accept: "Accept",
  acceptInvitation: (team: string) => `Accept the invitation to ${team}`,
  decline: "Decline",
  declineInvitation: (team: string) => `Decline the invitation to ${team}`,
  invitations: "Invitations",
  noInvitationsTitle: "No invitations yet",

  /* --- Page header -------------------------------------------------------- */

  sections: "Team sections",
  tabs: { shared: "Pool", members: "Members", usage: "Usage" } as Record<string, string>,
  share: "Share",
  inviteAction: "Invite",
  invite: "Invite member",
  range: { today: "Today", week: "7 days", month: "30 days" } as Record<string, string>,
  /** The range as it ends a sentence: "…per teammate, last 7 days". */
  rangeWords: { today: "today", week: "last 7 days", month: "last 30 days" } as Record<string, string>,
  rangeLabel: "Time range",
  deleteTeam: "Delete team",
  deleteTitle: "Delete this team?",
  deleteConfirm: "Every share and every limit goes with it.",
  deleteAction: "Delete",
  leave: "Leave team",
  leaveTitle: "Leave this team?",
  leaveConfirm: "You lose the accounts shared with you.",
  leaveAction: "Leave",

  /* --- Members table ------------------------------------------------------ */

  membersCaption: "Team members, what they share and their limits",
  columnMember: "Member",
  columnRole: "Role",
  columnShares: "Shares",
  columnLimits: "Limits",
  columnRequests: "Requests",
  columnSpend: "Est. spend",
  columnActions: "Row actions",
  none: "—",
  owner: "Owner",
  member: "Member",
  invited: "Invited",
  you: "You",
  edit: "Edit",
  editFor: (who: string) => `Edit ${who}`,
  limits: "Limits",
  limitsFor: (who: string) => `Your limits for ${who}`,
  shares: "Shares",
  memberSharesTitle: (who: string) => `What ${who} shares`,
  memberSharesEmpty: "Nothing shared",
  remove: "Remove",
  removeMemberTitle: (who: string) => `Remove ${who} from the team?`,
  removeMemberConfirm: "Their shares, their limits and the limits they gave go with them.",
  revoke: "Revoke",
  revokeInvite: (email: string) => `Revoke ${email}`,
  revokeInviteTitle: (email: string) => `Revoke the invitation to ${email}?`,
  revokeInviteConfirm: "It leaves their list.",

  /* --- Limit wording ------------------------------------------------------ */

  noLimits: "No access",
  limitCount: (n: number) => `${n} limits`,
  /** A pool is named by whose it is: "Your pool", "Mina's pool", "Mina's Claude Code". */
  yours: "Your",
  whose: (who: string) => `${who}'s`,
  scopePool: (whose: string) => `${whose} pool`,
  scopePoolProvider: (whose: string, provider: string) => `${whose} ${provider}`,
  requestsAmount: (n: string, one: boolean) => `${n} ${one ? "request" : "requests"}`,
  perDay: "per day",
  perWeek: "per week",
  perMonth: "per month",
  inTotal: "in total",
  usageOf: (used: string, ceiling: string) => `${used} / ${ceiling}`,
  usage: "Usage",
  nextReset: (when: string) => `Next reset: ${when}`,
  neverResets: "No automatic reset",
  unlimited: "Unlimited",
  editLimit: "Edit limit",
  kindChanged: "Changing what this limit counts replaces it. Its usage starts from zero when you save.",
  resetLimit: "Reset usage",
  resetConfirm: "Reset this limit's usage now? Its next scheduled reset and historical records stay the same.",
  resetNow: "Reset now",
  resetFailed: "Could not reset usage. Refresh the team before trying again.",
  resetSavesFirst: "Your unsaved changes will be saved first. Then this limit's usage resets now; its next scheduled reset and historical records stay the same.",
  saveAndReset: "Save and reset",
  resetTime: "Next reset",
  timeZone: "Time zone (fixed UTC offset)",
  scheduleChanged: (when: string) => `Current usage is kept. The new schedule first resets on ${when}.`,
  totalChanged: "Current usage is kept. Automatic resets stop when you save.",
  invalidReset: "Choose a valid future reset time.",
  applyEdit: "Apply changes",
  resetUnknown: "Refresh to load the reset time",
  pendingUsage: "Usage will update after saving.",

  /* --- Pool tab ----------------------------------------------------------- */

  sharedCaption: (team: string) => `What you share with ${team} and what you may use`,
  columnAccount: "Account",
  columnProvider: "Provider",
  columnSharedBy: "Shared by",
  columnStatus: "Status",
  columnAccess: "Members with access",
  columnShareAccess: "Access",
  access: { restricted: "Restricted", public: "Public" } as Record<string, string>,
  accessName: (account: string) => `Who may use ${account}`,
  accessFailed: "Couldn't change who may use it. Try again.",
  accessEveryone: "Everyone",
  custom: "Custom",
  status: { active: "Active", limitReached: "Limit reached", capReached: "Cap reached", noAccess: "No access", unavailable: "Unavailable", sharingOff: "Sharing off" },
  limitResets: (when: string) => `Your limit resets ${when}`,
  limitUsedUp: "One of your limits is used up",
  capResets: (when: string) => `Team cap resets ${when}`,
  capUsedUp: "The team cap is used up",
  noAccessReason: (who: string) => `Restricted. ${who} hasn't given you a limit on it.`,
  shadowedReason: (slug: string) => `You already have a provider called ${slug}`,
  prefixTakenReason: (slug: string) => `Another shared endpoint uses the prefix ${slug}. Neither works until one is renamed or withdrawn.`,
  capLine: (usage: string, interval: string) => `Cap ${usage} ${interval}`,
  capOn: (account: string) => `Team cap on ${account}`,
  setCap: "Set cap",
  setCapOn: (account: string) => `Set a cap on ${account}`,
  editCapOn: (account: string) => `Edit cap on ${account}`,
  whoUsedOn: (account: string) => `Who used ${account}`,
  removeFromTeam: (account: string) => `Remove ${account} from the team`,
  removeShareTitle: (account: string) => `Remove ${account} from the team?`,
  /** The sharing switch (docs/teams.md § Web): one stable label, the state on the track. */
  sharing: "Sharing",
  sharingName: (account: string, team: string) => `Sharing ${account} with ${team}`,
  offSinceTeam: (when: string) => `Off since ${when}`,
  turnedOffBy: (who: string, when: string) => `${who} turned it off on ${when}.`,
  turnOffFailed: "Couldn't turn sharing off. Try again.",
  turnOnFailed: "Couldn't turn sharing on. Try again.",
  shareGone: (account: string) => `${account} is no longer shared with the team.`,
  /** The same switch on the Providers page, where the row already names the account. */
  sharingWith: (team: string) => `Sharing with ${team}`,
  sharingWithName: (team: string, account: string) => `Sharing with ${team}: ${account}`,
  offSinceOwn: (when: string) => `Off since ${when}`,
  /** What withdrawing a share drops besides the share itself. */
  dropsCaps: (n: number) => (n === 1 ? "its team cap" : "its team caps"),
  dropsLimits: (n: number) => (n === 1 ? "the 1 limit that names it" : `the ${n} limits that name it`),
  leavesNow: (drops: string) => (drops ? `Teammates lose it right away, along with ${drops}.` : "Teammates lose it right away."),
  accessNone: "No members yet",
  accessFor: (account: string) => `Who can use ${account}`,
  usesOwn: (who: string, slug: string) => `${who} uses their own ${slug}`,
  sharedEmptyTitle: "Nothing is shared yet",

  /* --- Usage tab and Who used --------------------------------------------- */

  byMember: "By member",
  byAccount: "By account",
  byMemberCaption: "Requests and estimated spend per member",
  byAccountCaption: "Requests and estimated spend per shared account",
  teamTotal: "Team",
  usageEmpty: "No requests in this range.",
  usageFailed: "Could not load usage. Try again.",
  whoUsedTitle: (account: string) => `Who used ${account}`,
  /** The words around the figures in "115 requests · $3.35 estimated". */
  requestsWord: (one: boolean) => (one ? "request" : "requests"),
  estimatedWord: "estimated",
  teamCap: "Team cap",
  capWindow: { daily: "Per day", weekly: "Per week", monthly: "Per month", total: "In total" } as Record<string, string>,
  everyoneButYou: "everyone but you",
  everyoneBut: (who: string) => `everyone but ${who}`,
  resetsShort: (when: string) => `resets ${when}`,
  columnShareOfSpend: "Share of spend",
  whoUsedCaption: (account: string, range: string) => `Requests and estimated spend on ${account} per teammate, ${range}`,
  modelsFor: (who: string) => `Models for ${who}`,
  shareOfSpendFor: (who: string) => `${who}'s share of spend`,
  whoUsedEmpty: "Nobody can use this share yet.",

  /* --- Team cap dialog ---------------------------------------------------- */

  capTitle: (account: string) => `Team cap for ${account}`,
  capsLabel: (account: string) => `Caps on ${account}`,
  capsEmpty: "No cap yet",
  newCap: "New cap",
  addCap: { requests: "Add a requests cap", usd: "Add a USD cap" } as Record<string, string>,
  removeCap: (what: string) => `Remove the ${what} cap`,
  discardCap: "Discard the new cap",
  capReadBack: (amount: string, interval: string) => `Team cap: ${amount} ${interval}`,
  capsSaveFailed: "Could not save the caps. Try again.",

  /* --- Invite dialog ------------------------------------------------------ */

  inviteEmail: "Email address",
  createInvite: "Create invite",
  inviteFailed: "Could not create the invitation. Check the address and try again.",

  /* --- Share dialog ------------------------------------------------------- */

  shareTitle: (team: string) => `Share with ${team}`,
  /** Above the share checklist (docs/teams.md § Dialogs): sharing is the sharer's call, and most terms forbid it. */
  shareWarning: "Most providers' terms forbid sharing a subscription account. Whether sharing yours is allowed is your responsibility.",
  shareWarningLink: "Risks and terms",
  shareSearch: "Search accounts and providers",
  customEndpoints: "Custom endpoints",
  cli: "CLI",
  cliNote: "Answers only while your CLI is connected. Teammates' requests run on your machine.",
  sharedBadge: "Shared",
  formats: { openai: "OpenAI", anthropic: "Anthropic" } as Record<string, string>,
  leavesOnSave: (drops: string) => (drops ? `Leaves the team when you save, along with ${drops}.` : "Leaves the team when you save."),
  conflictLine: (who: string, slug: string) => `${who} already shares a provider called ${slug}.`,
  conflictFix: { before: "To share yours, change its prefix on the ", link: "Providers page", after: "." },
  conflictSummary: (names: string) => `Nothing was saved. Untick ${names} to share the rest.`,
  shareLoadFailed: "Could not load your accounts.",
  shareSaveFailed: "Could not save what you share. Try again.",
  shareNoMatch: (query: string) => `Nothing matches “${query}”.`,

  /* --- Member limits dialog ----------------------------------------------- */

  limitsEmpty: "No limits yet",
  addLimit: "Add limit",
  removeLimit: (what: string) => `Remove the ${what} limit`,
  saveChanges: "Save changes",
  limitsSaveFailed: "Could not save the limits. Try again.",

  /* Step 1 */
  coverQuestion: "What does this limit cover?",
  coverPool: "Your whole pool",
  coverProvider: "One provider",
  coverAccount: "One account",
  coverModel: "One model of an account",
  /** Every cover but the whole team points at a share, so with none they lead nowhere. */
  coverNeedsShare: "Share an account first",
  coverNeedsBuiltin: "Share a built-in provider account first",

  /* Step 2 */
  pickProvider: "Pick a provider",
  pickEmptyTitle: "Nothing is shared yet",
  pickAccount: "Pick an account",
  sharedByLine: (who: string) => `Shared by ${who}`,
  alwaysTheirs: (who: string) => `${who} shares this, so it's always theirs to use`,
  pickModel: (account: string) => `Pick a model on ${account}`,
  searchModels: "Search models",
  modelsLoading: "Loading the model catalog…",
  modelsEmptyTitle: "No models for this provider",
  modelId: "Upstream model id",
  useModelId: "Use this id",
  modelIdInvalid: "Type the upstream model id on its own, without a provider prefix.",
  modelsNoMatch: (query: string) => `No model matches “${query}”.`,
  addModel: (model: string) => `Limit ${model}`,

  /* Step 3 */
  amountQuestion: "How much?",
  counts: "Counts",
  window: "Window",
  ceiling: "Ceiling",
  kind: { requests: "Requests", usd: "USD", unlimited: "Unlimited" } as Record<string, string>,
  interval: { daily: "Day", weekly: "Week", monthly: "Month", total: "Total" } as Record<string, string>,
  unitRequests: "requests",
  unitUsd: "USD",
  limitSentence: (scope: string, amount: string, interval: string) => `${scope}: ${amount} ${interval}`,
  limitAmount: (amount: string, interval: string) => `${amount} ${interval}`,
  /** An unlimited row has no amount or window to read back. */
  unlimitedSentence: (scope: string) => `${scope}: unlimited`,
  unlimitedUsage: "Sees the account's own usage limits",

  /* --- Member view -------------------------------------------------------- */

  yourLimits: "Your limits",
  yourLimitsCaption: (team: string) => `The limits teammates in ${team} gave you`,
  columnScope: "Scope",
}

/** The app connect authorize page (docs/app-connect.md). */
export const connectCopy = {
  title: "Connect an app",
  checking: "Checking the request…",
  question: (app: string) => `Connect ${app} to your account?`,
  signedInAs: (account: string) => `Signed in as ${account}`,
  hint: (app: string) => `${app} gets its own API key, listed on the Access page. Connecting again replaces that key; deleting it there disconnects ${app}.`,
  approve: "Approve",
  cancel: "Cancel",
  approveFailed: "Could not approve. Try again.",
  dismiss: "Dismiss",
  invalid: "This connect link is not valid. Go back to the app and start again.",
  unavailable: "Connecting apps is not available right now.",
  failed: "Could not check this request. Reload the page to try again.",
  openDashboard: "Open the dashboard",
}

/** The signed-out pages' shared header and footer (docs/public-pages.md). */
export const publicCopy = {
  /** The account menu entry that leads back to the home page. */
  homePage: "Home page",
  brandHome: "Kano Proxy home",
  primaryNav: "Main",
  footerNav: "Site",
  docs: "Docs",
  signIn: "Sign in",
  openApp: "Open app",
  copyright: (year: string, operator: string) => `© ${year} ${operator}`,
  lastUpdated: (date: string) => `Last updated ${date}`,
}

/**
 * The home page (docs/public-pages.md § Home page). The hero is the core's
 * sign-in pitch; every feature here is one the product has today, and names
 * the documentation page that shows it.
 */
export const homeCopy = {
  getStarted: "Get started",
  readDocs: "Read the docs",

  providersTitle: "Bring the subscriptions you already pay for",
  providersMore: "Or add any OpenAI- or Anthropic-compatible endpoint, or a model that runs on your own machine.",

  featuresTitle: "What it does",
  features: [
    {
      title: "One URL for every client",
      body: "OpenAI-compatible Chat Completions and Responses, and Anthropic-compatible Messages. Claude Code, Codex CLI, Cursor, Cline and OpenCode all point at the same place.",
      link: "Endpoints",
      href: "/docs/reference/endpoints",
    },
    {
      title: "Failover across accounts",
      body: "Connect several accounts per provider and set their order. When one reaches a usage limit or fails, the request moves on to the next.",
      link: "Routing",
      href: "/docs/reference/routing",
    },
    {
      title: "Model groups",
      body: "Private endpoints with your own model names, each with a failover order across providers and accounts.",
      link: "Groups",
      href: "/docs/app/groups",
    },
    {
      title: "Every request on record",
      body: "Model, account, key, status, tokens, estimated cost and latency for each request. Prompts and replies are never stored.",
      link: "Logs",
      href: "/docs/app/logs",
    },
    {
      title: "Teams",
      body: "Share the accounts you connected with your team, and decide what each member may use.",
      link: "Team",
      href: "/docs/app/team",
    },
    {
      title: "Local models too",
      body: "Expose Ollama, LM Studio, vLLM or llama.cpp through the CLI's tunnel, without a public address.",
      link: "Local models",
      href: "/docs/cli/local-models",
    },
  ],

  stepsTitle: "Start in three steps",
  steps: [
    { title: "Sign in with Google", body: "No password, and nothing to install to begin." },
    { title: "Connect your accounts", body: "Add a subscription, an API endpoint or a local model on the Providers page." },
    { title: "Point your agent at it", body: "Create a key on the Access page and set your agent's base URL, or let the kano-proxy CLI do it." },
  ],
  stepsLink: "Getting started guide",
}
