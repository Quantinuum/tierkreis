import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import type { WorkflowDisplay } from "@/data/api_types";
import { attemptStatus, latestAttempt } from "@/data/workflows";
import { Link } from "@tanstack/react-router";
import { ChevronRight } from "lucide-react";
import type { ToggleEvent } from "react";
import { AttemptHistoryStrip } from "./AttemptHistory";

const startTimeFormatter = new Intl.DateTimeFormat(undefined, { dateStyle: "short", timeStyle: "short" });

// Keep disclosures open across route changes that unmount the workflow tree.
const expandedRows = new Set<string>();

function expansionProps(rowKey: string) {
  return {
    open: expandedRows.has(rowKey),
    onToggle(event: ToggleEvent<HTMLDetailsElement>) {
      if (event.target !== event.currentTarget) return;
      if (event.currentTarget.open) expandedRows.add(rowKey);
      else expandedRows.delete(rowKey);
    },
  };
}

function RunRow({ run }: { run: WorkflowDisplay["runs"][number] }) {
  return (
    <details className="group/run" {...expansionProps(`run:${run.workflow_run_id}`)}>
      <summary className="flex cursor-pointer list-none items-center gap-2 rounded-sm bg-muted/40 px-3 py-1.5 font-medium [&::-webkit-details-marker]:hidden">
        <ChevronRight aria-hidden="true" className="size-4 shrink-0 text-muted-foreground group-open/run:rotate-90" />
        <span className="min-w-0 break-all">Run {run.workflow_run_id}</span>
      </summary>
      {run.attempts.length === 0 ? (
        <p className="px-3 py-2 text-muted-foreground">No attempts yet.</p>
      ) : (
        <ul className="divide-y">
          {run.attempts.map((attempt) => {
            const status = attemptStatus(attempt);
            const startTime = Date.parse(attempt.start_time ?? "");

            return (
              <li key={attempt.attempt} className="grid grid-cols-2 gap-x-3 gap-y-1 px-3 py-2 sm:grid-cols-3 sm:pl-9">
                <Link
                  className="w-fit underline underline-offset-2"
                  to="/runs/$wrid/nodes/$loc"
                  params={{ wrid: run.workflow_run_id, loc: "-" }}
                  search={{ attempt: attempt.attempt }}
                >
                  Attempt {attempt.attempt}
                </Link>
                <span className={status.className}>{status.label}</span>
                {Number.isFinite(startTime) ? (
                  <time dateTime={new Date(startTime).toISOString()}>{startTimeFormatter.format(startTime)}</time>
                ) : (
                  <span className="text-muted-foreground">Start time unavailable</span>
                )}
              </li>
            );
          })}
        </ul>
      )}
    </details>
  );
}

export function WorkflowsTree({ workflows }: { workflows: WorkflowDisplay[] }) {
  return (
    <Card>
      <CardHeader>
        <CardTitle><h2>Workflows, runs &amp; attempts</h2></CardTitle>
      </CardHeader>
      <CardContent>
        {workflows.length === 0 ? (
          <div className="space-y-1 text-sm">
            <p className="font-semibold">No workflows yet</p>
            <p className="text-muted-foreground">Save or run a workflow from your Tierkreis project to see it here.</p>
          </div>
        ) : (
          <div className="space-y-2 text-sm">
            {workflows.map((workflow) => {
              const runCount = workflow.runs.length;
              const latest = latestAttempt(workflow);
              const latestStatus = latest && attemptStatus(latest);

              return (
                <details
                  key={workflow.workflow_id}
                  className="group/workflow rounded-md border"
                  {...expansionProps(`workflow:${workflow.workflow_id}`)}
                >
                  <summary className="flex cursor-pointer list-none items-center gap-2 rounded-md p-3 hover:bg-muted/40 [&::-webkit-details-marker]:hidden">
                    <ChevronRight aria-hidden="true" className="size-4 shrink-0 text-muted-foreground group-open/workflow:rotate-90" />
                    <span className="flex min-w-0 flex-wrap items-baseline gap-x-3 gap-y-1">
                      <span className="min-w-0 font-semibold wrap-anywhere">{workflow.name || workflow.workflow_id}</span>
                      <span className="text-muted-foreground">{runCount} {runCount === 1 ? "run" : "runs"}</span>
                      {latestStatus && <span className={latestStatus.className}>Last: {latestStatus.label}</span>}
                    </span>
                    <AttemptHistoryStrip workflow={workflow} />
                  </summary>
                  <div className="space-y-2 border-t p-3">
                    {runCount === 0 ? (
                      <p className="text-muted-foreground">No runs yet.</p>
                    ) : (
                      workflow.runs.map((run) => <RunRow key={run.workflow_run_id} run={run} />)
                    )}
                  </div>
                </details>
              );
            })}
          </div>
        )}
      </CardContent>
    </Card>
  );
}
