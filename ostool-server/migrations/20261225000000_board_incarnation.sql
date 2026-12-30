ALTER TABLE board_records ADD COLUMN incarnation TEXT;
UPDATE board_records SET incarnation = gen_random_uuid()::text WHERE incarnation IS NULL;
ALTER TABLE board_records ALTER COLUMN incarnation SET NOT NULL;
CREATE UNIQUE INDEX board_records_incarnation ON board_records(incarnation);
