-- Billable time: blocks of work with their exact start and end, and the
-- tasks done in each, written during the block or afterwards.
CREATE TABLE bill_blocks (
    id         INTEGER PRIMARY KEY,
    started_at TEXT NOT NULL,
    -- NULL while the block is running. At most one block runs at a time.
    ended_at   TEXT,
    -- The "still working?" notification has been sent for it.
    notified   INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX bill_blocks_started ON bill_blocks(started_at);
CREATE UNIQUE INDEX bill_blocks_one_running ON bill_blocks((ended_at IS NULL)) WHERE ended_at IS NULL;

CREATE TABLE bill_tasks (
    id       INTEGER PRIMARY KEY,
    block_id INTEGER NOT NULL REFERENCES bill_blocks(id) ON DELETE CASCADE,
    text     TEXT NOT NULL,
    position INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX bill_tasks_block ON bill_tasks(block_id);
