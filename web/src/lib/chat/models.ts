import { useEffect, useState } from "react";
import { type GatewayClient, errorMessage } from "@/lib/api";
import type { ChatModel } from "@/types/chat";

interface Entry {
  models: ChatModel[] | null;
  error: string | null;
  at: number;
}

/** Model lists are read again after this long. */
const FRESH_MS = 60_000;
const cache = new Map<string, Entry>();
const pending = new Map<string, Promise<void>>();

function keyOf(client: GatewayClient, instance: string | null): string {
  return JSON.stringify([client.demo, client.origin, instance]);
}

function load(client: GatewayClient, instance: string | null): Promise<void> {
  const key = keyOf(client, instance);
  const running = pending.get(key);
  if (running) return running;
  const promise = client
    .chatModels(instance)
    .then(
      (models) => {
        cache.set(key, { models, error: null, at: Date.now() });
      },
      (err: unknown) => {
        const previous = cache.get(key);
        cache.set(key, { models: previous?.models ?? null, error: errorMessage(err), at: Date.now() });
      },
    )
    .finally(() => pending.delete(key));
  pending.set(key, promise);
  return promise;
}

/** The models a target can use: the default graph's (`null`) or one instance's. */
export function useChatModels(
  client: GatewayClient,
  instance: string | null,
  enabled = true,
): { models: ChatModel[] | null; error: string | null; loading: boolean } {
  const key = keyOf(client, instance);
  const [, setTick] = useState(0);
  const entry = cache.get(key);

  useEffect(() => {
    if (!enabled) return;
    const current = cache.get(key);
    if (current && Date.now() - current.at < FRESH_MS) return;
    let live = true;
    void load(client, instance).then(() => {
      if (live) setTick((n) => n + 1);
    });
    return () => {
      live = false;
    };
  }, [client, instance, key, enabled]);

  return {
    models: entry?.models ?? null,
    error: entry?.error ?? null,
    loading: enabled && entry === undefined,
  };
}
