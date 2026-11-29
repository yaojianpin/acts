import { useCallback, useEffect, useRef, useState } from "react";
import { A2uiSurface } from "@a2ui/react";
import type { ActionPayload } from "@a2ui/web_core";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import {
  Card,
  CardContent,
  CardDescription,
  CardHeader,
  CardTitle,
} from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Label } from "@/components/ui/label";
import { Separator } from "@/components/ui/separator";
import {
  connectEvents,
  createProcessor,
  fetchUi,
  loadModels,
  login,
  logout,
  startModel,
  type Auth,
  type ModelRow,
  type ServerReply,
  type UiProcessor,
  type UiSurface,
} from "@/a2ui/processor";

type ActEvent = { kind: "act"; state: string; name: string; pid: string; tid: string };
type UiEvent = { kind: "ui"; state: string; pid: string; tid: string; envelope: unknown };
type WorkflowEvent = {
  kind: "workflow";
  state: string;
  pid: string;
  tid: string;
  outputs?: unknown;
};
type StreamEvent = ActEvent | UiEvent | WorkflowEvent;

/** The workflow states that mean the run settled. */
const SETTLED: Record<string, true> = {
  completed: true,
  error: true,
  aborted: true,
  cancelled: true,
};

const MAX_LOG_LINES = 300;
const AUTH_KEY = "a2ui-auth";

/** The login survives a reload; the server session is validated by `/api/models`. */
function readAuth(): Auth | null {
  try {
    const raw = sessionStorage.getItem(AUTH_KEY);
    return raw ? (JSON.parse(raw) as Auth) : null;
  } catch {
    return null;
  }
}

function saveAuth(auth: Auth | null) {
  if (auth) sessionStorage.setItem(AUTH_KEY, JSON.stringify(auth));
  else sessionStorage.removeItem(AUTH_KEY);
}

export function App() {
  const [auth, setAuth] = useState<Auth | null>(() => readAuth());
  const [models, setModels] = useState<ModelRow[]>([]);
  const [surfaces, setSurfaces] = useState<UiSurface[]>([]);
  const [phase, setPhase] = useState("idle");
  const [run, setRun] = useState<{ pid: string; tid: string } | null>(null);
  const [logLines, setLogLines] = useState<string[]>([]);
  const [starting, setStarting] = useState<string | null>(null);
  const [error, setError] = useState("");
  const [loginUser, setLoginUser] = useState("bob");
  const [loginPassword, setLoginPassword] = useState("bob-pass");

  // callbacks and the processor read the session and the last act through
  // refs, so a login/logout never leaves a stale closure in the renderer
  const authRef = useRef<Auth | null>(auth);
  const runRef = useRef<{ pid: string | null; tid: string | null }>({
    pid: null,
    tid: null,
  });
  authRef.current = auth;

  const log = useCallback((line: string) => {
    setLogLines((lines) => [...lines.slice(-MAX_LOG_LINES + 1), line]);
  }, []);

  const onAction = useCallback(
    (action: ActionPayload) => {
      const current = authRef.current;
      if (!current) return;
      // the surface id is `{pid}/{tid}`: an action belongs to the act that
      // rendered it, so concurrently parked runs stay separate
      const [surfacePid, surfaceTid] = action.surfaceId?.split("/") ?? [];
      const pid = surfacePid ?? runRef.current.pid;
      const tid = surfaceTid ?? runRef.current.tid;
      log(`action ${action.name} ${JSON.stringify(action.context ?? {})}`);
      void fetch("/api/agent", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          session: current.session,
          message: { version: "1.0", action },
          pid,
          tid,
        }),
      })
        .then((response) => response.json() as Promise<ServerReply>)
        .then((reply) => {
          if (reply.error) log(`error ${reply.error}`);
        })
        .catch((fetchError: unknown) => log(`error ${String(fetchError)}`));
    },
    [log],
  );

  const [processor, setProcessor] = useState<UiProcessor>(() =>
    createProcessor(onAction),
  );

  // replicate the processor's surface set into React state
  useEffect(() => {
    const sync = () =>
      setSurfaces(Array.from(processor.model.surfacesMap.values()));
    sync();
    const created = processor.onSurfaceCreated(sync);
    const deleted = processor.onSurfaceDeleted(sync);
    return () => {
      created.unsubscribe();
      deleted.unsubscribe();
    };
  }, [processor]);

  // restore/validate the logged-in session: the model catalog call is also
  // the session probe (a stale id answers "not logged in")
  useEffect(() => {
    if (!auth) return;
    let cancelled = false;
    loadModels(auth.session)
      .then((reply) => {
        if (cancelled) return;
        if (reply.error || !reply.ok) throw new Error(reply.error ?? "model list failed");
        setModels(reply.models ?? []);
      })
      .catch((loadError: unknown) => {
        if (cancelled) return;
        setError(loadError instanceof Error ? loadError.message : String(loadError));
        saveAuth(null);
        setAuth(null);
      });
    return () => {
      cancelled = true;
    };
  }, [auth]);

  // Inbound: one SSE stream per login; the engine session's events feed the
  // processor, the act/done notices drive the status line and the
  // `ui:fetch` the renderer needs when a new act parks.
  useEffect(() => {
    if (!auth) return;
    const session = auth.session;
    const handle = async (event: StreamEvent) => {
      if (event.kind === "act" && event.state === "created") {
        runRef.current = { pid: event.pid, tid: event.tid };
        setRun({ pid: event.pid, tid: event.tid });
        setPhase(`waiting: ${event.name}`);
        log(`act parked: ${event.name} (${event.tid})`);
        try {
          await fetchUi(session, event.pid, event.tid);
        } catch (fetchError) {
          // a step without a declaration (e.g. a transform step) is not a
          // rendering surface; anything else is a real failure
          const text =
            fetchError instanceof Error ? fetchError.message : String(fetchError);
          if (!text.includes("declares no ui")) log(`error ${text}`);
        }
      } else if (event.kind === "ui" && event.envelope) {
        try {
          await processor.processMessagesAsync(event.envelope);
        } catch (processError) {
          // the design's §7 contract: `createSurface` may be replayed on an
          // existing surface (transport redelivery); the page is the
          // idempotent-replay guard, so that rejection is not an error
          const text =
            processError instanceof Error ? processError.message : String(processError);
          if (!/already exists/i.test(text)) log(`error ${text}`);
        }
      } else if (event.kind === "workflow" && SETTLED[event.state]) {
        setPhase(`settled: ${event.state}`);
        log(
          `run settled: ${event.state} outputs=${JSON.stringify(event.outputs ?? {})}`,
        );
      }
    };
    const source = connectEvents(
      session,
      (message) => void handle(message as unknown as StreamEvent),
      () => log("error: the event stream dropped"),
    );
    return () => source.close();
  }, [auth, processor, log]);

  const onLogin = async () => {
    setError("");
    try {
      const reply = await login(loginUser.trim(), loginPassword);
      if (!reply.ok || !reply.session || !reply.user) {
        throw new Error(reply.error ?? "login failed");
      }
      const next = { session: reply.session, user: reply.user };
      saveAuth(next);
      setModels([]);
      setSurfaces([]);
      setProcessor(createProcessor(onAction));
      setAuth(next);
      log(`logged in as ${reply.user}`);
    } catch (loginError) {
      setError(loginError instanceof Error ? loginError.message : String(loginError));
    }
  };

  const onLogout = () => {
    const current = auth;
    saveAuth(null);
    setAuth(null);
    setModels([]);
    setSurfaces([]);
    setProcessor(createProcessor(onAction));
    runRef.current = { pid: null, tid: null };
    setRun(null);
    setPhase("idle");
    if (current) void logout(current.session).catch(() => undefined);
  };

  const onStart = async (model: ModelRow) => {
    if (!auth) return;
    setStarting(model.id);
    setError("");
    try {
      const reply = await startModel(auth.session, model.id);
      log(`start ${model.id} -> ${JSON.stringify(reply)}`);
      if (reply.error) setError(reply.error);
    } catch (startError) {
      setError(startError instanceof Error ? startError.message : String(startError));
    } finally {
      setStarting(null);
    }
  };

  if (!auth) {
    return (
      <div className="mx-auto flex min-h-screen max-w-md flex-col justify-center gap-4 p-6">
        <Card>
          <CardHeader>
            <CardTitle>acts × a2ui</CardTitle>
            <CardDescription>
              Sign in to open your own engine session, model scope and render
              stream.
            </CardDescription>
          </CardHeader>
          <CardContent className="flex flex-col gap-4">
            <form
              className="flex flex-col gap-3"
              onSubmit={(event) => {
                event.preventDefault();
                void onLogin();
              }}
            >
              <div className="flex flex-col gap-1.5">
                <Label htmlFor="user">User</Label>
                <Input
                  id="user"
                  autoComplete="username"
                  value={loginUser}
                  onChange={(event) => setLoginUser(event.target.value)}
                />
              </div>
              <div className="flex flex-col gap-1.5">
                <Label htmlFor="password">Password</Label>
                <Input
                  id="password"
                  type="password"
                  autoComplete="current-password"
                  value={loginPassword}
                  onChange={(event) => setLoginPassword(event.target.value)}
                />
              </div>
              {error ? <p className="text-sm text-destructive">{error}</p> : null}
              <Button type="submit">sign in</Button>
            </form>
            <Separator />
            <div className="text-xs text-muted-foreground">
              <p>Demo accounts:</p>
              <p>
                <code>alice / alice-pass</code> — asset approval
                (`acts:form:asset`)
              </p>
              <p>
                <code>bob / bob-pass</code> — order wizard with data sources
                (`acts:form:wizard`)
              </p>
            </div>
          </CardContent>
        </Card>
      </div>
    );
  }

  return (
    <div className="mx-auto flex max-w-3xl flex-col gap-4 p-6">
      <header className="flex items-center justify-between">
        <div>
          <h1 className="text-lg font-semibold">acts × a2ui</h1>
          <p className="text-sm text-muted-foreground">
            login-scoped model catalog, declared step UI over SSE,
            @a2ui/react on shadcn/ui
          </p>
        </div>
        <div className="flex items-center gap-2">
          <Badge variant="secondary">{phase}</Badge>
          {run ? <Badge variant="outline">{run.tid}</Badge> : null}
          <Badge>{auth.user}</Badge>
          <Button variant="ghost" size="sm" onClick={onLogout}>
            sign out
          </Button>
        </div>
      </header>

      <Card>
        <CardHeader>
          <CardTitle>models</CardTitle>
          <CardDescription>
            every deployed model; the ones this user may start are enabled
          </CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-2">
          {models.length === 0 ? (
            <p className="text-sm text-muted-foreground">loading models…</p>
          ) : (
            models.map((model) => {
              const allowed = model.allowed;
              return (
                <div
                  key={model.id}
                  className="flex items-center justify-between gap-3 rounded-md border p-3"
                >
                  <div>
                    <div className="font-medium">{model.name || model.id}</div>
                    <div className="text-xs text-muted-foreground">
                      {model.desc || model.id} · {model.rn || "no rn"}
                    </div>
                  </div>
                  <Button
                    size="sm"
                    disabled={!allowed || starting === model.id}
                    onClick={() => void onStart(model)}
                  >
                    {starting === model.id
                      ? "starting…"
                      : allowed
                        ? "start"
                        : "not permitted"}
                  </Button>
                </div>
              );
            })
          )}
          {error ? <p className="text-sm text-destructive">{error}</p> : null}
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <CardTitle>surface</CardTitle>
          <CardDescription>
            the engine renders each parked act's declared UI here; a
            multi-step model advances as each form submits
          </CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-4">
          {surfaces.length === 0 ? (
            <p className="text-sm text-muted-foreground">
              start a model to see the declared UI
            </p>
          ) : (
            surfaces.map((surface) => (
              <A2uiSurface key={surface.id} surface={surface} />
            ))
          )}
        </CardContent>
      </Card>

      <Card>
        <CardHeader>
          <CardTitle>event log</CardTitle>
          <CardDescription>SSE messages and action replies</CardDescription>
        </CardHeader>
        <CardContent>
          <Separator className="mb-3" />
          <pre
            aria-live="polite"
            className="max-h-56 overflow-auto rounded-md bg-muted p-3 font-mono text-xs whitespace-pre-wrap"
          >
            {logLines.length === 0 ? "no events yet" : logLines.join("\n")}
          </pre>
        </CardContent>
      </Card>
    </div>
  );
}
