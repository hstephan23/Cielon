import { runInDurableObject } from "cloudflare:test";

/**
 * Force-evict a Durable Object instance inside workerd via `state.abort()`,
 * discarding all in-memory fields while preserving SQLite storage and
 * hibernatable WebSocket attachments for the next cold wake.
 */
export const evictDo = async <T extends Rpc.DurableObjectBranded | undefined = undefined>(
  stub: DurableObjectStub<T>,
  reason = "simulated DO eviction"
): Promise<void> => {
  try {
    await runInDurableObject(stub, (_instance, state) => {
      state.abort(reason);
    });
  } catch {
    // `state.abort()` terminates the in-flight invocation by design.
  }
};
