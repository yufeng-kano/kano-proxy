import { afterEach, beforeEach, expect, it, vi } from "vitest"
const { request } = vi.hoisted(() => ({ request: vi.fn() }))
vi.mock("@/services/api", () => ({ request }))
import { approveConnect, cancelConnect, checkConnect } from "../src/connect/client"

const REDIRECT = "https://example-app.example.test/api/kano/callback"
const valid = {
  response_type: "code",
  client_id: "example-app",
  redirect_uri: REDIRECT,
  state: "opaque state",
  code_challenge: "E".repeat(43),
  code_challenge_method: "S256",
}
const failure = (status: number) => Object.assign(new Error("refused"), { status })

beforeEach(() => {
  request.mockReset()
  vi.stubGlobal("location", { assign: vi.fn() })
})
afterEach(() => vi.unstubAllGlobals())

it("never asks the server or navigates for a request it does not support", async () => {
  for (const query of [
    { ...valid, response_type: "token" },
    { ...valid, code_challenge_method: "plain" },
    { ...valid, state: "" },
    { ...valid, state: ["a", "b"] },
    { ...valid, code_challenge: "short" },
    { ...valid, client_id: undefined },
  ]) {
    expect(await checkConnect(query as never)).toEqual({ status: "invalid" })
  }
  expect(request).not.toHaveBeenCalled()
  expect(location.assign).not.toHaveBeenCalled()
})

it("shows an error and stays put when the server does not confirm the app", async () => {
  request.mockRejectedValueOnce(failure(404))
  expect(await checkConnect({ ...valid, redirect_uri: "https://evil.example/cb" })).toEqual({ status: "invalid" })
  expect(request.mock.calls[0][0]).toBe(`/api/connect/clients/example-app?redirect_uri=${encodeURIComponent("https://evil.example/cb")}`)
  request.mockRejectedValueOnce(failure(503))
  expect(await checkConnect(valid)).toEqual({ status: "unavailable" })
  request.mockRejectedValueOnce(new TypeError("network"))
  expect(await checkConnect(valid)).toEqual({ status: "failed" })
  expect(location.assign).not.toHaveBeenCalled()
})

it("approves with S256 and follows the server's redirect; cancel denies with the state", async () => {
  request.mockResolvedValueOnce({ id: "example-app", name: "Example App" })
  const check = await checkConnect(valid)
  if (check.status !== "ready") throw new Error(`unexpected ${check.status}`)
  expect(check.app.name).toBe("Example App")

  request.mockResolvedValueOnce({ redirect_to: `${REDIRECT}?code=c&state=s` })
  await approveConnect(check.request)
  expect(JSON.parse(request.mock.calls[1][1].body)).toEqual({
    client_id: "example-app",
    redirect_uri: REDIRECT,
    state: "opaque state",
    code_challenge: "E".repeat(43),
    code_challenge_method: "S256",
  })
  expect(location.assign).toHaveBeenLastCalledWith(`${REDIRECT}?code=c&state=s`)

  cancelConnect(check.request)
  const denied = new URL(vi.mocked(location.assign).mock.lastCall![0] as string)
  expect(`${denied.origin}${denied.pathname}`).toBe(REDIRECT)
  expect(Object.fromEntries(denied.searchParams)).toEqual({ error: "access_denied", state: "opaque state" })
})
