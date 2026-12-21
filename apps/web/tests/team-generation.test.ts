import { expect, it } from "vitest"
import { useGeneration } from "../src/teams/generation"

it("drops the previous account's delayed answer and keeps the new one", async () => {
  const { bump, capture } = useGeneration()
  let view = ""
  let answerFirst!: () => void
  const first = (async () => {
    const fresh = capture()
    await new Promise<void>(resolve => { answerFirst = resolve })
    if (fresh()) view = "first"
  })()

  // The account switches while the first request is still in flight.
  bump()
  await (async () => {
    const fresh = capture()
    await Promise.resolve()
    if (fresh()) view = "second"
  })()

  answerFirst()
  await first
  expect(view).toBe("second")
})

it("counts each page instance on its own", () => {
  const page = useGeneration()
  const other = useGeneration()
  const fresh = page.capture()
  other.bump()
  expect(fresh()).toBe(true)
})
