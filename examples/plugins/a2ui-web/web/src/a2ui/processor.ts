/**
 * The page's side of the protocol: a `MessageProcessor` over the shadcn
 * catalog, plus the transport helpers the page talks to the customer web
 * server (`src/web.rs`) with.
 *
 * Inbound: the SSE stream carries the engine's `type: "ui"` messages; every
 * `inputs.a2ui` envelope goes into the processor. Outbound: the renderer's
 * action (`{ version, action }` wire message) is posted to `/api/agent`,
 * which maps it onto the engine's actions.
 */
import { MessageProcessor, type ActionPayload, type SurfaceModel } from "@a2ui/web_core";
import type { ReactCatalogComponent } from "@a2ui/react";
import { shadcnCatalog } from "@/a2ui/catalog";

/** One rendered a2ui surface, as the surface list state holds it. */
export type UiSurface = SurfaceModel<ReactCatalogComponent>;
export type UiProcessor = MessageProcessor<ReactCatalogComponent>;

export type WireAction = {
  name: string;
  surfaceId?: string;
  sourceComponentId?: string;
  context?: Record<string, unknown>;
  userMessage?: string;
};

export type WireMessage = { version: "1.0"; action: WireAction };

export type ServerReply = {
  ok?: boolean;
  error?: string;
  pid?: string;
  reply?: unknown;
  envelope?: unknown;
};

export function createProcessor(
  onAction: (action: ActionPayload) => void,
): UiProcessor {
  return new MessageProcessor([shadcnCatalog], onAction);
}

export async function post(url: string, body: unknown): Promise<ServerReply> {
  const response = await fetch(url, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  const reply = (await response.json().catch(() => ({}))) as ServerReply;
  if (!response.ok) {
    throw new Error(reply.error ?? String(response.status));
  }
  return reply;
}

export async function startRun(): Promise<ServerReply> {
  return post("/api/start", {});
}

/** Ask the agent side for the declared UI of the act that just parked. */
export async function fetchUi(pid: string, tid: string): Promise<ServerReply> {
  return post("/api/agent", { message: { name: "ui:fetch" }, pid, tid });
}

export function connectEvents(
  onMessage: (message: Record<string, unknown>) => void,
  onError: (error: Event) => void,
): EventSource {
  const source = new EventSource("/events");
  source.onmessage = (event) => onMessage(JSON.parse(event.data));
  source.onerror = onError;
  return source;
}
