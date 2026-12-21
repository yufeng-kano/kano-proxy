import { request as apiRequest } from "@/services/api"
import type { LocationQuery } from "vue-router"

/**
 * The authorize page's half of app connect (docs/app-connect.md § Flow). The
 * page never redirects to a URI the server has not confirmed as the app's
 * registered one: until `checkConnect` returns "ready" there is nothing to
 * navigate to, and both Approve and Cancel take the confirmed request.
 */
interface ConnectRequest {
  clientId: string
  redirectUri: string
  state: string
  codeChallenge: string
}
interface ConnectApp {
  id: string
  name: string
}
export type ConnectCheck =
  | { status: "ready"; app: ConnectApp; request: ConnectRequest }
  /** Malformed query, unknown app or a redirect URI that is not the registered one. */
  | { status: "invalid" }
  /** No apps configured on this server. */
  | { status: "unavailable" }
  /** The check itself failed (network, session, server error). */
  | { status: "failed" }

/** base64url (no padding) of a SHA-256 digest. */
const S256_CHALLENGE = /^[A-Za-z0-9_-]{43}$/

/** The OAuth query, or `null` when any part is missing or not what this server supports. */
function readConnectRequest(query: LocationQuery): ConnectRequest | null {
  // A repeated parameter arrives as an array and reads as missing.
  const one = (name: string) => {
    const value = query[name]
    return typeof value === "string" ? value : ""
  }
  if (one("response_type") !== "code" || one("code_challenge_method") !== "S256") return null
  const request = {
    clientId: one("client_id"),
    redirectUri: one("redirect_uri"),
    state: one("state"),
    codeChallenge: one("code_challenge"),
  }
  if (!request.clientId || !request.redirectUri || !request.state || !S256_CHALLENGE.test(request.codeChallenge)) return null
  return request
}

export async function checkConnect(query: LocationQuery): Promise<ConnectCheck> {
  const request = readConnectRequest(query)
  if (!request) return { status: "invalid" }
  const params = new URLSearchParams({ redirect_uri: request.redirectUri })
  try {
    const app = await apiRequest<ConnectApp>(`/api/connect/clients/${encodeURIComponent(request.clientId)}?${params}`)
    return { status: "ready", app, request }
  } catch (error) {
    const status = (error as { status?: number }).status
    if (status === 404) return { status: "invalid" }
    if (status === 503) return { status: "unavailable" }
    return { status: "failed" }
  }
}

/** Stores a code for the signed-in user and follows the server's redirect to the app. */
export async function approveConnect(request: ConnectRequest) {
  const result = await apiRequest<{ redirect_to: string }>("/api/connect/approve", {
    method: "POST",
    body: JSON.stringify({
      client_id: request.clientId,
      redirect_uri: request.redirectUri,
      state: request.state,
      code_challenge: request.codeChallenge,
      code_challenge_method: "S256",
    }),
  })
  location.assign(result.redirect_to)
}

/** Sends the browser to `redirect_uri?error=access_denied&state=…`, for a request the server already confirmed. */
export function cancelConnect(request: ConnectRequest) {
  const url = new URL(request.redirectUri)
  url.searchParams.append("error", "access_denied")
  url.searchParams.append("state", request.state)
  location.assign(url.toString())
}
