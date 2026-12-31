/** What the room's and the call's state machines share: the snapshot, its listeners and errors. */

export interface Store<S> {
  snapshot: S;
  readonly listeners: Set<() => void>;
}

export function set<S>(store: Store<S>, patch: Partial<S>): void {
  store.snapshot = { ...store.snapshot, ...patch };
  for (const listener of store.listeners) listener();
}

export function subscribe<S>(store: Store<S>, listener: () => void): () => void {
  store.listeners.add(listener);
  return () => store.listeners.delete(listener);
}

/** `cause` as `{ code, message }`: its own code when `known` holds it, else `fallback`. */
export function codedError<C extends string>(
  cause: unknown,
  sessionError: abstract new (...args: never[]) => Error & { readonly code: C },
  known: ReadonlySet<string>,
  fallback: C,
): { code: C; message: string } {
  if (cause instanceof sessionError) return { code: cause.code, message: cause.message };
  const message = cause instanceof Error ? cause.message : String(cause);
  const code = (cause as { code?: unknown } | null)?.code;
  return {
    code: typeof code === "string" && known.has(code) ? (code as C) : fallback,
    message,
  };
}
