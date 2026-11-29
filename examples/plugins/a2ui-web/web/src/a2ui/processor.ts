/**
 * The page's side of the protocol: a `MessageProcessor` over the shadcn
 * catalog, plus the transport helpers the page talks to the customer web
 * server (`src/web.rs`) with.
 *
 * Inbound: the SSE stream carries the engine's `type: "ui"` messages; every
 * `inputs.a2ui` envelope goes into the processor. Outbound: the renderer's
 * action (`{ version, action }` wire message) is posted to `/api/agent`,
 * which maps it onto the engine's actions under the logged-in session.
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

/** A logged-in browser session (`/api/login`). */
export type Auth = { session: string; user: string };

/** One row of the model catalog (`/api/models`). */
export type ModelRow = {
  id: string;
  name: string;
  desc: string;
  /** the model's resource name (display) */
  rn: string;
  /** whether this web user may start it (the server's allowlist) */
  allowed: boolean;
};

export type LoginReply = {
  ok?: boolean;
  error?: string;
  session?: string;
  user?: string;
};

export type ModelsReply = {
  ok?: boolean;
  error?: string;
  user?: string;
  models?: ModelRow[];
};

export function createProcessor(
  onAction: (action: ActionPayload) => void,
): UiProcessor {
  return new MessageProcessor([shadcnCatalog], onAction);
}

export async function post<T = ServerReply>(
  url: string,
  body: unknown,
): Promise<T> {
  const response = await fetch(url, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  const reply = (await response.json().catch(() => ({}))) as {
    error?: string;
  };
  if (!response.ok) {
    throw new Error(reply.error ?? String(response.status));
  }
  return reply as T;
}

export async function login(
  user: string,
  password: string,
): Promise<LoginReply> {
  return post<LoginReply>("/api/login", { user, password });
}

export async function logout(session: string): Promise<ServerReply> {
  return post("/api/logout", { session });
}

/** The logged-in user's patterns plus every deployed model. */
export async function loadModels(session: string): Promise<ModelsReply> {
  const response = await fetch(
    `/api/models?session=${encodeURIComponent(session)}`,
  );
  const reply = (await response.json().catch(() => ({}))) as ModelsReply;
  if (!response.ok) {
    throw new Error(reply.error ?? String(response.status));
  }
  return reply;
}

/** Start one deployed model as the logged-in user. */
export async function startModel(
  session: string,
  model: string,
): Promise<ServerReply> {
  return post("/api/start", { session, model });
}

/** Ask the engine for the declared UI of the act that just parked. */
export async function fetchUi(
  session: string,
  pid: string,
  tid: string,
): Promise<ServerReply> {
  return post("/api/agent", {
    session,
    message: { name: "ui:fetch" },
    pid,
    tid,
  });
}

export function connectEvents(
  session: string,
  onMessage: (message: Record<string, unknown>) => void,
  onError: (error: Event) => void,
): EventSource {
  const source = new EventSource(
    `/events?session=${encodeURIComponent(session)}`,
  );
  source.onmessage = (event) => onMessage(JSON.parse(event.data));
  source.onerror = onError;
  return source;
}
