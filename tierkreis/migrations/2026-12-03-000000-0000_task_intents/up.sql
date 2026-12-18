CREATE TABLE task_intents (
    run_id TEXT NOT NULL,
    attempt INTEGER NOT NULL,
    node_location TEXT NOT NULL,
    taskplan BLOB NOT NULL CHECK (json_valid(taskplan, 8)),
    PRIMARY KEY (run_id, attempt, node_location),
    FOREIGN KEY (run_id, attempt)
        REFERENCES workflow_run_attempts (workflow_run_id, attempt)
);
