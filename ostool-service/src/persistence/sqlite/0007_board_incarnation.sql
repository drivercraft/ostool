ALTER TABLE board_records ADD COLUMN incarnation TEXT;
UPDATE board_records
SET incarnation = lower(hex(randomblob(16)))
WHERE incarnation IS NULL;
CREATE UNIQUE INDEX board_records_incarnation ON board_records(incarnation);
