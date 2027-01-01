/** What `runPool` did with each item. */
export interface PoolResult<T> {
  done: T[];
  failed: { item: T; error: unknown }[];
  /** Left alone, because one before them failed. */
  notStarted: T[];
}

/**
 * Runs `work` on the items in order, at most `limit` at a time. After a
 * failure nothing new starts; what's running then is waited for, so more
 * than one can fail and some may still be done.
 */
export async function runPool<T>(items: readonly T[], limit: number, work: (item: T) => Promise<void>): Promise<PoolResult<T>> {
  const outcomes: ({ error?: unknown; ok: boolean } | undefined)[] = [];
  let next = 0;
  let stopped = false;
  const worker = async () => {
    while (!stopped && next < items.length) {
      const index = next++;
      try {
        await work(items[index]);
        outcomes[index] = { ok: true };
      } catch (error) {
        stopped = true;
        outcomes[index] = { ok: false, error };
      }
    }
  };
  await Promise.all(Array.from({ length: Math.min(Math.max(1, limit), items.length) }, worker));
  const result: PoolResult<T> = { done: [], failed: [], notStarted: [] };
  items.forEach((item, index) => {
    const outcome = outcomes[index];
    if (!outcome) result.notStarted.push(item);
    else if (outcome.ok) result.done.push(item);
    else result.failed.push({ item, error: outcome.error });
  });
  return result;
}
