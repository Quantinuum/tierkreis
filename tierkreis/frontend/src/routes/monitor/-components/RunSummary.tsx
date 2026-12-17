import { Card, CardContent, CardHeader, CardTitle } from "@/components/ui/card";
import { BarElement, CategoryScale, Chart as ChartJS, LinearScale, Tooltip } from "chart.js";
import { Bar } from "react-chartjs-2";

ChartJS.register(BarElement, CategoryScale, LinearScale, Tooltip);

export function RunSummary({ summary }: {
  summary: { total: number; withErrors: number; active: number };
}) {
  return (
    <Card>
      <CardHeader>
        <CardTitle><h2>Run summary</h2></CardTitle>
      </CardHeader>
      <CardContent>
        {summary.total === 0 ? (
          <p className="text-sm text-muted-foreground">
            The chart will appear after the first run.
          </p>
        ) : (
          <div className="h-64">
            <Bar
              role="img"
              aria-label={`Total runs ${summary.total}, runs with errors ${summary.withErrors}, active runs ${summary.active}`}
              data={{
                labels: ["Total runs", "Runs with errors", "Active runs"],
                datasets: [{
                  label: "Runs",
                  data: [summary.total, summary.withErrors, summary.active],
                  backgroundColor: ["#3b82f6", "#ef4444", "#f59e0b"],
                }],
              }}
              options={{
                maintainAspectRatio: false,
                scales: { y: { beginAtZero: true, ticks: { precision: 0 } } },
              }}
            />
          </div>
        )}
      </CardContent>
    </Card>
  );
}
