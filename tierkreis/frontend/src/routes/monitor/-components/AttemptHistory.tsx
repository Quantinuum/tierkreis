import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import type { WorkflowDisplay } from "@/data/api_types";
import { cn } from "@/lib/utils";

const WEEKS = 20;
const DAY_MS = 24 * 60 * 60 * 1000;
const dateFormatter = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeZone: "UTC" });

const emptyColor = "border border-border";
const ranColors = ["bg-nexus-green/50", "bg-nexus-green/70", "bg-nexus-green/85", "bg-nexus-green"];
const failedColors = ["bg-nexus-red/50", "bg-nexus-red/70", "bg-nexus-red/85", "bg-nexus-red"];

function countAttemptsByDay(workflows: WorkflowDisplay[]) {
  const history = new Map<number, { count: number; latestStart: number; latestFailed: boolean }>();

  for (const { runs } of workflows) {
    for (const { attempts } of runs) {
      for (const attempt of attempts) {
        const start = Date.parse(attempt.start_time ?? "");
        if (!Number.isFinite(start)) continue;

        const day = Math.floor(start / DAY_MS) * DAY_MS;
        const previous = history.get(day);
        const failed = Boolean(attempt.error_time) || attempt.errors.length > 0;

        history.set(day, {
          count: (previous?.count ?? 0) + 1,
          latestStart: Math.max(previous?.latestStart ?? start, start),
          latestFailed: previous && previous.latestStart >= start ? previous.latestFailed : failed,
        });
      }
    }
  }

  return history;
}

export function AttemptHistory({ workflows }: { workflows: WorkflowDisplay[] }) {
  const history = countAttemptsByDay(workflows);
  const today = new Date();
  today.setUTCHours(0, 0, 0, 0);
  const firstDay = today.getTime() - ((WEEKS - 1) * 7 + today.getUTCDay()) * DAY_MS;
  const days = Array.from({ length: (today.getTime() - firstDay) / DAY_MS + 1 }, (_, index) => {
    const date = firstDay + index * DAY_MS;
    return { date, entry: history.get(date) };
  });
  const hasRecentAttempts = days.some(({ entry }) => entry !== undefined);

  return (
    <Card>
      <CardHeader>
        <CardTitle><h2>Attempt history</h2></CardTitle>
      </CardHeader>
      <CardContent>
        {hasRecentAttempts ? (
          <>
            <ol
              role="list"
              aria-label="Daily attempt starts, UTC"
              tabIndex={0}
              className="grid grid-flow-col grid-rows-7 auto-cols-max gap-1 overflow-x-auto pb-1"
            >
              {days.map(({ date, entry }) => {
                const count = entry?.count ?? 0;
                const level = count <= 1 ? 0 : count <= 3 ? 1 : count <= 6 ? 2 : 3;
                const color = entry ? (entry.latestFailed ? failedColors : ranColors)[level] : emptyColor;
                const label = `${dateFormatter.format(date)}: ${count} ${count === 1 ? "attempt" : "attempts"}${entry?.latestFailed ? " (latest failed)" : ""}`;

                return (
                  <li key={date} title={label} className={cn("size-3 rounded-full", color)}>
                    <span className="sr-only">{label}</span>
                  </li>
                );
              })}
              {Array.from({ length: WEEKS * 7 - days.length }, (_, index) => (
                <li key={`future-${index}`} aria-hidden="true" className={cn("size-3 rounded-full", emptyColor)} />
              ))}
            </ol>
            <div className="mt-2 flex flex-wrap gap-x-3 gap-y-1 text-xs text-muted-foreground">
              <span className="flex items-center gap-1">
                <span aria-hidden="true" className={cn("size-3 rounded-full", emptyColor)} />
                No attempts
              </span>
              <span className="flex items-center gap-1">
                <span aria-hidden="true" className="size-3 rounded-full bg-nexus-green" />
                Ran
              </span>
              <span className="flex items-center gap-1">
                <span aria-hidden="true" className="size-3 rounded-full bg-nexus-red" />
                Latest failed
              </span>
            </div>
          </>
        ) : (
          <p className="text-sm text-muted-foreground">
            {history.size === 0
              ? "History will appear after the first attempt starts."
              : `No attempts started in the last ${WEEKS} calendar weeks.`}
          </p>
        )}
      </CardContent>
    </Card>
  );
}
