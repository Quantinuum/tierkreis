import { useInfoQuery, useWorkflowsQuery } from "@/data/api";
import { createFileRoute } from "@tanstack/react-router";
import { WorkflowsTree } from "./-components/WorkflowsTree";

export const Route = createFileRoute("/workflows/")({
  component: RouteComponent,
});

function RouteComponent() {
  const { data, error } = useWorkflowsQuery();
  const { data: infoData, error: infoError } = useInfoQuery();
  if (error) return <div role="alert">Failed to load workflows: {String(error)}</div>;
  if (infoError) return <div role="alert">Failed to load runtime information: {String(infoError)}</div>;
  return (
    <div className="p-8">
      <div className="text-4xl pb-8">Tierkreis workflows</div>
      <WorkflowsTree
        workflows={data ?? []}
        isLoading={data === undefined || infoData === undefined}
        targetVersion={infoData?.version ?? ""}
      />
    </div>
  );
}
