import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { useWorkflowsQuery } from "@/data/api";
import type { WorkflowDisplay } from "@/data/api_types";
import { cn } from "@/lib/utils";
import { AttemptHistory } from "./AttemptHistory";
import { RunSummary } from "./RunSummary";
import { WorkflowsTree } from "./WorkflowsTree";

const runMetrics = [
  { key: "active", label: "Active runs" },
  { key: "total", label: "Total runs" },
  { key: "withErrors", label: "Runs with errors" },
] as const;

function summarizeRuns(workflows: WorkflowDisplay[]) {
  const total = new Set<string>();
  const withErrors = new Set<string>();
  const active = new Set<string>();

  for (const { runs } of workflows) {
    for (const { workflow_run_id, attempts } of runs) {
      total.add(workflow_run_id);
      if (attempts.some((attempt) => attempt.error_time || attempt.errors.length > 0)) {
        withErrors.add(workflow_run_id);
      }
      if (attempts.some((attempt) =>
        !attempt.complete_time && !attempt.cancelled_time && !attempt.error_time
      )) {
        active.add(workflow_run_id);
      }
    }
  }

  return { total: total.size, withErrors: withErrors.size, active: active.size };
}

export default function MonitorPage() {
  const { data, isError } = useWorkflowsQuery(/* polling interval = */5000);
  const summary = data === undefined ? undefined : summarizeRuns(data);

  return (
    <main className="p-8">
      <h1 className="text-4xl">Monitoring Dashboard</h1>
      <div className="mt-6 flex max-w-4xl flex-col gap-6">
        {isError && (
          <p role="alert" className="text-sm text-nexus-red">
            {summary
              ? "Could not refresh monitoring data. Showing the last available data."
              : "Could not load monitoring data."}
          </p>
        )}
        {!summary && !isError && (
          <p role="status" className="text-sm text-muted-foreground">Loading monitoring data…</p>
        )}
        {data && summary && (
          <>
            <div className="grid gap-4 sm:grid-cols-3">
              {runMetrics.map(({ key, label }) => (
                <Card key={key} className="gap-2 py-4">
                  <CardHeader>
                    <CardTitle className="text-sm font-medium text-muted-foreground">
                      {label}
                    </CardTitle>
                  </CardHeader>
                  <CardContent className={cn(
                    "text-2xl font-semibold tabular-nums",
                    key === "withErrors" && summary.withErrors > 0 && "text-nexus-red",
                  )}>
                    {summary[key]}
                  </CardContent>
                </Card>
              ))}
            </div>
            <RunSummary summary={summary} />
            <AttemptHistory workflows={data} />
            <WorkflowsTree workflows={data} />
          </>
        )}
      </div>
    </main>
  );
}
