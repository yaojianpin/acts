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
import { Separator } from "@/components/ui/separator";
import {
  connectEvents,
  createProcessor,
  fetchUi,
  startRun,
  type UiProcessor,
  type UiSurface,
  type ServerReply,
} from "@/a2ui/processor";

type ActEvent = { kind: "act"; state: string; name: string; pid: string; tid: string };
type UiEvent = { kind: "ui"; state: string; pid: string; tid: string; envelope: unknown };
type WorkflowEvent = { kind: "workflow"; state: string; outputs?: unknown };
type StreamEvent = ActEvent | UiEvent | WorkflowEvent;

/** The workflow states that mean the run settled. */
const SETTLED: Record<string, true> = {
  completed: true,
  error: true,
  aborted: true,
  cancelled: true,
};

const MAX_LOG_LINES = 200;

export function App() {
  const processorRef = useRef<UiProcessor | null>(null);
  const runRef = useRef<{ pid: string | null; tid: string | null }>({ pid: null, tid: null });
  if (!processorRef.current) {
    // The renderer's outbound side: one action wire message per interaction,
    // mapped onto the engine's actions by the web server.
    const onAction = (action: ActionPayload) => {
      log(`action ${action.name} ${JSON.stringify(action.context ?? {})}`);
      void fetch("/api/agent", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify({
          message: { version: "1.0", action },
          pid: runRef.current.pid,
          tid: runRef.current.tid,
        }),
      })
        .then((response) => response.json() as Promise<ServerReply>)
        .then((reply) => {
          if (reply.error) log(`error ${reply.error}`);
        })
        .catch((error: unknown) => log(`error ${String(error)}`));
    };
    processorRef.current = createProcessor(onAction);
  }
  const processor = processorRef.current;

  const [surfaces, setSurfaces] = useState<UiSurface[]>([]);
  const [phase, setPhase] = useState("idle");
  const [run, setRun] = useState<{ pid: string; tid: string } | null>(null);
  const [logLines, setLogLines] = useState<string[]>([]);
  const [starting, setStarting] = useState(false);

  const log = useCallback((line: string) => {
    setLogLines((lines) => [...lines.slice(-MAX_LOG_LINES + 1), line]);
  }, []);

  useEffect(() => {
    const sync = () => setSurfaces(Array.from(processor.model.surfacesMap.values()));
    sync();
    const created = processor.onSurfaceCreated(sync);
    const deleted = processor.onSurfaceDeleted(sync);

    // Inbound: one SSE stream for everything; the envelopes feed the
    // processor, the act/done notices drive the status line and the
    // `ui:fetch` the renderer needs when a new act parks.
    const handle = async (event: StreamEvent) => {
      if (event.kind === "act" && event.state === "created") {
        runRef.current = { pid: event.pid, tid: event.tid };
        setRun({ pid: event.pid, tid: event.tid });
        setPhase(`waiting: ${event.name}`);
        log(`act parked: ${event.name} (${event.tid})`);
        try {
          await fetchUi(event.pid, event.tid);
        } catch (error) {
          // a step without a declaration (e.g. a transform step) is not a
          // rendering surface; anything else is a real failure
          const text = error instanceof Error ? error.message : String(error);
          if (!text.includes("declares no ui")) log(`error ${text}`);
        }
      } else if (event.kind === "ui" && event.envelope) {
        try {
          await processor.processMessagesAsync(event.envelope);
        } catch (error) {
          // the design's §7 contract: `createSurface` may be replayed on an
          // existing surface (transport redelivery); the page is the
          // idempotent-replay guard, so that rejection is not an error
          const text = error instanceof Error ? error.message : String(error);
          if (!/already exists/i.test(text)) log(`error ${text}`);
        }
      } else if (event.kind === "workflow" && SETTLED[event.state]) {
        setPhase(`settled: ${event.state}`);
        log(`run settled: ${event.state} outputs=${JSON.stringify(event.outputs ?? {})}`);
      }
    };
    const source = connectEvents(
      (message) => void handle(message as unknown as StreamEvent),
      () => log("error: the event stream dropped"),
    );
    return () => {
      created.unsubscribe();
      deleted.unsubscribe();
      source.close();
    };
  }, [processor, log]);

  const onStart = async () => {
    setStarting(true);
    try {
      const reply = await startRun();
      log(`proc:start -> ${JSON.stringify(reply)}`);
    } catch (error) {
      log(`error ${error instanceof Error ? error.message : String(error)}`);
    } finally {
      setStarting(false);
    }
  };

  return (
    <div className="mx-auto flex max-w-3xl flex-col gap-4 p-6">
      <header className="flex items-center justify-between">
        <div>
          <h1 className="text-lg font-semibold">acts × a2ui</h1>
          <p className="text-sm text-muted-foreground">
            declared step UI over SSE, rendered with @a2ui/react on shadcn/ui
          </p>
        </div>
        <div className="flex items-center gap-2">
          <Badge variant="secondary">{phase}</Badge>
          {run ? <Badge variant="outline">{run.tid}</Badge> : null}
        </div>
      </header>

      <div className="flex items-center gap-3">
        <Button onClick={onStart} disabled={starting}>
          {starting ? "starting…" : "start run"}
        </Button>
        <span className="text-sm text-muted-foreground">
          step 1 submits an asset (type, amount, description); step 2 reviews it
        </span>
      </div>

      <Card>
        <CardHeader>
          <CardTitle>surface</CardTitle>
          <CardDescription>
            the engine renders the parked act's declared UI here
          </CardDescription>
        </CardHeader>
        <CardContent className="flex flex-col gap-4">
          {surfaces.length === 0 ? (
            <p className="text-sm text-muted-foreground">
              start a run to see the declared UI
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
