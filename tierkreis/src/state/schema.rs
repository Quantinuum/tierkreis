// @generated automatically by Diesel CLI.

diesel::table! {
    node_outputs (id) {
        id -> Integer,
        node_state_id -> Integer,
        name -> Text,
        asset_kind -> Text,
        storage_name -> Text,
        asset_key -> Text,
    }
}

diesel::table! {
    node_states (id) {
        id -> Integer,
        name -> Nullable<Text>,
        run_id -> Text,
        attempt -> Integer,
        node_location -> Text,
        scheduled_time -> Nullable<Timestamp>,
        paused_time -> Nullable<Timestamp>,
        unpaused_time -> Nullable<Timestamp>,
        queued_time -> Nullable<Timestamp>,
        running_time -> Nullable<Timestamp>,
        complete_time -> Nullable<Timestamp>,
        cancelled_time -> Nullable<Timestamp>,
        error_time -> Nullable<Timestamp>,
        cond -> Nullable<Bool>,
        loop_index -> Nullable<Integer>,
        map_size -> Nullable<Integer>,
        map_completed -> Nullable<Binary>,
        error -> Nullable<Text>,
        error_detail -> Nullable<Text>,
        handle -> Nullable<Text>,
        execution_context -> Nullable<Text>,
        stdout_log_path -> Nullable<Text>,
        stderr_log_path -> Nullable<Text>,
    }
}

diesel::table! {
    task_intents (run_id, attempt, node_location) {
        run_id -> Text,
        attempt -> Integer,
        node_location -> Text,
        taskplan -> Binary,
    }
}

diesel::table! {
    workflow_run_attempts (id) {
        id -> Integer,
        workflow_run_id -> Text,
        attempt -> Integer,
        run_metadata -> Binary,
        started_time -> Nullable<Timestamp>,
        queued_time -> Nullable<Timestamp>,
        paused_time -> Nullable<Timestamp>,
        complete_time -> Nullable<Timestamp>,
        cancelled_time -> Nullable<Timestamp>,
        error_time -> Nullable<Timestamp>,
    }
}

diesel::table! {
    workflow_run_inputs (id) {
        id -> Integer,
        workflow_run_id -> Text,
        attempt -> Integer,
        location -> Text,
        name -> Text,
        asset_kind -> Text,
        storage_name -> Text,
        asset_key -> Text,
    }
}

diesel::table! {
    workflow_runs (id) {
        id -> Text,
        workflow_id -> Text,
    }
}

diesel::table! {
    workflows (id) {
        id -> Text,
        name -> Nullable<Text>,
        created_time -> Nullable<Timestamp>,
        definition -> Binary,
    }
}

diesel::joinable!(node_outputs -> node_states (node_state_id));
diesel::joinable!(workflow_run_attempts -> workflow_runs (workflow_run_id));
diesel::joinable!(workflow_runs -> workflows (workflow_id));

diesel::allow_tables_to_appear_in_same_query!(
    node_outputs,
    node_states,
    task_intents,
    workflow_run_attempts,
    workflow_run_inputs,
    workflow_runs,
    workflows,
);
