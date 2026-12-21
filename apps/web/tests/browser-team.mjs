/**
 * Local browser fixtures only. Every /api route is intercepted; no upstream calls.
 * `GET /__fixture?role=owner|member|none` switches who is signed in (the owner,
 * a member who shares, or someone with no team) and answers the writes seen so far.
 * All people and accounts are fictional (`@example.test`).
 */
import { createServer } from 'vite'

const HOUR = 3600000, DAY = 24 * HOUR
const stamp = Date.now(), next = stamp + 2 * DAY
const view = (id, scope, kind, interval, ceiling, used, extra = {}) => ({ id, scope, kind, interval, ceiling, used, revision: 0, resetAt: interval === 'total' ? null : next, utcOffsetMinutes: 480, nextResetAt: interval === 'total' ? null : next, ...extra })

const people = {
  owner: { userId: 'u-owner', email: 'mina@example.test', name: 'Mina Chen' },
  member: { userId: 'u-ravi', email: 'ravi@example.test', name: 'Ravi Patel' },
  jo: { userId: 'u-jo', email: 'jo@example.test', name: 'Jo Tanaka' },
  none: { userId: 'u-lee', email: 'lee@example.test', name: 'Lee Wong' },
}
const label = person => ({ userId: person.userId, label: person.name })

const members = [
  { ...people.owner, role: 'owner' },
  { ...people.member, role: 'member' },
  { ...people.jo, role: 'member' },
]
/** Every limit row: whose it is (`member`) and, through its scope, whose pool it is in. */
let limitRows = [
  { member: 'u-ravi', ...view('lim-r1', 'pool:u-owner/claude-code', 'usd', 'weekly', 100, 36.4) },
  { member: 'u-ravi', ...view('lim-r2', 'account:acc-gateway', 'requests', 'daily', 300, 42) },
  { member: 'u-ravi', ...view('lim-r3', 'account:acc-openrouter', 'requests', 'daily', 200, 0) },
  { member: 'u-ravi', ...view('lim-r4', 'account:acc-max4', 'requests', 'daily', 100, 0) },
  { member: 'u-jo', ...view('lim-j1', 'pool:u-owner/claude-code', 'unlimited', 'total', 0, 0) },
  { member: 'u-jo', ...view('lim-j2', 'account:acc-lab', 'usd', 'weekly', 20, 1.45) },
  // Ravi lets the team owner use Lab server; Jo gives the owner nothing.
  { member: 'u-owner', ...view('lim-o1', 'account:acc-lab', 'usd', 'weekly', 15, 3.2) },
]

/** Every share, with the per-caller fields filled in by `sharesFor`. */
let shares = [
  { accountId: 'acc-max1', provider: 'claude-code', kind: 'account', label: 'Max seat 1', sharer: people.owner, caps: [] },
  { accountId: 'acc-max2', provider: 'claude-code', kind: 'account', label: 'Max seat 2', sharer: people.jo, caps: [], access: 'public' },
  { accountId: 'acc-codex', provider: 'codex', kind: 'account', label: 'Codex Pro', sharer: people.owner, caps: [], offSince: stamp - DAY },
  { accountId: 'acc-max4', provider: 'claude-code', kind: 'account', label: 'Max seat 4', sharer: people.jo, caps: [], offSince: stamp - 3 * DAY },
  { accountId: 'acc-gateway', provider: 'gateway', kind: 'endpoint', label: 'Internal gateway', sharer: people.owner, caps: [view('cap-g1', 'share:acc-gateway', 'usd', 'weekly', 10, 10)] },
  { accountId: 'acc-lab', provider: 'lab', kind: 'endpoint', label: 'Lab server', sharer: people.member, caps: [view('cap-l1', 'share:acc-lab', 'usd', 'weekly', 20, 1.45)] },
  { accountId: 'acc-openrouter', provider: 'openrouter', kind: 'endpoint', label: 'OpenRouter', sharer: people.jo, caps: [], access: 'public' },
  // A rename brought these two onto one slug: neither resolves, for anyone.
  { accountId: 'acc-relay-a', provider: 'relay', kind: 'endpoint', label: 'Relay A', sharer: people.owner, caps: [] },
  { accountId: 'acc-relay-b', provider: 'relay', kind: 'endpoint', label: 'Relay B', sharer: people.jo, caps: [] },
]
const prefixTaken = new Set(['acc-relay-a', 'acc-relay-b'])
/** What the member sees: every status the page can show. */
const memberStatus = {
  'acc-max2': { status: 'limit_reached', statusResetAt: null },
  'acc-codex': { status: 'no_access' },
  'acc-gateway': { status: 'cap_reached', statusResetAt: next },
  'acc-openrouter': { status: 'shadowed' },
}
const limitCount = accountId => limitRows.filter(l => l.scope === `account:${accountId}` || l.scope.startsWith(`model:${accountId}/`)).length

/** The sharer whose pool a scope is in. */
function poolOf(scope) {
  if (scope.startsWith('pool:')) return scope.slice(5).split('/')[0]
  const accountId = scope.replace(/^(account|model):/, '').split('/')[0]
  return shares.find(s => s.accountId === accountId)?.sharer.userId ?? null
}
const covers = (scope, share) => {
  if (scope.startsWith('pool:')) {
    const [sharer, provider] = scope.slice(5).split('/')
    return sharer === share.sharer.userId && (!provider || (share.kind === 'account' && share.provider === provider))
  }
  return scope.replace(/^(account|model):/, '').split('/')[0] === share.accountId
}
const covered = (userId, share) => limitRows.some(l => l.member === userId && covers(l.scope, share))

function sharesFor(role) {
  const me = people[role]
  return shares
    .filter(share => role === 'owner' || share.sharer.userId === me.userId || share.access === 'public' || covered(me.userId, share))
    .map(({ sharer, offSince, access, ...share }) => {
      const mine = sharer.userId === me.userId
      const usable = mine || access === 'public' || covered(me.userId, { ...share, sharer })
      const status = prefixTaken.has(share.accountId) ? { status: 'prefix_taken' }
        : offSince ? { status: 'sharing_off' }
        : !usable ? { status: 'no_access' }
        : role === 'member' && memberStatus[share.accountId] ? memberStatus[share.accountId] : { status: 'active' }
      return {
        ...share,
        sharedBy: label(sharer),
        mine,
        on: !offSince,
        offSince: offSince ?? null,
        access: access ?? 'restricted',
        statusResetAt: null,
        ...status,
        limitCount: role === 'owner' || mine ? limitCount(share.accountId) : null,
        shadowedFor: role === 'owner' || mine ? (share.accountId === 'acc-openrouter' ? ['u-ravi'] : []) : null,
      }
    })
}
/** A member's rows in `sharer`'s pool, as the wire carries them. */
const poolLimits = (sharer, member) => limitRows.filter(l => l.member === member && member !== sharer && poolOf(l.scope) === sharer).map(({ member: _, ...l }) => l)

const invites = [{ id: 'inv-lee', email: 'lee@example.test', createdAt: stamp - DAY, expiresAt: stamp + 29 * DAY }]
const invitations = [
  { id: 'inv-1', teamName: 'Night Shift', ownerLabel: 'Mina Chen', createdAt: stamp - 3 * DAY },
  { id: 'inv-2', teamName: 'Weekend Desk', ownerLabel: 'alex@example.test', createdAt: stamp - 12 * DAY },
]

/** A core `ProviderAccount` row as the Providers page reads it, idle and healthy. */
const row = (id, label, extra = {}) => ({ id, label, status: 'active', custom_label: null, account: null, usage: null, error: null, allow_credits: false, on_credits: false, strip_fast_mode: false, strip_claude_code_line: false, force_cache_ttl_1h: false, benched: false, sign_in_expires_at: null, ...extra })
/** A core `CustomProvider` row; the URL is a placeholder the page never needs. */
const endpoint = (id, slug, name, account_id) => ({ id, slug, name, format: 'openai', base_url: `https://${slug}.example.test/v1`, count_tokens_mode: 'estimate', count_tokens_url: null, models_mode: 'auto', manual_models: [], key_mask: 'sk-…test', account_id, status: 'active', strip_fast_mode: false, strip_claude_code_line: false, force_cache_ttl_1h: false })

/** Per role: their own builtin accounts (plus a lent row to filter out), endpoints and CLI providers. */
const own = {
  owner: {
    accounts: { 'claude-code': [row('acc-max1', 'Max seat 1'), row('acc-max5', 'Max seat 5'), row('acc-max2', 'Max seat 2', { share: { teamId: 't', teamName: 'Night Shift', ownerLabel: 'Jo Tanaka' } })], codex: [row('acc-codex', 'Codex Pro')] },
    endpoints: [
      endpoint('cp-gateway', 'gateway', 'Internal gateway', 'acc-gateway'),
      endpoint('cp-relay', 'relay', 'Relay A', 'acc-relay-a'),
    ],
    cli: [],
  },
  member: {
    accounts: { 'claude-code': [row('acc-max3', 'Max seat 3')] },
    endpoints: [
      endpoint('cp-lab', 'lab', 'Lab server', 'acc-lab'),
      endpoint('cp-or', 'openrouter', 'OpenRouter', 'acc-ravi-openrouter'),
    ],
    cli: [{ id: 'cli-1', slug: 'studio', name: 'Studio Mac', format: 'openai', connected: false, account_id: null, models: [], models_reported: 0, model_filter: [], models_updated_at: null, device_id: null, device_name: null, created_at: new Date(stamp).toISOString(), updated_at: new Date(stamp).toISOString() }],
  },
  none: { accounts: {}, endpoints: [], cli: [] },
}

/** Endpoints lent to each role as the core's Providers, Models, Groups and Logs pages read them. */
const lent = (id, slug, name, sharer, extra = {}) => ({ id, slug, name, format: 'openai', status: 'active', account_id: `acc-${slug}`, share: { teamId: 'team-1', teamName: 'Night Shift', ownerLabel: sharer.name }, usage: null, shadowed: false, strip_fast_mode: false, strip_claude_code_line: false, ...extra })
const sharedEndpoints = {
  owner: [lent('cp-lab', 'lab', 'Lab server', people.member, { usage: { windows: [{ label: 'Cap', value: '$1.45 / $20', utilization: 7, resets_at: null }] } })],
  member: [
    lent('cp-gateway', 'gateway', 'Internal gateway', people.owner, { usage: { windows: [{ label: 'Request', value: '42 / 300', utilization: 14, resets_at: null }, { label: 'Cap', value: '$10 / $10', utilization: 100, resets_at: null }] } }),
    lent('cp-or-jo', 'openrouter', 'OpenRouter', people.jo, { shadowed: true }),
  ],
}

const models = [
  { id: 'claude-code/claude-sonnet-5', provider: 'claude-code', upstream: 'claude-sonnet-5' },
  { id: 'claude-code/claude-opus-5', provider: 'claude-code', upstream: 'claude-opus-5' },
  { id: 'lab/qwen3-coder-30b', provider: 'lab', upstream: 'qwen3-coder-30b' },
]

const usageRows = [
  ['u-owner', 'acc-max1', 'claude-sonnet-5', 900, 61.2], ['u-owner', 'acc-codex', 'gpt-5', 257, 13.35],
  ['u-ravi', 'acc-max1', 'claude-sonnet-5', 384, 35.2], ['u-ravi', 'acc-gateway', 'llama-4', 233, 15.6], ['u-ravi', 'acc-lab', 'qwen3-coder-30b', 64, 1.9],
  ['u-jo', 'acc-max2', 'claude-opus-5', 356, 28.7], ['u-jo', 'acc-openrouter', 'deepseek-v4', 97, 4.8],
  ['u-jo', 'acc-lab', 'qwen3-coder-30b', 44, 1.25], ['u-jo', 'acc-lab', 'gpt-oss-20b', 7, 0.2],
]
const access = { 'acc-max1': ['u-owner', 'u-ravi', 'u-jo'], 'acc-max2': ['u-jo', 'u-owner', 'u-ravi'], 'acc-codex': ['u-owner'], 'acc-gateway': ['u-owner', 'u-ravi'], 'acc-lab': ['u-ravi', 'u-owner', 'u-jo'], 'acc-openrouter': ['u-jo', 'u-owner', 'u-ravi'] }
const person = id => Object.values(people).find(p => p.userId === id)

let role = 'owner'
let failSharing = false
const requests = []

const server = await createServer({
  root: new URL('../', import.meta.url).pathname,
  configFile: new URL('../vite.config.ts', import.meta.url).pathname,
  server: { port: 5189, strictPort: true },
  plugins: [{ name: 'team-fixtures', configureServer(s) {
    s.middlewares.use(async (req, res, nextHandler) => {
      const url = new URL(req.url, 'http://localhost')
      if (url.pathname === '/__fixture') { role = url.searchParams.get('role') ?? role; failSharing = url.searchParams.get('failSharing') === '1'; res.end(JSON.stringify(requests)); return }
      if (!url.pathname.startsWith('/api/')) return nextHandler()
      res.setHeader('Content-Type', 'application/json'); res.setHeader('Cache-Control', 'no-store')
      const send = (value, status = 200) => { res.statusCode = status; res.end(JSON.stringify(value)) }
      const body = async () => { let raw = ''; for await (const chunk of req) raw += chunk; const parsed = raw ? JSON.parse(raw) : null; requests.push({ path: url.pathname, method: req.method, body: parsed }); return parsed }
      const me = people[role]
      const path = url.pathname

      if (path === '/api/auth/me') return send({ user: { id: me.userId, email: me.email, name: me.name, picture_url: null }, notice: { accepted: true, version: 'fixture', updated: '2026-11-02' } })
      if (path === '/api/team' && req.method === 'GET') {
        if (role === 'none') return send({ team: null, invitations })
        return send({
          team: { id: 'team-1', name: 'Night Shift', role: role === 'owner' ? 'owner' : 'member', createdAt: stamp - 30 * DAY },
          owner: people.owner,
          members: members.map(m => ({ ...m, limits: poolLimits(me.userId, m.userId) })),
          shares: sharesFor(role),
          limits: limitRows.filter(l => l.member === me.userId && poolOf(l.scope) !== me.userId).map(({ member: _, ...l }) => l),
          ...(role === 'owner' ? { invites } : {}),
        })
      }
      if (path === '/api/team/usage') {
        const since = Number(url.searchParams.get('since'))
        if (!Number.isFinite(since) || since < Date.now() - 90 * DAY) return send({ error: 'Choose a start within the last 90 days' }, 400)
        // A shorter range keeps a smaller slice of the same rows, so switching visibly changes the figures.
        const factor = since > Date.now() - 2 * DAY ? 0.1 : since > Date.now() - 8 * DAY ? 1 : 3.4
        const inScope = id => role === 'owner' || shares.find(s => s.accountId === id)?.sharer.userId === me.userId
        const rows = usageRows.filter(([, account]) => inScope(account)).map(([user, account, model, n, spend]) => ({ memberUserId: user, memberEmail: person(user).email, memberName: person(user).name, provider: shares.find(s => s.accountId === account)?.provider, accountId: account, model, requests: Math.round(n * factor), spend: Math.round(spend * factor * 100) / 100 }))
        return send({ rows, access: Object.fromEntries(Object.entries(access).filter(([id]) => inScope(id))) })
      }
      if (path === '/api/team/shares' && req.method === 'PUT') {
        const { accountIds } = await body()
        if (accountIds.includes('acc-ravi-openrouter')) return send({ error: 'Another member already shares that prefix', conflicts: [{ accountId: 'acc-ravi-openrouter', slug: 'openrouter', sharedBy: label(people.jo) }] }, 409)
        const catalog = [...Object.values(own[role].accounts).flat().filter(a => !a.share).map(a => ({ accountId: a.id, kind: 'account', label: a.label, provider: Object.entries(own[role].accounts).find(([, list]) => list.includes(a))[0] })), ...own[role].endpoints.map(e => ({ accountId: e.account_id, kind: 'endpoint', label: e.name, provider: e.slug }))]
        shares = shares.filter(s => s.sharer.userId !== me.userId || accountIds.includes(s.accountId))
        for (const id of accountIds) if (!shares.some(s => s.accountId === id)) shares.push({ ...catalog.find(c => c.accountId === id), sharer: me, caps: [] })
        return send({ ok: true })
      }
      const sharingMatch = /^\/api\/team\/shares\/([^/]+)\/sharing$/.exec(path)
      if (sharingMatch && req.method === 'PUT') {
        const share = shares.find(s => s.accountId === decodeURIComponent(sharingMatch[1]))
        const { on } = await body()
        await new Promise(resolve => setTimeout(resolve, 900))
        if (!share) return send({ error: 'Not shared with your team' }, 404)
        if (share.sharer.userId !== me.userId) return send({ error: 'Only the sharer can do that' }, 403)
        if (failSharing) return send({ error: 'Storage is unavailable' }, 503)
        share.offSince = on ? undefined : (share.offSince ?? Date.now())
        return send({ share: sharesFor(role).find(s => s.accountId === share.accountId) })
      }
      const accessMatch = /^\/api\/team\/shares\/([^/]+)\/access$/.exec(path)
      if (accessMatch && req.method === 'PUT') {
        const share = shares.find(s => s.accountId === decodeURIComponent(accessMatch[1]))
        const { access: wanted } = await body()
        await new Promise(resolve => setTimeout(resolve, 600))
        if (!share) return send({ error: 'Not shared with your team' }, 404)
        if (share.sharer.userId !== me.userId) return send({ error: 'Only the sharer can do that' }, 403)
        if (failSharing) return send({ error: 'Storage is unavailable' }, 503)
        share.access = wanted
        return send({ share: sharesFor(role).find(s => s.accountId === share.accountId) })
      }
      const shareMatch = /^\/api\/team\/shares\/([^/]+)(\/caps(?:\/([^/]+)\/reset)?)?$/.exec(path)
      if (shareMatch) {
        const share = shares.find(s => s.accountId === decodeURIComponent(shareMatch[1]))
        if (!share) return send({ error: 'Not shared' }, 404)
        if (!shareMatch[2] && req.method === 'DELETE') { await body(); shares = shares.filter(s => s !== share); return send({ ok: true }) }
        if (share.sharer.userId !== me.userId) return send({ error: 'Only the sharer can change caps' }, 403)
        if (shareMatch[3]) {
          const { revision } = await body()
          const cap = share.caps.find(c => c.id === shareMatch[3])
          if (!cap || cap.revision !== revision) return send({ error: 'Caps changed' }, 409)
          Object.assign(cap, { used: 0, revision: cap.revision + 1 })
          return send({ cap })
        }
        const { caps } = await body()
        share.caps = caps.map((c, i) => { const old = share.caps.find(o => o.id === c.id); return { ...view(c.id ?? `cap-new-${Date.now()}-${i}`, `share:${share.accountId}`, c.kind, c.interval, c.ceiling, old?.used ?? 0), ...c, scope: `share:${share.accountId}`, revision: (old?.revision ?? -1) + 1, nextResetAt: c.resetAt ?? (c.interval === 'total' ? null : next) } })
        return send({ caps: share.caps })
      }
      const limitMatch = /^\/api\/team\/members\/([^/]+)\/limits(?:\/([^/]+)\/reset)?$/.exec(path)
      if (limitMatch) {
        const target = decodeURIComponent(limitMatch[1])
        if (target === me.userId) { await body(); return send({ error: 'Nobody limits themselves' }, 400) }
        const mineRows = () => limitRows.filter(l => l.member === target && poolOf(l.scope) === me.userId)
        if (limitMatch[2]) {
          const { revision } = await body()
          const limit = mineRows().find(l => l.id === limitMatch[2])
          if (!limit) return send({ error: 'That limit does not exist' }, 404)
          if (revision !== limit.revision) return send({ error: 'Limits changed' }, 409)
          Object.assign(limit, { used: 0, revision: limit.revision + 1 })
          return send({ limit: poolLimits(me.userId, target).find(l => l.id === limit.id) })
        }
        const { limits } = await body()
        if (limits.some(r => poolOf(r.scope) !== me.userId)) return send({ error: 'Only the pool\'s sharer writes its limits' }, 400)
        const before = mineRows()
        const written = limits.map((r, index) => {
          const old = before.find(o => o.id === r.id)
          return { member: target, ...view(r.id ?? `added-${Date.now()}-${index}`, r.scope, r.kind, r.interval, r.ceiling, old?.used ?? 0), ...r, revision: (old?.revision ?? -1) + 1, nextResetAt: r.resetAt ?? (r.interval === 'total' ? null : next) }
        })
        limitRows = [...limitRows.filter(l => !before.includes(l)), ...written]
        return send({ limits: poolLimits(me.userId, target) })
      }
      const accountsMatch = /^\/api\/providers\/([^/]+)\/accounts$/.exec(path)
      if (accountsMatch) return send({ accounts: own[role].accounts[accountsMatch[1]] ?? [], strategy: 'ordered' })
      if (path === '/api/custom-providers') return send({ providers: own[role].endpoints, shared: sharedEndpoints[role] ?? [] })
      if (path === '/api/cli/providers') return send({ providers: own[role].cli })
      if (path === '/api/models') return send({ object: 'list', data: role === 'member' ? [...models, { id: 'gateway/llama-4', provider: 'gateway', upstream: 'llama-4' }] : models })
      if (req.method !== 'GET') { await body(); return send({ ok: true }) }
      return send({})
    })
  } }],
})
await server.listen()
console.log('Team browser fixture: http://127.0.0.1:5189/team')
