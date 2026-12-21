/**
 * Guards a page's async continuations against an account switch: a request the
 * previous user started must not write its answer into the next user's view.
 * Capture before the await, ask again after it, and bump when the account
 * changes — the same counter `state.ts` keeps for the shared team read.
 */
export function useGeneration() {
  let generation = 0
  return {
    /** Call when the signed-in user changes; every capture so far goes stale. */
    bump() {
      generation++
    },
    /** Taken before an await; answers false once the account has moved on. */
    capture() {
      const requested = generation
      return () => generation === requested
    },
  }
}
