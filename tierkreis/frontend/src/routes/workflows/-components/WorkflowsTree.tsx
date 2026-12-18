import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import type { WorkflowDisplay } from "@/data/api_types";
import { attemptStatus, latestAttempt, runPhrase } from "@/data/workflows";
import { Link } from "@tanstack/react-router";
import { ChevronRight } from "lucide-react";
import type { ToggleEvent } from "react";
import { AttemptHistoryStrip } from "../../monitor/-components/AttemptHistory";
import { LoadingRow } from "./row";
import { AttemptsTable } from "./table";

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

function RunRow({ run, targetVersion }: {
  run: WorkflowDisplay["runs"][number];
  targetVersion: string;
}) {
  return (
    <details className="group/run" {...expansionProps(`run:${run.workflow_run_id}`)}>
      <summary className="flex cursor-pointer list-none items-center gap-2 rounded-sm bg-muted/40 px-3 py-1.5 font-medium [&::-webkit-details-marker]:hidden">
        <ChevronRight aria-hidden="true" className="size-4 shrink-0 text-muted-foreground group-open/run:rotate-90" />
        <span className="min-w-0 break-all" title={run.workflow_run_id}>
          {runPhrase(run.workflow_run_id)}
        </span>
      </summary>
      {run.attempts.length === 0 ? (
        <p className="px-3 py-2 text-muted-foreground">No attempts yet.</p>
      ) : (
        <div className="overflow-x-auto">
          <AttemptsTable data={run.attempts} runId={run.workflow_run_id} targetVersion={targetVersion} />
        </div>
      )}
    </details>
  );
}

export function WorkflowsTree({ workflows, isLoading, targetVersion }: {
  workflows: WorkflowDisplay[];
  isLoading: boolean;
  targetVersion: string;
}) {
  if (isLoading) {
    return (
      <table aria-label="Loading workflows">
        <tbody>
          <LoadingRow />
        </tbody>
      </table>
    );
  }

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
                      <span className="min-w-0 font-semibold wrap-anywhere" title={workflow.workflow_id}>
                        {workflow.name || workflow.workflow_id}
                      </span>
                      <span className="text-muted-foreground">{runCount} {runCount === 1 ? "run" : "runs"}</span>
                      {latestStatus && <span className={latestStatus.className}>Last: {latestStatus.label}</span>}
                    </span>
                    <AttemptHistoryStrip workflow={workflow} />
                  </summary>
                  <div className="space-y-2 border-t p-3">
                    {runCount === 0 ? (
                      <div className="flex flex-wrap items-center gap-3">
                        <p className="text-muted-foreground">No runs yet.</p>
                        <Link
                          className="underline underline-offset-2"
                          to="/workflows/$wid/nodes/$loc"
                          params={{ wid: workflow.workflow_id, loc: "-" }}
                        >
                          View Graph Definition
                        </Link>
                      </div>
                    ) : (
                      workflow.runs.map((run) => (
                        <RunRow key={run.workflow_run_id} run={run} targetVersion={targetVersion} />
                      ))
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
