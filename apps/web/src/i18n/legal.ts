/**
 * Terms of Service and Privacy Notice copy (docs/public-pages.md § Legal pages).
 *
 * These are the official instance's documents, shown only when the public site
 * is switched on (PUBLIC_SITE=true). Another operator who switches it on must
 * replace this text with their own: the operator's names come from deployment
 * configuration, but the statements describe how the official instance runs.
 *
 * Every statement describes what the service does today. A change to what it
 * stores, logs, shares or keeps changes the Privacy Notice in the same change,
 * and any wording change moves that page's date. The two "Last updated" dates
 * move together with `TERMS_DATE` in
 * apps/api/crates/kano-proxy-api/src/main.rs, which asks every user to accept
 * the usage notice again (docs/public-pages.md § Usage notice).
 *
 * Pure: vite.config.ts imports this at build time, so nothing here may read
 * import.meta.env, Vue or the browser.
 */

/** A run of text, or a link inside it. */
export type Inline = string | { text: string; href: string }

interface LegalSection {
  heading: string
  paragraphs?: Inline[][]
  /** A bulleted list after the paragraphs. */
  items?: Inline[][]
}

export interface LegalDoc {
  title: string
  updated: string
  sections: LegalSection[]
}

export type LegalPageId = "terms" | "privacy"

/**
 * Who runs the instance the documents speak for: the brand in the footer and
 * the person or company legally responsible. Deployment configuration
 * (VITE_OPERATOR_BRAND and VITE_OPERATOR_LEGAL_NAME), never written into the
 * source; the app reads them through config/operator.ts, the build through
 * vite.config.ts.
 */
export interface Operator {
  brand: string
  legalName: string
}

export const legalTitles: Record<LegalPageId, string> = {
  terms: "Terms of Service",
  privacy: "Privacy Notice",
}

export function legalDocs(owner: Operator, contact: string): Record<LegalPageId, LegalDoc> {
  const email: Inline = { text: contact, href: `mailto:${contact}` }
  const operator = `${owner.brand}, operated by ${owner.legalName} as a sole proprietor`
  return {
    terms: {
      title: legalTitles.terms,
      updated: "21 December 2026",
      sections: [
        {
          heading: "Who provides Kano Proxy",
          paragraphs: [[
            `Kano Proxy is a service of ${operator}. In these terms “we” means the operator and “you” means the person who signs in. You accept these terms by ticking the box after your first sign-in, and again whenever they change.`,
          ]],
        },
        {
          heading: "What the service does",
          paragraphs: [[
            "Kano Proxy is an API gateway for developers' AI tools. You sign in with Google, connect AI provider accounts you hold (Claude Code, Codex, Grok or Antigravity) or your own OpenAI- or Anthropic-compatible endpoint, create API keys, and send requests to the proxy's OpenAI-compatible or Anthropic-compatible address. Each request is forwarded to one of your connected accounts, and its metadata is recorded so you can see your usage. The ",
            { text: "documentation", href: "/docs/" },
            " describes each feature.",
          ]],
        },
        {
          heading: "Your account and API keys",
          paragraphs: [[
            "Signing in requires a Google account. Keep your API keys secret: anyone holding one can send requests through your connected accounts, and you are responsible for the requests made with your keys. If a key leaks, revoke it on the Access page.",
          ]],
        },
        {
          heading: "The provider accounts you connect",
          paragraphs: [
            [
              "To use a subscription account, Kano Proxy signs in and sends requests the way that provider's own command-line tool does. A provider's terms may not allow this, and providers have restricted, suspended or banned accounts used this way. Connect only accounts you hold, and decide for yourself whether to accept that risk.",
            ],
            [
              "Requests sent through Kano Proxy are made under each provider's own terms, usage policies and limits, including any rules on account sharing and automated access. If you share an account with your team, you are responsible for that use being allowed. What a provider charges you, and any action it takes on your account, are between you and that provider.",
            ],
            ["Kano Proxy is not affiliated with or endorsed by Anthropic, OpenAI, xAI or Google."],
          ],
        },
        {
          heading: "Acceptable use",
          paragraphs: [[
            "Do not use Kano Proxy to break the law, to infringe anyone's rights, to attack, overload or probe the service or other systems, or to reach another person's account or data. We may suspend or end access that breaks these terms or puts the service or its users at risk.",
          ]],
        },
        {
          heading: "Your responsibility for your use",
          paragraphs: [[
            "You are responsible for the accounts you connect, the requests you send and how you share access. If someone brings a claim against us because you used Kano Proxy in breach of a provider's terms or of these terms, you agree to cover the loss this causes us, to the extent the law allows.",
          ]],
        },
        {
          heading: "Cost",
          paragraphs: [[
            "Kano Proxy is currently free to use: there are no paid plans and we take no payments. Usage of your provider accounts is billed by the providers.",
          ]],
        },
        {
          heading: "Changes",
          paragraphs: [[
            "We may change, add or remove features. Changes to these terms are posted on this page with a new date.",
          ]],
        },
        {
          heading: "Availability and liability",
          paragraphs: [[
            "The service is provided “as is” and “as available”, to the extent permitted by law. Providers' outages, limits and changes are outside our control. To the extent permitted by law, our liability is limited to the amount you paid us in the 12 months before the claim.",
          ]],
        },
        {
          heading: "Ending your use",
          paragraphs: [[
            "You can stop using Kano Proxy at any time. To have your account and its data deleted, email us. If you do not accept a change to these terms, sign out and email us: we will revoke your API keys and delete your account. The ",
            { text: "Privacy Notice", href: "/privacy" },
            " explains what is deleted and what is kept.",
          ]],
        },
        { heading: "Contact", paragraphs: [["Questions about these terms: ", email, "."]] },
      ],
    },
    privacy: {
      title: legalTitles.privacy,
      updated: "21 December 2026",
      sections: [
        {
          heading: "Who is responsible",
          paragraphs: [[
            `The controller for the data described here is ${owner.brand}, operated by ${owner.legalName}. Contact: `,
            email,
            ".",
          ]],
        },
        {
          heading: "What we store",
          items: [
            ["Your Google profile: email address, name, profile picture address and Google account ID, refreshed each time you sign in."],
            ["Your sign-in session: a cookie named kano-proxy_session that lasts 14 days, and its record on our server, deleted when you sign out or it expires."],
            ["Which version of the usage notice and terms you accepted, and when."],
            ["The provider accounts you connect: their access and refresh tokens or API keys, encrypted with AES-256-GCM; the identity the provider reports, such as the account's email address, display name and plan; the latest usage figures it returned; and, for your own endpoints, the address and a masked form of the key."],
            ["Your API keys, kept only as a SHA-256 hash, with the name and the prefix shown on Access. The full key is shown once, when you create it."],
            ["A record of each request: when it ran, the model, the key and account used, the status, token counts, estimated cost and latency. It never contains the prompt or the reply."],
            ["Team data: the team name, its members, invitations by email address, shared accounts and the limits set for members."],
            ["CLI devices: the name each device was given, which defaults to its hostname, and when it was last seen. A CLI sign-in request keeps a one-way hash of your IP address; it expires after 10 minutes and is deleted within a day."],
            ["claude.ai connector use: when a session started with kano-proxy agent launch calls a claude.ai connector through a model group's MCP account, a record per launch key and connector of the key's and device's names, the account, the connector's name, how many calls were made and how many failed, and the first and last call. The calls themselves pass through the server and are not stored; the record never contains what a connector returned."],
            ["Our web server's access log: the IP address, time, requested address and response status of each request. It records no request or response headers and no sign-in codes, so it never holds API keys or cookies."],
          ],
          paragraphs: [[
            "To continue a conversation across turns, the proxy keeps some reasoning and tool-call items from replies in memory for up to an hour. They are never written to disk.",
          ]],
        },
        {
          heading: "Why we use it",
          paragraphs: [[
            "To sign you in, send your requests to the accounts you chose, apply your team and key limits, show you your usage, and keep the service secure and working. We do not sell data, show advertising, or run analytics or tracking scripts.",
          ]],
        },
        {
          heading: "Who receives it",
          items: [
            ["The AI providers you connect receive the requests you send to them, under their own privacy policies."],
            ["Google, to sign you in."],
            ["An app you approve on the connect page receives an API key for your account. It is listed on Access, where you can revoke it."],
            ["Your team: an owner sees members' email addresses, names and their usage of the accounts the owner shares; members see the owner's name or email address and the labels of the shared accounts."],
          ],
          paragraphs: [["The service runs on a server the operator controls. We share data with no one else unless the law requires it."]],
        },
        {
          heading: "How long we keep it",
          items: [
            ["Request records: 90 days."],
            ["claude.ai connector use records: 90 days after the last call."],
            ["Web server access log: until the server software is next updated."],
            ["Everything else: as long as your account exists. Removing a provider account, API key or CLI device deletes it at once."],
          ],
        },
        {
          heading: "Your rights and choices",
          paragraphs: [[
            "You can remove provider accounts, API keys, CLI devices and your team yourself at any time. There is no self-service account deletion or export yet: email ",
            email,
            " to get a copy of your data, correct it, or delete your account, and we will reply within 30 days. Deleting your account removes your profile and the data above.",
          ]],
        },
        {
          heading: "Cookies and local storage",
          paragraphs: [[
            "The sign-in cookie is the only cookie Kano Proxy sets. The app keeps cached data and view settings in your browser's local storage, and clears your cached data when you sign out. Your Google profile picture is loaded from Google.",
          ]],
        },
        { heading: "Changes", paragraphs: [["Changes to this notice are posted on this page with a new date."]] },
      ],
    },
  }
}
