import {
  createColumnHelper,
  SortingState,
  useReactTable,
  getCoreRowModel,
  getSortedRowModel,
} from "@tanstack/react-table";
import { useState } from "react";
import { AttemptsTableRow } from "./row";
import { ColumnHeader } from "./header";
import type { AttemptDisplay } from "@/data/api_types";
import { attemptStatus } from "@/data/workflows";

export function AttemptsTable(props: {
  data: AttemptDisplay[];
  runId: string;
  targetVersion: string;
}) {
  const columnHelper = createColumnHelper<AttemptDisplay>();
  const columns = [
    columnHelper.accessor("attempt", { header: "Attempt" }),
    columnHelper.accessor((attempt) => attemptStatus(attempt).label, {
      id: "status",
      header: "Status",
    }),
    columnHelper.accessor("start_time", {
      header: "Start time",
      invertSorting: true,
    }),
    columnHelper.accessor("tkr_version", { header: "TKR version" }),
    columnHelper.accessor("errors", {
      header: "Errors",
      sortingFn: (x, y) => y.original.errors.length - x.original.errors.length,
    }),
    columnHelper.display({ id: "logs", header: "Logs" }),
  ];
  const defaultSort = { id: "start_time", desc: false };
  const [sorting, setSorting] = useState<SortingState>([defaultSort]);
  const table = useReactTable({
    columns,
    data: props.data,
    getCoreRowModel: getCoreRowModel(),
    getSortedRowModel: getSortedRowModel(),
    state: { sorting },
    onSortingChange: setSorting,
  });

  return (
    <table className="w-full border-separate text-sm">
      <thead>
        <tr>
          {table.getAllColumns().map((column) => (
            <ColumnHeader
              key={column.id}
              id={column.id}
              current_sort={sorting[0] ?? defaultSort}
              title={column.columnDef.header?.toString()}
              setSorting={setSorting}
            />
          ))}
        </tr>
      </thead>
      <tbody>
        {table.getRowModel().rows.map((row) => (
          <AttemptsTableRow
            key={row.original.attempt}
            row={row.original}
            runId={props.runId}
            targetVersion={props.targetVersion}
          />
        ))}
      </tbody>
    </table>
  );
}
