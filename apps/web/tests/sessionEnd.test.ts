import { afterEach, expect, it, vi } from "vitest"
import { ApiError, fetchMe, getUsageSummary } from "@/services/api"
import { buildUsageRange } from "@/components/overview/dateRange"

const assign = vi.fn()

function answer(status: number, body: unknown, pathname = "/overview", search = "") {
  vi.stubGlobal("window", { location: { pathname, search, assign } })
  vi.stubGlobal("fetch", async () => new Response(JSON.stringify(body), { status }))
}

afterEach(() => {
  assign.mockReset()
  vi.unstubAllGlobals()
})

const summary = () => getUsageSummary(buildUsageRange("day", new Date(2026, 11, 31)))

it("sends a call refused for want of a session to sign-in, keeping the current page", async () => {
  answer(401, { error: "unauthorized" }, "/logs", "?model=a")
  await expect(summary()).rejects.toBeInstanceOf(ApiError)
  expect(assign).toHaveBeenCalledExactlyOnceWith("/login?redirect=%2Flogs%3Fmodel%3Da")
})

it("stays put on the sign-in page, on the session check and on other failures", async () => {
  answer(401, { error: "unauthorized" }, "/login")
  await expect(summary()).rejects.toBeInstanceOf(ApiError)
  answer(401, { user: null })
  expect(await fetchMe()).toBeNull()
  answer(500, { error: "internal_error" })
  await expect(summary()).rejects.toBeInstanceOf(ApiError)
  expect(assign).not.toHaveBeenCalled()
})
