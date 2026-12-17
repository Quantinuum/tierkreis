import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import type { WorkflowDisplay } from "@/data/api_types";
import { cn } from "@/lib/utils";

const WEEKS = 20;
const DAY_MS = 24 * 60 * 60 * 1000;
const dateFormatter = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeZone: "UTC" });

const emptyColor = "border border-border";
const ranColors = ["bg-nexus-green/50", "bg-nexus-green/70", "bg-nexus-green/85", "bg-nexus-green"];
const failedColors = ["bg-nexus-red/50", "bg-nexus-red/70", "bg-nexus-red/85", "bg-nexus-red"];

// Supplies each dot's attempt count and latest outcome in both history views.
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

// Builds one Sunday-to-Saturday column per week for the dashboard heatmap and workflow strip.
// Pads the final column with placeholder dots for the rest of the current week.
function buildHistoryCalendar(workflows: WorkflowDisplay[], weeks: number) {
  const history = countAttemptsByDay(workflows);
  const today = new Date();
  today.setUTCHours(0, 0, 0, 0);
  const firstDay = today.getTime() - ((weeks - 1) * 7 + today.getUTCDay()) * DAY_MS;
  const days = Array.from({ length: weeks * 7 }, (_, index) => {
    const date = firstDay + index * DAY_MS;
    const isFuture = date > today.getTime();
    return { date, isFuture, entry: isFuture ? undefined : history.get(date) };
  });
  return { days, hasAnyAttempts: history.size > 0 };
}

// Generates a dot's color and hover label. The dashboard also exposes the label to screen readers.
function describeDay({ date, entry }: ReturnType<typeof buildHistoryCalendar>["days"][number]) {
  const count = entry?.count ?? 0;
  const level = count <= 1 ? 0 : count <= 3 ? 1 : count <= 6 ? 2 : 3;
  const color = entry ? (entry.latestFailed ? failedColors : ranColors)[level] : emptyColor;
  const label = `${dateFormatter.format(date)}: ${count} ${count === 1 ? "attempt" : "attempts"}${entry?.latestFailed ? " (latest failed)" : ""}`;
  return { color, label };
}

// Renders the compact eight-week grid beside a workflow's name in the tree.
export function AttemptHistoryStrip({ workflow }: { workflow: WorkflowDisplay }) {
  const { days } = buildHistoryCalendar([workflow], 8);

  return (
    <span aria-hidden="true" className="ml-auto hidden shrink-0 grid-flow-col grid-rows-7 gap-0.5 sm:grid">
      {days.map((day) => {
        const { color, label } = describeDay(day);
        return (
          <span key={day.date} title={day.isFuture ? undefined : label} className={cn("size-1.5 rounded-full", color)} />
        );
      })}
    </span>
  );
}

export function AttemptHistory({ workflows }: { workflows: WorkflowDisplay[] }) {
  const { days, hasAnyAttempts } = buildHistoryCalendar(workflows, WEEKS);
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
              {days.map((day) => {
                if (day.isFuture) {
                  return <li key={day.date} aria-hidden="true" className={cn("size-3 rounded-full", emptyColor)} />;
                }
                const { color, label } = describeDay(day);
                return (
                  <li key={day.date} title={label} className={cn("size-3 rounded-full", color)}>
                    <span className="sr-only">{label}</span>
                  </li>
                );
              })}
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
            {hasAnyAttempts
              ? `No attempts started in the last ${WEEKS} calendar weeks.`
              : "History will appear after the first attempt starts."}
          </p>
        )}
      </CardContent>
    </Card>
  );
}
